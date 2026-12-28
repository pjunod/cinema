use super::*;

#[cfg(target_os = "linux")]
struct SelectedCopyTicketAttempt {
    registry:
        Arc<std::sync::Mutex<std::collections::BTreeMap<uuid::Uuid, SelectedCopyTerminalTicket>>>,
    identity: uuid::Uuid,
    ticket: Option<SelectedCopyTerminalTicket>,
}
#[cfg(target_os = "linux")]
impl Drop for SelectedCopyTicketAttempt {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket.take() {
            let mut registry = self
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            debug_assert!(!registry.contains_key(&self.identity));
            registry.insert(self.identity, ticket);
        }
    }
}

impl TranscodeManager {
    #[cfg(all(test, target_os = "linux", feature = "cluster-integration-tests"))]
    pub(super) async fn reconcile_selected_copy_tickets_for_test(&self) {
        self.reconcile_selected_copy_tickets(Self::selected_copy_ticket_deadline())
            .await;
    }

    /// One pass's bound on one ticket.
    #[cfg(target_os = "linux")]
    fn selected_copy_ticket_deadline() -> std::time::Instant {
        std::time::Instant::now() + Duration::from_secs(1)
    }

    /// Work on the next parked ticket. A caller that is cancelled puts the
    /// same ticket back.
    #[cfg(target_os = "linux")]
    async fn reconcile_selected_copy_tickets(&self, deadline: std::time::Instant) {
        let next = {
            let mut cursor = self
                .retired_copy_cursor
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut registry = self
                .retired_copy_tickets
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let next = registry
                .keys()
                .copied()
                .find(|id| Some(*id) > *cursor)
                .or_else(|| registry.keys().next().copied());
            next.and_then(|id| {
                *cursor = Some(id);
                registry
                    .remove(&id)
                    .map(|ticket| SelectedCopyTicketAttempt {
                        registry: Arc::clone(&self.retired_copy_tickets),
                        identity: id,
                        ticket: Some(ticket),
                    })
            })
        };
        let Some(mut attempt) = next else {
            return;
        };
        let ticket = attempt
            .ticket
            .as_mut()
            .expect("registered selected copy ticket");
        if let Some(actor) = ticket.actor.as_mut() {
            if actor.join(deadline).await.is_err() {
                tracing::debug!(target: "plurxd::transcode",
                    "selected copy original control actor remains held for next reap pass");
                return;
            }
            // The completed task's Arc payload is application memory, so
            // destroy its final selector before native credit can return.
            ticket.actor.take();
        }
        match ticket.native.finish_retirement(deadline).await {
            Ok(()) => {
                // Actor join and actual selector destruction above are only
                // application barriers. This SAME native ticket's known
                // completion is the quota release event; copy has no R-to-S.
                if let Some(quota) = ticket.quota.take() {
                    quota.known_closed();
                }
                if let Some(lane) = ticket.playback_lane.take() {
                    lane.known_finished();
                }
                attempt.ticket.take();
            }
            Err(error) => tracing::debug!(target: "plurxd::transcode", %error,
                "selected copy original retirement remains held for next reap pass"),
        }
    }

