use super::*;
use crate::fragment_index_cluster::HeldSource as _;

#[path = "generation/owner.rs"]
mod owner;
use owner::{GenerationOutput, GenerationResources, VodGenerationOwner};

#[cfg(unix)]
#[path = "indexed_generation.rs"]
mod indexed;

#[cfg(unix)]
pub(super) fn report_indexed_split_fallback(file_id: i64) {
    indexed::report_split(file_id);
}

/// Spawn a real generation positioned at plan entry `at` and hand its stdout
/// to [`run_generation`].
pub(super) async fn spawn_generation(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    at: u32,
    permit: Option<crate::vodencode::EncodePermit>,
    initial_start: Option<&super::session::InitialHardwareEntry>,
) {
    #[cfg(unix)]
    if let Some(prepared) = rendition.recipe.prepared_truehd() {
        materialize_prepared_truehd(shared, rendition, prepared, at).await;
        return;
    }
    // One epoch read for both the generation and its leftover-custody close,
    // so an epoch move in between cannot strand resume custody unjoined.
    let generation_epoch = rendition.gen_epoch.load(Relaxed);
    let resume_work = rendition.resume_preparation_for_epoch(generation_epoch);
    #[cfg(unix)]
    if permit.is_none() && resume_work.is_none() && !rendition.indexed_fallback.swap(false, AcqRel)
    {
        match indexed::try_spawn(shared, rendition, at, generation_epoch).await {
            Ok(true) => return,
            Ok(false) => {}
            Err(refusal) => refusal.report(rendition, at),
        }
    }
    let mut source_custody = None;
    spawn_generation_with_input(
        shared,
        rendition,
        at,
        permit,
        generation_epoch,
        resume_work.clone(),
        &mut source_custody,
        initial_start,
    )
    .await;
    if let (Some(work), Some(input)) = (resume_work, source_custody) {
        work.cancel();
        match input.close_and_wait().await {
            Ok(()) => work.unregistered_source_joined(),
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", %error, rendition = %rendition.key, "could not join unregistered resume source");
            }
        }
        rendition.kick();
    }
}

/// A prepared soundtrack already owns its media. Fill one requested gap
/// through the normal rendition sink without opening the original source.
#[cfg(unix)]
async fn materialize_prepared_truehd(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    prepared: &crate::vodencode::PreparedTrueHdPlayback,
    entry: u32,
) {
    let epoch = rendition.gen_epoch.load(Relaxed);
    let Some(plan_entry) = rendition.plan.entry(entry) else {
        return;
    };
    let max_bytes = plan_entry.est_bytes.min(rendition.working_set_budget);
    let Ok(max_bytes) = usize::try_from(max_bytes) else {
        return;
    };
    let sink = RenditionSink {
        shared: Arc::clone(shared),
        rendition: Arc::clone(rendition),
        epoch,
        retirement: tokio_util::sync::CancellationToken::new(),
    };
    let result = async {
        if rendition.closed.load(Relaxed) {
            return Err(io::ErrorKind::NotFound.into());
        }
        if !rendition.dir.has_init().await {
            establish_or_verify(shared, rendition, prepared.reader.init(), epoch)
                .await
                .map_err(|error| io::Error::other(format!("{error:?}")))?;
        }
        let segment = Arc::clone(&prepared.reader)
            .materialize(entry, 0, max_bytes)
            .await?;
        sink.materialize_observed(entry, segment.bytes)
            .await
            .map(|_| ())
    }
    .await;
    if let Err(error) = result {
        if error.kind() != io::ErrorKind::NotFound
            && !rendition.closed.load(Relaxed)
            && rendition.gen_epoch.load(Relaxed) == epoch
        {
            record_failure(
                shared,
                rendition,
                crate::playback_control::ProducerDecisionReason::ProducerWriteFailed,
                format!("prepared TrueHD interval {entry}: {error}"),
            );
        }
    }
    rendition.kick();
}

