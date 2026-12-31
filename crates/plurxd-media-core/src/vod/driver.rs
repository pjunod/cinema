use super::*;

/// Source copies transfer an actual copy permit through SourceRenditionOwners
/// even though their recipe has no Encoding. Local copy owns no such permit.
pub(super) fn producer_contention(
    belief: Producer,
    encoding: Option<&crate::vodencode::Encoding>,
    source_copy_admissions: Option<&crate::admission::Admissions>,
    handoff_waiting: bool,
) -> Contention {
    let admissions = encoding
        .map(|encoding| &encoding.admissions)
        .or(source_copy_admissions);
    Contention {
        live_waiting: admissions.is_some_and(|admissions| admissions.live_is_waiting()),
        holds_permit: crate::prodexec::holds_permit(belief, admissions.is_some()),
        handoff_waiting: admissions.is_some() && handoff_waiting,
    }
}

pub(super) fn spawn_driver(
    shared: Arc<Shared>,
    rendition: Arc<Rendition>,
) -> tokio::task::JoinHandle<()> {
    #[cfg(target_os = "linux")]
    if let Some(producer) = rendition.dir.finite_producer() {
        let completion = producer.begin_driver();
        // Publication retains this original handle before activation. A
        // pre-publication wake must not authorize native producer entry.
        return tokio::spawn(finite_software::run(
            shared, rendition, producer, completion,
        ));
    }
    #[cfg(target_os = "linux")]
    if rendition.dir.is_finite() {
        // A recovered retained S is complete and has no producer slot to
        // drive. Its counted output remains owned by the rendition directory.
        return tokio::spawn(async {});
    }
    if let Some(driver) = shared
        .hooks
        .get()
        .controlled_driver(rendition.recipe.encoding.as_ref())
    {
        return driver;
    }
    tokio::spawn(async move {
        loop {
            let encoded_waiting = rendition
                .recipe
                .encoding
                .as_ref()
                .is_some_and(|encoding| encoding.is_waiting());
            let belief = rendition.slot.belief().await;
            let copy_admissions = rendition.source_owners.copy_admissions();
            let stopped_permit_owner = matches!(belief, Producer::Stopped { .. })
                && producer_contention(
                    belief,
                    rendition.recipe.encoding.as_deref(),
                    copy_admissions.as_ref(),
                    false,
                )
                .holds_permit;
            if let Some(dispatch) = rendition.resume_preparation() {
                tokio::select! {
                    _ = rendition.wake.notified() => {},
                    _ = dispatch.work.wait_for_stop() => {},
                }
            } else if encoded_waiting || stopped_permit_owner {
                // One owned driver, not one retry task per GET. Pool releases
                // outside VOD cannot notify this registry. A queued rendition
                // retries admission quickly; a stopped permit owner polls slowly
                // enough to yield inside the live start's five-second budget.
                let poll = if encoded_waiting {
                    Duration::from_millis(250)
                } else {
                    rendition.hooks.stopped_poll_armed();
                    STOPPED_ENCODER_POLL
                };
                tokio::select! {
                    _ = rendition.wake.notified() => {},
                    _ = tokio::time::sleep(poll) => {},
                }
                if stopped_permit_owner && !encoded_waiting {
                    rendition.hooks.stopped_poll_fired();
                }
            } else {
                rendition.wake.notified().await;
            }
            if rendition.closed.load(Relaxed) {
                drop(rendition.readers.lock().await.take_initial_hardware());
                if drive_resume_preparation(&shared, &rendition).await {
                    continue;
                }
                if let Some(encoding) = &rendition.recipe.encoding {
                    encoding.cancel_wait();
                }
                rendition.gen_epoch.fetch_add(1, Relaxed);
                let _ = perform_driver_step(
                    &shared,
                    &rendition,
                    Step::Terminate {
                        why: Termination::Idle,
                    },
                )
                .await;
                break;
            }
            driver_pass(&shared, &rendition).await;
        }
    })
}

/// Register the original task before Store Prepared, without authorizing
/// native producer entry. Adopt later installs this same handle and wakes it.
#[cfg(target_os = "linux")]
pub(super) fn spawn_prepared_finite_driver(
    shared: Arc<Shared>,
    rendition: Arc<Rendition>,
) -> tokio::task::JoinHandle<()> {
    let producer = rendition
        .dir
        .finite_producer()
        .expect("prepared finite rendition owns its original producer");
    let completion = producer.begin_driver();
    tokio::spawn(finite_software::run(
        shared, rendition, producer, completion,
    ))
}

/// Reclaim what a rendition that has already failed is still holding.
///
/// A recorded failure is first-wins and never cleared for the life of the
/// rendition, and `record_failure` answers every waiter — the pool, and the
/// init `Notify` — at the moment it lands. From that instant the producer is
/// serving nobody and no later pass can change that.
///
/// The bare early return that used to stand in `driver_pass` left two things
/// behind. The child was one. `Action::Idle` is what normally reclaims a
/// producer, and it is only ever reached through the pass that return skipped,
/// so what remained were the dormant purge — which refuses an admitted
/// rendition outright — and the last `Arc<Rendition>` drop, which an in-flight
/// generation task or a parked materialize watchdog can defer for as long as
/// they live. On an admitted rendition that combination reaps nothing: a live
/// ffmpeg, or a SIGSTOP'd one still sitting on its codec session, stayed on the
/// node until the process exited.
///
/// The capacity hold is the other, and it is worth being exact about what it
/// is not. `capacity_hold` is written in exactly one place — the pass below —
/// so the value from the last pass before the failure latched for the life of
/// the rendition. It changes nothing a client sees: `status` answers `failed`
/// ahead of every belief arm, so the stale hold was already shielded from the
/// wire. Clearing it here removes dead state that contradicts the rendition it
/// belongs to, so that the next reader of it — a status reordering, an
/// operator surface, a decision that consults it — is not the one that has to
/// discover it was never true.
///
/// `Termination::Idle` is the existing spelling for "reclaim it"; `after` reads
/// nothing from the `why` and no wire carries it, so this is not a claim that a
/// failed rendition is idle.
async fn retire_failed_rendition(shared: &Shared, rendition: &Arc<Rendition>) {
    *rendition.capacity_hold.lock().expect("capacity hold") = None;
    *rendition.space_hold_since.lock().expect("space hold") = None;
    if matches!(rendition.slot.belief().await, Producer::Absent { .. }) {
        return;
    }
    // Ignored exactly as the dormant purge and generation-end terminations
    // ignore it: a slot that lost its child between the belief read and here
    // is the outcome this asked for.
    let _ = perform_driver_step(
        shared,
        rendition,
        Step::Terminate {
            why: Termination::Idle,
        },
    )
    .await;
}

fn record_performed_step(
    shared: &Shared,
    rendition: &Rendition,
    step: Step,
    effect: crate::prodrun::StepEffect,
) {
    if let Some(encoding) = &rendition.recipe.encoding {
        use plurx_core::resource_observation::WorkPhase;
        let transition = match step {
            Step::Start { .. } => Some((WorkPhase::Preparing, true)),
            Step::Restart { .. } => Some((WorkPhase::Retrying, true)),
            Step::Resume => Some((WorkPhase::Producing, true)),
            Step::Stop => Some((WorkPhase::BufferPaced, false)),
            Step::Terminate { .. } => Some((WorkPhase::Retiring, false)),
            _ => None,
        };
        // A held or ended rendition asks for no next window: release the
        // helper run's GPU, lane and source reader now.
        #[cfg(target_os = "linux")]
        if matches!(step, Step::Stop | Step::Terminate { .. }) {
            if let Some(runtime) = encoding.dv_runtime.as_ref() {
                runtime.end_window_run();
            }
        }
        if let Some((phase, active)) = transition {
            let reset_active = Some(active);
            #[cfg(target_os = "linux")]
            let reset_active = if matches!(step, Step::Start { .. } | Step::Restart { .. })
                && encoding.dv_runtime.is_some()
            {
                // spawn_generation checks exact credit and contiguous entry
                // before continuing the original logical processing episode.
                None
            } else {
                reset_active
            };
            encoding.note_performed_resource_phase(
                rendition.gen_epoch.load(Relaxed),
                phase,
                reset_active,
                effect,
            );
        }
    }
    record_performed_step_metrics(shared, rendition, step);
}

fn record_performed_step_metrics(shared: &Shared, rendition: &Rendition, step: Step) {
    match step {
        Step::Stop => rendition.ahead_hold.store(true, Release),
        Step::Resume | Step::Start { .. } | Step::Restart { .. } => {
            rendition.ahead_hold.store(false, Release);
        }
        Step::Terminate {
            why: Termination::YieldToWaiter,
        } => rendition.ahead_hold.store(true, Release),
        _ => {}
    }
    let why = match step {
        Step::Terminate {
            why: Termination::Idle,
        } => Some(VodProducerTermination::Idle),
        Step::Terminate {
            why: Termination::IndefiniteHold,
        } => Some(VodProducerTermination::IndefiniteHold),
        Step::Terminate {
            why: Termination::YieldToWaiter,
        } => Some(VodProducerTermination::YieldToWaiter),
        Step::Restart { .. } => Some(VodProducerTermination::Restart),
        _ => None,
    };
    if let Some(why) = why {
        shared.pool.metrics_handle().count_producer_termination(why);
    }
}