    /// Settle every rolling copy before the process exits.
    ///
    /// A copy close commits its scratch retirement and its final settlement
    /// separately, with the retired grace and the last application alias
    /// between them. A daemon that exits in that window leaves the obligation
    /// for the next start to recover, so a graceful stop finishes the closes
    /// first. The caller has already drained HTTP: nobody can fetch a retired
    /// object any more, so the grace promise is cut short here.
    ///
    /// Each pass drives the original owners (the same retirement, ticket and
    /// repair the reap loop uses, which may run beside this). Completion is
    /// read from the core book, not from the ticket registry, because a ticket
    /// leaves that registry while it is being worked on.
    #[cfg(target_os = "linux")]
    pub async fn drain_selected_copies_for_shutdown(
        &self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        const PASS: Duration = Duration::from_millis(500);
        let Some(runtime) = self.resource_runtime.as_ref() else {
            return Ok(());
        };
        let settled = tokio::time::timeout_at(deadline.into(), async {
            while runtime.has_unsettled_copy() {
                self.retire_selected_copies_for_shutdown().await;
                let parked = self
                    .retired_copy_tickets
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .len();
                // Together, so one ticket that waits out its bound does not
                // spend the budget of the others.
                let ticket_deadline = deadline.min(Self::selected_copy_ticket_deadline());
                futures_util::future::join_all(
                    (0..parked).map(|_| self.reconcile_selected_copy_tickets(ticket_deadline)),
                )
                .await;
                if let Err(error) = runtime
                    .maintain_failed_copy_admissions(deadline.min(std::time::Instant::now() + PASS))
                    .await
                {
                    tracing::warn!(target: "plurxd::transcode", %error,
                        "rolling copy repair did not run during shutdown");
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        settled.map_err(|_| {
            "rolling copy closes did not settle before the shutdown deadline; \
             the next start recovers them"
                .into()
        })
    }

    /// Start the ordinary retirement of every live rolling copy and end the
    /// grace of every retired one. Repeating it joins the same retirement.
    ///
    /// The cause is not `authority_fence`: this node has not lost authority,
    /// and its routes stay eligible for takeover as after any restart.
    #[cfg(target_os = "linux")]
    async fn retire_selected_copies_for_shutdown(&self) {
        let live = self
            .sessions
            .lock()
            .await
            .iter()
            .filter(|(_, session)| session.selected_core_copy)
            .map(|(id, session)| (id.clone(), Arc::clone(session)))
            .collect::<Vec<_>>();
        for (id, session) in live {
            // The detached owner does the work; the drain waits on the core
            // book, so one stuck producer cannot hold up the other closes.
            let _ = spawn_rolling_retirement_owner(
                Arc::clone(&self.sessions),
                Arc::clone(&self.retired_presentations),
                Arc::clone(&self.active_session_count),
                Arc::clone(&self.store),
                Arc::clone(&self.recent_marker_ambiguities),
                id,
                session,
                None,
                "shutdown",
            );
        }
        let now = Instant::now();
        for retired in self.retired_presentations.lock().await.values() {
            if retired.session.selected_core_copy {
                retired.session.retired_release.shorten_to(now);
            }
        }
    }

    /// Hold a session that has run far enough ahead of the client, and let it
    /// go again once the client has caught up.
    ///
    /// This is what replaced realtime pacing as the bound on disk. `-re` held
    /// production to exactly the rate of consumption, which bounded the
    /// session directory *and* guaranteed the viewer never had a buffer. The
    /// pair that separates those two concerns is: pace generously (burst, then
    /// a small multiple of realtime) so a buffer actually builds, and stop the
    /// encoder outright once the buffer is deep enough. A stopped ffmpeg costs
    /// nothing and resumes in microseconds — it is the same trick every other
    /// just-in-time server uses, and unlike a rate limit it adapts to a viewer
    /// who pauses.
    ///
    /// Media time resumes 30 seconds below the ceiling (never below half), and
    /// byte limits resume at half. The gap prevents a fast producer from
    /// toggling once per segment near the boundary. This is not a structural
    /// escape for a client that stops fetching: that client may leave the
    /// producer held while already-published media remains available. The
    /// `want_suspend == suspended` guard is load-bearing too: repeated polls
    /// cannot re-signal the child or reset the actor's motion clock.
    /// SIGKILL still works on a stopped process, so idle/admin cleanup needs no
    /// special case.
    pub(super) async fn apply_ahead_window(
        &self,
        session: &Session,
        session_id: &str,
        limits: AheadLimits,
        global_live_bytes: i64,
        global_ahead_bytes: i64,
        scratch_grant_exhausted: Option<i64>,
    ) {
        // Control acceptance, expiry, retirement, child replacement, and
        // producer signals all cross this gate. The actor remains the state
        // authority; the gate only ensures that a flow decision made from one
        // actor snapshot cannot signal a child after a newer lifecycle
        // transition has already won.
        let transition = session.child_transition.lock().await;
        if session.control.is_retired() {
            return;
        }
        let Some(lease) = session.control.snapshot().await else {
            session.control.fence_unavailable();
            return;
        };
        if lease.retired {
            return;
        }
        let (ahead, produced_end_ms) = {
            let index = session.segments.lock().await;
            (
                ahead_of(&index, session.fetched_end_ms.load(Relaxed).max(0)),
                index.produced_playable_end_ms(),
            )
        };
        let suspended = session.suspended.load(Relaxed);
        let staged_publication_seconds = session
            .staged_publication_seconds(lease.delivery.producer_attempt)
            .await;
        let needs_native_fel_return = session
            .needs_native_fel_return(lease.delivery.producer_attempt)
            .await;
        let evaluation = evaluate_flow(FlowInputs {
            physical_ahead: ahead,
            produced_end_ms,
            staged_publication_seconds,
            needs_native_fel_return,
            startup_protected: lease.startup.protects_from_time_hold(),
            media_origin_ms: (session.media_origin_seconds * 1_000.0).round() as i64,
            lease_mode: lease.mode,
            demand: lease.demand.as_ref(),
            demand_observation_age: lease.demand_observation_age,
            global_live_bytes,
            global_ahead_bytes,
            limits,
            currently_suspended: suspended,
            scratch_grant_exhausted,
        });
        let source_observation = |held: bool| {
            let rate = rolling_playback_rate(lease.demand.as_ref());
            let (low, high) = rolling_source_watermarks(rate);
            let fresh = lease
                .demand_observation_age
                .is_some_and(|age| age <= Duration::from_secs(5))
                && !lease.startup.protects_from_time_hold();
            let lead = lease
                .demand
                .as_ref()
                .zip(produced_end_ms)
                .map(|(demand, end)| {
                    let position = crate::playback_control::rolling_estimated_position_ms(
                        demand,
                        lease.demand_observation_age.unwrap_or_default(),
                    );
                    ((session.media_origin_seconds * 1_000.0).round() as i64)
                        .saturating_add(end)
                        .saturating_sub(position)
                        .max(0) as u64
                });
            (held, fresh, lead, low, high)
        };
        let hold = evaluation.hold;
        let want_suspend = hold.is_some();
        if want_suspend == suspended {
            if let Some(child) = session.child.lock().await.as_ref() {
                if let Some(observer) = &child.source_observer {
                    if lease.mode == crate::playback_control::RollingLeaseMode::Explicit
                        && observer.declare_rolling_policy().await.is_err()
                    {
                        return;
                    }
                    let (held, fresh, lead, low, high) = source_observation(suspended);
                    let held = held && crate::source_custody::stopped_group(child.id()).await;
                    let _ = observer.rolling(lead, low, high, held, fresh).await;
                }
            }
            if let Some(hold) = hold {
                let mut suspended_at = session.suspended_at.lock().await;
                if let Some(previous) = suspended_at.as_mut() {
                    if previous.hold != hold {
                        let previous_reason = previous.hold.reason;
                        previous.hold = hold;
                        drop(suspended_at);
                        drop(transition);
                        tracing::info!(
                            target: "plurxd::transcode",
                            session = %session_log_id(session_id),
                            previous_hold_reason = ?previous_reason,
                            hold_reason = ?hold.reason,
                            release_value = hold.release_value,
                            production_policy = evaluation.policy,
                            production_ahead_seconds = evaluation.production_ahead_seconds,
                            production_target_seconds = evaluation.production_target_seconds,
                            "transcode hold authority changed without resuming the producer"
                        );
                        self.emit_session_event(
                            session_id,
                            session,
                            "hold_change",
                            SessionEventFields {
                                reason: Some("policy_change"),
                                hold_reason: Some(hold.reason),
                                extra: Some(flow_event_extra(
                                    evaluation,
                                    &lease,
                                    ahead,
                                    global_live_bytes,
                                    global_ahead_bytes,
                                    Some(previous_reason),
                                )),
                                ..SessionEventFields::default()
                            },
                        )
                        .await;
                    }
                }
            }
            return;
        }
        // The desire goes on the actor sequence before any syscall, and the
        // reply is the only authorization to make one. Two flow evaluations
        // used to reach this point believing each owned the next signal,
        // because the only shared state was the `suspended` atomic read at the
        // top of this function; the actor now settles that ordering. A desire
        // that arrives while a signal is outstanding coalesces into the newest
        // revision and returns here without signalling, and the next
        // evaluation applies it once the acknowledgement lands.
        let producer_attempt = session.control.current_producer_attempt();
        let intention_deadline = Instant::now() + FLOW_INTENTION_BUDGET;
        match session
            .control
            .request_producer_flow_before(producer_attempt, want_suspend, intention_deadline)
            .await
        {
            crate::playback_control::ProducerFlowIntentionOutcome::Issue { .. } => {}
            crate::playback_control::ProducerFlowIntentionOutcome::Coalesced
            | crate::playback_control::ProducerFlowIntentionOutcome::Settled
            | crate::playback_control::ProducerFlowIntentionOutcome::Rejected => return,
        }
        if !want_suspend {
            if let Some(child) = session.child.lock().await.as_ref() {
                if let Some(observer) = &child.source_observer {
                    if lease.mode == crate::playback_control::RollingLeaseMode::Explicit
                        && observer.declare_rolling_policy().await.is_err()
                    {
                        return;
                    }
                    if observer.refill().await.is_err() {
                        return;
                    }
                }
            }
        }
        let signal = if want_suspend {
            crate::process_control::ProcessSignal::Suspend
        } else {
            crate::process_control::ProcessSignal::Resume
        };
        let sent = {
            let child = session.child.lock().await;
            match child.as_ref() {
                // The sole process owner rechecks the actor's exact attempt
                // and deadline fence immediately before signaling. No caller
                // can race its cached pid against reaping or reuse.
                Some(child) => child.signal(signal).await.unwrap_or(false),
                None => false,
            }
        };
        if !sent {
            // A failed or refused syscall publishes no acknowledgement
            // barrier, so the actor's outstanding claim has to be released
            // here or every later desire coalesces behind a signal that no
            // longer exists.
            let _ = session
                .control
                .settle_producer_flow_signal_before(
                    producer_attempt,
                    Instant::now() + FLOW_INTENTION_BUDGET,
                )
                .await;
            return;
        }
        if let Some(child) = session.child.lock().await.as_ref() {
            if let Some(observer) = &child.source_observer {
                let (held, fresh, lead, low, high) = source_observation(want_suspend);
                let held = held && crate::source_custody::stopped_group(child.id()).await;
                let _ = observer.rolling(lead, low, high, held, fresh).await;
            }
        }
        if session.observes_rolling_encoder() {
            use plurx_core::resource_observation::WorkPhase;
            let phase = want_suspend.then(|| {
                if hold.is_some_and(|hold| hold.reason == AheadHoldReason::Demand) {
                    WorkPhase::Paused
                } else {
                    WorkPhase::BufferPaced
                }
            });
            session
                .progress
                .note_rolling_flow(producer_attempt, phase, Instant::now());
        }
        if !want_suspend {
            // Before the flag flips, so the actor can never observe
            // "running" beside a motion clock that still spans the suspension
            // — that read would fail a healthy session at the moment of its
            // resume, before ffmpeg has emitted a single post-SIGCONT block.
            session.progress.touch();
        }
        if want_suspend {
            let hold = hold.expect("a requested suspension has a hold reason");
            *session.suspended_at.lock().await = Some(SuspendedAt {
                since: Instant::now(),
                hold,
            });
            session.suspended.store(true, Relaxed);
            let suspend_count = session.suspend_count.fetch_add(1, Relaxed) + 1;
            crate::playback_control::record_producer_hold(hold.reason);
            drop(transition);
            tracing::info!(
                target: "plurxd::transcode",
                session = %session_log_id(session_id),
                suspend_count,
                hold_reason = ?hold.reason,
                release_value = hold.release_value,
                ahead_seconds = ahead.map(|ahead| ahead.seconds),
                ahead_bytes = ahead.map(|ahead| ahead.bytes),
                global_live_bytes, global_ahead_bytes,
                max_secs = limits.max_secs, max_bytes = limits.max_bytes,
                production_policy = evaluation.policy,
                production_ahead_seconds = evaluation.production_ahead_seconds,
                production_target_seconds = evaluation.production_target_seconds,
                "holding transcode producer"
            );
            self.emit_session_event(
                session_id,
                session,
                "suspend",
                SessionEventFields {
                    hold_reason: Some(hold.reason),
                    extra: Some(flow_event_extra(
                        evaluation,
                        &lease,
                        ahead,
                        global_live_bytes,
                        global_ahead_bytes,
                        None,
                    )),
                    ..SessionEventFields::default()
                },
            )
            .await;
        } else {
            session.suspended.store(false, Relaxed);
            let held = session.suspended_at.lock().await.take();
            let held_ms =
                held.map(|held| held.since.elapsed().as_millis().min(i64::MAX as u128) as i64);
            let hold_reason = held.map(|held| held.hold.reason);
            if let Some(hold_reason) = hold_reason {
                crate::playback_control::record_producer_resume(hold_reason);
            }
            drop(transition);
            tracing::info!(
                target: "plurxd::transcode",
                session = %session_log_id(session_id),
                suspend_count = session.suspend_count.load(Relaxed),
                ahead_seconds = ahead.map(|ahead| ahead.seconds),
                ahead_bytes = ahead.map(|ahead| ahead.bytes),
                production_policy = evaluation.policy,
                production_ahead_seconds = evaluation.production_ahead_seconds,
                production_target_seconds = evaluation.production_target_seconds,
                "resuming transcode producer"
            );
            self.emit_session_event(
                session_id,
                session,
                "resume",
                SessionEventFields {
                    hold_reason,
                    ms: held_ms,
                    extra: Some(flow_event_extra(
                        evaluation,
                        &lease,
                        ahead,
                        global_live_bytes,
                        global_ahead_bytes,
                        hold_reason,
                    )),
                    ..SessionEventFields::default()
                },
            )
            .await;
        }
    }

    /// The bounds every session is held to — from the snapshot while it is
    /// fresh, from the settings when it is not.
    pub(super) async fn ahead_limits(&self) -> AheadLimits {
        if let Some((at, limits)) = *self.cached_limits.read().expect("limits lock") {
            if at.elapsed() < AHEAD_LIMITS_TTL {
                return limits;
            }
        }
        let limits = AheadLimits {
            max_secs: self
                .num_setting(keys::HLS_AHEAD_MAX_SECS, HLS_AHEAD_MAX_SECS_DEFAULT)
                .await,
            max_bytes: self
                .num_setting(keys::HLS_AHEAD_MAX_BYTES, HLS_AHEAD_MAX_BYTES_DEFAULT)
                .await,
            global_max_bytes: self
                .num_setting(keys::HLS_SCRATCH_MAX_BYTES, HLS_SCRATCH_MAX_BYTES_DEFAULT)
                .await,
        };
        self.publish_ahead_limits(limits);
        limits
    }

    /// The same bounds from settings a caller already read, by the same
    /// rules. A rolling start reads them in its one planning snapshot.
    pub(super) fn ahead_limits_from(
        settings: &std::collections::BTreeMap<String, String>,
    ) -> AheadLimits {
        AheadLimits {
            max_secs: Self::num_from(
                settings,
                keys::HLS_AHEAD_MAX_SECS,
                HLS_AHEAD_MAX_SECS_DEFAULT,
            ),
            max_bytes: Self::num_from(
                settings,
                keys::HLS_AHEAD_MAX_BYTES,
                HLS_AHEAD_MAX_BYTES_DEFAULT,
            ),
            global_max_bytes: Self::num_from(
                settings,
                keys::HLS_SCRATCH_MAX_BYTES,
                HLS_SCRATCH_MAX_BYTES_DEFAULT,
            ),
        }
    }

    /// Make `limits` the current snapshot and the ledger's cap. Called by the
    /// 2 s refresh and by a rolling start with its fresher read, so the two
    /// never disagree for longer than one refresh.
    pub(super) fn publish_ahead_limits(&self, limits: AheadLimits) {
        // Two refreshers racing both read the same rows; last write wins and
        // they agree to within the TTL anyway.
        *self.cached_limits.write().expect("limits lock") = Some((Instant::now(), limits));
        self.scratch_cap.store(limits.global_max_bytes, Relaxed);
        // A raised cap authorises writes the last headroom sample did not
        // count; retention refuses until the next sample. The fence pairs
        // with `RetainedHeadroom::record_against`: a sample racing this raise
        // either reads the new cap or has its stored cap seen by this note.
        std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst);
        self.scratch_ledger
            .headroom()
            .note_cap(limits.global_max_bytes);
    }

    /// Reserve the largest configured live working set before a producer can
    /// create bytes.  This is deliberately an admission decision rather than
    /// a later flow-control observation: the latter cannot make a disk ceiling
    /// hard when several starts race through an empty pre-playlist directory.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) async fn reserve_rolling_scratch(
        &self,
        initial: RollingScratchSizing,
    ) -> Result<crate::scratch_ledger::ScratchPermit, String> {
        let limits = self.ahead_limits().await;
        self.reserve_rolling_scratch_with(initial, limits)
    }

    /// [`Self::reserve_rolling_scratch`] under limits the caller read.
    pub(super) fn reserve_rolling_scratch_with(
        &self,
        initial: RollingScratchSizing,
        limits: AheadLimits,
    ) -> Result<crate::scratch_ledger::ScratchPermit, String> {
        // The ledger's own critical section is the linearization point, so
        // there is no separate admission gate to hold across this settings
        // read: two starts racing an empty directory still cannot both spend
        // the same remaining capacity.
        let grant = initial.grant_bytes(limits);
        self.scratch_ledger
            .reserve(grant, limits.global_max_bytes)
            .map_err(|refusal| {
                // Classified, so `session_start_error` answers 503 rather
                // than an anonymous 500. The figures are the operator's only
                // way to tell a full budget from a stuck cleanup.
                tracing::warn!(
                    target: "plurxd::transcode",
                    charged = refusal.charged,
                    requested = refusal.requested,
                    configured = refusal.configured,
                    holders = ?self.scratch_ledger.describe(6),
                    "refusing a rolling start: scratch budget is full"
                );
                // A grant larger than the whole ceiling waits for nothing:
                // no session ending can make room for it.
                if refusal.configured > 0 && refusal.requested > refusal.configured {
                    terminal_capacity_error(TRANSCODE_SCRATCH_EXHAUSTED, refusal.to_string())
                } else {
                    capacity_error(refusal.to_string())
                }
            })
    }

    /// The scratch charge every admission is compared against, and the
    /// categories that explain it.
    #[cfg(test)]
    pub(crate) fn scratch_snapshot(&self) -> crate::scratch_ledger::ScratchSnapshot {
        self.scratch_ledger.snapshot()
    }

    /// One accepted exact-incarnation release, from the capability-authenticated
    /// DELETE the client already sends.
    ///
    /// `session_id` is the credential and the identity at once: it names one
    /// process-local incarnation in one of the two registries, so a stale or
    /// unknown id finds nothing and another viewer's release cannot reach
    /// this entry. The class comes from the durable recipe the coordinator
    /// resolved, which is what makes a remote owner, a replay and an owner
    /// takeover all read the same answer as the create.
    ///
    /// Returns the shortened deadline only when this release actually moved
    /// it. Everything else — a conservative class, a duplicate DELETE, an
    /// unknown session — is a no-op, and says so by returning `None`.
    pub async fn accept_exact_session_release(
        &self,
        session_id: &str,
        class: ReleaseClass,
    ) -> Option<Instant> {
        class.allowance()?;
        let session = {
            let live = self.sessions.lock().await;
            match live.get(session_id) {
                Some(session) => Arc::clone(session),
                None => {
                    drop(live);
                    let retired = self.retired_presentations.lock().await;
                    Arc::clone(&retired.get(session_id)?.session)
                }
            }
        };
        if session.cached {
            return None;
        }
        let shortened = session.accept_exact_release(Instant::now(), class);
        if let Some(deadline) = shortened {
            // Everything that decides whether a read is admitted moves with
            // the promise, or cleanup would outrun the serve gate.
            session.shorten_object_grace(deadline).await;
            let mut retired = self.retired_presentations.lock().await;
            if let Some(entry) = retired.get_mut(session_id) {
                if Arc::ptr_eq(&entry.session, &session) && entry.serve_until > deadline {
                    entry.serve_until = deadline;
                }
            }
        }
        tracing::debug!(
            target: "plurxd::transcode",
            session = %session_log_id(session_id),
            class = class.label(),
            shortened = shortened.is_some(),
            "exact same-viewer release recorded against the retired promise"
        );
        shortened
    }

    /// Forget the snapshot, so the next evaluation reads the settings. For
    /// tests, which assert on the *policy* (cached-until-stale) and must not
    /// spend wall clock waiting a TTL out.
    #[cfg(test)]
    pub(super) fn forget_cached_limits(&self) {
        *self.cached_limits.write().expect("limits lock") = None;
    }

    /// Publish a session under `session_id` without starting a producer, so a
    /// test can drive the real `segment` path — and the HTTP handler above it
    /// — against files on disk instead of against ffmpeg.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) async fn register_session_for_test(&self, session_id: &str, session: Arc<Session>) {
        self.sessions
            .lock()
            .await
            .insert(session_id.to_owned(), session);
    }

    /// The manager's points, for the HTTP paths that hold one.
    pub fn hooks(&self) -> &dyn TranscodeManagerHooks {
        self.hooks.get()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn install_vod_http_test_session(
        &self,
        session_id: &str,
        file_id: i64,
        base: &std::path::Path,
    ) {
        let file = self
            .store
            .get_file(file_id)
            .await
            .expect("HTTP VOD fixture file lookup")
            .expect("HTTP VOD fixture file");
        self.vod
            .install_http_test_session(session_id, file, base)
            .await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn vod_last_touch_for_test(&self, session_id: &str) -> Option<Instant> {
        self.vod.last_touch_for_test(session_id).await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn arm_vod_terminal_detach_pause_for_test(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.vod.arm_terminal_detach_pause_for_test()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn vod_has_attached_reader_for_test(&self, session_id: &str) -> bool {
        self.vod.has_attached_reader_for_test(session_id).await
    }

    /// Both byte views across every live session, from their cached figures —
    /// summing these must not cost a directory walk per session, or the flow
    /// controller could not run on every segment fetch.
    ///
    /// TOTAL bytes enforce the documented disk ceiling
    /// ([`keys::HLS_SCRATCH_MAX_BYTES`]); drainable AHEAD bytes decide when a
    /// global hold may release. The distinction is load-bearing: each
    /// session's retained history is real scratch but cannot fall until its
    /// client frontier moves beyond [`RETENTION_SECS`].
    /// TOTAL bytes come from the ledger in one consistent read — one charge
    /// per incarnation, whichever registry currently holds it, including the
    /// starts that are in neither yet. The previous implementation folded the
    /// two registries under two separate locks and then inferred provisional
    /// usage by subtraction, so a session retiring between the folds was
    /// charged twice and its reservation subtracted twice; the zero clamp
    /// that hid the negative result also hid genuinely provisional starts.
    ///
    /// Drainable AHEAD bytes are still a live-registry question and are
    /// deliberately computed separately: retained history is real scratch
    /// that cannot fall until the client frontier moves past
    /// [`RETENTION_SECS`], so it belongs to the budget and not to pacing.
    pub(super) async fn global_flow_bytes(&self) -> (i64, i64) {
        let charged = self.scratch_ledger.snapshot().total;
        let ahead = self
            .sessions
            .lock()
            .await
            .values()
            .fold(0_i64, |ahead, session| {
                ahead.saturating_add(session.ahead_bytes.load(Relaxed))
            });
        (charged, ahead)
    }

    /// Ensure this rolling incarnation has exactly one detached consumer for
    /// actor-owned flow tickets. The task is intentionally rooted in the
    /// session, not in any HTTP request: accepted control remains effective
    /// after cancellation, and response-body EOF never waits on a child
    /// signal before it can publish END_STREAM.
    pub(super) fn ensure_flow_worker(self: &Arc<Self>, session_id: &str, session: Arc<Session>) {
        if session.flow_worker_started.swap(true, AcqRel) {
            return;
        }
        let manager = Arc::clone(self);
        let session_id = session_id.to_owned();
        tokio::spawn(async move {
            let mut handled = 0_u64;
            loop {
                let ticket = session.control.next_flow_request(handled).await;
                let is_current = manager
                    .sessions
                    .lock()
                    .await
                    .get(&session_id)
                    .is_some_and(|current| Arc::ptr_eq(current, &session));
                if session.control.is_retired() || !is_current {
                    // Release any response already waiting on this generation;
                    // it will observe retirement or replacement in status.
                    session.control.complete_flow(ticket);
                    break;
                }
                manager.flow_control(&session, &session_id).await;
                session.hooks.get().before_flow_completion().await;
                handled = ticket;
                session.control.complete_flow(ticket);
            }
            session.flow_worker_started.store(false, Release);
        });
    }

    /// Re-evaluate one session after a client request refreshes the published
    /// index or advances the download frontier.
    ///
    /// The reaper still sweeps every 15 seconds, but as a repair loop. A
    /// window that is only checked on a 15-second tick is not a flow
    /// controller — a fast encoder can put a great deal of 4K on disk between
    /// two ticks.
    pub(super) async fn flow_control(&self, session: &Session, session_id: &str) {
        session.refresh_segments().await;
        let limits = self.ahead_limits().await;
        // Growth, before the hold decision that depends on it. The ledger
        // entry is re-authorized to `measured + envelope`, so a session that
        // has pruned its retention gives capacity back and one that is
        // producing keeps a bounded allowance ahead of the disk.
        let scratch_grant_exhausted = self.regrant_rolling_scratch(session, limits);
        let (global_live, global_ahead) = self.global_flow_bytes().await;
        self.apply_ahead_window(
            session,
            session_id,
            limits,
            global_live,
            global_ahead,
            scratch_grant_exhausted,
        )
        .await;
    }

    /// Re-authorize one producing session, and say whether it must stay held.
    ///
    /// `Some(grant)` means the budget refused to raise this entry and the
    /// producer has already materialized everything it is authorized to, or
    /// that one of its writers is waiting on a refused grant. A denied grant
    /// is a hold, never permission to write into space nobody accounted for,
    /// and a starved writer means the producer is blocked on a write: held,
    /// that is a hold; unheld, its progress deadline reads it as a stall.
    fn regrant_rolling_scratch(&self, session: &Session, limits: AheadLimits) -> Option<i64> {
        let permit = session.scratch.as_ref()?;
        if session.scratch_envelope <= 0 {
            // Admitted with the whole per-session ceiling: there is nothing to
            // grow into and nothing to re-grant.
            return None;
        }
        let ledger = permit.ledger();
        let key = permit.key();
        let regranted = ledger.regrant(key, session.scratch_envelope, limits.global_max_bytes);
        if ledger.starved(key) || (!regranted && ledger.grant_exhausted(key)) {
            return Some(ledger.grant_of(key).unwrap_or(0));
        }
        None
    }

    /// Evaluate flow for every session whose writer just started or stopped
    /// waiting on a refused grant, so the hold lands while the writer waits
    /// and lifts as soon as it can write, not at the next repair pass.
    async fn evaluate_starved_sessions(self: &Arc<Self>) {
        let sessions = self
            .sessions
            .lock()
            .await
            .iter()
            .map(|(id, session)| (id.clone(), Arc::clone(session)))
            .collect::<Vec<_>>();
        for (id, session) in sessions {
            let Some(permit) = session.scratch.as_ref() else {
                continue;
            };
            if permit.ledger().starved(permit.key()) || session.suspended.load(Relaxed) {
                self.ensure_flow_worker(&id, Arc::clone(&session));
                let _ = session.control.request_flow();
            }
        }
    }

    /// Bind the upload endpoint a session's FFmpeg muxer writes through,
    /// spending grants from the allocation admission just made.
    pub(super) fn bind_scratch_upload(
        &self,
        dir: &std::path::Path,
        reservation: &crate::scratch_ledger::ScratchPermit,
        envelope: i64,
    ) -> Result<crate::scratch_put::PutSink, String> {
        crate::scratch_put::PutSink::bind(
            dir.to_path_buf(),
            Some(
                crate::copyseg::WriteGrants::new(
                    Arc::clone(reservation.ledger()),
                    reservation.key(),
                    Arc::clone(&self.scratch_cap),
                    envelope,
                )
                .with_starved_signal(Arc::clone(&self.scratch_starved)),
            ),
        )
        // Loopback bind fails on descriptor or port exhaustion: transient.
        .map_err(|error| capacity_error(format!("binding the scratch upload endpoint: {error}")))
    }

    /// Background loop: kill and remove sessions idle beyond the timeout,
    /// prune played-past segments, and hold sessions that have run ahead.
    pub async fn reap_loop(
        self: Arc<Self>,
        #[cfg(target_os = "linux")] compact_source_starts: Box<dyn Fn() + Send + Sync>,
    ) {
        self.reap_loop_every(
            FLOW_CONTROL_REPAIR_INTERVAL,
            #[cfg(target_os = "linux")]
            compact_source_starts,
        )
        .await;
    }

    /// The daemon's loop with no maintenance tick after its immediate first
    /// one, so whatever a test then sees reconciled was reconciled by a
    /// wakeup. Work the daemon leaves to its tick, such as a settle that
    /// returned an error, is never picked up here.
    #[cfg(all(target_os = "linux", any(test, feature = "test-support")))]
    pub async fn fixture_reap_loop_without_ticks(
        self: Arc<Self>,
        compact_source_starts: Box<dyn Fn() + Send + Sync>,
    ) {
        self.reap_loop_every(Duration::from_secs(24 * 60 * 60), compact_source_starts)
            .await;
    }

    async fn reap_loop_every(
        self: Arc<Self>,
        tick: Duration,
        #[cfg(target_os = "linux")] compact_source_starts: Box<dyn Fn() + Send + Sync>,
    ) {
        let mut ticker = tokio::time::interval(tick);
        #[cfg(target_os = "linux")]
        let application_release = self.vod.finite_close_progress_signal();
        #[cfg(not(target_os = "linux"))]
        let application_release = Arc::new(tokio::sync::Notify::new());
        #[cfg(target_os = "linux")]
        let attempt_returned = self.adaptive_attempts.task_returned_signal();
        #[cfg(not(target_os = "linux"))]
        let attempt_returned = Arc::new(tokio::sync::Notify::new());
        // Each range request of a direct play holds one of a fixed number of
        // owner slots until it is reconciled. Waiting for the tick let a
        // quick run of ranges hold every slot and refuse the next with 503.
        #[cfg(target_os = "linux")]
        let local_direct_returned = self.local_direct_returned_signal();
        #[cfg(not(target_os = "linux"))]
        let local_direct_returned = Arc::new(tokio::sync::Notify::new());
        loop {
            tokio::select! {
                _ = ticker.tick() => {}
                () = self.scratch_starved.notified() => {
                    self.evaluate_starved_sessions().await;
                    continue;
                }
                () = application_release.notified() => {
                    #[cfg(target_os = "linux")]
                    self.reconcile_adaptive_attempt_tasks().await;
                    continue;
                }
                () = attempt_returned.notified() => {
                    #[cfg(target_os = "linux")]
                    self.reconcile_adaptive_attempt_tasks().await;
                    continue;
                }
                () = local_direct_returned.notified() => {
                    #[cfg(target_os = "linux")]
                    self.settle_returned_local_direct().await;
                    continue;
                }
            }
            #[cfg(target_os = "linux")]
            {
                self.reconcile_local_direct_owners(true);
                // Drop the daemon's settled Start aliases before reconciling
                // the workers.
                compact_source_starts();
                self.reconcile_source_direct_tasks();
            }
            #[cfg(target_os = "linux")]
            self.reconcile_adaptive_attempt_tasks().await;
            #[cfg(target_os = "linux")]
            self.reconcile_selected_copy_tickets(Self::selected_copy_ticket_deadline())
                .await;
            #[cfg(target_os = "linux")]
            self.reconcile_static_artifact_run().await;
            #[cfg(target_os = "linux")]
            reconcile_expired_selected_copy_presentation(&self.retired_presentations).await;
            let now_unix_ms = crate::media_sessions::unix_ms();
            self.terminal_controls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|_, operation| !operation.expired(now_unix_ms));
            let limits = self.ahead_limits().await;
            let mut expired = Vec::new();
            let mut live = Vec::new();
            let sessions = self
                .sessions
                .lock()
                .await
                .iter()
                .map(|(id, session)| (id.clone(), Arc::clone(session)))
                .collect::<Vec<_>>();
            for (id, session) in sessions {
                match self.session_reap_verdict(id, session).await {
                    SessionReapVerdict::Live(id, session) => live.push((id, session)),
                    SessionReapVerdict::CleanupOwned => {}
                    SessionReapVerdict::Expired {
                        id,
                        session,
                        idle_seconds,
                        last_request,
                        cleanup_reason,
                    } => expired.push((id, session, idle_seconds, last_request, cleanup_reason)),
                }
            }
            for (id, session, idle_seconds, last_request, cleanup_reason) in expired {
                // Kills a suspended child too — SIGKILL is not blockable and
                // does not need the process scheduled to take effect.
                let end_reason = if session.failed.load(Relaxed) {
                    "failed"
                } else {
                    cleanup_reason
                };
                let Ok(outcome) = self
                    .retire_session_until_with_cause(&id, &session, None, end_reason)
                    .await
                else {
                    continue;
                };
                if !outcome.removed {
                    continue;
                }
                tracing::info!(
                    target: "plurxd::transcode",
                    session = %session_log_id(&id),
                    idle_seconds,
                    last_request,
                    requested_reason = end_reason,
                    winning_reason = %outcome.cause,
                    participation = ?outcome.participation,
                    "reaped transcode session after lease actor verdict"
                );
            }
            // What this box actually achieves, remembered per class of work.
            // Admission asks it the next time hardware is full, so the answer
            // to "can software cope with this" is a measurement from this
            // machine rather than an assumption about machines in general.
            // A suspended session is making no progress on purpose and would
            // poison the record with a speed it was never asked to reach.
            for (_id, session) in &live {
                let class = session.class.lock().expect("class mutex").clone();
                if class.is_empty() || session.suspended.load(Relaxed) {
                    continue;
                }
                if let Some(speed) = session.progress.recent_speed() {
                    self.admissions.record(&class, speed);
                }
            }
            // Repair pass. Client requests run flow control on playlist/index
            // refresh and frontier advance; this catches a producer that no
            // client is currently requesting from, and prunes retention.
            for (_id, session) in &live {
                session.refresh_segments().await;
                gc_expired_segments(session).await;
            }
            let (global_live, global_ahead) = self.global_flow_bytes().await;
            for (id, session) in &live {
                let scratch_grant_exhausted = self.regrant_rolling_scratch(session, limits);
                self.apply_ahead_window(
                    session,
                    id,
                    limits,
                    global_live,
                    global_ahead,
                    scratch_grant_exhausted,
                )
                .await;
            }
        }
    }

    pub(super) async fn session_reap_verdict(
        &self,
        id: String,
        session: Arc<Session>,
    ) -> SessionReapVerdict {
        if session.retirement_cleanup_started.load(Acquire)
            || session.prepublication_cleanup_active.load(Acquire)
            || session.cache_integrity_cleanup_started.load(Acquire)
        {
            return SessionReapVerdict::CleanupOwned;
        }
        // Serialize the actor's expiry fence with every producer signal and
        // child transition. A pending accepted-End handoff is live only for
        // cleanup purposes: the actor is terminal, but removing its Arc before
        // the replicated acknowledgement lands would discard the winner.
        let transition = session.child_transition.lock().await;
        if session.retirement_cleanup_started.load(Acquire)
            || session.prepublication_cleanup_active.load(Acquire)
            || session.cache_integrity_cleanup_started.load(Acquire)
        {
            drop(transition);
            return SessionReapVerdict::CleanupOwned;
        }
        if session.terminal_response_pending.load(Acquire) {
            drop(transition);
            return SessionReapVerdict::Live(id, session);
        }
        let claim = session.control.claim_expiry().await;
        drop(transition);
        match claim {
            Ok(crate::playback_control::RollingExpiryClaim::Claimed(lease)) => {
                SessionReapVerdict::Expired {
                    id,
                    session,
                    idle_seconds: lease.idle_for.as_secs(),
                    last_request: lease.last_renewal_kind,
                    cleanup_reason: "idle",
                }
            }
            Ok(crate::playback_control::RollingExpiryClaim::Retired(lease)) => {
                SessionReapVerdict::Expired {
                    id,
                    session,
                    idle_seconds: lease.idle_for.as_secs(),
                    last_request: lease.last_renewal_kind,
                    cleanup_reason: if lease.expiration_claimed {
                        "idle"
                    } else {
                        "retired_recovery"
                    },
                }
            }
            Ok(crate::playback_control::RollingExpiryClaim::Live) => {
                SessionReapVerdict::Live(id, session)
            }
            Err(_) => {
                session.control.fence_unavailable();
                SessionReapVerdict::Expired {
                    id,
                    session,
                    idle_seconds: 0,
                    last_request: "control-unavailable",
                    cleanup_reason: "control_unavailable",
                }
            }
        }
    }
}