#[allow(clippy::too_many_arguments)] // the generation's exact epoch, resume work, source custody and original start
async fn spawn_generation_with_input(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    at: u32,
    permit: Option<crate::vodencode::EncodePermit>,
    generation_epoch: u64,
    resume_work: Option<Arc<super::resume_preparation::ResumePreparation>>,
    source_custody: &mut Option<crate::source_input::SourceInput>,
    initial_start: Option<&super::session::InitialHardwareEntry>,
) {
    let spawn_started = std::time::Instant::now();
    if rendition.closed.load(Relaxed) || rendition.failure().is_some() {
        return;
    }
    let companion_source = {
        let readers = rendition.readers.lock().await;
        let companion = readers
            .values()
            .any(|reader| reader.companion_bootstrap && !reader.draining_after_prepared_commit);
        companion
    };
    let source_request = shared
        .source_identity
        .lock()
        .expect("source identity")
        .as_ref()
        .map(|identity| {
            identity.request(
                Arc::clone(&shared.store),
                &rendition.recipe.file,
                &rendition.key,
                uuid::Uuid::new_v4(),
                if companion_source {
                    plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Companion
                } else if rendition.recipe.source_telemetry || rendition.source_owners.has_source_telemetry() {
                    plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Rolling
                } else {
                    plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::RollingOrTransfer
                },
            )
            .with_startup_burst(rendition.source_burst_secs)
        });
    let fail = |decision, cause| {
        if let Some(work) = resume_work.as_ref() {
            work.cancel();
            rendition.kick();
        } else {
            record_failure(shared, rendition, decision, cause);
        }
    };
    let generation_current = || async {
        let accepts_consumers = match resume_work.as_ref() {
            Some(work) => work.accepts_consumers(rendition, &shared.pool).await,
            None => true,
        };
        accepts_consumers
            && !rendition.closed.load(Relaxed)
            && rendition.failure().is_none()
            && rendition.gen_epoch.load(Relaxed) == generation_epoch
            && rendition.cancelled_preparation_epoch.load(Acquire)
                != generation_epoch.saturating_add(1)
            && resume_work.as_ref().is_none_or(|work| work.is_live())
    };
    let start_expired = || initial_start.is_some_and(|initial| !initial.start.entry_is_live());
    let record_expired_start = || async {
        if generation_current().await {
            record_failure(
                shared,
                rendition,
                crate::playback_control::ProducerDecisionReason::StartupDeadline,
                "the original hardware startup deadline is closed".to_owned(),
            );
        }
    };
    if let Some(initial) = initial_start {
        let readers = rendition.readers.lock().await;
        if !initial.reader_is_current(&readers) {
            rendition.kick();
            return;
        }
        if start_expired() {
            record_expired_start().await;
            return;
        }
    }
    if !generation_current().await {
        return;
    }
    let private_operation = match rendition.private_storage.as_ref() {
        Some(storage) => match storage.operation() {
            Some(operation) => Some(operation),
            None => return,
        },
        None => None,
    };
    let source_dispatch = match rendition.source_owners.begin_generation() {
        Ok(dispatch) => dispatch,
        Err(cause) => {
            if !generation_current().await {
                return;
            }
            fail(
                crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                cause.to_owned(),
            );
            return;
        }
    };
    let authorize_started = std::time::Instant::now();
    let source_authority = match source_dispatch.authorize_before_spawn().await {
        Ok(authority) => authority,
        Err(cause) => {
            if !generation_current().await {
                return;
            }
            fail(
                crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                cause,
            );
            return;
        }
    };
    let authorized_at = std::time::Instant::now();
    if !recipe_engine_is_current(&rendition.recipe).await {
        if !generation_current().await {
            return;
        }
        fail(
            crate::playback_control::ProducerDecisionReason::EngineChanged,
            "the immutable media engine changed; restart is required".to_owned(),
        );
        return;
    }
    if !generation_current().await {
        return;
    }
    if let Some(initial) = initial_start.filter(|_| start_expired()) {
        let readers = rendition.readers.lock().await;
        if initial.reader_is_current(&readers) {
            record_expired_start().await;
        } else {
            rendition.kick();
        }
        return;
    }
    // A spawn position must be a VIDEO entry — the scheduler can name an
    // audio-tail index (a blocked GET on the tail is real demand), but the
    // generation that serves it starts at the last video boundary and its
    // `finish` produces the tail entries.
    let at = video_entry_at_or_before(&rendition.plan, at);
    if let Some(cause) = rendition.unplaced_cause(at) {
        // The same seek lands on the same bytes: spawning it again would
        // only fail again. Tell whoever is waiting on it now.
        fail_unplaced_waiters(shared, rendition, at, &cause);
        return;
    }
    let Some(entry) = rendition.plan.entry(at) else {
        tracing::warn!(
            target: "plurxd::vodserve",
            rendition = %rendition.key, "no plan entry {at} to spawn at"
        );
        return;
    };
    let start_seconds = entry.start_ticks as f64 / f64::from(rendition.timescale);
    let recipe = &rendition.recipe;
    debug_assert_eq!(
        recipe.encoding.is_some() || rendition.key.starts_with("source-"),
        permit.is_some(),
    );
    #[cfg(target_os = "linux")]
    let processed_original = rendition.adaptive_processed_root();
    #[cfg(target_os = "linux")]
    if processed_original
        .is_some_and(|root| root.cancellation.is_cancelled() || root.window_pending.load(Acquire))
    {
        // Only the original window can settle its pending close. A later
        // window cannot overwrite that fact or spend the same held permit.
        return;
    }
    // A family may retain this reservation through several generations, but
    // only the exact unreaped process may use it. Refuse a duplicate launch
    // before opening inputs or spawning a second producer under one credit.
    // A DV window run may already have started this window's encoder under
    // the family's one worker claim; the generation then shares that claim
    // instead of taking a second. Any other run holding it is killed and
    // settled first, so an unrelated seek claims the reservation as before.
    #[cfg(target_os = "linux")]
    let mut run_claim: Option<std::sync::Arc<crate::vodencode::EncodeWorkerPermit>> = None;
    let permit = match permit {
        Some(reservation) => {
            let bound = rendition.retained_admission.bind(reservation);
            #[cfg(target_os = "linux")]
            let claimed = match bound.clone().try_claim_worker() {
                Some(worker) => Some(worker),
                None => match recipe
                    .encoding
                    .as_ref()
                    .and_then(|encoding| encoding.dv_runtime.as_ref())
                {
                    Some(runtime) => match runtime.window_run.claim_for(at, &bound).await {
                        Some(claim) => {
                            if let Some(encoding) = recipe.encoding.as_ref() {
                                encoding.begin_processed_window(
                                    rendition.gen_epoch.load(Relaxed),
                                    at,
                                    &claim.reservation(),
                                );
                            }
                            run_claim = Some(claim);
                            None
                        }
                        None => bound.try_claim_worker(),
                    },
                    None => None,
                },
            };
            #[cfg(not(target_os = "linux"))]
            let claimed = bound.try_claim_worker();
            match claimed {
                Some(worker) => {
                    #[cfg(target_os = "linux")]
                    if let Some(encoding) = recipe
                        .encoding
                        .as_ref()
                        .filter(|encoding| encoding.dv_runtime.is_some())
                    {
                        encoding.begin_processed_window(
                            rendition.gen_epoch.load(Relaxed),
                            at,
                            &worker.reservation(),
                        );
                    }
                    Some(worker)
                }
                #[cfg(target_os = "linux")]
                None if run_claim.is_some() => None,
                None => {
                    if !generation_current().await {
                        return;
                    }
                    fail(
                        crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                        "the producer reservation still belongs to an unreaped worker".to_owned(),
                    );
                    return;
                }
            }
        }
        None => None,
    };
    if !generation_current().await {
        return;
    }
    #[cfg(target_os = "linux")]
    let source_needed = !recipe
        .encoding
        .as_ref()
        .and_then(|encoding| encoding.dv_runtime.as_ref())
        .is_some_and(|runtime| {
            runtime
                .prepared
                .lock()
                .expect("DV prepared window")
                .as_ref()
                .is_some_and(|(index, _)| *index == at)
        });
    #[cfg(not(target_os = "linux"))]
    let source_needed = true;
    // Diagnostic only: the processed window's timing line reports it.
    #[cfg(target_os = "linux")]
    let source_open_started = tokio::time::Instant::now();
    let background_budget = resume_work
        .as_ref()
        .map(|work| work.source_budget())
        .or_else(|| {
            rendition
                .preparation()
                .map(|preparation| preparation.fence.source_budget())
        });
    *source_custody = if !source_needed {
        None
    } else if let Some(background_budget) = background_budget {
        let source = match rendition.source.as_ref() {
            Some(source) => crate::fragment_index_cluster::SourceFence::clone_held(
                &source.handle,
                source.object_version(),
            ),
            None => Err("background rendition has no held source capability".into()),
        };
        match source {
            Ok(source) => match crate::source_input::SourceInput::open_background_held(
                source,
                crate::http::stream::file_content_type(&rendition.recipe.file.path),
                background_budget,
            )
            .await
            {
                Ok(input) => Some(input),
                Err(cause) => {
                    fail(
                        crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                        cause,
                    );
                    return;
                }
            },
            Err(cause) => {
                fail(
                    crate::playback_control::ProducerDecisionReason::SourceChanged,
                    cause,
                );
                return;
            }
        }
    } else {
        match source_request {
            Some(request) => match if companion_source {
                let rendition = Arc::downgrade(rendition);
                let required: crate::source_input::SourceRequired = Arc::new(move || {
                    let rendition = rendition.clone();
                    Box::pin(async move {
                        let Some(rendition) = rendition.upgrade() else {
                            return false;
                        };
                        let readers = rendition.readers.lock().await;
                        let foreground = readers.values().any(|reader| {
                            !reader.authority_only
                                && !reader.draining_after_prepared_commit
                                && reader.admission_priority
                                    != crate::admission::Priority::Speculative
                        });
                        foreground
                    })
                });
                crate::source_input::SourceInput::open_companion(
                    request,
                    format!("vod-{}", generation_epoch),
                    Arc::clone(&shared.store),
                    required,
                )
                .await
            } else {
                // The encoder reads the bridge's original descriptor. A
                // later check on a separate descriptor cannot attest it.
                let expected_version = rendition
                    .source
                    .as_ref()
                    .filter(|_| rendition.key.starts_with("source-") && recipe.encoding.is_some())
                    .map(|source| source.object_version());
                crate::source_input::SourceInput::open_versioned(
                    request,
                    format!("vod-{}", generation_epoch),
                    expected_version,
                )
                .await
            } {
                Ok(custody) => Some(custody),
                Err(cause) => {
                    fail(
                        crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                        cause,
                    );
                    return;
                }
            },
            None => None,
        }
    };
    if let Some(work) = resume_work.as_ref().filter(|_| source_custody.is_some()) {
        work.source_opened();
    }
    let source_opened_at = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    let source_open = source_needed.then(|| source_open_started.elapsed());
    if !generation_current().await {
        return;
    }
    if let Some(input) = source_custody.as_mut() {
        if let Err(cause) = input
            .publish_source_observer(&rendition.source_owners, generation_epoch)
            .await
        {
            if !generation_current().await {
                return;
            }
            fail(
                crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                cause,
            );
            return;
        }
    }
    if !generation_current().await {
        return;
    }
    #[cfg(target_os = "linux")]
    if let Some((encoding, runtime)) = recipe.encoding.as_ref().and_then(|encoding| {
        encoding
            .dv_runtime
            .as_ref()
            .map(|runtime| (encoding, runtime))
    }) {
        let mut report_revision = runtime.report_revision.load(Acquire);
        // Keep the last verified interval while this attachment prefetches.
        // Explicit seek/replacement/failure revoke its publication allowance.
        if let Some(authority) = &source_authority {
            if let Err(cause) = authority.validate_before_spawn() {
                if !generation_current().await {
                    return;
                }
                runtime.refuse_episode();
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    cause,
                );
                return;
            }
        }
        let prepared = {
            let mut prepared = runtime.prepared.lock().expect("DV prepared window");
            if prepared.as_ref().is_some_and(|(index, _)| *index == at) {
                prepared.take().map(|(_, window)| window)
            } else {
                None
            }
        };
        let verified = if let Some(prepared) = prepared {
            // Prepared before attachment/control: a later seek must not award
            // this original interval new report authority.
            report_revision = 0;
            drop(permit);
            // The window is already prepared: a run's encoder pre-started for
            // it is not needed. Ending the run kills and reaps it; the next
            // claim waits for that.
            if run_claim.is_some() {
                runtime.end_window_run();
            }
            drop(run_claim);
            rendition
                .source_owners
                .registered(&source_dispatch, &prepared.registration);
            drop(source_dispatch);
            if let Some(custody) = source_custody.take() {
                let registration = prepared.registration.clone();
                tokio::spawn(async move {
                    let _ = registration.wait_confirmed_reap().await;
                    drop(custody);
                });
            }
            if !runtime.source.unchanged().await || !runtime.tools.is_current().await {
                Err("DV source/backend changed before prepared publication".into())
            } else {
                Ok(crate::vodencode::dv_runtime::WindowOutcome::Completed(
                    prepared,
                ))
            }
        } else {
            let admission = match (permit, run_claim) {
                (Some(worker), _) => crate::dv_segment::SegmentAdmission::Retained(worker),
                (None, Some(claim)) => crate::dv_segment::SegmentAdmission::RunShared(claim),
                (None, None) => {
                    if !generation_current().await {
                        return;
                    }
                    runtime.refuse_episode();
                    fail(
                        crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                        "DV graph has no retained admission".into(),
                    );
                    return;
                }
            };
            let owners = Arc::clone(rendition);
            let hook = Box::new(
                move |registrations: &[crate::prodrun::ProducerRegistration]| {
                    // A window run's helper first, so the encoder stays current.
                    for registration in registrations {
                        owners
                            .source_owners
                            .registered(&source_dispatch, registration);
                    }
                    drop(source_dispatch);
                },
            );
            let Some(source_custody) = source_custody.take() else {
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    "processed generation has no original source read owner".into(),
                );
                return;
            };
            // Boxed so the DV window's large future lives on the heap, not in
            // every generation future's stack frame.
            Box::pin(
                runtime.execute_with_source_input(
                    &recipe.file,
                    &encoding.plan,
                    &encoding.options,
                    encoding.grid,
                    entry,
                    &encoding.executable.path,
                    admission,
                    Arc::clone(&rendition.slot),
                    processed_original
                        .map_or_else(tokio_util::sync::CancellationToken::new, |root| {
                            root.cancellation.clone()
                        }),
                    Some(hook),
                    source_custody,
                    crate::vodencode::dv_runtime::WindowDeadline::Preparation(None),
                    source_open,
                    processed_original.map(|root| &root.window_pending),
                    // The entries a window run may render after this one.
                    rendition
                        .plan
                        .entries
                        .get(at as usize + 1..)
                        .map_or(&[][..], |rest| {
                            &rest[..rest.len().min(crate::dv_segment::RUN_MAX - 1)]
                        }),
                ),
            )
            .await
            .and_then(|outcome| match outcome {
                crate::vodencode::dv_runtime::WindowOutcome::Cancelled => {
                    Ok(crate::vodencode::dv_runtime::WindowOutcome::Cancelled)
                }
                crate::vodencode::dv_runtime::WindowOutcome::Completed((window, actual)) => {
                    match &encoding.dv_processing {
                        plurx_core::transcode::dv_processing::DvSelection::Selected(frozen)
                            if actual.semantic_digest() == frozen.semantic_digest() =>
                        {
                            Ok(crate::vodencode::dv_runtime::WindowOutcome::Completed(
                                window,
                            ))
                        }
                        _ => Err("completed DV graph differs from frozen rendition".into()),
                    }
                }
            })
        };
        let verified = match verified {
            Ok(crate::vodencode::dv_runtime::WindowOutcome::Completed(window)) => window,
            Ok(crate::vodencode::dv_runtime::WindowOutcome::Cancelled) => return,
            Err(cause) => {
                if !generation_current().await {
                    return;
                }
                runtime.refuse_episode();
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    format!("DV window refused before publication: {cause}"),
                );
                return;
            }
        };
        if let Some(authority) = &source_authority {
            if let Err(cause) = authority.validate_before_spawn() {
                if !generation_current().await {
                    return;
                }
                runtime.refuse_episode();
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    cause,
                );
                return;
            }
        }
        if !recipe_engine_is_current(recipe).await || !generation_current().await {
            return;
        }
        shared
            .pool
            .metrics_handle()
            .count_producer_generation(VodProducerKind::Encoded);
        let epoch = rendition.gen_epoch.load(Relaxed);
        let retirement = tokio_util::sync::CancellationToken::new();
        let done = retirement.clone().drop_guard();
        let watch_rendition = Arc::clone(rendition);
        let watch_retirement = retirement.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = watch_retirement.cancelled() => break,
                    _ = tokio::time::sleep(Duration::from_millis(20)) => {
                        if watch_rendition.closed.load(Relaxed)
                            || watch_rendition.gen_epoch.load(Relaxed) != epoch {
                            watch_retirement.cancel();
                            break;
                        }
                    }
                }
            }
        });
        let receipt = verified.receipt;
        let encoded_payloads = verified.encoded_payloads;
        let (outcome, completed) = run_generation(
            Arc::clone(shared),
            Arc::clone(rendition),
            Box::new(std::io::Cursor::new(verified.bytes)),
            at,
            epoch,
            retirement,
            GenerationInput::Ordinary(None),
        )
        .await;
        let trailer_complete = completed.is_some();
        let mut publication_complete = false;
        if let Some((sink, all_fresh)) = completed {
            // Snapshot attachments before the publication lock: control takes
            // session ownership before its media/manifest fences.
            let physical_owners: Vec<_> = shared
                .sessions
                .lock()
                .await
                .values()
                .filter(|session| {
                    session.tombstone.is_none()
                        && session
                            .live_rendition()
                            .is_some_and(|current| Arc::ptr_eq(current, rendition))
                })
                .map(|session| Arc::clone(&session.incarnation))
                .collect();
            let completion_accepted = sink.completed_output_accepted().await;
            // The driver changes the epoch under this same publication lock.
            // A trailer alone cannot award evidence to a replaced generation.
            let manifest = rendition.manifest.lock().await;
            if completion_accepted
                && rendition.gen_epoch.load(Relaxed) == epoch
                && !rendition.closed.load(Relaxed)
                && rendition.failure().is_none()
                && rendition
                    .source
                    .as_ref()
                    .is_some_and(|source| source.unchanged_in_place())
                && manifest
                    .state(at)
                    .is_some_and(|state| state.is_materialized() && state.bytes() > 0)
                && matches!(&outcome, Some(Outcome::Ran { produced_through: Some(through) }) if *through >= at)
            {
                publication_complete = true;
                // Traversing immutable cached media is valid playback, but
                // those bytes are not this encoder window's evidence.
                if let (
                    true,
                    Some(receipt),
                    plurx_core::transcode::dv_processing::DvSelection::Selected(plan),
                ) = (all_fresh, receipt, &encoding.dv_processing)
                {
                    runtime.published_window(
                        receipt,
                        &encoded_payloads,
                        &plan.semantic_digest(),
                        &physical_owners,
                        report_revision,
                    );
                }
            }
        }
        if let Some(outcome) = outcome {
            if rendition.gen_epoch.load(Relaxed) == epoch
                && !rendition.closed.load(Relaxed)
                && rendition.cancelled_preparation_epoch.load(Acquire) != epoch.saturating_add(1)
                && (!trailer_complete
                    || !publication_complete
                    || matches!(&outcome, Outcome::Failed(_)))
            {
                // Exclude the episode before on_generation_end wakes clients.
                runtime.refuse_episode();
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    "processed window did not complete publication".to_owned(),
                );
            }
            on_generation_end(shared, rendition, outcome, epoch, at).await;
        }
        drop(done);
        return;
    }
    let attested = attested_source_setup(rendition);
    let source_current = if rendition.key.starts_with("source-") {
        let held = match rendition.source.as_ref() {
            Some(source) if source.unchanged().await => Some(source),
            _ => None,
        };
        let Some(held) = held else {
            if !generation_current().await {
                return;
            }
            fail(
                crate::playback_control::ProducerDecisionReason::SourceChanged,
                "Source held descriptor changed before spawn".to_owned(),
            );
            return;
        };
        match crate::fragment_index_cluster::open_source_playback_fence(
            &recipe.file,
            Some(held.object_version()),
        )
        .await
        {
            Ok(current) => Some(current),
            Err(cause) => {
                if !generation_current().await {
                    return;
                }
                fail(
                    crate::playback_control::ProducerDecisionReason::SourceChanged,
                    cause,
                );
                return;
            }
        }
    } else {
        None
    };
    let audio_open = if source_current.is_some()
        && recipe.encoding.is_some()
        && !recipe.file.audio_streams.is_empty()
    {
        Ok(source_current)
    } else {
        reopen_encoded_audio(rendition.source.as_ref(), recipe).await
    };
    let audio_source = match audio_open {
        Ok(source) => source,
        Err(cause) => {
            if !generation_current().await {
                return;
            }
            fail(
                crate::playback_control::ProducerDecisionReason::SourceChanged,
                cause,
            );
            return;
        }
    };
    // One ffmpeg, converting or not. The conversion happens on the far side of
    // the muxer now — `dvpipe` rewrites the RPUs inside the fragments this
    // process writes — so the producer is the producer it always was.
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let (completed_tx, completed_rx) = tokio::sync::oneshot::channel();
    let output = GenerationOutput::new();
    let (registration, pid) = {
        if !generation_current().await {
            return;
        }
        let mut args = recipe_pipe_args(recipe, start_seconds, attested);
        if let Some(input) = source_custody.as_ref() {
            let descriptors: &[i32] = if !attested {
                &[]
            } else if audio_source.is_some() {
                &[3, 4]
            } else {
                &[3]
            };
            args = input.vod_producer_args(&args, &recipe.file.path, descriptors);
        }
        if rendition.key.starts_with("source-") && recipe.encoding.is_none() {
            bound_source_copy_threads(&mut args);
        }
        // Only a copy generation lands against an index.
        let landing_probe = rendition
            .index
            .is_some()
            .then(|| copy_landing_probe(&args))
            .flatten();
        #[cfg(unix)]
        let descriptors = crate::producer_spawn::Descriptors::from_files(
            rendition
                .source
                .as_ref()
                .filter(|_| source_custody.is_none())
                .map(|source| source.handle.as_ref()),
            audio_source
                .as_ref()
                .filter(|_| source_custody.is_none())
                .map(|audio| audio.handle.as_ref()),
            recipe
                .encoding
                .as_ref()
                .and_then(|encoding| encoding.subtitle.as_deref()),
            false,
        );
        #[cfg(windows)]
        let descriptors = crate::producer_spawn::Descriptors::default();
        let program = recipe_program(recipe);
        let env = recipe_child_env(recipe);
        // The exact attachment may have gone away during source/engine
        // work. Serialize its final check with removal, replacement and
        // seek through the synchronous native dispatch only.
        let original_readers = if let Some(initial) = initial_start {
            let readers = rendition.readers.lock().await;
            if !initial.reader_is_current(&readers) || !generation_current().await {
                drop(readers);
                if let Some(input) = source_custody.take() {
                    let _ = input.close_and_wait().await;
                }
                rendition.kick();
                return;
            }
            Some(readers)
        } else {
            None
        };
        if let Some(authority) = &source_authority {
            if let Err(cause) = authority.validate_before_spawn() {
                if !generation_current().await {
                    return;
                }
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    cause,
                );
                return;
            }
        }
        let empty = match rendition.slot.try_reserve_empty() {
            Ok(empty) => empty,
            Err(error) => {
                if generation_current().await {
                    record_failure(
                        shared,
                        rendition,
                        crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                        format!("reserving the producer slot before launch: {error}"),
                    );
                }
                return;
            }
        };
        // This original elapsed-time authority survives every async
        // source/engine check above. Reserve the original slot before the
        // last check and perform no more awaited work before native entry.
        if start_expired() {
            record_expired_start().await;
            drop(empty);
            drop(original_readers);
            if let Some(input) = source_custody.take() {
                let _ = input.close_and_wait().await;
            }
            return;
        }
        output.retain_source(audio_source);
        let writer = VodGenerationOwner {
            shared: Arc::clone(shared),
            rendition: Arc::clone(rendition),
            at,
            epoch: generation_epoch,
            ready: ready_rx,
            completed: completed_tx,
            landing_probe,
            output: Arc::clone(&output),
        };
        let spawned = empty.spawn_registered_owned(
            &program,
            &args,
            crate::producer_spawn::SpawnOptions {
                runtime_cache: &shared.runtime_cache,
                progress: crate::producer_spawn::Progress::None,
                descriptors,
                env: &env,
                work: if resume_work.is_some() {
                    crate::process_control::ChildWork::background("VOD resume preparation")
                } else {
                    crate::process_control::ChildWork::realtime("VOD transcode")
                },
            },
            at,
            Some(Box::new(GenerationResources {
                _admission: permit.map(|permit| Box::new(permit) as Box<dyn Send>),
                _output: Arc::clone(&output),
            })),
            source_custody.take(),
            move |registration, stdout, stderr| writer.run(registration, stdout, stderr),
        );
        drop(original_readers);
        match spawned {
            Ok(spawned) => spawned,
            Err(error) => {
                if !generation_current().await {
                    return;
                }
                let cause = format!("spawning the producer: {error}");
                fail(
                    crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                    cause,
                );
                return;
            }
        }
    };
    if let Some(work) = resume_work.as_ref() {
        work.producer_registered(&registration);
    }
    rendition.last_child_pid.store(pid.unwrap_or(0), Relaxed);
    // Child, capacity and ACTUAL writer handle already belong to the slot.
    // Dispatch association remains cancellation independent as before.
    let (registration_tx, registration_rx) = tokio::sync::oneshot::channel();
    tokio::spawn({
        let rendition = Arc::clone(rendition);
        let shared = Arc::clone(shared);
        let registration = registration.clone();
        async move {
            let _private_operation = private_operation;
            if _private_operation.is_some() {
                shared.hooks.get().before_private_registration().await;
            }
            rendition.hooks.before_producer_registration().await;
            rendition
                .source_owners
                .registered(&source_dispatch, &registration);
            drop(source_dispatch);
            let _ = ready_tx.send(());
            if registration_tx.send(()).is_err() {
                let _ = rendition
                    .slot
                    .request_registered_retirement(&registration)
                    .await;
                let _ = registration.wait_confirmed_reap().await;
            }
        }
    });
    // Metadata is OUTSIDE the joined writer: it may await retirement without
    // causing the actual task to wait on its own JoinHandle.
    tokio::spawn({
        let shared = Arc::clone(shared);
        let rendition = Arc::clone(rendition);
        let registration = registration.clone();
        let resume_work = resume_work.clone();
        async move {
            let panic_resume = resume_work.clone();
            let result = on_writer_panic(completed_rx, || {
                if let Some(work) = panic_resume {
                    // A speculative fault never latches a foreground verdict.
                    // The registered input's exact reaper is still joined below.
                    work.cancel();
                    rendition.kick();
                    return;
                }
                if !rendition.closed.load(Relaxed)
                    && rendition.failure().is_none()
                    && rendition.gen_epoch.load(Relaxed) == generation_epoch
                    && rendition.cancelled_preparation_epoch.load(Acquire)
                        != generation_epoch.saturating_add(1)
                {
                    record_failure(
                        &shared,
                        &rendition,
                        crate::playback_control::ProducerDecisionReason::ReaderFailed,
                        "producer writer task ended without reporting completion".to_owned(),
                    );
                }
            })
            .await;
            // This also retires cancelled-before-publication and panicked tasks.
            let _ = rendition
                .slot
                .request_registered_retirement(&registration)
                .await;
            match rendition
                .slot
                .wait_registered_retirement(&registration)
                .await
            {
                Ok(receipt) => {
                    debug_assert!(receipt.matches(&registration));
                }
                Err(error) => {
                    tracing::warn!(target: "plurxd::vodserve",%error,"generation retirement was superseded");
                    // A successor in the slot is not old-owner closure. Wait
                    // the exact registration rather than discarding its sink
                    // or treating the slot mismatch as successful retirement.
                    let receipt = registration.wait_confirmed_reap().await;
                    debug_assert!(receipt.matches(&registration));
                }
            }
            let Some(()) = result else {
                return;
            };
            output
                .finish(
                    &shared,
                    &rendition,
                    generation_epoch,
                    at,
                    resume_work.as_ref(),
                )
                .await;
        }
    });
    if registration_rx.await.is_err() {
        if generation_current().await {
            record_failure(
                shared,
                rendition,
                crate::playback_control::ProducerDecisionReason::ProducerLaunchFailed,
                "owned producer registration did not complete".to_owned(),
            );
        }
        let _ = rendition
            .slot
            .request_registered_retirement(&registration)
            .await;
        let _ = registration.wait_confirmed_reap().await;
        return;
    }
    if !generation_current().await {
        let _ = rendition
            .slot
            .request_registered_retirement(&registration)
            .await;
        let _ = registration.wait_confirmed_reap().await;
        return;
    }
    shared.pool.metrics_handle().count_producer_generation(
        if rendition
            .recipe
            .encoding
            .as_ref()
            .is_some_and(|encoding| !encoding.is_source_copy())
        {
            VodProducerKind::Encoded
        } else {
            VodProducerKind::Copy
        },
    );
    tracing::info!(
        target: "plurxd::vodserve",
        rendition = %rendition.key,
        start_entry = at,
        generation = generation_epoch,
        prelude_ms = authorize_started.duration_since(spawn_started).as_millis() as u64,
        authorize_ms = authorized_at.duration_since(authorize_started).as_millis() as u64,
        source_open_ms = source_opened_at.duration_since(authorized_at).as_millis() as u64,
        launch_ms = source_opened_at.elapsed().as_millis() as u64,
        "spawned a producer generation"
    );
}