pub(super) fn notify_new_vod_live_wait(
    shared: &Arc<Shared>,
    encoding: &crate::vodencode::Encoding,
    was_waiting: bool,
    admitted: bool,
) {
    if !admitted && !was_waiting && encoding.has_live_wait() {
        // Registration is node-wide news: a stopped encoded rendition may be
        // holding exactly this permit. Policy-read retries are deliberately
        // excluded because they registered no capacity waiter.
        shared.kick_all();
    }
}

pub(super) async fn request_registered_driver_retirement(
    shared: &Shared,
    rendition: &Rendition,
    generation: &crate::prodrun::ProducerRegistration,
) -> std::io::Result<()> {
    if rendition
        .slot
        .request_registered_retirement(generation)
        .await?
    {
        record_performed_step(
            shared,
            rendition,
            Step::Terminate {
                why: Termination::Idle,
            },
            crate::prodrun::StepEffect::Performed,
        );
    }
    Ok(())
}

pub(super) async fn perform_driver_step(
    shared: &Shared,
    rendition: &Rendition,
    step: Step,
) -> std::io::Result<Performed> {
    #[cfg(target_os = "linux")]
    if let Some(producer) = rendition.dir.finite_producer() {
        let performed = producer.perform(step).await?;
        rendition.kick();
        return Ok(performed);
    }
    #[cfg(target_os = "linux")]
    if rendition.dir.is_finite() {
        return Err(std::io::Error::other(
            "recovered finite output has no producer to control",
        ));
    }
    if matches!(
        step,
        Step::Resume | Step::Start { .. } | Step::Restart { .. }
    ) {
        if let Some(observer) = rendition
            .source_owners
            .source_observer(rendition.gen_epoch.load(Relaxed))
        {
            observer.refill().await.map_err(std::io::Error::other)?;
            if source_readers_are_optional(rendition).await {
                observer
                    .companion_service()
                    .await
                    .map_err(std::io::Error::other)?;
            }
        }
    }
    let (performed, effect) = rendition.slot.perform_with_effect(step, || {}).await?;
    record_performed_step(shared, rendition, step, effect);
    project_source_sharing(shared, rendition).await;
    Ok(performed)
}

pub(super) async fn source_readers_are_optional(rendition: &Rendition) -> bool {
    let readers = rendition.readers.lock().await;
    let active =
        |reader: &&Reader| !reader.authority_only && !reader.draining_after_prepared_commit;
    readers
        .values()
        .filter(active)
        .any(|reader| reader.companion_bootstrap)
        && readers
            .values()
            .filter(active)
            .all(|reader| reader.admission_priority == crate::admission::Priority::Speculative)
}

pub(super) fn source_control_session<'a>(
    sessions: &'a HashMap<String, Session>,
    rendition: &Rendition,
    reader_id: &str,
) -> Option<&'a Session> {
    sessions
        .get(reader_id)
        .filter(|session| {
            session.tombstone.is_none()
                && session
                    .rendition
                    .as_ref()
                    .is_some_and(|root| std::ptr::eq(root.as_ref(), rendition))
        })
        .or_else(|| {
            sessions.values().find(|session| {
                session.tombstone.is_none()
                    && session.children.iter().any(|child| {
                        child.reader_id == reader_id
                            && std::ptr::eq(child.rendition.as_ref(), rendition)
                    })
            })
        })
}

/// Every live reader of this physical producer must offer fresh contiguous
/// media lead. A cached segment GET never creates an original-source owner.
async fn project_source_sharing(shared: &Shared, rendition: &Rendition) {
    let Some(observer) = rendition
        .source_owners
        .source_observer(rendition.gen_epoch.load(Relaxed))
    else {
        return;
    };
    if source_readers_are_optional(rendition).await {
        let _ = observer.companion_service().await;
        return;
    }
    let readers = rendition
        .readers
        .lock()
        .await
        .iter()
        .map(|(id, reader)| {
            (
                id.clone(),
                reader.frontier,
                reader.authority_only || reader.draining_after_prepared_commit,
            )
        })
        .collect::<Vec<_>>();
    let sessions = shared.sessions.lock().await;
    let manifest = rendition.manifest.lock().await;
    let mut lead = None::<u64>;
    let mut low = 1_u64;
    let mut high = 2_u64;
    let mut fresh = !readers.is_empty();
    let mut telemetry_capable = false;
    for (id, frontier, inactive) in &readers {
        if *inactive {
            continue;
        }
        let Some(session) = source_control_session(&sessions, rendition, id) else {
            fresh = false;
            continue;
        };
        let Some((demand, observed)) = session
            .last_control_snapshot
            .as_ref()
            .zip(session.control_observed_at)
        else {
            fresh = false;
            continue;
        };
        telemetry_capable = true;
        let age = observed.elapsed();
        if age > Duration::from_secs(5)
            || demand.render_state != crate::playback_control::RenderState::Rendering
        {
            fresh = false;
        }
        let rate = demand.playback_rate.clamp(0.25, 4.0);
        let reserve = ((48_000.0 * rate).ceil() as u64).clamp(48_000, 124_000);
        low = low.max(reserve);
        high = high.max(reserve.saturating_add((32_000.0 * rate).ceil() as u64));
        let mut end = None;
        for index in *frontier..rendition.plan.len() as u32 {
            if !matches!(manifest.state(index), Some(SegState::Materialized { .. })) {
                break;
            }
            let Some(entry) = rendition.plan.entry(index) else {
                break;
            };
            end = Some(entry.end_ticks().saturating_mul(1_000) / u64::from(rendition.timescale));
        }
        let position =
            crate::playback_control::rolling_estimated_position_ms(demand, age).max(0) as u64;
        let current = end.unwrap_or(0).saturating_sub(position);
        lead = Some(lead.map_or(current, |previous| previous.min(current)));
    }
    drop(manifest);
    drop(sessions);
    let held = matches!(rendition.slot.belief().await, Producer::Stopped { .. })
        && crate::source_custody::stopped_group(Some(rendition.last_child_pid.load(Relaxed))).await;
    if telemetry_capable && observer.declare_rolling_policy().await.is_err() {
        return;
    }
    let _ = observer.rolling(lead, low, high, held, fresh).await;
}

/// An encoded rendition that wanted to start was refused an encoder permit.
///
/// A prepared successor (speculative priority) never registers a pool waiter,
/// so nothing a running producer checks would ever make room for it, and on a
/// full pool the viewer's switch could only fail. The one permit it may claim
/// is its own viewer's: ask the predecessor that staged exactly this successor
/// to hand it over, and keep this driver polling until it is claimed.
async fn report_permit_wait(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    encoding: &crate::vodencode::Encoding,
) {
    encoding.reset_active_production(rendition.gen_epoch.load(Relaxed), false);
    let handoff_allowed = rendition
        .readers
        .lock()
        .await
        .values()
        .any(Reader::may_request_predecessor_handoff);
    let handoff = if encoding
        .last_refusal()
        .is_some_and(|refusal| refusal.priority == crate::admission::Priority::Speculative)
        && handoff_allowed
    {
        request_predecessor_handoff(shared, rendition, encoding).await
    } else {
        Err("not_prepared")
    };
    encoding.handoff_wait.store(handoff.is_ok(), Relaxed);
    let Some(refusal) = encoding.last_refusal() else {
        // A policy-read failure registered no capacity wait; it is retried
        // and reported by its own path.
        return;
    };
    let first = !rendition.permit_wait_logged.swap(true, Relaxed);
    if first {
        tracing::info!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            priority = ?refusal.priority,
            hardware_used = refusal.pool.hardware_used,
            hardware_limit = refusal.hardware_limit,
            software_used = refusal.pool.software_used,
            software_budget = refusal.software_budget,
            wants_hardware = encoding.resources().hardware_slot,
            wants_threads = encoding.resources().cpu_threads,
            live_waiters = refusal.pool.live_waiting,
            background_holds_permit = refusal.pool.background_active,
            reservations = refusal.pool.reservations,
            over_budget = refusal.over_budget,
            handoff_from = handoff.as_ref().map_or("none", |(key, _)| key.as_str()),
            handoff_reason = handoff.as_ref().err().copied().unwrap_or("requested"),
            "encoded vod rendition is waiting for an encoder permit"
        );
    } else if let Ok((predecessor, true)) = &handoff {
        tracing::info!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            handoff_from = %predecessor,
            "prepared successor asked its predecessor for its encoder permit"
        );
    }
}