/// A panic/abandonment drops the result channel. The actual JoinHandle belongs
/// to the reaper, not this independent completion-metadata observer.
async fn on_writer_panic<T>(
    writer: tokio::sync::oneshot::Receiver<T>,
    on_panic: impl FnOnce(),
) -> Option<T> {
    match writer.await {
        Ok(result) => Some(result),
        Err(_) => {
            on_panic();
            None
        }
    }
}

pub(super) async fn recipe_engine_is_current(recipe: &Recipe) -> bool {
    #[cfg(unix)]
    if recipe.prepared_truehd().is_some() {
        return true;
    }
    if let Some(encoding) = recipe.encoding.as_ref() {
        // One blocking batch for the whole encoding attestation. The
        // executable used to be statted inline here, ahead of the batch and
        // short-circuiting it, so every producer launch and every segment
        // materialisation paid a synchronous `metadata` on a runtime worker.
        if !encoding.executable.matches_macos_plan(&encoding.plan)
            || !encoding
                .engine
                .is_current_with_executable(&encoding.executable)
                .await
        {
            return false;
        }
    }
    recipe.cluster_cache_key.is_none() || crate::ffmpeg::fragment_index_engine_is_current().await
}

/// What a producer for `recipe` adds to its environment: a text burn's frozen
/// Fontconfig configuration, so the child sees the fonts the recipe captured
/// and nothing installed since.
pub(super) fn recipe_child_env(recipe: &Recipe) -> Vec<(&str, &std::ffi::OsStr)> {
    recipe
        .encoding
        .as_ref()
        .map(|encoding| {
            let mut env: Vec<(&str, &std::ffi::OsStr)> = encoding.engine.child_env();
            // The processing binding allows only loader/libVA keys, so it cannot
            // overwrite the existing frozen Fontconfig authority.
            env.extend(encoding.executable.processing_child_env());
            env
        })
        .unwrap_or_default()
}

pub(super) fn recipe_program(recipe: &Recipe) -> std::path::PathBuf {
    recipe.encoding.as_ref().map_or_else(
        || ffmpeg_bin().into(),
        |encoding| encoding.executable.path.clone(),
    )
}

pub(super) fn recipe_pipe_args(recipe: &Recipe, start_seconds: f64, attested: bool) -> Vec<String> {
    if let Some(encoding) = &recipe.encoding {
        let mut file = recipe.file.clone();
        if attested {
            file.path = "/dev/fd/3".into();
        }
        // Plan duration is rounded to a complete output frame, just like the
        // terminal -t. Neither audio padding nor the source's final VFR gap
        // may turn a short final entry into an unplanned audio-only tail.
        let plan = encoding.media_plan(file.duration_ms.unwrap_or(0));
        let end = plan
            .entries
            .last()
            .map_or(0, |entry| entry.start_ticks + entry.duration_ticks);
        let duration_seconds = if encoding.shared_audio.is_some() {
            // Encoding maps the source duration onto the shared film end once.
            file.duration_ms.unwrap_or(0) as f64 / 1_000.0
        } else {
            end as f64 / f64::from(plan.timescale)
        };
        let mut args = encoding.args(&file, start_seconds, duration_seconds);
        if attested && !file.audio_streams.is_empty() {
            let mut inputs = 0;
            for index in 0..args.len().saturating_sub(1) {
                if args[index] == "-i" {
                    inputs += 1;
                    if inputs == 2 {
                        args[index + 1] = "/dev/fd/4".into();
                        break;
                    }
                }
            }
        }
        args
    } else {
        let mut args = if recipe.audio_excluded {
            plurx_core::transcode::copy_video_only_pipe_args(
                &recipe.file,
                start_seconds,
                Pacing::unpaced(),
                recipe.video,
            )
        } else {
            plurx_core::transcode::copy_pipe_args_with_audio_delivery(
                &recipe.file,
                start_seconds,
                recipe.audio_index,
                recipe.aac,
                Pacing::unpaced(),
                recipe.video,
                recipe.audio_delivery.as_ref(),
            )
        };
        if attested {
            replace_inputs_with_attested_descriptor(&mut args);
        }
        args
    }
}

/// Input options apply to each opened demuxer; output audio and filter bounds
/// prevent automatic parallelism. Ordinary Local copy argv is unchanged.
pub(super) fn bound_source_copy_threads(args: &mut Vec<String>) {
    let mut index = 0;
    while index < args.len() {
        if args[index] == "-i" {
            args.splice(index..index, ["-threads".to_owned(), "1".to_owned()]);
            index += 2;
        }
        index += 1;
    }
    args.splice(
        0..0,
        [
            "-filter_threads".to_owned(),
            "1".to_owned(),
            "-filter_complex_threads".to_owned(),
            "1".to_owned(),
        ],
    );
    // These are output options and must precede the existing output target.
    let output = args.len().saturating_sub(1);
    args.splice(output..output, ["-threads:a".to_owned(), "1".to_owned()]);
}

pub(super) async fn reopen_encoded_audio(
    source: Option<&crate::fragment_index_cluster::SourceFence>,
    recipe: &Recipe,
) -> Result<Option<crate::fragment_index_cluster::SourceFence>, String> {
    if recipe.encoding.as_ref().is_some_and(|encoding| {
        encoding.shared_audio.is_none() && encoding.plan.options().input_has_audio
    }) && !recipe.file.audio_streams.is_empty()
    {
        if let Some(source) = source {
            return source.reopen(&recipe.file).await.map(Some);
        }
    }
    Ok(None)
}

/// Whether this rendition's producers read the source through the attested
/// file descriptor rather than by name.
///
/// The attestation is what makes a session's video and its audio provably the
/// same bytes: a path can be replaced between two opens, a descriptor cannot.
fn attested_source_setup(rendition: &Rendition) -> bool {
    cfg!(unix) && rendition.source.is_some()
}

/// Point every `-i` at the inherited descriptor.
///
/// Every input in a copy argv is the same source — the video, and the second
/// open a copied audio track's A/V correction needs — so they all become fd 3.
#[allow(clippy::needless_range_loop)]
fn replace_inputs_with_attested_descriptor(args: &mut [String]) {
    for index in 0..args.len().saturating_sub(1) {
        if args[index] == "-i" {
            args[index + 1] = "/dev/fd/3".to_owned();
        }
    }
}

/// The video pipeline one copy session runs, from what that session asked for.
///
/// The conversion rides **in** the options rather than beside them, so it
/// reaches `copy_video_args` and therefore the argv fingerprint and the
/// fragment-index identity. A converted stream has different bytes and
/// different segment boundaries; sharing an identity with the unconverted one
/// would hand a session a playlist whose cut points describe different media,
/// and the session would fail its landing on every fragment.
///
/// Every later reader — the rendition's generation, its playlist facts, its
/// index pass — asks these options rather than carrying a second copy of the
/// answer, which is why this is the one place the two flags meet.
pub(crate) fn copy_video_pipeline(
    file: &MediaFile,
    probe_json: Option<&str>,
    have_dovi: bool,
    preserve_dolby_vision: bool,
    convert_dolby_vision: bool,
) -> CopyVideoOptions {
    CopyVideoOptions::from_probe(file, probe_json, have_dovi, preserve_dolby_vision)
        .with_dolby_vision_conversion(convert_dolby_vision)
}

/// How to ask where a repositioned copy generation's demuxer landed.
///
/// The producer's own output cannot say: `-avoid_negative_ts make_zero`
/// rebases every generation to zero (plan §12.3). So the question is put to a
/// tiny ffmpeg that opens the source with the producer's own global and
/// first-input options — the same `-noaccurate_seek -ss`, so the same keyframe
/// — and prints only that first video packet as `framecrc` text.
///
/// Both answers are taken with `-copyts`, as absolute source PTS, because the
/// index does not count from the container's start time: its pipe maps only
/// the video and drops the non-keyframes before the first keyframe, so its
/// zero is the film's first video keyframe. Without `-copyts` ffmpeg reports
/// a time relative to the container's start — the earliest packet of any
/// stream, which is audio leading the video, or a transport stream's partial
/// first GOP — and that offset named the neighbouring row. So the origin, the
/// first video keyframe's PTS, is measured once per rendition by the same
/// probe without the seek, and the landing is the difference.
pub(super) struct LandingProbe {
    /// The seeking probe.
    pub(super) args: Vec<String>,
    /// The same probe without the seek: the film's first video keyframe.
    pub(super) origin_args: Vec<String>,
    /// The producer reads the held descriptor, so the probe must too — through
    /// its own reopened description, since a second demuxer on the same one
    /// would share its offset ([`crate::fragment_index_cluster::SourceFence::reopen`]).
    pub(super) attested: bool,
}

/// The landing probe for one copy producer argv, or `None` for a generation
/// that does not seek (it starts at the film's first fragment).
pub(super) fn copy_landing_probe(production: &[String]) -> Option<LandingProbe> {
    let input = production.iter().position(|arg| arg == "-i")?;
    let source = production.get(input + 1)?;
    let seek = production[..input].iter().position(|arg| arg == "-ss")?;
    production.get(seek + 1)?.parse::<f64>().ok()?;
    let output = [
        "-map",
        "0:v:0",
        "-c:v",
        "copy",
        "-frames:v",
        "1",
        "-f",
        "framecrc",
        "pipe:1",
    ]
    .map(str::to_owned);
    let mut args = vec!["-copyts".to_owned()];
    args.extend_from_slice(&production[..=input + 1]);
    args.extend(output.iter().cloned());
    let mut origin_args = vec!["-copyts".to_owned()];
    let mut prefix = production[..=input + 1].iter().enumerate();
    while let Some((at, arg)) = prefix.next() {
        match arg.as_str() {
            "-noaccurate_seek" if at < input => {}
            "-ss" if at < input => {
                prefix.next();
            }
            _ => origin_args.push(arg.clone()),
        }
    }
    origin_args.extend(output);
    Some(LandingProbe {
        attested: source == "/dev/fd/3",
        args,
        origin_args,
    })
}

/// Exact landing clock over a job-owned SourceInput bridge. The caller
/// keeps the bridge and its source holder alive through publication.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn m7_copy_landing_clock(
    args: &[String],
    program: PathBuf,
    runtime_cache: PathBuf,
    timescale: u32,
    cancel: tokio_util::sync::CancellationToken,
) -> Option<vodgen::LandingClock> {
    let probe = copy_landing_probe(args)?;
    Some(Box::new(move || {
        Box::pin(async move {
            measure_landing(
                &program,
                &probe,
                None,
                &tokio::sync::OnceCell::new(),
                timescale,
                &runtime_cache,
                Some(&cancel),
            )
            .await
        })
    }))
}

/// A [`vodgen::LandingClock`] that runs `probe` against this rendition's
/// source. Cancelled with the generation it measures.
fn landing_clock(
    rendition: Arc<Rendition>,
    runtime_cache: PathBuf,
    probe: LandingProbe,
    retirement: tokio_util::sync::CancellationToken,
) -> vodgen::LandingClock {
    Box::new(move || {
        Box::pin(async move {
            let timescale = rendition
                .index
                .as_ref()
                .map(|index| index.timescale)
                .ok_or_else(|| "the rendition has no fragment index".to_owned())?;
            let source = rendition
                .source
                .as_ref()
                .filter(|_| probe.attested)
                .map(|source| (source, &rendition.recipe.file));
            measure_landing(
                &recipe_program(&rendition.recipe),
                &probe,
                source,
                &rendition.landing_origin,
                timescale,
                &runtime_cache,
                Some(&retirement),
            )
            .await
        })
    })
}