/// Ask the predecessor whose preparation slot names this exact successor to
/// give back its encoder permit. `Ok((predecessor key, newly started))`, or
/// the reason no handoff was asked for, which the wait line reports.
///
/// Every refusal here is a reason *not* to preempt anybody:
/// - the refusal is ordinary capacity, not an impossible plan (`over_budget`),
///   a live viewer already waiting (`live_waiter`: speculative work never
///   jumps one), or background work (`background_owner`: it yields to live,
///   never to speculative);
/// - this session was primed as a prepared successor (`not_prepared`), and a
///   session on this node is being replaced by exactly that incarnation right
///   now (`no_local_predecessor`; a predecessor on another node is out of
///   scope);
/// - that predecessor's rendition is read by nobody else (`not_exclusive`),
///   is encoded and holds a process (`predecessor_idle`), and returning its
///   permit is enough for this exact plan (`would_not_fit`).
async fn request_predecessor_handoff(
    shared: &Arc<Shared>,
    successor: &Arc<Rendition>,
    encoding: &crate::vodencode::Encoding,
) -> Result<(String, bool), &'static str> {
    let refusal = encoding.last_refusal().ok_or("policy_unavailable")?;
    if refusal.over_budget {
        return Err("over_budget");
    }
    if refusal.pool.preempting_background_active {
        return Err("background_owner");
    }
    if refusal.pool.live_waiting > 0 {
        return Err("live_waiter");
    }
    let (incarnation, deadline_ms, bound, predecessor) = {
        let sessions = shared.sessions.lock().await;
        let mut prepared_owner = None;
        for (id, session) in sessions.iter() {
            let Some(incarnation) = session.prepared_incarnation.as_ref() else {
                continue;
            };
            // Historical committed incarnations and voluntary Auto trials can
            // share this Arc; neither can own this prepared permit transfer.
            if !session.renewable() || !session.has_prepared_reader_on(id, successor).await {
                continue;
            }
            if sessions.values().any(|predecessor| {
                predecessor
                    .control
                    .lock()
                    .expect("control lock")
                    .live_preparation_incarnation()
                    == Some(incarnation.as_str())
            }) {
                prepared_owner = Some((incarnation.clone(), session.playback_id.clone()));
                break;
            }
        }
        let Some((incarnation, playback_id)) = prepared_owner else {
            return Err("not_prepared");
        };
        // The sessions being replaced by exactly this incarnation. The store
        // stages a preparation only for its predecessor's own user and
        // playback, so this binding is the account scope as well.
        let bound: HashMap<String, Arc<Rendition>> = sessions
            .iter()
            .filter(|(_, session)| {
                session.playback_id == playback_id
                    && session
                        .control
                        .lock()
                        .expect("control lock")
                        .live_preparation_incarnation()
                        == Some(incarnation.as_str())
            })
            .filter_map(|(id, session)| {
                session
                    .live_rendition()
                    .map(|rendition| (id.clone(), Arc::clone(rendition)))
            })
            .collect();
        let deadline_ms = bound
            .keys()
            .filter_map(|id| sessions.get(id))
            .filter_map(|session| {
                session
                    .control
                    .lock()
                    .expect("control lock")
                    .live_preparation_deadline_ms(&incarnation)
            })
            .min()
            .ok_or("no_local_predecessor")?;
        let predecessor = bound
            .values()
            .find(|rendition| !Arc::ptr_eq(rendition, successor))
            .cloned();
        (incarnation, deadline_ms, bound, predecessor)
    };
    let Some(predecessor) = predecessor else {
        return Err("no_local_predecessor");
    };
    let Some(released) = predecessor.recipe.encoding.as_ref() else {
        return Err("predecessor_idle");
    };
    if predecessor.closed.load(Relaxed) {
        return Err("predecessor_idle");
    }
    let exclusive = predecessor
        .readers
        .lock()
        .await
        .keys()
        .all(|id| bound.contains_key(id));
    if !exclusive {
        return Err("not_exclusive");
    }
    if matches!(predecessor.slot.belief().await, Producer::Absent { .. }) {
        // Already yielded and still parked for this handoff: keep this
        // driver retrying without extending the predecessor's parking.
        return match predecessor.live_handoff() {
            Some(request) if request.incarnation == incarnation => {
                Ok((predecessor.key.clone(), false))
            }
            _ => Err("predecessor_idle"),
        };
    }
    if !encoding.fits_after_release(&released.resources) {
        return Err("would_not_fit");
    }
    let fresh =
        predecessor.request_handoff(&incarnation, deadline_ms, successor, encoding.resources());
    predecessor.kick();
    Ok((predecessor.key.clone(), fresh))
}

/// Is a new viewer's live start queued for capacity this producer's permit
/// would admit? (`prodsched::Position::permit_wanted`.)
///
/// Three things the node-wide `live_is_waiting` count cannot say, each of
/// which turned an early yield into churn: whether this producer holds a
/// permit at all (an `Absent` one may be the waiter itself); whether the
/// waiter would fit once this permit came back (one that would not buys a
/// kill and a respawn for nothing); and whether the waiter is a new start
/// rather than another yielded producer coming back at its low-water mark
/// (two viewers on one encoder would otherwise hand the permit back and
/// forth). A re-admission still gets the permit the old way, when this
/// producer stops at its horizon.
async fn new_start_wants_permit(shared: &Shared, rendition: &Rendition, belief: Producer) -> bool {
    let Some(encoding) = rendition.recipe.encoding.as_ref() else {
        return false;
    };
    if !crate::prodexec::holds_permit(belief, true) {
        return false;
    }
    let released = encoding.resources();
    let renditions = shared.renditions.lock().await;
    renditions.values().any(|other| {
        !std::ptr::eq(other.as_ref(), rendition)
            && !other.ahead_hold.load(Acquire)
            && other
                .recipe
                .encoding
                .as_ref()
                .is_some_and(|waiting| waiting.live_start_fits_after_release(&released))
    })
}

/// The handoff this rendition is still bound to, if any: the request is live,
/// its successor still exists, and a session reading this rendition is still
/// being replaced by exactly that incarnation. Anything else releases it.
async fn bound_handoff(shared: &Shared, rendition: &Rendition) -> Option<HandoffRequest> {
    rendition.recipe.encoding.as_ref()?;
    let request = rendition.live_handoff()?;
    if let HandoffClaimant::Trial(claim) = &request.claimant {
        let claim = Arc::clone(claim);
        let bound = if claim.is_staged() {
            staged_trial_bound(shared, rendition, &claim.incarnation).await
        } else {
            trial_claim_bound(shared, rendition, &claim).await
        };
        if bound {
            return Some(request);
        }
        // Runway spent, a seek past it, another reader, or the viewer's
        // session ended: the incumbent is released at once, and the closed
        // claim tells the upgrade to give back what it took.
        claim.close();
        rendition.release_trial_claim(&claim);
        return None;
    }
    let successor_live = match &request.claimant {
        HandoffClaimant::Rendition(successor) => successor
            .upgrade()
            .is_some_and(|successor| !successor.closed.load(Relaxed)),
        HandoffClaimant::Trial(_) => false,
    };
    let bound = successor_live && {
        let readers: Vec<String> = rendition.readers.lock().await.keys().cloned().collect();
        let sessions = shared.sessions.lock().await;
        readers.iter().any(|id| {
            sessions.get(id).is_some_and(|session| {
                session.tombstone.is_none()
                    && session
                        .control
                        .lock()
                        .expect("control lock")
                        .live_preparation_incarnation()
                        == Some(request.incarnation.as_str())
            })
        })
    };
    if bound {
        Some(request)
    } else {
        rendition.release_handoff_unless(None);
        None
    }
}

/// A trial claim stays bound while every reader of this rendition is a live
/// session of the claim's own playback, and the published runway past that
/// viewer's playhead still covers the claim's reserve: what a failed trial
/// needs to give the permit back and let this producer re-admit.
pub(super) async fn trial_claim_bound(
    shared: &Shared,
    rendition: &Rendition,
    claim: &TrialClaim,
) -> bool {
    let readers: Vec<String> = rendition.readers.lock().await.keys().cloned().collect();
    if readers.is_empty() {
        return false;
    }
    let playhead_ms = {
        let sessions = shared.sessions.lock().await;
        let mut playhead: Option<i64> = None;
        for id in &readers {
            let Some(session) = sessions.get(id) else {
                return false;
            };
            if !session.renewable() || session.playback_id != claim.playback_id {
                return false;
            }
            if let (Some(demand), Some(observed)) = (
                session.last_control_snapshot.as_ref(),
                session.control_observed_at,
            ) {
                let at = crate::playback_control::rolling_estimated_position_ms(
                    demand,
                    observed.elapsed(),
                );
                playhead = Some(playhead.map_or(at, |earliest| earliest.min(at)));
            }
        }
        match playhead {
            Some(playhead) => playhead.max(0),
            None => return false,
        }
    };
    // A reader blocked on media this parked incumbent has not published (a
    // seek whose GET beat its next control exchange) is owed that media now.
    let blocked: Vec<u32> = rendition
        .demand_since
        .lock()
        .expect("demand clock")
        .keys()
        .copied()
        .collect();
    {
        let manifest = rendition.manifest.lock().await;
        if blocked.iter().any(|index| {
            !manifest
                .state(*index)
                .is_some_and(|state| state.is_materialized())
        }) {
            return false;
        }
    }
    trial_runway_ms(rendition, playhead_ms).await >= claim.reserve_ms
}