/// Run a landing probe: the landing keyframe's PTS less the film's first video
/// keyframe's (asked once and kept in `origin`), in index ticks, and the
/// landing packet's duration as the tolerance.
pub(super) async fn measure_landing(
    program: &std::path::Path,
    probe: &LandingProbe,
    source: Option<(&crate::fragment_index_cluster::SourceFence, &MediaFile)>,
    origin: &tokio::sync::OnceCell<LandingPacket>,
    timescale: u32,
    runtime_cache: &std::path::Path,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<vodgen::LandingTime, String> {
    let landed = run_landing_probe(program, &probe.args, source, runtime_cache, cancel).await?;
    let origin = *origin
        .get_or_try_init(|| {
            run_landing_probe(program, &probe.origin_args, source, runtime_cache, cancel)
        })
        .await?;
    if landed.time_base != origin.time_base {
        return Err("the seek changed the selected video packet time base".to_owned());
    }
    if landed.duration == 0 {
        return Err("the landing packet has no duration to bound the match".to_owned());
    }
    let delta = i128::from(landed.pts) - i128::from(origin.pts);
    if delta < -i128::from(landed.duration) {
        return Err("the probe landed before the film's first keyframe".to_owned());
    }
    vodgen::LandingTime::from_source_pts(delta, landed.duration, landed.time_base, timescale)
        .ok_or_else(|| {
            "the source landing time cannot be represented on the index clock".to_owned()
        })
}

async fn run_landing_probe(
    program: &std::path::Path,
    args: &[String],
    source: Option<(&crate::fragment_index_cluster::SourceFence, &MediaFile)>,
    runtime_cache: &std::path::Path,
    cancel: Option<&tokio_util::sync::CancellationToken>,
) -> Result<LandingPacket, String> {
    let reopened = match source {
        Some((source, file)) => Some(source.reopen(file).await?),
        None => None,
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    if let Some(reopened) = &reopened {
        crate::ffmpeg::inherit_file_descriptors(&mut command, &[(reopened.handle.as_ref(), 3)]);
    }
    let output = crate::ffmpeg::bounded_command_output_cancellable(
        command,
        crate::transcode::MEDIA_ORIGIN_PROBE_TIMEOUT,
        LANDING_PROBE_MAX_BYTES,
        "VOD landing probe",
        cancel,
        crate::process_control::ChildWork::realtime("VOD landing probe"),
    )
    .await?;
    first_packet_time(&String::from_utf8_lossy(&output.stdout))
}

/// A probe prints a handful of header lines and one packet line.
const LANDING_PROBE_MAX_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct LandingPacket {
    pub(super) pts: i64,
    pub(super) duration: u64,
    pub(super) time_base: (u32, u32),
}

/// The first packet's PTS, duration and time base from the probe's
/// `framecrc` output. The packet line is stream, DTS, PTS, duration, size,
/// and checksum. A seek may synthesize DTS for reordered packets.
pub(super) fn first_packet_time(framecrc: &str) -> Result<LandingPacket, String> {
    let mut time_base = None;
    for line in framecrc.lines() {
        if let Some(rest) = line.strip_prefix("#tb 0:") {
            let (num, den) = rest
                .trim()
                .split_once('/')
                .ok_or_else(|| format!("unreadable time base {line:?}"))?;
            let num = num
                .trim()
                .parse::<u32>()
                .map_err(|error| error.to_string())?;
            let den = den
                .trim()
                .parse::<u32>()
                .map_err(|error| error.to_string())?;
            if num == 0 || den == 0 {
                return Err(format!("unreadable time base {line:?}"));
            }
            time_base = Some((num, den));
            continue;
        }
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let time_base = time_base.ok_or("the probe printed a packet before its time base")?;
        let field = |at: usize| {
            line.split(',')
                .nth(at)
                .and_then(|field| field.trim().parse::<i64>().ok())
                .ok_or_else(|| format!("unreadable packet line {line:?}"))
        };
        let duration =
            u64::try_from(field(3)?).map_err(|_| format!("unreadable packet duration {line:?}"))?;
        return Ok(LandingPacket {
            pts: field(2)?,
            duration,
            time_base,
        });
    }
    Err("the probe printed no video packet".to_owned())
}

/// The HDR10+ carriage for an encoded rendition whose recipe carries it.
///
/// Its source reads use the producer's own input and clock: the rendition's
/// held descriptor, reopened so a second demuxer never shares the
/// producer's file offset, or the recipe's path where nothing is held.
fn hdr10plus_carriage(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    retirement: &tokio_util::sync::CancellationToken,
) -> Option<vodgen::Hdr10PlusCarriage> {
    let encoding = rendition.recipe.encoding.as_ref()?;
    let report = Arc::clone(encoding.hdr10plus.as_ref()?);
    let film_seconds = rendition.recipe.file.duration_ms.unwrap_or(0).max(0) as f64 / 1_000.0;
    let program = recipe_program(&rendition.recipe);
    let clock = encoding.source_clock;
    let codec = plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::from_scan(
        rendition.recipe.file.video_codec.as_deref(),
    )?;
    let stream = encoding.plan.decode().input_video_stream() as usize;
    let runtime_cache = shared.runtime_cache.clone();
    let owner = Arc::clone(rendition);
    let cancel = retirement.clone();
    let generated = encoding.hdr10plus_generated.clone();
    let spans: vodgen::Hdr10PlusSpans = Arc::new(move |start, duration| {
        let program = program.clone();
        let runtime_cache = runtime_cache.clone();
        let rendition = Arc::clone(&owner);
        let cancel = cancel.clone();
        let generated = generated.clone();
        Box::pin(async move {
            read_hdr10plus_span(
                &program,
                &rendition,
                generated.as_deref(),
                codec,
                clock,
                stream,
                start,
                duration,
                &runtime_cache,
                &cancel,
            )
            .await
        })
    });
    Some(vodgen::Hdr10PlusCarriage {
        spans,
        grid: encoding.grid,
        film_seconds,
        report,
    })
}

/// One span's two source reads, assembled
/// (`plurx_core::transcode::vod_hdr10plus`).
#[allow(clippy::too_many_arguments)]
async fn read_hdr10plus_span(
    program: &std::path::Path,
    rendition: &Rendition,
    generated: Option<&plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>,
    codec: plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec,
    clock: plurx_core::transcode::VodSourceClock,
    stream: usize,
    start: f64,
    duration: f64,
    runtime_cache: &std::path::Path,
    cancel: &tokio_util::sync::CancellationToken,
) -> Result<plurx_core::fmp4::Hdr10PlusTimeline, String> {
    use plurx_core::transcode::vod_hdr10plus as carriage;
    let source = rendition
        .source
        .as_ref()
        .filter(|_| attested_source_setup(rendition))
        .map(|source| (source, &rendition.recipe.file));
    let input = if source.is_some() {
        "/dev/fd/3".to_owned()
    } else {
        rendition.recipe.file.path.to_string_lossy().into_owned()
    };
    let reads = carriage::hdr10plus_span_reads(&input, codec, clock, stream, start, duration);
    let listing = run_hdr10plus_read(
        program,
        &reads.listing,
        source,
        runtime_cache,
        cancel,
        HDR10PLUS_LISTING_MAX_BYTES,
    )
    .await?;
    if let Some(generated) = generated {
        // Generated metadata: only the pictures are read; each takes its
        // shot's message from the scan this rendition pinned.
        let listing = carriage::parse_hdr10plus_listing(&String::from_utf8_lossy(&listing))?;
        return carriage::generated_span_timeline(
            &listing,
            clock,
            generated.time_base,
            &generated.shots,
        );
    }
    let payloads = run_hdr10plus_read(
        program,
        &reads.payloads,
        source,
        runtime_cache,
        cancel,
        HDR10PLUS_PAYLOAD_MAX_BYTES,
    )
    .await?;
    let listing = carriage::parse_hdr10plus_listing(&String::from_utf8_lossy(&listing))?;
    carriage::assemble_hdr10plus_span(codec, &listing, &payloads)
}

/// A span's listing: two short lines per picture.
const HDR10PLUS_LISTING_MAX_BYTES: u64 = 8 * 1024 * 1024;
/// A span's SEI units: metadata messages are a few hundred bytes a picture.
const HDR10PLUS_PAYLOAD_MAX_BYTES: u64 = 128 * 1024 * 1024;
/// A stream copy of one span reads, and never decodes, its packets.
const HDR10PLUS_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

async fn run_hdr10plus_read(
    program: &std::path::Path,
    args: &[String],
    source: Option<(&crate::fragment_index_cluster::SourceFence, &MediaFile)>,
    runtime_cache: &std::path::Path,
    cancel: &tokio_util::sync::CancellationToken,
    max_bytes: u64,
) -> Result<Vec<u8>, String> {
    let reopened = match source {
        Some((source, file)) => Some(source.reopen(file).await?),
        None => None,
    };
    let mut command = tokio::process::Command::new(program);
    command.args(args);
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    if let Some(reopened) = &reopened {
        crate::ffmpeg::inherit_file_descriptors(&mut command, &[(&reopened.handle, 3)]);
    }
    let output = crate::ffmpeg::bounded_command_output_cancellable(
        command,
        HDR10PLUS_READ_TIMEOUT,
        max_bytes,
        "VOD HDR10+ source read",
        Some(cancel),
        crate::process_control::ChildWork::realtime("VOD HDR10+ source read"),
    )
    .await?;
    Ok(output.stdout)
}

/// Read one generation to its end: establish or verify the init identity,
/// then let [`vodgen::run`] cut the plan's entries into the sink.
enum GenerationInput {
    Ordinary(Option<LandingProbe>),
    #[cfg(unix)]
    Indexed(Arc<AtomicBool>),
}

async fn run_generation(
    shared: Arc<Shared>,
    rendition: Arc<Rendition>,
    stdout: Box<dyn AsyncRead + Send + Unpin>,
    at: u32,
    epoch: u64,
    retirement: tokio_util::sync::CancellationToken,
    input: GenerationInput,
) -> (Option<Outcome>, Option<(RenditionSink, bool)>) {
    let (landing_probe, verified_eof): (_, Option<Arc<AtomicBool>>) = match input {
        GenerationInput::Ordinary(probe) => (probe, None),
        #[cfg(unix)]
        GenerationInput::Indexed(eof) => (None, Some(eof)),
    };
    let mut stdout = stdout;
    let need_pre_read = {
        let identity = rendition.identity.lock().await;
        identity.identity.is_none() || !rendition.dir.has_init().await
    };
    let src: Box<dyn AsyncRead + Send + Unpin> = if need_pre_read {
        // The generation's own pipe carries the muxer init; read up to it,
        // establish or verify, write the served init — and then replay the
        // consumed bytes in front of the live pipe so vodgen sees the whole
        // stream (it verifies the init itself before a single write).
        match read_muxer_init(&mut stdout).await {
            Err(error) => {
                return (
                    Some(Outcome::Failed(Failure::Stream(format!(
                        "reading the generation's init: {error}"
                    )))),
                    None,
                );
            }
            Ok((consumed, muxer)) => {
                if let Err(outcome) = establish_or_verify(&shared, &rendition, &muxer, epoch).await
                {
                    return (Some(outcome), None);
                }
                Box::new(std::io::Cursor::new(consumed).chain(stdout))
            }
        }
    } else {
        Box::new(stdout)
    };
    let identity = {
        let state = rendition.identity.lock().await;
        match &state.identity {
            Some(identity) => identity.clone(),
            // The pre-read established it, or the rendition already had it;
            // reaching here without one is the pre-read having purged and
            // bailed, which returns above.
            None => return (None, None),
        }
    };
    let dv_refit = match rendition.recipe.video.dolby_vision_refit() {
        Some(digest) => match crate::dv_refit_serving::pinned_table(
            shared.store.as_ref(), &rendition.recipe.file, digest,
        ).await {
            Ok(Some(table)) => Some(table),
            Ok(None) => return (Some(Outcome::Failed(Failure::Stream(
                "the rendition's pinned F+ curve table is no longer kept; it needs a new generation identity".into()
            ))), None),
            Err(error) => return (Some(Outcome::Failed(Failure::Stream(
                format!("reading the rendition's F+ curve table: {error}")
            ))), None),
        },
        None => None,
    };
    let hdr10plus_copy = match rendition.recipe.video.hdr10plus_generated() {
        Some(digest) => match crate::hdr10plus_copy_serving::current(
            shared.store.as_ref(),
            &rendition.recipe.file,
        )
        .await
        {
            Ok(Some(generation))
                if crate::dv_refit_serving::digest_bytes(&generation.digest) == Some(digest) =>
            {
                Some(generation)
            }
            Ok(_) => return (Some(Outcome::Failed(Failure::Stream(
                "the rendition's generated HDR10+ scan is no longer current; it needs a new generation identity".into()
            ))), None),
            Err(error) => return (Some(Outcome::Failed(Failure::Stream(
                format!("reading the rendition's generated HDR10+ scan: {error}")
            ))), None),
        },
        None => None,
    };
    let generation = Generation {
        hdr10plus_copy,
        hdr10plus: hdr10plus_carriage(&shared, &rendition, &retirement),
        plan: rendition.plan.clone(),
        index: rendition.index.clone(),
        landing_clock: landing_probe.map(|probe| {
            landing_clock(
                Arc::clone(&rendition),
                shared.runtime_cache.clone(),
                probe,
                retirement.clone(),
            )
        }),
        encoded_frame_ticks: rendition
            .recipe
            .encoding
            .as_ref()
            .map(|encoding| encoding.grid.denominator),
        encoded_video_origin: {
            #[cfg(target_os = "linux")]
            {
                rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .filter(|encoding| encoding.dv_runtime.is_some())
                    .map(|encoding| {
                        plurx_core::transcode::vod_reconstructed_video_origin(
                            encoding.grid,
                            rendition.plan.entry(at).expect("spawn entry").start_ticks
                                / u64::from(encoding.grid.denominator),
                        )
                        .expect("independently validated reconstructed video origin")
                    })
            }
            #[cfg(not(target_os = "linux"))]
            {
                None
            }
        },
        encoded_audio_anchor: rendition
            .recipe
            .encoding
            .as_ref()
            .filter(|encoding| !encoding.is_source_copy())
            .map(|_| {
                let start = rendition.plan.entry(at).expect("spawn entry").start_ticks as f64
                    / f64::from(rendition.timescale);
                plurx_core::transcode::vod_audio_anchor(start)
            }),
        source_audio: rendition
            .recipe
            .encoding
            .as_ref()
            .and_then(|encoding| encoding.shared_audio.as_ref())
            .and_then(plurx_core::transcode::VodSharedAudioRecipe::source_copy)
            .cloned(),
        identity,
        start_entry: at,
        policy: rendition.policy,
        parser_input_bytes: match (&rendition.index, rendition.recipe.encoding.as_ref()) {
            (None, Some(encoding)) => plurx_core::vod_generation::encoded_parser_input_bytes(
                &rendition.plan,
                encoding.plan.options().video_bitrate_kbps,
                encoding.plan.options().audio_bitrate_kbps,
            ),
            _ => plurx_core::vod_generation::copy_parser_input_bytes(&rendition.plan),
        },
        // The recipe's own answer, which is also the answer the index this
        // generation is matched against was built with — they share one
        // `CopyVideoOptions`, so they cannot disagree.
        convert_dolby_vision: rendition.recipe.video.converts_dolby_vision(),
        dv_refit,
        retain_hevc_parameter_sets: rendition.recipe.video.retains_hevc_parameter_sets(),
    };
    let sink = RenditionSink {
        shared: Arc::clone(&shared),
        rendition: Arc::clone(&rendition),
        epoch,
        retirement,
    };
    let completion = DeferredCompletionSink::new(&sink);
    let outcome = match verified_eof {
        Some(eof) => {
            vodgen::run_with_verified_input(src, generation, &completion, &rendition.key, &eof)
                .await
        }
        None => vodgen::run(src, generation, &completion, &rendition.key).await,
    };
    let completed = completion.completed.load(Acquire);
    let all_fresh = completion.all_fresh();
    (Some(outcome), completed.then_some((sink, all_fresh)))
}

/// Why this generation's muxer init cannot serve a recipe planned from a v3
/// copy index, or `None` when it can (or the recipe has no sealed contract).
/// The seal published a video-only init. A muxed generation may add
/// compatible file-type brands when it includes audio.
pub(super) fn sealed_init_refusal(
    recipe: &Recipe,
    index: Option<&FragmentIndex>,
    muxer: &Init,
) -> Option<SealedInitRefusal> {
    let sealed = recipe.copy_index_init_contract.as_deref()?;
    let Some(index) = index else {
        return Some(SealedInitRefusal::Unverifiable(
            "the recipe names a sealed init contract but carries no index".to_owned(),
        ));
    };
    let mut served = muxer.clone();
    if let Err(error) = crate::copy_normalization::normalize_init(&mut served, &index.promotion) {
        return Some(SealedInitRefusal::Unverifiable(format!(
            "this engine's init cannot be promoted with the sealed inputs: {error}"
        )));
    }
    let exact = match plurx_core::fmp4::copy_video_init_contract_sha256(&served) {
        Ok(digest) => digest,
        Err(error) => {
            return Some(SealedInitRefusal::Unverifiable(format!(
                "this engine's promoted init does not have a valid video contract: {error}"
            )));
        }
    };
    if exact == sealed {
        return None;
    }
    // Keep the persisted digest byte-exact. Only the muxed output can use
    // the companion digest, which removes audio-added brands and still
    // checks the same video sample descriptions, track defaults and timing.
    if !recipe.audio_excluded
        && served
            .tracks
            .iter()
            .any(|track| track.kind == plurx_core::fmp4::TrackKind::Audio)
        && plurx_core::fmp4::copy_video_companion_init_sha256(&served)
            .is_ok_and(|digest| digest == sealed)
    {
        return None;
    }
    Some(SealedInitRefusal::Mismatch(format!(
        "this engine's promoted init has contract {exact}, and the index was sealed with {sealed}"
    )))
}

/// Why a generation does not serve its v3 recipe. Either way the generation
/// fails and this process plans the title from its next index.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum SealedInitRefusal {
    /// The init was promoted and its contract is not the sealed one. This is
    /// the one refusal that is evidence about the variant, so it alone is
    /// reported to the Analysis worker.
    Mismatch(String),
    /// No contract could be computed to compare: the promotion failed, or
    /// the recipe lost its index. Nothing is known about the variant, so
    /// nothing is reported and no head is touched.
    Unverifiable(String),
}
impl SealedInitRefusal {
    pub(super) fn reason(&self) -> &str {
        match self {
            Self::Mismatch(reason) | Self::Unverifiable(reason) => reason,
        }
    }
}

/// Tell the Analysis worker which head a mismatched sealed init was planned
/// from. This path cannot claim; the worker decides whether the variant or
/// only this node's engine is at fault, and quarantines only the former.
fn report_sealed_init(shared: &Shared, recipe: &Recipe) {
    let Some(registry) = shared.copy_analysis.get() else {
        return;
    };
    let defect = recipe
        .cluster_cache_key
        .as_deref()
        .and_then(crate::copy_index_v3::sealed_init_defect);
    if let Some(defect) = defect {
        registry.notify_defect(defect);
    }
}

/// The identity half of a pre-read generation. `false` means the generation
/// is over (drift handled or failure recorded) and the caller must return.
pub(super) async fn establish_or_verify(
    shared: &Shared,
    rendition: &Arc<Rendition>,
    muxer: &Init,
    epoch: u64,
) -> Result<(), Outcome> {
    // Hold publication ownership while identity and init are written. The
    // exact byte reservations below may evict other idle cache entries.
    let _cache_pin = crate::playback_cache::pin(rendition.dir.path())
        .map_err(|error| Outcome::Failed(Failure::Sink(error)))?;
    if !recipe_engine_is_current(&rendition.recipe).await {
        return Err(Outcome::Failed(Failure::EngineChanged(
            "the immutable media engine changed before init publication".to_owned(),
        )));
    }
    let resume_work = rendition.resume_preparation_for_epoch(epoch);
    // A v3 copy index promises the init its seal published. Checked against
    // this generation's own muxer init before any identity or init is
    // established or written, so an engine that emits another init serves
    // nothing from this plan.
    if let Some(refused) = sealed_init_refusal(&rendition.recipe, rendition.index.as_ref(), muxer) {
        if resume_work.is_none() {
            if let Some(key) = rendition.recipe.cluster_cache_key.as_deref() {
                crate::copy_index_v3::refuse_on_this_engine(key);
            }
            if matches!(refused, SealedInitRefusal::Mismatch(_)) {
                report_sealed_init(shared, &rendition.recipe);
            }
        }
        let refused = refused.reason().to_owned();
        tracing::warn!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            file_id = rendition.recipe.file.id,
            "{refused}; discarding this generation"
        );
        return Err(Outcome::Failed(Failure::SealedInit(refused)));
    }
    #[cfg(unix)]
    let prepared_truehd = rendition.recipe.prepared_truehd();
    #[cfg(unix)]
    if let Some(prepared) = prepared_truehd {
        if muxer.bytes != prepared.reader.init().bytes {
            return Err(Outcome::Failed(Failure::Stream(
                "prepared TrueHD init differs from its witness".into(),
            )));
        }
    }
    #[cfg(unix)]
    let verify_shared_audio = prepared_truehd.is_none();
    #[cfg(not(unix))]
    let verify_shared_audio = true;
    if let Some(audio) = rendition
        .recipe
        .encoding
        .as_ref()
        .and_then(|encoding| encoding.shared_audio.as_ref())
        .filter(|_| verify_shared_audio)
    {
        if let Err(error) = audio.verify_init(muxer) {
            return Err(Outcome::Failed(Failure::Stream(format!(
                "shared soundtrack init: {error}"
            ))));
        }
    }
    if let Some(work) = resume_work.as_ref() {
        if !work.accepts_consumers(rendition, &shared.pool).await || !work.is_live() {
            work.cancel();
            return Err(Outcome::Failed(Failure::Sink(
                io::ErrorKind::NotFound.into(),
            )));
        }
    }
    let charge_init = |bytes: usize| {
        if let Some(work) = resume_work.as_ref() {
            if !work.charge(bytes as u64) {
                work.cancel();
                return Err(Outcome::Failed(Failure::Sink(
                    io::ErrorKind::NotFound.into(),
                )));
            }
        }
        Ok(())
    };
    let served = {
        let mut state = rendition.identity.lock().await;
        match &state.identity {
            Some(identity) => match identity.served_init_for(muxer) {
                Ok(served) => {
                    charge_init(served.bytes.len())?;
                    served
                }
                Err(refused) => {
                    if matches!(refused, InitRefused::PromotionDrift { .. }) {
                        tracing::error!(
                            target: "plurxd::vodserve",
                            rendition = %rendition.key,
                            "promotion is no longer a pure function of stored inputs: {refused}"
                        );
                    }
                    drop(state);
                    return Err(Outcome::Failed(Failure::InitDrift(refused.to_string())));
                }
            },
            None => {
                let identity = match InitIdentity::establish(
                    muxer,
                    rendition
                        .index
                        .as_ref()
                        .map(|index| index.promotion.clone())
                        .unwrap_or_default(),
                ) {
                    Ok(identity) => identity,
                    Err(error) => {
                        drop(state);
                        return Err(Outcome::Failed(Failure::Stream(format!(
                            "establishing the init identity: {error}"
                        ))));
                    }
                };
                let served = identity
                    .served_init_for(muxer)
                    .expect("an identity just established from this muxer init serves it");
                charge_init(served.bytes.len())?;
                if let Err(error) = store_identity_observed(
                    &rendition.identity_path(),
                    &identity,
                    rendition.private_storage.as_ref(),
                    Some(&rendition.dir),
                    resume_work.as_deref(),
                )
                .await
                {
                    tracing::warn!(
                        target: "plurxd::vodserve",
                        rendition = %rendition.key,
                        "persisting identity.json: {error}"
                    );
                    #[cfg(unix)]
                    let finite = rendition.dir.is_finite();
                    #[cfg(not(unix))]
                    let finite = false;
                    if let Some(work) = resume_work.as_ref() {
                        work.cancel();
                        return Err(Outcome::Failed(Failure::Sink(error)));
                    } else if rendition.private_storage.is_some() || finite {
                        rendition.revoke_preparation();
                        drop(state);
                        return Err(Outcome::Failed(Failure::Sink(error)));
                    }
                }
                *state = IdentityState {
                    identity: Some(identity),
                    from_disk: false,
                };
                served
            }
        }
    };
    let pending = if let Some(storage) = rendition.private_storage.as_ref() {
        match storage.begin(served.bytes.len() as u64) {
            Some(pending) => Some(pending),
            None => {
                rendition.revoke_preparation();
                return Err(Outcome::Failed(Failure::Sink(
                    io::ErrorKind::OutOfMemory.into(),
                )));
            }
        }
    } else {
        None
    };
    let write = if let Some(work) = resume_work.as_ref() {
        if !work.accepts_consumers(rendition, &shared.pool).await || !work.is_live() {
            work.cancel();
            return Err(Outcome::Failed(Failure::Sink(
                io::ErrorKind::NotFound.into(),
            )));
        }
        rendition
            .dir
            .write_init_without_eviction(&served.bytes)
            .await
    } else {
        rendition.dir.write_init(&served.bytes).await
    };
    write.map_err(|error| Outcome::Failed(Failure::Sink(error)))?;
    if let Some(pending) = pending {
        pending.commit(false);
    }
    rendition.clear_demand(INIT_DEMAND_INDEX);
    rendition.init_notify.notify_waiters();
    Ok(())
}

/// What a generation's ending means for the rendition.
pub(super) async fn on_generation_end(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    outcome: Outcome,
    epoch: u64,
    at: u32,
) {
    if let Some(work) = rendition.resume_preparation_for_epoch(epoch) {
        work.cancel();
        rendition.kick();
        return;
    }
    if rendition.cancelled_preparation_epoch.load(Acquire) == epoch.saturating_add(1) {
        // Background cancellation is not a foreground producer verdict. The
        // key/readers fence refuses to terminate an epoch acquired by a live
        // reader; its existing driver owns subsequent reconciliation.
        super::copy_preparation::fence_cancelled_epoch(shared, rendition, epoch).await;
        rendition.kick();
        return;
    }
    if rendition.closed.load(Relaxed) {
        return;
    }
    if rendition.gen_epoch.load(Relaxed) != epoch {
        // The driver already killed or replaced this generation on purpose;
        // its ending carries no verdict.
        return;
    }
    let _ = rendition.marker_prewarm_generation.compare_exchange(
        epoch.saturating_add(1),
        0,
        AcqRel,
        Acquire,
    );
    match outcome {
        Outcome::Failed(Failure::InitDrift(cause)) => {
            on_init_drift(shared, rendition, cause).await;
        }
        Outcome::Failed(Failure::Sink(error)) if quality_reservations_unknown(&error) => {
            // Unknown is not a verdict on the rendition. Nothing was
            // published, the producer is reaped, and the next demand respawns
            // and asks the Store again.
            tracing::warn!(
                target: "plurxd::vodserve",
                rendition = %rendition.key,
                "holding publication because continuous dependencies are unknown: {error}"
            );
        }
        Outcome::Failed(failure @ Failure::Unplaced { transient, .. }) => {
            record_unplaced(
                shared,
                rendition,
                at,
                describe_failure(&failure),
                !transient,
            );
        }
        Outcome::Failed(failure) => {
            record_failure(
                shared,
                rendition,
                classify_failure(&failure),
                describe_failure(&failure),
            );
        }
        Outcome::Ran { produced_through } => {
            let last = rendition.plan.len().saturating_sub(1) as u32;
            let finished = produced_through == Some(last) || {
                let manifest = rendition.manifest.lock().await;
                !manifest.is_empty() && manifest.next_gap(0).is_none()
            };
            #[cfg(target_os = "linux")]
            let planned_window = rendition
                .recipe
                .encoding
                .as_ref()
                .is_some_and(|encoding| encoding.dv_runtime.is_some())
                && produced_through.is_some();
            #[cfg(not(target_os = "linux"))]
            let planned_window = false;
            if !finished && !planned_window && shared.pool.blocked_on(&rendition.key).is_some() {
                // The producer died on its own with somebody mid-wait: the
                // typed refusal is the truth (plan §2.3 outcome 3).
                record_failure(
                    shared,
                    rendition,
                    crate::playback_control::ProducerDecisionReason::PartialSuccessExit,
                    format!("producer exited early (produced through {produced_through:?})"),
                );
            } else {
                tracing::debug!(
                    target: "plurxd::vodserve",
                    rendition = %rendition.key,
                    "generation ended (produced through {produced_through:?})"
                );
            }
        }
    }
    rendition.kick();
}

/// The §5 mismatch arm: an adopted identity that this pipeline no longer
/// reproduces, with nothing admitted, purges to planned-only and establishes
/// fresh on the next spawn. Anything else is real drift and fails typed.
pub(super) async fn on_init_drift(shared: &Arc<Shared>, rendition: &Arc<Rendition>, cause: String) {
    let from_disk = rendition.identity.lock().await.from_disk;
    let admitted = rendition.manifest.lock().await.is_admitted();
    if from_disk && !admitted {
        let Ok(gate) = shared.rendition_build_gate(&rendition.key) else {
            return;
        };
        let _dependency_guard = gate.lock_owned().await;
        let dependencies = shared
            .store
            .quality_reserved_intervals(&rendition.key)
            .await;
        if !matches!(dependencies, Ok(ref intervals) if intervals.is_empty()) {
            record_failure(
                shared,
                rendition,
                crate::playback_control::ProducerDecisionReason::RenditionInitChanged,
                format!("retaining reserved or unverified media after init drift: {cause}"),
            );
            return;
        }
        {
            let mut manifest = rendition.manifest.lock().await;
            let freed = rendition.dir.purge(&mut manifest).await;
            rendition.free_unadmitted(shared, freed.bytes);
            if let Some(error) = freed.error {
                tracing::warn!(
                    target: "plurxd::vodserve",
                    rendition = %rendition.key,
                    "purging after adopted-identity drift: {error}"
                );
            }
        }
        let _ = tokio::fs::remove_file(rendition.identity_path()).await;
        *rendition.identity.lock().await = IdentityState::default();
        tracing::info!(
            target: "plurxd::vodserve",
            rendition = %rendition.key,
            "adopted identity no longer matches this pipeline; purged to \
             planned-only to establish fresh: {cause}"
        );
        return;
    }
    // The mismatch is local to this immutable rendition. It refuses further
    // publication under the playlist identity the client already holds, but
    // it is not evidence that the process-wide engine baseline moved.
    record_failure(
        shared,
        rendition,
        crate::playback_control::ProducerDecisionReason::RenditionInitChanged,
        cause,
    );
}

pub(super) fn record_failure(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    decision: crate::playback_control::ProducerDecisionReason,
    cause: String,
) {
    if let Some(encoding) = &rendition.recipe.encoding {
        encoding.reset_active_production(rendition.gen_epoch.load(Relaxed), false);
    }
    tracing::warn!(
        target: "plurxd::vodserve",
        rendition = %rendition.key,
        decision = decision.status(),
        "producer failed: {cause}"
    );
    {
        // First failure wins. A publication fence records the cause — the
        // source moved, the engine moved — and the generation it stops then
        // ends with a *consequence*: the sink refused the bytes, the pipe
        // closed. Overwriting would file the consequence as the diagnosis and
        // publish a class that names the wrong subsystem.
        let mut failed = rendition.failed.lock().expect("failed lock");
        if failed.is_none() {
            *failed = Some(RenditionFailure {
                decision,
                cause: cause.clone(),
            });
        }
    }
    shared.pool.fail(&rendition.key, &cause);
    // Init waiters block on their own Notify, not the wait pool — without
    // this, a GET waiting for `init.mp4` sleeps its whole budget to learn
    // what every segment waiter was told immediately.
    rendition.init_notify.notify_waiters();
    // And wake the driver, whose only remaining job for this rendition is to
    // reclaim the producer. Without it the first reclaiming pass waits for the
    // next maintenance tick's `kick_all`, so a failure recorded a moment after
    // one tick leaves a doomed ffmpeg holding a codec session for the whole
    // interval. This is a `notify_one` on the rendition's own wake, so it
    // cannot outlive the driver task or wake anything else.
    rendition.kick();
}

/// Record that no generation can be placed at start entry `at`, and fail the
/// GETs waiting on it. The rendition itself stays healthy.
///
/// `durable` keeps the refusal for the rendition's life, because the same
/// seek lands on the same bytes and the same time. A refusal whose landing
/// time was never measured is not kept: the next demand at the entry tries
/// again rather than inheriting a probe's one bad moment.
pub(super) fn record_unplaced(
    shared: &Arc<Shared>,
    rendition: &Arc<Rendition>,
    at: u32,
    cause: String,
    durable: bool,
) {
    tracing::warn!(
        target: "plurxd::vodserve",
        rendition = %rendition.key,
        decision = crate::playback_control::ProducerDecisionReason::MediaLandingFailed.status(),
        start_entry = at,
        "producer failed at this start entry: {cause}"
    );
    if durable {
        rendition
            .unplaced
            .lock()
            .expect("unplaced lock")
            .entry(at)
            .or_insert_with(|| cause.clone());
    }
    fail_unplaced_waiters(shared, rendition, at, &cause);
    // Other demand may be waiting behind this one.
    rendition.kick();
}

/// Wake every GET that only a generation started at `at` could serve: the
/// entry itself and the audio-tail entries that follow it.
fn fail_unplaced_waiters(shared: &Arc<Shared>, rendition: &Rendition, at: u32, cause: &str) {
    let served = rendition
        .plan
        .entries
        .iter()
        .skip_while(|entry| entry.index < at)
        .enumerate()
        .take_while(|(offset, entry)| *offset == 0 || entry.kind == PlanEntryKind::AudioTail)
        .map(|(_, entry)| entry.index);
    for index in served {
        shared.pool.expire_entry(
            &rendition.key,
            index,
            WaitOutcome::ProducerFailed(cause.to_owned()),
        );
    }
}

/// One recorded rendition failure: what a client can act on, and what an
/// operator reads.
#[derive(Debug, Clone)]
pub(super) struct RenditionFailure {
    /// The bounded class, in the same vocabulary rolling delivery publishes.
    /// This is what becomes `DeliveryView::producer_decision`, and through it
    /// a `terminal` or `retry_resource` action the clients already handle.
    pub(super) decision: crate::playback_control::ProducerDecisionReason,
    /// The sentence. Never parsed, only shown.
    pub(super) cause: String,
}

/// Classify one generation outcome.
///
/// `Stream` is genuinely the reader failing on the producer's output, which is
/// what `ReaderFailed` already names on the rolling side; the other two have
/// no rolling equivalent, because nothing rolling lands fragments at planned
/// film times or writes through an immutable sink.
pub(super) fn classify_failure(
    failure: &Failure,
) -> crate::playback_control::ProducerDecisionReason {
    use crate::playback_control::ProducerDecisionReason as Reason;
    match failure {
        // Handled before this point by `on_init_drift`; classified here so the
        // match stays exhaustive rather than defaulting a new variant, and
        // with the same local class that path records.
        Failure::InitDrift(_) => Reason::RenditionInitChanged,
        Failure::EngineChanged(_) => Reason::EngineChanged,
        // Local to this rendition's plan, not a process-wide engine verdict:
        // the reopened session plans from another index.
        Failure::SealedInit(_) => Reason::RenditionInitChanged,
        Failure::Landing(_) | Failure::Unplaced { .. } => Reason::MediaLandingFailed,
        // The producer emitted more than its own recipe permits.
        Failure::Stream(_) | Failure::MemoryBound { .. } => Reason::ReaderFailed,
        Failure::Sink(_) => Reason::ProducerWriteFailed,
    }
}

pub(super) fn describe_failure(failure: &Failure) -> String {
    match failure {
        Failure::InitDrift(why) => format!("init drift: {why}"),
        Failure::EngineChanged(why) => format!("engine changed: {why}"),
        Failure::SealedInit(why) => format!("copy index v3 sealed init: {why}"),
        Failure::Landing(why) | Failure::Unplaced { why, .. } => format!("landing failed: {why}"),
        Failure::Stream(why) => format!("stream failed: {why}"),
        Failure::Sink(error) => format!("sink refused: {error}"),
        Failure::MemoryBound {
            partition,
            held,
            bound,
        } => format!("memory bound: {partition} would hold {held} of {bound} bytes"),
    }
}

/// The film-indexed sink one generation writes through: publication under the
/// manifest lock, the node-wide counter, the wait pool, the slot's progress,
/// and the driver's wake, in that order.
pub(super) struct RenditionSink {
    pub(super) shared: Arc<Shared>,
    pub(super) rendition: Arc<Rendition>,
    /// The generation epoch this sink was built for. A write from a stale
    /// epoch — a killed generation's queued materialize landing after a
    /// Restart — is refused under the manifest lock: letting it through would
    /// advance the NEW producer's belief with the OLD generation's progress
    /// (one spurious kill of the healthy replacement) and, worse, let a dead
    /// generation keep writing bytes under the replacement's feet.
    pub(super) epoch: u64,
    pub(super) retirement: tokio_util::sync::CancellationToken,
}

/// Assign the successful publication a monotonic identity and, only when the
/// scheduler currently attributes work to marker prewarm, credit that exact
/// identity to the active playback ledgers. The caller holds `manifest`, so a
/// landing observation cannot interleave between publication and provenance.
pub(super) fn clear_marker_prewarm_dispatch(rendition: &Rendition) {
    *rendition
        .marker_prewarm_dispatch
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    rendition.active_marker_prewarms.store(0, Release);
}