/// A staged trial's handoff is bound exactly as a staged successor's: some
/// reader of this rendition is being replaced by that incarnation now.
async fn staged_trial_bound(shared: &Shared, rendition: &Rendition, incarnation: &str) -> bool {
    let readers: Vec<String> = rendition.readers.lock().await.keys().cloned().collect();
    let sessions = shared.sessions.lock().await;
    readers.iter().any(|id| {
        sessions.get(id).is_some_and(|session| {
            session.tombstone.is_none()
                && session
                    .control
                    .lock()
                    .expect("control lock")
                    .live_preparation_incarnation()
                    == Some(incarnation)
        })
    })
}

/// Published media contiguous from `playhead_ms`, in milliseconds.
async fn trial_runway_ms(rendition: &Rendition, playhead_ms: i64) -> i64 {
    // Published media from the playhead to the first gap, measured on the
    // plan's own entry boundaries: segments vary in length, so a uniform
    // segment duration would misstate the lead a hand-back has to cover.
    let timescale = u64::from(rendition.timescale.max(1));
    let end_ms = |index: u32| {
        rendition
            .plan
            .entry(index)
            .map(|entry| (entry.end_ticks().saturating_mul(1_000) / timescale) as i64)
    };
    let playhead = playhead_ms.max(0);
    let Some(first) = (0..rendition.plan.len() as u32)
        .find(|index| end_ms(*index).is_some_and(|end| end > playhead))
    else {
        return 0;
    };
    let manifest = rendition.manifest.lock().await;
    let mut published = None;
    for index in first..rendition.plan.len() as u32 {
        if !manifest
            .state(index)
            .is_some_and(|state| state.is_materialized())
        {
            break;
        }
        published = end_ms(index);
    }
    published.map_or(0, |end| end.saturating_sub(playhead))
}

/// What a yield woke: the staged successor rendition, or a trial's claim.
enum HandoffWoken {
    Rendition(Arc<Rendition>),
    Trial,
}

/// Reserve the successor's capacity before this producer's permit is
/// released, so nothing else can start in the gap before it retries.
fn reserve_for_successor(rendition: &Rendition, request: &HandoffRequest) -> Option<HandoffWoken> {
    match &request.claimant {
        HandoffClaimant::Rendition(successor) => {
            let successor = successor.upgrade()?;
            if let Some(encoding) = successor.recipe.encoding.as_ref() {
                let token = encoding
                    .admissions
                    .reserve_for_handoff(&request.wanted, HANDOFF_RESERVATION_TTL);
                encoding.accept_handoff_claim(token, Arc::clone(&request.admitted));
            }
            Some(HandoffWoken::Rendition(successor))
        }
        HandoffClaimant::Trial(claim) => {
            let encoding = rendition.recipe.encoding.as_ref()?;
            {
                // Under the token lock: a claim whose owner is dropping either
                // sees this token or this pass sees it closed, never neither.
                let mut token = claim.token.lock().expect("trial claim token");
                if claim.is_closed() || claim.is_staged() || token.is_some() {
                    return None;
                }
                // Held for the claim's reserve: the trial plans before it
                // admits, and an expired reservation would hand the capacity
                // to whoever asked first. The claim's drop returns it unused.
                // A claim that needs no runway still needs its reservation to
                // outlive the hand-back, as a staged successor's does.
                *token = Some(
                    encoding.admissions.reserve_for_handoff(
                        &request.wanted,
                        Duration::from_millis(claim.reserve_ms.max(0) as u64)
                            .max(HANDOFF_RESERVATION_TTL),
                    ),
                );
            }
            claim.ready.notify_waiters();
            Some(HandoffWoken::Trial)
        }
    }
}

fn finish_handoff_yield(shared: &Arc<Shared>, rendition: &Rendition, woken: Option<HandoffWoken>) {
    let (claimant, successor) = match &woken {
        Some(HandoffWoken::Rendition(successor)) => ("prepared successor", successor.key.as_str()),
        Some(HandoffWoken::Trial) => ("processed upgrade trial", "trial"),
        None => ("prepared successor", "gone"),
    };
    tracing::info!(
        target: "plurxd::vodserve",
        rendition = %rendition.key,
        claimant,
        successor,
        "gave this viewer's encoder permit to its {claimant}"
    );
    if let Some(HandoffWoken::Rendition(successor)) = woken {
        successor.kick();
    }
    shared.kick_all();
}

/// A parked predecessor wakes itself when its handoff lapses, so a viewer GET
/// that arrived meanwhile is not left to its whole block budget.
fn arm_handoff_expiry(rendition: &Arc<Rendition>) {
    // A trial has no expiry of its own: every path that ends it (claim drop,
    // a closed claim in `bound_handoff`, the slot's settlement once staged)
    // kicks this producer directly.
    if rendition
        .live_handoff()
        .is_some_and(|request| matches!(request.claimant, HandoffClaimant::Trial(_)))
    {
        return;
    }
    if rendition.handoff_expiry_armed.swap(true, AcqRel) {
        return;
    }
    let weak = Arc::downgrade(rendition);
    tokio::spawn(async move {
        loop {
            let Some(rendition) = weak.upgrade() else {
                return;
            };
            let until = rendition.live_handoff().map(|request| request.until);
            match until {
                Some(until) => {
                    drop(rendition);
                    tokio::time::sleep_until(tokio::time::Instant::from_std(until)).await;
                }
                None => {
                    rendition.handoff_expiry_armed.store(false, Release);
                    rendition.kick();
                    return;
                }
            }
        }
    });
}