pub(super) async fn credit_marker_prewarm_publication(
    rendition: &Rendition,
    producer_epoch: u64,
    entry: u32,
) -> u64 {
    let publication = rendition
        .publication_serial
        .fetch_add(1, Relaxed)
        .saturating_add(1);
    if let Some(version) = rendition
        .publication_versions
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_mut(entry as usize)
    {
        *version = Some(publication);
    }
    if rendition.active_marker_prewarms.load(Acquire) == 0 {
        return publication;
    }
    let attribution = {
        let mut dispatch = rendition
            .marker_prewarm_dispatch
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let attribution = dispatch.as_ref().and_then(|dispatch| {
            (dispatch.producer_epoch == producer_epoch
                && entry >= dispatch.candidate.target_entry
                && entry <= dispatch.candidate.window_end_entry)
                .then(|| (dispatch.candidate, dispatch.owners.clone()))
        });
        if dispatch.as_ref().is_some_and(|dispatch| {
            dispatch.producer_epoch != producer_epoch
                || entry >= dispatch.candidate.window_end_entry
        }) {
            *dispatch = None;
            rendition.active_marker_prewarms.store(0, Release);
        }
        attribution
    };
    let Some((candidate, owners)) = attribution else {
        return publication;
    };
    for owner in owners {
        owner
            .ledger
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .credit_dispatched(candidate, owner.record_nonce, entry, publication);
    }
    publication
}

/// Whether any continuous-quality ledger can name this rendition. The
/// reservation publisher verifies every reserved video interval against a
/// continuous AVC High recipe without input audio and every AAC interval
/// against a shared-soundtrack recipe before committing it, and a rendition
/// key hashes its recipe, so a copy remux or an ordinary transcode can never
/// carry a pin. Those publish without a Store round trip.
pub(super) fn quality_reservations_possible(recipe: &Recipe) -> bool {
    recipe.encoding.as_ref().is_some_and(|encoding| {
        encoding.shared_audio.is_some()
            || (!encoding.plan.options().input_has_audio
                && encoding.plan.options().video_sample_envelope
                    == plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50)
    })
}

const QUALITY_RESERVATION_LOOKUP_ATTEMPTS: u32 = 3;

/// The sink could not learn a continuous rendition's reserved intervals.
/// Carried inside the sink's `io::Error` so the generation's end can tell it
/// from a real write fault.
#[derive(Debug)]
struct QualityReservationsUnknown(String);

impl std::fmt::Display for QualityReservationsUnknown {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "reserved media verification unavailable: {}", self.0)
    }
}

impl std::error::Error for QualityReservationsUnknown {}

pub(super) fn quality_reservations_unknown_error(cause: String) -> io::Error {
    io::Error::other(QualityReservationsUnknown(cause))
}

pub(super) fn quality_reservations_unknown(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<QualityReservationsUnknown>())
}

/// A cached publication is traversed, never replaced: its bytes must still be
/// exactly the manifest's, and any reservation must match them.
pub(super) async fn verify_retained_publication(
    path: &Path,
    plan: &plurx_core::segplan::SegmentPlan,
    entry: u32,
    expected: u64,
    dependencies: &[plurx_core::playback::continuous_quality::QualityInterval],
) -> io::Result<()> {
    let cached = super::vod_serve_serve::read_quality_artifact(
        path,
        expected.min(plurx_core::playback::continuous_quality::MAX_QUALITY_PINNED_BYTES),
    )
    .await
    .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if cached.len() as u64 != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "reserved artifact differs from its manifest",
        ));
    }
    verify_reserved_publication(plan, entry, &cached, dependencies)
}

/// An already reserved URI cannot acquire different bytes on regeneration.
/// The caller holds the same exact-key gate as reservation and eviction.
pub(super) fn verify_reserved_publication(
    plan: &plurx_core::segplan::SegmentPlan,
    entry: u32,
    bytes: &[u8],
    dependencies: &[plurx_core::playback::continuous_quality::QualityInterval],
) -> io::Result<()> {
    let planned = plan.entry(entry).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "publication is outside the media plan",
        )
    })?;
    for dependency in dependencies {
        if !dependency.valid() || dependency.timescale != plan.timescale {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "reserved media clock is unverifiable",
            ));
        }
        if dependency.from_tick < planned.end_ticks()
            && planned.start_ticks < dependency.through_tick
            && (dependency.from_tick != planned.start_ticks
                || dependency.through_tick != planned.end_ticks()
                || !dependency.matches_bytes(bytes))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "regenerated media differs from its reserved immutable artifact",
            ));
        }
    }
    Ok(())
}

/// The pipe writer reports the verified trailer without taking publication
/// locks. Its existing owner applies the completion metadata after confirmed
/// reap, so temporary contention cannot lose proof or hold encoder admission.
pub(super) struct DeferredCompletionSink<'a> {
    sink: &'a RenditionSink,
    pub(super) completed: AtomicBool,
    materialized: AtomicBool,
    replayed: AtomicBool,
}

impl<'a> DeferredCompletionSink<'a> {
    fn all_fresh(&self) -> bool {
        self.materialized.load(Acquire) && !self.replayed.load(Acquire)
    }

    pub(super) fn new(sink: &'a RenditionSink) -> Self {
        Self {
            sink,
            completed: AtomicBool::new(false),
            materialized: AtomicBool::new(false),
            replayed: AtomicBool::new(false),
        }
    }
}

impl vodgen::Sink for DeferredCompletionSink<'_> {
    async fn completed_output(&self) {
        self.completed.store(true, Release);
    }

    async fn materialize(&self, entry: u32, bytes: Vec<u8>) -> io::Result<()> {
        let fresh = self.sink.materialize_observed(entry, bytes).await?;
        self.materialized.store(true, Release);
        if !fresh {
            self.replayed.store(true, Release);
        }
        Ok(())
    }
}

impl RenditionSink {
    /// Retirement can hold a publication gate while joining this writer.
    /// Abandon a queued lock acquisition when that exact generation retires,
    /// but never cancel directory writes or their accounting after acquisition.
    async fn publication_lock<T>(
        &self,
        lock: impl std::future::Future<Output = T>,
    ) -> io::Result<T> {
        tokio::select! {
            biased;
            _ = self.retirement.cancelled() => Err(io::ErrorKind::NotFound.into()),
            guard = lock => Ok(guard),
        }
    }

    /// The exact-key gate plus every reserved interval of this rendition.
    ///
    /// Only continuous renditions ask the Store. An unanswered lookup is
    /// retried with the gate released, so reservation and eviction are never
    /// queued behind an unavailable Store; if it stays unanswered the
    /// publication is refused as unknown. That is the safe direction: an
    /// unverified regeneration could replace bytes a client already
    /// scheduled, while holding only delays a fragment the next generation
    /// retries. It never retires the rendition.
    async fn reserved_dependencies(
        &self,
    ) -> io::Result<(
        super::shared::RenditionBuildGuard,
        Vec<plurx_core::playback::continuous_quality::QualityInterval>,
    )> {
        if !quality_reservations_possible(&self.rendition.recipe) {
            let guard = self
                .publication_lock(
                    self.shared
                        .rendition_build_gate(&self.rendition.key)
                        .map_err(io::Error::other)?
                        .lock_owned(),
                )
                .await?;
            return Ok((guard, Vec::new()));
        }
        let mut cause = String::new();
        for attempt in 0..QUALITY_RESERVATION_LOOKUP_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(Duration::from_millis(250 << (attempt - 1))).await;
            }
            if self.rendition.closed.load(Relaxed)
                || self.rendition.gen_epoch.load(Relaxed) != self.epoch
            {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            let guard = self
                .publication_lock(
                    self.shared
                        .rendition_build_gate(&self.rendition.key)
                        .map_err(io::Error::other)?
                        .lock_owned(),
                )
                .await?;
            match tokio::time::timeout(
                Duration::from_secs(1),
                self.shared
                    .store
                    .quality_reserved_intervals(&self.rendition.key),
            )
            .await
            {
                Ok(Ok(dependencies)) => return Ok((guard, dependencies)),
                Ok(Err(error)) => cause = error.to_string(),
                Err(_) => cause = "the Store did not answer within one second".to_owned(),
            }
        }
        Err(quality_reservations_unknown_error(cause))
    }
}

impl vodgen::Sink for RenditionSink {
    async fn completed_output(&self) {
        self.completed_output_accepted().await;
    }

    async fn materialize(&self, entry: u32, bytes: Vec<u8>) -> io::Result<()> {
        self.materialize_observed(entry, bytes).await.map(|_| ())
    }
}