/// One pass: demand → decide → step → carry it out.
/// Run at most one background generation before yielding control back to
/// ordinary demand. A matching live reader can consume the bounded output;
/// every other arrival yields through the same driver and exact reaper.
async fn drive_resume_preparation(shared: &Arc<Shared>, rendition: &Arc<Rendition>) -> bool {
    let Some(dispatch) = rendition.resume_preparation() else {
        return false;
    };
    let accepts_consumers = dispatch
        .work
        .accepts_consumers(rendition, &shared.pool)
        .await;
    let manifest = rendition.manifest.lock().await;
    let must_yield = rendition.closed.load(Acquire)
        || rendition.failure().is_some()
        || rendition.preparation().is_some()
        || !accepts_consumers
        || shared.working_set.load(Relaxed) >= rendition.working_set_budget;
    let next = (!must_yield)
        .then(|| dispatch.work.next_gap(&manifest))
        .flatten();
    if let Some(epoch) = dispatch.epoch {
        if next.is_some() {
            return true;
        }
        dispatch.work.cancel();
        // Fence a staged sink write before releasing the manifest to its reaper.
        let _ =
            rendition
                .gen_epoch
                .compare_exchange(epoch, epoch.saturating_add(1), AcqRel, Acquire);
        drop(manifest);
        if let Err(error) = rendition.slot.retire_storage().await {
            tracing::warn!(target: "plurxd::vodserve", %error, rendition = %rendition.key, "resume preparation still owns its producer");
            tokio::time::sleep(Duration::from_millis(100)).await;
            return true;
        }
        if rendition.settle_resume_preparation(&dispatch.work) {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        return true;
    }
    let Some(at) =
        next.filter(|_| matches!(rendition.slot.try_belief(), Some(Producer::Absent { .. })))
    else {
        rendition.settle_resume_preparation(&dispatch.work);
        return false;
    };
    let epoch = rendition.gen_epoch.fetch_add(1, AcqRel).saturating_add(1);
    rendition.dispatch_resume_preparation(&dispatch.work, epoch);
    drop(manifest);
    match perform_driver_step(shared, rendition, Step::Start { at }).await {
        Ok(Performed::NeedsSpawn { at }) => {
            spawn_generation(shared, rendition, at, None, None).await;
            // Early failures can precede the owned registration. The same slot
            // verifies settlement rather than treating an absent belief as a
            // physical reap receipt.
            if matches!(rendition.slot.try_belief(), Some(Producer::Absent { .. })) {
                dispatch.work.cancel();
                rendition.kick();
            }
        }
        Ok(Performed::Done) | Err(_) => {
            dispatch.work.cancel();
            rendition.kick();
        }
    }
    true
}

pub(super) async fn driver_pass(shared: &Arc<Shared>, rendition: &Arc<Rendition>) {
    #[cfg(target_os = "linux")]
    if rendition.dir.is_finite() {
        if rendition.dir.finite_producer().is_some() {
            rendition.kick();
        }
        return;
    }

    if drive_resume_preparation(shared, rendition).await {
        return;
    }
    project_source_sharing(shared, rendition).await;
    let mut prepared_permit = None;
    loop {
        if rendition.closed.load(Relaxed) {
            drop(rendition.readers.lock().await.take_initial_hardware());
            if let Some(encoding) = &rendition.recipe.encoding {
                encoding.cancel_wait();
            }
            return;
        }
        if rendition.failure().is_some() {
            drop(rendition.readers.lock().await.take_initial_hardware());
            if let Some(encoding) = &rendition.recipe.encoding {
                encoding.cancel_wait();
            }
            rendition.gen_epoch.fetch_add(1, Relaxed);
            clear_marker_prewarm_dispatch(rendition);
            retire_failed_rendition(shared, rendition).await;
            return;
        }
        let belief = rendition.slot.belief().await;
        let handoff = bound_handoff(shared, rendition).await;
        let preparation = rendition.preparation();
        let preparation_live = match preparation.as_ref() {
            Some(preparation) => preparation.live(rendition).await && handoff.is_none(),
            None => false,
        };
        if let Some(preparation) = preparation.as_ref() {
            // Reuse this driver's admission poll for the finite worker's
            // observation; no second scheduler or synthetic viewer demand.
            preparation.progress.notify_waiters();
        }
        if preparation.is_some() && !preparation_live {
            rendition.revoke_preparation();
        }
        let epoch = rendition.gen_epoch.load(Relaxed);
        if super::copy_preparation::fence_cancelled_epoch(shared, rendition, epoch).await {
            return;
        }
        // Reader windows may require asynchronous state reads. Take that
        // snapshot before the manifest lock so cached GET publication never
        // waits behind policy or admission I/O.
        let windows = eviction_windows(shared, rendition).await;
        // Other renditions' wait state, read before this one's manifest lock
        // for the same reason: no lock of another rendition is ever taken
        // while this one's manifest is held.
        let permit_wanted = new_start_wants_permit(shared, rendition, belief).await;
        let manifest = rendition.manifest.lock().await;
        let (demands, prewarm_ledgers, initial_hardware, fills_for_viewer) = {
            let mut readers = rendition.readers.lock().await;
            let initial_hardware = readers.take_initial_hardware();
            if !readers.is_empty() {
                rendition.revoke_preparation();
            }
            let demands = playback_demands(&shared.pool, rendition, &readers, &manifest);
            let ledgers = readers
                .values()
                .filter(|reader| !reader.authority_only && !reader.draining_after_prepared_commit)
                .map(|reader| Arc::clone(&reader.marker_prewarm))
                .collect::<Vec<_>>();
            // A private processed trial is speculative work with its own
            // storage; it never takes ordinary media to run further ahead.
            let fills_for_viewer = !rendition.ephemeral_processing
                && rendition.private_storage.is_none()
                && readers.values().any(|reader| {
                    !reader.authority_only
                        && !reader.draining_after_prepared_commit
                        && !reader.nonpreemptive_trial
                });
            (demands, ledgers, initial_hardware, fills_for_viewer)
        };
        let handoff_requested = handoff.is_some();
        let copy_admissions = rendition.source_owners.copy_admissions();
        let contention = producer_contention(
            belief,
            rendition.recipe.encoding.as_deref(),
            copy_admissions.as_ref(),
            handoff_requested,
        );
        let position = Position {
            produced_through: belief.produced_through(),
            positioned_at: belief.positioned_at(),
            seconds_per_segment: rendition.seconds_per_segment,
            ahead_held: rendition.ahead_hold.load(Acquire),
            permit_wanted,
            working_set: WorkingSet {
                used_bytes: shared.working_set.load(Relaxed),
                budget_bytes: rendition.working_set_budget,
                held: matches!(
                    belief,
                    Producer::Stopped {
                        reason: crate::prodsched::Hold::WorkingSetFull { .. }
                            | crate::prodsched::Hold::NoRoom { .. },
                        ..
                    }
                ),
            },
        };
        let mut decision =
            decide_with_marker_prewarm(&manifest, &demands, position, &windows, &prewarm_ledgers);
        // An explicit leased background obligation is not a viewer/frontier.
        // It uses the same producer slot only while no reader has acquired it.
        if preparation_live && rendition.preparation().is_some() && demands.is_empty() {
            decision.action = manifest
                .next_gap(0)
                .map_or(Action::Idle, |next| Action::Produce { next });
        }
        // Ahead-fill met the budget with nobody blocked yet. Waiting here
        // would run the viewer's buffer down to a blocked GET beside bytes
        // that are free to release: first this rendition's own media outside
        // every reader's window, then renditions nobody is watching. Its own
        // media has to amount to something first: when the rest of the budget
        // is held elsewhere, one segment leaves the window per segment played,
        // and trading each for one new segment would start and stop the
        // encoder at that rate for the rest of the film.
        let mut ahead_floor = 0;
        if let Action::Suspend {
            reason: crate::prodsched::Hold::WorkingSetFull { free_bytes },
            ..
        } = decision.action
        {
            if fills_for_viewer {
                let worthwhile = (rendition.working_set_budget / 8).max(1);
                if manifest.evictable_bytes(&windows) >= worthwhile {
                    decision.action = Action::MakeRoom { wanted: free_bytes };
                    ahead_floor = worthwhile;
                } else {
                    shared.reclaim_dormant_space(rendition, position.working_set.release_limit());
                }
            }
        }
        // Between bounded helpers there may be no child to stop. Reader
        // pacing and capacity still end the measured production episode.
        if let Some(encoding) = &rendition.recipe.encoding {
            #[cfg(target_os = "linux")]
            let bounded_processing = encoding.dv_runtime.is_some();
            #[cfg(not(target_os = "linux"))]
            let bounded_processing = false;
            if matches!(decision.action, Action::Idle | Action::Suspend { .. })
                || (bounded_processing && matches!(decision.action, Action::MakeRoom { .. }))
            {
                encoding.reset_active_production(epoch, false);
            }
        }
        if matches!(
            decision.action,
            Action::Suspend {
                reason: crate::prodsched::Hold::NoRoom { .. },
                ..
            }
        ) {
            reclaim_for_waiting_viewer(
                shared,
                rendition,
                &demands,
                position.working_set.release_limit(),
            );
        }
        // Record only this pass's decision. A later non-capacity decision
        // clears the reason, so the status cannot outlive the condition that
        // produced it.
        *rendition.capacity_hold.lock().expect("capacity hold") = match decision.action {
            Action::Suspend { reason, .. } if !crate::prodexec::clears_on_its_own(reason) => {
                Some(reason)
            }
            _ => None,
        };
        note_space_hold_end(shared, rendition, decision.action);
        let step = retire_completed_marker_prewarm(
            rendition,
            belief,
            &decision,
            next_step(belief, decision.action),
        );
        let step = yield_step(belief, step, contention);
        let mut initial_start = None;
        if let Some((initial, permit)) = initial_hardware {
            if prepared_permit.is_none()
                && matches!(step, Step::Start { at } if at == initial.entry)
            {
                // Keep the original authority even when it expired. This
                // Start cannot re-enter through ordinary unscoped admission.
                initial_start = Some(initial);
                prepared_permit = Some(permit);
            }
        }
        let yielding_for_handoff = handoff_requested
            && matches!(
                step,
                Step::Terminate {
                    why: Termination::YieldToWaiter
                }
            );
        if matches!(step, Step::Start { .. } | Step::Restart { .. }) && prepared_permit.is_none() {
            if rendition.key.starts_with("source-") {
                prepared_permit = rendition.source_owners.take_initial_permit();
                if prepared_permit.is_some() {
                    // Fresh actual Source admission preceded blocked activation.
                    // Re-evaluate belief/demand before consuming this permit.
                    drop(manifest);
                    continue;
                }
            }
            if let Some(encoding) = rendition
                .recipe
                .encoding
                .as_ref()
                .filter(|encoding| encoding.needs_generation_child())
            {
                // The old child may own this pool's only permit. Retire it before
                // admission, but never hold the manifest over process or Store I/O:
                // already-materialized GETs and in-flight publication must drain.
                if matches!(step, Step::Restart { .. }) {
                    rendition.gen_epoch.fetch_add(1, Relaxed);
                    clear_marker_prewarm_dispatch(rendition);
                }
                drop(manifest);
                if matches!(step, Step::Restart { .. }) {
                    let successor = handoff
                        .as_ref()
                        .map(|request| reserve_for_successor(rendition, request));
                    match perform_driver_step(shared, rendition, step).await {
                        Ok(_) => {}
                        Err(error) => {
                            tracing::warn!(target: "plurxd::vodserve", rendition = %rendition.key, "retiring encoder before admission: {error}");
                            return;
                        }
                    }
                    if let Some(successor) = successor {
                        finish_handoff_yield(shared, rendition, successor);
                    }
                }
                if handoff_requested {
                    // This viewer's own prepared successor is waiting for
                    // exactly this capacity. Competing for it as live work
                    // would register a waiter the speculative successor can
                    // never pass, and would take back what was just yielded.
                    // The handoff's expiry wakes this driver again.
                    encoding.cancel_wait();
                    arm_handoff_expiry(rendition);
                    return;
                }
                let was_waiting = encoding.has_live_wait();
                if let Some(preparation) = rendition.preparation() {
                    if !preparation.live(rendition).await {
                        rendition.revoke_preparation();
                        return;
                    }
                    prepared_permit = encoding.try_background_permit().await;
                    if prepared_permit.is_none() {
                        return;
                    }
                    continue;
                }
                let mut current_demand = false;
                prepared_permit = match rendition.retained_admission.current() {
                    Some(reservation) => {
                        // A parent's admitted delivery obligation survives an
                        // idle worker or a later cold seek. Borrow its exact
                        // credit instead of competing for a second allocation.
                        encoding.cancel_wait();
                        current_demand = true;
                        Some(reservation)
                    }
                    None => {
                        encoding
                            .try_permit_guarded(async {
                                let readers = rendition.readers.lock().await;
                                let priority =
                                    reader_admission_priority(&shared.pool, rendition, &readers);
                                current_demand = priority.is_some();
                                let owner = reader_demand_owner(&shared.pool, rendition, &readers);
                                priority.map(|priority| (priority, owner, readers))
                            })
                            .await
                    }
                };
                if !current_demand {
                    // Settlement can remove ahead-fill demand while the policy
                    // read is pending. It must not publish a stale Live waiter.
                    rendition.permit_wait_logged.store(false, Relaxed);
                    return;
                }
                notify_new_vod_live_wait(shared, encoding, was_waiting, prepared_permit.is_some());
                if prepared_permit.is_none() {
                    report_permit_wait(shared, rendition, encoding).await;
                    return;
                }
                rendition.permit_wait_logged.store(false, Relaxed);
                // Admission is not permission to execute the old decision. A
                // seek/cancellation/publication may have changed it while waiting.
                // Re-read producer belief and current admitted/accepted demand.
                continue;
            } else if rendition.key.starts_with("source-") {
                // The actual Source actor reserves first-start capacity before
                // activation. Later generations reacquire the same real pool;
                // the spawn path separately obtains fresh Source authority.
                drop(manifest);
                if matches!(step, Step::Restart { .. }) {
                    rendition.gen_epoch.fetch_add(1, Relaxed);
                    clear_marker_prewarm_dispatch(rendition);
                    if perform_driver_step(shared, rendition, step).await.is_err() {
                        return;
                    }
                }
                prepared_permit = rendition.source_owners.take_initial_permit();
                if prepared_permit.is_none() {
                    let Some(admissions) = rendition.source_owners.copy_admissions() else {
                        return;
                    };
                    let owner = {
                        let readers = rendition.readers.lock().await;
                        reader_demand_owner(&shared.pool, rendition, &readers)
                    };
                    if let crate::vodencode::SourceCopyPermitRead::Admitted(permit) =
                        crate::vodencode::EncodePermit::try_source_copy_as(
                            &admissions,
                            shared.store.as_ref(),
                            crate::admission::Priority::Live,
                            owner,
                        )
                        .await
                    {
                        prepared_permit = Some(permit);
                    } else {
                        return;
                    }
                }
                continue;
            }
        }
        if fence_marker_prewarm_before_room(rendition, belief, step) {
            // Capacity belongs to blocked foreground demand. Fence and retire a
            // speculative generation before freeing bytes, so queued prewarm
            // output cannot consume the room between this pass and the next.
            let terminate = Step::Terminate {
                why: Termination::IndefiniteHold,
            };
            // Retirement joins the actual output writer. Its final trailer
            // must acquire this manifest before it can settle the reaper.
            drop(manifest);
            match perform_driver_step(shared, rendition, terminate).await {
                Ok(_) => {}
                Err(error) => {
                    tracing::debug!(target: "plurxd::vodserve", rendition = %rendition.key, "retiring prewarm producer: {error}");
                }
            }
            rendition.kick();
            return;
        }
        update_marker_prewarm_dispatch(rendition, belief, step, &decision);
        if !matches!(step, Step::Start { .. } | Step::Restart { .. }) {
            if let Some(encoding) = &rendition.recipe.encoding {
                encoding.cancel_wait();
                rendition.permit_wait_logged.store(false, Relaxed);
            }
        }
        match step {
            Step::Nothing => {}
            Step::Stop | Step::Resume => {
                // Even signaling may first join an already-retiring worker.
                // The slot serializes/checks the actual current process; the
                // manifest must remain available to its output writer.
                drop(manifest);
                // TODO(m3-wire): session progress clock — the manager's motion
                // clock replaces this no-op touch when it attaches.
                match perform_driver_step(shared, rendition, step).await {
                    Ok(_) => {}
                    Err(error) => {
                        clear_marker_prewarm_dispatch(rendition);
                        tracing::warn!(
                            target: "plurxd::vodserve",
                            rendition = %rendition.key, "performing {step:?}: {error}"
                        );
                    }
                }
            }
            Step::Terminate { .. } => {
                rendition.gen_epoch.fetch_add(1, Relaxed);
                let successor = handoff
                    .as_ref()
                    .filter(|_| yielding_for_handoff)
                    .map(|request| reserve_for_successor(rendition, request));
                // Epoch and handoff decisions are committed above, as for
                // Start/Restart. Join only after releasing the publication lock.
                drop(manifest);
                match perform_driver_step(shared, rendition, step).await {
                    Ok(_) => {}
                    Err(error) => {
                        tracing::debug!(
                            target: "plurxd::vodserve",
                            rendition = %rendition.key, "performing {step:?}: {error}"
                        );
                    }
                }
                if let Some(successor) = successor {
                    finish_handoff_yield(shared, rendition, successor);
                }
            }
            Step::Start { .. } | Step::Restart { .. } => {
                rendition.gen_epoch.fetch_add(1, Relaxed);
                drop(manifest);
                match perform_driver_step(shared, rendition, step).await {
                    Ok(Performed::NeedsSpawn { at }) => {
                        if rendition.preparation().is_some() {
                            rendition.preparation_epoch.store(
                                rendition.gen_epoch.load(Relaxed).saturating_add(1),
                                Release,
                            );
                        }
                        spawn_generation(
                            shared,
                            rendition,
                            at,
                            prepared_permit.take(),
                            initial_start.as_ref(),
                        )
                        .await;
                    }
                    Ok(Performed::Done) => {}
                    Err(error) => {
                        clear_marker_prewarm_dispatch(rendition);
                        tracing::warn!(
                            target: "plurxd::vodserve",
                            rendition = %rendition.key, "performing {step:?}: {error}"
                        );
                    }
                }
            }
            Step::MakeRoom { wanted } => {
                // Continuous schedule writers must own this same exact-key gate
                // through verification and durable reservation. Query outside
                // the manifest lock so cached GETs can drain during Store I/O.
                drop(manifest);
                let Ok(gate) = shared.rendition_build_gate(&rendition.key) else {
                    return;
                };
                let _dependency_guard = gate.lock_owned().await;
                let intervals = match shared
                    .store
                    .quality_reserved_intervals(&rendition.key)
                    .await
                {
                    Ok(intervals) => intervals,
                    Err(error) => {
                        tracing::warn!(target: "plurxd::vodserve", rendition = %rendition.key,
                            %error, "retaining media because continuous dependencies are unknown");
                        drop(_dependency_guard);
                        rendition.gen_epoch.fetch_add(1, Relaxed);
                        let _ = perform_driver_step(
                            shared,
                            rendition,
                            Step::Terminate {
                                why: Termination::IndefiniteHold,
                            },
                        )
                        .await;
                        return;
                    }
                };
                let mut windows = windows;
                let Ok(dependencies) = continuous_dependency_windows(&rendition.plan, &intervals)
                else {
                    tracing::warn!(target: "plurxd::vodserve", rendition = %rendition.key,
                        "retaining media because a continuous dependency does not match the immutable plan");
                    drop(_dependency_guard);
                    rendition.gen_epoch.fetch_add(1, Relaxed);
                    let _ = perform_driver_step(
                        shared,
                        rendition,
                        Step::Terminate {
                            why: Termination::IndefiniteHold,
                        },
                    )
                    .await;
                    return;
                };
                windows.extend(dependencies);
                let mut manifest = rendition.manifest.lock().await;
                // Reserved media is known only here. What is left for an
                // ahead-fill sweep has to clear the same floor, or this is a
                // hold like any other sweep that finds nothing to take.
                let take = if manifest.evictable_bytes(&windows) < ahead_floor {
                    0
                } else {
                    wanted
                };
                let sweep = rendition.dir.make_room(&mut manifest, &windows, take).await;
                drop(_dependency_guard);
                match sweep {
                    Ok(freed) => {
                        rendition.free_unadmitted(shared, freed.bytes);
                        if let Some(error) = freed.error {
                            tracing::warn!(
                                target: "plurxd::vodserve",
                                rendition = %rendition.key,
                                freed = freed.bytes,
                                "eviction sweep stopped early: {error}"
                            );
                        }
                        // Room may now exist; decide again promptly — and the
                        // freed bytes are node-wide news, so every other
                        // rendition's driver re-examines its hold too.
                        if freed.bytes < wanted {
                            let limit = position.working_set.release_limit();
                            if !reclaim_for_waiting_viewer(shared, rendition, &demands, limit)
                                && fills_for_viewer
                            {
                                shared.reclaim_dormant_space(rendition, limit);
                            }
                        }
                        if freed.bytes > 0 {
                            rendition.kick();
                            shared.kick_all();
                        } else if !matches!(belief, Producer::Absent { .. }) {
                            // Protected bytes make this an indefinite capacity
                            // hold. Fence queued writes and release the producer;
                            // leaving it running would immediately exceed the
                            // same bound that the zero-progress sweep proved.
                            rendition.gen_epoch.fetch_add(1, Relaxed);
                            match perform_driver_step(
                                shared,
                                rendition,
                                Step::Terminate {
                                    why: Termination::IndefiniteHold,
                                },
                            )
                            .await
                            {
                                Ok(_) => {}
                                Err(error) => {
                                    tracing::warn!(target: "plurxd::vodserve", rendition = %rendition.key, "terminating producer after a zero-progress capacity sweep: {error}");
                                }
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "plurxd::vodserve",
                            rendition = %rendition.key, "make_room: {error}"
                        );
                    }
                }
            }
            Step::Report { hold } => {
                report_space_hold(shared, rendition, &demands, hold);
            }
        }
        break;
    }
}

/// Ask the node for space on behalf of a viewer who cannot continue without
/// it. False when nobody here is waiting on a segment or on the init.
fn reclaim_for_waiting_viewer(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    demands: &[Demand],
    release_limit: u64,
) -> bool {
    let blocked = shared.pool.blocked_on(&rendition.key).is_some();
    let opening = demands.iter().any(|demand| demand.opening);
    if blocked {
        shared.reclaim_working_set(&rendition.key, release_limit);
    }
    if opening {
        shared.reclaim_for_opening(rendition, release_limit);
    }
    blocked || opening
}

/// Say that a rendition with no producer cannot start one for want of space,
/// and what the budget looked like: once when the hold begins, and once more
/// if a viewer only starts waiting on it later.
pub(super) fn report_space_hold(
    shared: &Shared,
    rendition: &Rendition,
    demands: &[Demand],
    hold: crate::prodsched::Hold,
) {
    let waiting_for_init = demands.iter().any(|demand| demand.opening);
    let waiting_for_segment = shared.pool.blocked_on(&rendition.key);
    let waiting = waiting_for_init || waiting_for_segment.is_some();
    {
        let mut held = rendition.space_hold_since.lock().expect("space hold");
        if held.is_some_and(|(_, logged_waiting)| logged_waiting || !waiting) {
            return;
        }
        let since = held.map_or_else(Instant::now, |(since, _)| since);
        *held = Some((since, waiting));
    }
    tracing::warn!(
        target: "plurxd::vodserve",
        rendition = %rendition.key,
        ?hold,
        used_bytes = shared.working_set.load(Relaxed),
        budget_bytes = rendition.working_set_budget,
        waiting_for_init,
        waiting_for_segment = ?waiting_for_segment,
        "vod producer start is held for working-set space"
    );
}

/// Close the hold [`report_space_hold`] opened, once this pass's decision is
/// no longer about space: there is room now, or nobody is asking any more.
fn note_space_hold_end(shared: &Shared, rendition: &Rendition, action: Action) {
    let room = match action {
        Action::Suspend { reason, .. } if !crate::prodexec::clears_on_its_own(reason) => return,
        Action::MakeRoom { .. } => return,
        Action::Produce { .. } | Action::Reposition { .. } => true,
        Action::Idle | Action::Suspend { .. } => false,
    };
    let held = rendition
        .space_hold_since
        .lock()
        .expect("space hold")
        .take();
    if let Some((since, _)) = held {
        tracing::info!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            held_ms = since.elapsed().as_millis() as u64,
            used_bytes = shared.working_set.load(Relaxed),
            room,
            "vod producer start stopped waiting for working-set space"
        );
    }
}

/// Preserve all admitted obligations, using accepted control solely to rank
/// current playback ahead of requests outside its buffer window.
/// The strongest actual consumer purpose, independent of the cached recipe.
/// Draining readers retain only their admitted GET obligations.
pub(super) fn reader_admission_priority(
    pool: &WaitPool,
    rendition: &Rendition,
    readers: &ReaderTable,
) -> Option<crate::admission::Priority> {
    use crate::admission::Priority;
    let mut priority = None;
    let mut include = |purpose| {
        if purpose == Priority::Live || priority.is_none() {
            priority = Some(purpose);
        }
    };
    for reader in readers.values().filter(|reader| {
        !reader.authority_only && !reader.on_demand_only && !reader.draining_after_prepared_commit
    }) {
        include(reader.admission_priority);
    }
    for request in pool.demands(&rendition.key) {
        match readers.get(&request.session) {
            Some(reader) if !reader.authority_only => include(reader.admission_priority),
            None => include(Priority::Live),
            _ => {}
        }
    }
    priority
}

/// Whom a producer generation's live wait serves: the one playback every
/// demanding reader of this rendition belongs to. Demand shared by several
/// playbacks, a pool waiter with no reader, or a reader whose attachment did
/// not record its playback is anonymous, which any prepared successor yields
/// to, exactly as before owners existed.
pub(super) fn reader_demand_owner(
    pool: &WaitPool,
    rendition: &Rendition,
    readers: &ReaderTable,
) -> crate::admission::DemandOwner {
    use crate::admission::DemandOwner;
    let waiters = pool.demands(&rendition.key);
    let mut owners = readers
        .values()
        .filter(|reader| {
            !reader.authority_only
                && !reader.on_demand_only
                && !reader.draining_after_prepared_commit
        })
        .map(|reader| reader.playback_id.as_ref())
        .chain(
            waiters
                .iter()
                .filter_map(|request| match readers.get(&request.session) {
                    Some(reader) if !reader.authority_only => Some(reader.playback_id.as_ref()),
                    None => Some(None),
                    _ => None,
                }),
        );
    let Some(Some(first)) = owners.next() else {
        return DemandOwner::Anonymous;
    };
    if owners.all(|owner| owner == Some(first)) {
        DemandOwner::Playback(Arc::clone(first))
    } else {
        DemandOwner::Anonymous
    }
}

/// Where a finite rendition's readers need its producer to be, if its one
/// suffix pass cannot get there: an owed entry before its start, or further
/// ahead than a restart costs. The same placement rule as the legacy
/// scheduler (`prodsched::decide`), with the producer positioned at its own
/// start entry whether or not it has started.
#[cfg(target_os = "linux")]
pub(super) async fn finite_reposition(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    producer: &super::finite_software::FiniteSoftwareProducer,
) -> Option<u32> {
    if rendition.closed.load(Relaxed)
        || rendition.failure().is_some()
        || rendition.build_settings.is_none()
        || rendition.ephemeral_processing
        || rendition.private_storage.is_some()
        || rendition.dir.borrows_retained_output()
    {
        return None;
    }
    let belief = producer.belief();
    let manifest = rendition.manifest.lock().await;
    let demands = {
        let readers = rendition.readers.lock().await;
        playback_demands(&shared.pool, rendition, &readers, &manifest)
    };
    if demands.is_empty() {
        return None;
    }
    let position = Position {
        produced_through: belief.produced_through(),
        positioned_at: Some(producer.start_entry()),
        seconds_per_segment: rendition.seconds_per_segment,
        ahead_held: false,
        permit_wanted: false,
        working_set: WorkingSet {
            used_bytes: 0,
            budget_bytes: 0,
            held: false,
        },
    };
    match crate::prodsched::decide(&manifest, &demands, position, &[]) {
        crate::prodsched::Action::Reposition { to } => Some(to),
        _ => None,
    }
}

pub(super) fn playback_demands(
    pool: &WaitPool,
    rendition: &Rendition,
    readers: &ReaderTable,
    manifest: &Manifest,
) -> Vec<Demand> {
    let blocked = pool
        .demands(&rendition.key)
        .into_iter()
        .filter(|request| {
            !readers
                .get(&request.session)
                .is_some_and(|reader| reader.authority_only)
        })
        .collect::<Vec<_>>();
    let mut nearest = HashMap::new();
    let mut oldest = HashMap::new();
    for request in &blocked {
        // Publication precedes pool.satisfy. A newly materialized nearest
        // request must not hide the next missing GET during that interval.
        if !manifest
            .state(request.index)
            .is_some_and(|state| !state.is_materialized())
        {
            continue;
        }
        let first = oldest
            .entry(&request.session)
            .or_insert(request.arrival_order);
        *first = (*first).min(request.arrival_order);
        if let Some(reader) = readers.get(&request.session).filter(|reader| {
            let mut window = reader_window(reader, rendition.seconds_per_segment);
            if let Some(frontier) = reader.preparation_frontier {
                window.playhead = frontier;
                window.frontier = frontier.saturating_add(1);
            }
            (reader.control_sequence.is_some() || reader.preparation_frontier.is_some())
                && window.covers(request.index)
        }) {
            let frontier = reader.preparation_frontier.unwrap_or(reader.frontier);
            let distance = request.index.abs_diff(frontier);
            let closest = nearest.entry(&request.session).or_insert(distance);
            *closest = (*closest).min(distance);
        }
    }
    let mut demands = blocked
        .iter()
        .map(|blocked| {
            let mut demand = Demand::waiting_on(blocked.index);
            demand.arrival_order = Some(blocked.arrival_order);
            demand.foreground = match (readers.get(&blocked.session), nearest.get(&blocked.session))
            {
                (Some(reader), Some(nearest)) => {
                    blocked
                        .index
                        .abs_diff(reader.preparation_frontier.unwrap_or(reader.frontier))
                        == *nearest
                }
                (Some(reader), None) if reader.preparation_frontier.is_some() => false,
                _ => oldest.get(&blocked.session) == Some(&blocked.arrival_order),
            };
            demand.bounded_preparation = demand.foreground
                && readers
                    .get(&blocked.session)
                    .is_some_and(|reader| reader.preparation_frontier.is_some());
            demand
        })
        .collect::<Vec<_>>();
    // Speculative work with its own storage never takes ordinary media.
    let opening = rendition.opening_wait()
        && !rendition.ephemeral_processing
        && rendition.private_storage.is_none();
    demands.extend(
        readers
            .values()
            .filter(|reader| {
                !reader.authority_only
                    && !reader.on_demand_only
                    && !reader.draining_after_prepared_commit
            })
            .map(|reader| match reader.preparation_frontier {
                Some(frontier) => {
                    // Admission records an actual bounded Prepare request,
                    // which is already waiting for these bytes. Publish its
                    // demand before waking the producer: registering the
                    // later segment wait must not leave a stale GET in charge.
                    // This ranks work within the reader, without changing its
                    // speculative capacity or another viewer's arrival order.
                    let mut demand = Demand::waiting_on(frontier);
                    demand.foreground = true;
                    demand.bounded_preparation = true;
                    // Its segment GETs already ask the node for space through
                    // the wait pool; the init that precedes them must too.
                    demand.opening = opening && !reader.nonpreemptive_trial;
                    demand
                }
                None => Demand {
                    opening: opening && !reader.nonpreemptive_trial,
                    ..Demand::idle_at(reader.frontier)
                },
            }),
    );

    demands
}

pub(super) async fn eviction_windows(shared: &Shared, rendition: &Rendition) -> Vec<ReaderWindow> {
    let mut windows = rendition.reader_windows().await;
    if let Some(preparation) = rendition.preparation() {
        if preparation.live(rendition).await {
            // A real reservation pin, not a fabricated playback reader.
            windows.push(ReaderWindow {
                back: 0,
                playhead: 0,
                frontier: rendition.plan.len().saturating_sub(1) as u32,
                ahead: 0,
            });
        }
    }
    windows.extend(
        shared
            .pool
            .retained(&rendition.key)
            .into_iter()
            .map(|index| ReaderWindow {
                back: 0,
                playhead: index,
                frontier: index,
                ahead: 0,
            }),
    );
    windows
}

/// Every dependency must name whole immutable plan entries on the exact clock.
/// A corrupt projection is a retention refusal, never permission to evict.
pub(super) fn continuous_dependency_windows(
    plan: &SegmentPlan,
    intervals: &[plurx_core::playback::continuous_quality::QualityInterval],
) -> Result<Vec<ReaderWindow>, ()> {
    intervals
        .iter()
        .map(|interval| {
            if !interval.valid() || interval.timescale != plan.timescale {
                return Err(());
            }
            let first = plan
                .entries
                .binary_search_by_key(&interval.from_tick, |entry| entry.start_ticks)
                .map_err(|_| ())?;
            let last = plan
                .entries
                .partition_point(|entry| entry.end_ticks() < interval.through_tick);
            let end = plan.entries.get(last).ok_or(())?;
            if end.end_ticks() != interval.through_tick || first > last {
                return Err(());
            }
            Ok(ReaderWindow {
                back: 0,
                playhead: plan.entries[first].index,
                frontier: end.index,
                ahead: 0,
            })
        })
        .collect()
}

// Custody-only fixtures hold a real exclusive worker outside the producer slot.
// Coordinate their driver scheduling explicitly rather than making a second
// launch fail and poisoning the real attachment validators. None of this state
// or control flow exists in production. These controls do not qualify normal
// driver scheduling, process execution or reap behavior.
#[cfg(test)]
pub(super) mod controlled_driver {
    use super::*;

    #[derive(Default)]
    struct State {
        stop: tokio_util::sync::CancellationToken,
        registered: std::sync::atomic::AtomicUsize,
        held: std::sync::atomic::AtomicUsize,
        exited: std::sync::atomic::AtomicUsize,
        changed: tokio::sync::Notify,
    }

    type Controls =
        std::collections::HashMap<usize, (std::sync::Weak<crate::vodencode::Encoding>, Arc<State>)>;
    static CONTROLS: std::sync::OnceLock<StdMutex<Controls>> = std::sync::OnceLock::new();

    struct Guard {
        encoding: Arc<crate::vodencode::Encoding>,
        state: Arc<State>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            // Captured tasks exit on cancellation; they NEVER continue into
            // driver_pass, including on panic or drop before their first poll.
            self.state.stop.cancel();
            let mut controls = CONTROLS
                .get_or_init(Default::default)
                .lock()
                .expect("controls");
            let key = Arc::as_ptr(&self.encoding) as usize;
            if controls
                .get(&key)
                .is_some_and(|(_, state)| Arc::ptr_eq(state, &self.state))
            {
                controls.remove(&key);
            }
        }
    }

    fn state(encoding: &Arc<crate::vodencode::Encoding>) -> Option<Arc<State>> {
        CONTROLS
            .get_or_init(Default::default)
            .lock()
            .expect("controls")
            .get(&(Arc::as_ptr(encoding) as usize))
            .filter(|(owner, _)| {
                owner
                    .upgrade()
                    .is_some_and(|owner| Arc::ptr_eq(&owner, encoding))
            })
            .map(|(_, state)| Arc::clone(state))
    }

    struct Ticket(Arc<State>);
    impl Drop for Ticket {
        fn drop(&mut self) {
            self.0.exited.fetch_add(1, AcqRel);
            self.0.changed.notify_waiters();
        }
    }

    pub(crate) fn spawn(
        encoding: Option<&Arc<crate::vodencode::Encoding>>,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let state = state(encoding?)?;
        state.registered.fetch_add(1, AcqRel);
        // Capture synchronously before spawn_driver returns or a first wake can
        // race guard teardown. Ticket drops even if aborted before first poll.
        let ticket = Ticket(state);
        Some(tokio::spawn(async move {
            ticket.0.held.fetch_add(1, AcqRel);
            ticket.0.changed.notify_waiters();
            ticket.0.stop.cancelled().await;
            drop(ticket);
        }))
    }

    impl VodServe {
        pub(crate) fn control_driver_for_test(
            &self,
            encoding: &Arc<crate::vodencode::Encoding>,
        ) -> Box<dyn Send + Sync> {
            self.shared.test_hooks();
            let state = Arc::new(State::default());
            let inserted = {
                let mut controls = CONTROLS
                    .get_or_init(Default::default)
                    .lock()
                    .expect("controls");
                match controls.entry(Arc::as_ptr(encoding) as usize) {
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        entry.insert((Arc::downgrade(encoding), Arc::clone(&state)));
                        true
                    }
                    std::collections::hash_map::Entry::Occupied(_) => false,
                }
            };
            assert!(inserted, "one scheduling owner per physical encoding");
            Box::new(Guard {
                encoding: Arc::clone(encoding),
                state,
            })
        }

        pub(crate) async fn assert_controlled_driver_held_for_test(
            &self,
            encoding: &Arc<crate::vodencode::Encoding>,
        ) {
            let state = state(encoding).expect("registered physical encoding");
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let changed = state.changed.notified();
                    let registered = state.registered.load(Acquire);
                    if registered > 0 && state.held.load(Acquire) == registered {
                        break;
                    }
                    changed.await;
                }
            })
            .await
            .expect("controlled driver reached its hold");
            assert_eq!(state.exited.load(Acquire), 0);
            let renditions: Vec<_> = self
                .shared
                .renditions
                .lock()
                .await
                .values()
                .filter(|rendition| {
                    rendition
                        .recipe
                        .encoding
                        .as_ref()
                        .is_some_and(|current| Arc::ptr_eq(current, encoding))
                })
                .cloned()
                .collect();
            assert!(!renditions.is_empty(), "real rendition installed");
            for rendition in renditions {
                assert!(matches!(
                    rendition.slot.belief().await,
                    Producer::Absent { .. }
                ));
                assert_eq!(
                    rendition.gen_epoch.load(Acquire),
                    0,
                    "no new generation or renderer launch"
                );
                assert_eq!(rendition.last_child_pid.load(Acquire), 0);
                assert!(rendition.failure().is_none());
                let permit = rendition
                    .retained_admission
                    .current()
                    .expect("real reservation");
                assert!(
                    permit.try_claim_worker().is_none(),
                    "fixture's exact worker remains exclusive"
                );
            }
        }

        pub(crate) async fn finish_controlled_driver_for_test(
            &self,
            encoding: &Arc<crate::vodencode::Encoding>,
        ) {
            let state = state(encoding).expect("registered physical encoding");
            state.stop.cancel();
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    let changed = state.changed.notified();
                    if state.exited.load(Acquire) == state.registered.load(Acquire) {
                        break;
                    }
                    changed.await;
                }
            })
            .await
            .expect("all controlled tasks exited before capacity assertions");
        }
    }
}