impl RenditionSink {
    /// Whether the exact completion callback admitted its engine and source.
    async fn completed_output_accepted(&self) -> bool {
        if self
            .rendition
            .resume_preparation_for_epoch(self.epoch)
            .is_some()
        {
            return false;
        }
        if !recipe_engine_is_current(&self.rendition.recipe).await {
            return false;
        }
        let manifest = self.rendition.manifest.lock().await;
        // Only vodgen's verified normal trailer reaches this callback. The
        // driver may already have retired an all-done child, but that cannot
        // invalidate its successfully published bytes. The observer still
        // checks the original Sink epoch; mixed/repeated writes lose proof.
        if !self.rendition.closed.load(Relaxed)
            && self.rendition.source.as_ref().held_unchanged().await
        {
            let mut measurement = self
                .rendition
                .output_measurement
                .lock()
                .expect("output measurement lock");
            measurement.complete(
                self.epoch,
                !manifest.is_empty() && manifest.next_gap(0).is_none(),
            );
            if let Some(rates) = measurement.complete_rates() {
                tracing::debug!(target: "plurxd::vodserve",
                    output_identity = %hex::encode(rates.identity),
                    wire_bytes = rates.wire_bytes, duration_micros = rates.duration_micros,
                    average_bps = rates.average_bps, rfc_peak_bps = rates.rfc_peak_bps,
                    segment_burst_bps = rates.segment_burst_bps,
                    "complete full-mux VOD measurement; retained wire consumer not issued");
            }
            drop(measurement);
            drop(manifest);
            super::retained::RetainedArtifactRegistry::offer(&self.shared, &self.rendition);
            true
        } else {
            false
        }
    }
    async fn materialize_observed(&self, entry: u32, bytes: Vec<u8>) -> io::Result<bool> {
        let resume_work = self.rendition.resume_preparation_for_epoch(self.epoch);
        if let Some(work) = resume_work.as_ref() {
            if !work.permits_entry(entry)
                || !work
                    .accepts_consumers(&self.rendition, &self.shared.pool)
                    .await
            {
                work.cancel();
                return Err(io::ErrorKind::NotFound.into());
            }
        }
        // Pin the exact entry before the optimistic presence check. A driver
        // may otherwise evict it while engine validation awaits, turning a
        // retained replay into a fresh write with no allocation grant.
        let _entry_pin = crate::playback_cache::pin(
            &self
                .rendition
                .dir
                .path()
                .join(segment_name(u64::from(entry))),
        )?;
        // Reserve before publication/dependency locks: making room can retire
        // a different rendition through the same locking protocol.
        let already_present = self
            .publication_lock(self.rendition.manifest.lock())
            .await?
            .state(entry)
            .is_some_and(|state| state.is_materialized());
        self.shared
            .hooks
            .get()
            .after_cache_presence_observed()
            .await;
        #[cfg(unix)]
        let finite_output = self.rendition.dir.is_finite();
        #[cfg(not(unix))]
        let finite_output = false;
        let len = bytes.len() as u64;
        let reservation = if already_present || finite_output {
            None
        } else {
            // Cache reservation may evict another rendition. Refuse bytes
            // outside this work's cap before asking it to free any space.
            if let Some(work) = resume_work.as_ref() {
                if !work
                    .accepts_consumers(&self.rendition, &self.shared.pool)
                    .await
                    || self.shared.working_set.load(Relaxed).saturating_add(len)
                        > self.rendition.working_set_budget
                    || !work.charge(len)
                {
                    work.cancel();
                    return Err(io::ErrorKind::NotFound.into());
                }
            }
            if resume_work.is_some() {
                crate::playback_cache::reserve_without_eviction(self.rendition.dir.path(), len)
                    .await?
            } else {
                crate::playback_cache::reserve(self.rendition.dir.path(), len).await?
            }
        };
        if self.rendition.closed.load(Relaxed) {
            // The quiet teardown: `NotFound` is how vodgen learns the session
            // ended normally rather than faulted.
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        // Delivered, not yet published: what an expired deadline needs to
        // tell a stuck publication from a producer that never got here.
        self.rendition.note_fragment_received(self.epoch, entry);
        // Both fences record their own class before returning. vodgen sees
        // only an `io::Error` and wraps it as `Failure::Sink`, which would
        // otherwise be classified `producer_write_failed` — a sink fault,
        // which is not what happened. `record_failure` is first-wins, so the
        // class recorded here survives the generation ending underneath it.
        if let Some(drift) = self.rendition.source.as_ref().held_drift().await {
            // The sentence names what was observed, not what was concluded.
            // "source changed" alone was a confident claim about a thing that
            // may not have happened: the same refusal covers a rewritten
            // source, an inode whose metadata moved without its bytes, and an
            // `fstat` that failed outright. A viewer sees a refusal either
            // way; an operator now sees which one, and a failing CI lane says
            // which field moved instead of leaving it to be guessed at.
            let cause = format!("source changed before fragment publication: {drift}");
            record_failure(
                &self.shared,
                &self.rendition,
                crate::playback_control::ProducerDecisionReason::SourceChanged,
                cause.clone(),
            );
            return Err(io::Error::new(io::ErrorKind::InvalidData, cause));
        }
        if !recipe_engine_is_current(&self.rendition.recipe).await {
            let cause = "immutable media engine changed before fragment publication".to_owned();
            record_failure(
                &self.shared,
                &self.rendition,
                crate::playback_control::ProducerDecisionReason::EngineChanged,
                cause.clone(),
            );
            return Err(io::Error::new(io::ErrorKind::InvalidData, cause));
        }
        if self
            .rendition
            .recipe
            .encoding
            .as_ref()
            .is_some_and(|encoding| {
                encoding.continuous_object_fits(&self.rendition.plan, entry, bytes.len() as u64)
                    == Some(false)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "continuous object exceeds its advertised container-inclusive delivery budget",
            ));
        }
        let (dependency_guard, dependencies) = self.reserved_dependencies().await?;
        let retained = {
            let manifest = self
                .publication_lock(self.rendition.manifest.lock())
                .await?;
            if self.rendition.gen_epoch.load(Relaxed) != self.epoch {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            manifest
                .state(entry)
                .filter(|state| state.is_materialized())
                .map(|state| state.bytes())
        };
        // A completed URI may already be in an HTTP client's hands before its
        // Scheduled acknowledgement pins the bytes. Publication, not that
        // later acknowledgement, makes the cached artifact immutable.
        let retain_published = retained.is_some();
        if retain_published {
            // A restarted encoder can use different rate-control history.
            // Traverse the original publication instead of replacing it.
            let expected = retained.expect("materialized published interval");
            verify_retained_publication(
                &self
                    .rendition
                    .dir
                    .path()
                    .join(segment_name(u64::from(entry))),
                &self.rendition.plan,
                entry,
                expected,
                &dependencies,
            )
            .await?;
        } else {
            verify_reserved_publication(&self.rendition.plan, entry, &bytes, &dependencies)?;
        }
        if self.rendition.source.as_ref().held_and_changed().await {
            let cause = "source changed while verifying reserved media".to_owned();
            record_failure(
                &self.shared,
                &self.rendition,
                crate::playback_control::ProducerDecisionReason::SourceChanged,
                cause.clone(),
            );
            return Err(io::Error::new(io::ErrorKind::InvalidData, cause));
        }
        if retain_published {
            {
                let _manifest = self
                    .publication_lock(self.rendition.manifest.lock())
                    .await?;
                if self.rendition.gen_epoch.load(Relaxed) != self.epoch {
                    return Err(io::Error::from(io::ErrorKind::NotFound));
                }
                self.rendition.clear_demand(entry);
            }
            drop(dependency_guard);
            // This is process progress through existing bytes, not a fresh
            // publication, working-set charge or marker-prewarm credit.
            self.rendition.slot.produced(entry).await;
            self.shared.pool.satisfy(&self.rendition.key, entry);
            self.rendition.kick();
            return Ok(false);
        }
        let digest: [u8; 32] = Sha256::digest(&bytes).into();
        let init = self
            .publication_lock(self.rendition.identity.lock())
            .await?
            .identity
            .clone();
        // Only ordinary output stages outside the manifest. The registered
        // writer still owns the reservation and temporary until the current
        // generation grants publication under the manifest below.
        #[cfg(unix)]
        let (bytes, reservation, staged) =
            if self.rendition.private_storage.is_none() && !finite_output {
                let staged = self
                    .rendition
                    .dir
                    .stage_ordinary_segment(entry, bytes, reservation)
                    .await?;
                self.shared.hooks.get().before_ordinary_materialize().await;
                (None, None, Some(staged))
            } else {
                (Some(bytes), reservation, None)
            };
        #[cfg(not(unix))]
        let bytes = Some(bytes);
        {
            // The attachment path takes the reader lock before the
            // manifest. Recheck the exact consumer before publication.
            let preparation_readers = if resume_work.is_some() {
                Some(self.publication_lock(self.rendition.readers.lock()).await?)
            } else {
                None
            };
            let mut manifest = self
                .publication_lock(self.rendition.manifest.lock())
                .await?;
            // Checked under the manifest lock, so a driver bumping the epoch
            // cannot interleave between the check and publication.
            if self.rendition.gen_epoch.load(Relaxed) != self.epoch {
                return Err(io::Error::from(io::ErrorKind::NotFound));
            }
            let before = manifest.state(entry).map(|s| s.bytes()).unwrap_or(0);
            if let Some(work) = resume_work.as_ref() {
                if !work.accepts_current_consumers(
                    preparation_readers
                        .as_deref()
                        .expect("resume reader snapshot"),
                    &self.rendition,
                    &self.shared.pool,
                ) || self.shared.working_set.load(Relaxed).saturating_add(len)
                    > self.rendition.working_set_budget
                    || !work.is_live()
                {
                    work.cancel();
                    return Err(io::ErrorKind::NotFound.into());
                }
            }
            drop(preparation_readers);
            let preparation = self.rendition.preparation();
            let pending = if let Some(storage) = self.rendition.private_storage.as_ref() {
                if before != 0 || manifest.is_admitted() {
                    self.rendition.revoke_preparation();
                    return Err(io::ErrorKind::InvalidData.into());
                }
                match storage.begin(len) {
                    Some(pending) => Some(pending),
                    None => {
                        self.rendition.revoke_preparation();
                        return Err(io::ErrorKind::OutOfMemory.into());
                    }
                }
            } else {
                None
            };
            if let Some(bytes) = bytes {
                if pending.is_some() {
                    self.shared.hooks.get().before_private_materialize().await;
                } else {
                    self.shared.hooks.get().before_ordinary_materialize().await;
                }
                self.rendition
                    .dir
                    .materialize_owned(&mut manifest, entry, bytes, now_ms(), reservation)
                    .await?;
            } else {
                #[cfg(unix)]
                staged
                    .expect("ordinary output staged before publication")
                    .publish(&mut manifest, now_ms())
                    .await?;
            }
            let publication =
                credit_marker_prewarm_publication(&self.rendition, self.epoch, entry).await;
            if let Some(init) = init.as_ref() {
                self.rendition
                    .output_measurement
                    .lock()
                    .expect("output measurement lock")
                    .observe(
                        &self.rendition,
                        init,
                        self.epoch,
                        entry,
                        output_measurement::ObservedOutputMember {
                            bytes: len,
                            digest,
                            publication,
                        },
                    );
            }
            // Publication and provenance linearize under the same manifest
            // lock. A skip can therefore observe neither fact or both, never
            // real prewarm bytes with a missing credit.
            if !manifest.is_admitted() && self.rendition.private_storage.is_none() {
                sub_saturating(&self.shared.working_set, before);
                self.shared.working_set.fetch_add(len, Relaxed);
            }
            if let Some(pending) = pending {
                pending.commit(true);
            }
            if resume_work.is_none()
                && manifest.next_gap(0).is_none()
                && self.rendition.private_storage.is_none()
            {
                self.shared.try_admit(&self.rendition, &mut manifest).await;
            }
            if let Some(preparation) = preparation {
                preparation.progress.notify_waiters();
            }
            // Measurement and the forward-only private cursor linearize with
            // this fresh verified publication, never with a retained replay.
            if let (Some(encoding), Some(planned)) = (
                &self.rendition.recipe.encoding,
                self.rendition.plan.entry(entry),
            ) {
                use plurx_core::segplan::PlanEntryKind;
                if planned.kind == PlanEntryKind::Video
                    || (planned.kind == PlanEntryKind::AudioTail && encoding.shared_audio.is_some())
                {
                    encoding.note_active_segment(
                        self.epoch,
                        entry,
                        ticks_to_ms(planned.end_ticks(), self.rendition.timescale),
                    );
                }
            }
            self.rendition.clear_demand(entry);
        }
        drop(dependency_guard);
        self.rendition.slot.produced(entry).await;
        self.shared.pool.satisfy(&self.rendition.key, entry);
        self.rendition.kick();
        Ok(true)
    }
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

#[cfg(test)]
mod writer_supervision_tests {
    #[cfg(unix)]
    #[test]
    fn ordinary_staging_keeps_cached_reads_open_and_discards_a_retired_write() {
        use super::*;
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .expect("single-worker runtime")
            .block_on(async {
                let base = crate::test_tempdir().expect("ordinary staging fixture");
                let serve = super::super::tests::bare_serve(base.path());
                let rendition = super::super::tests::synthetic_rendition(base.path()).await;
                let sink = RenditionSink {
                    shared: Arc::clone(&serve.shared),
                    rendition: Arc::clone(&rendition),
                    epoch: 0,
                    retirement: tokio_util::sync::CancellationToken::new(),
                };
                let cached = b"previously published member";
                sink.materialize_observed(0, cached.to_vec())
                    .await
                    .expect("cached member");
                let pause = serve
                    .shared
                    .test_hooks()
                    .ordinary_materialize
                    .arm("ordinary publication awaits its manifest permit");
                let continuation =
                    tokio::spawn(async move { sink.materialize_observed(1, vec![1; 4096]).await });
                let writer = pause.reached().await;
                {
                    let manifest = rendition
                        .manifest
                        .try_lock()
                        .expect("the bulk write must not lock out ready readers");
                    assert!(manifest.state(0).expect("cached entry").is_materialized());
                    assert_eq!(
                        tokio::time::timeout(
                            Duration::from_secs(5),
                            tokio::fs::read(rendition.dir.path().join(segment_name(0))),
                        )
                        .await
                        .expect("cached read must acquire the only blocking worker")
                        .expect("read cached member"),
                        cached
                    );
                    rendition.gen_epoch.fetch_add(1, Relaxed);
                }
                writer.release();
                let error = continuation
                    .await
                    .expect("continuation task")
                    .expect_err("retired generation must not publish");
                assert_eq!(error.kind(), io::ErrorKind::NotFound);
                rendition.dir.join_writes().await.expect("discard joined");
                let manifest = rendition.manifest.lock().await;
                assert!(!manifest
                    .state(1)
                    .expect("unpublished entry")
                    .is_materialized());
                let mut files = tokio::fs::read_dir(rendition.dir.path())
                    .await
                    .expect("rendition files");
                while let Some(file) = files.next_entry().await.expect("directory entry") {
                    assert_eq!(file.file_name(), std::ffi::OsStr::new(&segment_name(0)));
                }
            });
    }

    #[tokio::test]
    async fn retained_replay_pins_presence_across_working_set_pressure() {
        use super::*;
        let base = crate::test_tempdir().expect("replay race");
        let serve = super::super::tests::bare_serve(base.path());
        let budget = crate::playback_cache::PlaybackCacheBudget::new(
            Arc::clone(&serve.shared.store),
            vec![base.path().to_path_buf()],
        );
        budget.configure_for_test(64 << 10);
        let rendition = super::super::tests::synthetic_rendition(base.path()).await;
        let sink = RenditionSink {
            shared: Arc::clone(&serve.shared),
            rendition: Arc::clone(&rendition),
            epoch: 0,
            retirement: tokio_util::sync::CancellationToken::new(),
        };
        let original = b"immutable retained bytes";
        assert!(sink
            .materialize_observed(0, original.to_vec())
            .await
            .expect("fresh write"));
        let pause = serve
            .shared
            .test_hooks()
            .cache_presence
            .arm("replay observed existing member");
        let replay =
            tokio::spawn(
                async move { sink.materialize_observed(0, b"replacement".to_vec()).await },
            );
        let held = pause.reached().await;
        let charged = serve.shared.working_set.load(Relaxed);
        {
            let mut manifest = rendition.manifest.lock().await;
            let freed = rendition
                .dir
                .make_room(&mut manifest, &[], original.len() as u64)
                .await
                .expect("pressure");
            assert_eq!(
                freed.bytes, 0,
                "presence pin must defeat working-set eviction"
            );
        }
        assert_eq!(
            tokio::fs::read(rendition.dir.path().join(segment_name(0)))
                .await
                .expect("original"),
            original
        );
        drop(held);
        assert!(!replay
            .await
            .expect("replay task")
            .expect("retained traversal"));
        assert_eq!(serve.shared.working_set.load(Relaxed), charged);
    }

    #[tokio::test]
    async fn deferred_replay_keeps_original_bytes_without_fresh_receipt_authority() {
        use super::*;
        use crate::vodgen::Sink;
        let base = crate::test_tempdir().expect("deferred replay fixture");
        let serve = super::super::tests::bare_serve(base.path());
        let rendition = super::super::tests::synthetic_rendition(base.path()).await;
        let sink = RenditionSink {
            shared: Arc::clone(&serve.shared),
            rendition: Arc::clone(&rendition),
            epoch: rendition.gen_epoch.load(Relaxed),
            retirement: tokio_util::sync::CancellationToken::new(),
        };
        let fresh = DeferredCompletionSink::new(&sink);
        let original = b"immutable-original-window";
        fresh
            .materialize(0, original.to_vec())
            .await
            .expect("fresh publication");
        fresh.completed_output().await;
        assert!(fresh.completed.load(Acquire));
        assert!(
            fresh.all_fresh(),
            "fresh accepted bytes may support their own receipt"
        );
        let charged = serve.shared.working_set.load(Relaxed);
        let serial = rendition.publication_serial.load(Relaxed);
        let replay = DeferredCompletionSink::new(&sink);
        replay
            .materialize(0, b"different-new-encoder-window".to_vec())
            .await
            .expect("valid retained traversal");
        replay.completed_output().await;
        assert!(
            replay.completed.load(Acquire),
            "a trailer alone also occurs on replay"
        );
        assert!(
            !replay.all_fresh(),
            "retained bytes cannot inherit the new encoder window receipt"
        );
        assert_eq!(
            tokio::fs::read(rendition.dir.path().join(segment_name(0)))
                .await
                .expect("retained bytes"),
            original
        );
        assert_eq!(serve.shared.working_set.load(Relaxed), charged);
        assert_eq!(rendition.publication_serial.load(Relaxed), serial);
    }

    #[tokio::test]
    async fn a_panicked_generation_writer_is_reported_and_a_clean_end_is_not() {
        let reported = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (sender, panicked) = tokio::sync::oneshot::channel::<()>();
        let writer = tokio::spawn(async move {
            let _sender = sender;
            panic!("writer fixture panics");
        });
        let seen = std::sync::Arc::clone(&reported);
        super::on_writer_panic(panicked, move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
        assert!(writer.await.expect_err("actual task panicked").is_panic());
        assert_eq!(reported.load(std::sync::atomic::Ordering::SeqCst), 1);
        let (sender, clean) = tokio::sync::oneshot::channel();
        let writer = tokio::spawn(async move { sender.send(()).expect("observer alive") });
        let seen = std::sync::Arc::clone(&reported);
        super::on_writer_panic(clean, move || {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
        writer.await.expect("clean task joined");
        assert_eq!(reported.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
