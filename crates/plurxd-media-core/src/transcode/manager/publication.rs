use super::*;

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct RollingHdr10PictureConstraints {
    pub(super) soundtrack_bps: u64,
    pub(super) hevc_level_idc: Option<u8>,
    in_band: bool,
    producer_attempt: u64,
}

#[cfg(target_os = "linux")]
const NATIVE_FEL_TARGET_LOST: &str = "native splice lost the unpublished target";

/// Whether a rolling FEL render of `samples` pictures can finish before the
/// served frontier reaches its segment. `frames_ahead` counts the sealed
/// ordinary pictures between the frontier and the target, which a viewer at
/// normal speed plays first. Without a measured render cost yet, the
/// candidate renders: its own cost is the first measurement.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn native_fel_render_fits(
    grid: plurx_core::transcode::VodFrameGrid,
    per_sample: Option<Duration>,
    samples: u64,
    frames_ahead: u64,
) -> bool {
    let Some(per_sample) = per_sample else {
        return true;
    };
    let needed = per_sample.as_nanos().saturating_mul(u128::from(samples));
    let lead = u128::from(frames_ahead)
        .saturating_mul(u128::from(grid.denominator))
        .saturating_mul(1_000_000_000)
        / u128::from(grid.numerator.max(1));
    needed <= lead
}

/// Prefer the latest candidate that fits and has an ordinary successor
/// in hand. A longer segment can need more render time than its extra lead.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn newest_fitting_native_fel_candidate<T: Copy>(
    pending: &[(u64, T)],
    fits: &impl Fn(&(u64, T)) -> bool,
) -> Option<(u64, T)> {
    pending
        .windows(2)
        .rev()
        .find(|pair| pair[0].0.checked_add(1) == Some(pair[1].0) && fits(&pair[0]))
        .map(|pair| pair[0])
}

#[cfg(target_os = "linux")]
async fn verified_native_fel_eof(
    session: &Session,
    attempt: u64,
    index: u64,
) -> Result<bool, String> {
    let Ok(index) = i64::try_from(index) else {
        return Ok(false);
    };
    let end_ms = {
        let clock = session.publication.lock().await;
        match clock.staged_eof {
            Some((last, end_ms)) if clock.staged_attempt == Some(attempt) && last == index => {
                end_ms
            }
            _ => return Ok(false),
        }
    };
    // The actor only verifies duration after the exact child exited
    // successfully and its copy reader flushed the complete playlist.
    let Some(snapshot) = session.control.snapshot().await else {
        return Ok(false);
    };
    let producer = snapshot.producer_control;
    if snapshot.terminal.is_some()
        || snapshot.delivery.producer_attempt != attempt
        || producer.completion_attempt != Some(attempt)
    {
        return Ok(false);
    }
    if !producer.verified_completion_matches(attempt, index, end_ms) {
        return Err("native splice EOF does not match a verified producer completion".into());
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
async fn wait_for_native_fel_target_loss(
    session: &Session,
    split: &crate::copyseg::NativeSplitInventory,
    attempt: u64,
    index: u64,
    cancellation: &tokio_util::sync::CancellationToken,
    rolling_deadline: Option<tokio::time::Instant>,
    return_verified: bool,
) -> &'static str {
    let budget_elapsed = async {
        match rolling_deadline {
            Some(deadline) => tokio::time::sleep_until(deadline).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::pin!(budget_elapsed);
    loop {
        let changed = split.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let unpublished = session
            .publication
            .lock()
            .await
            .served
            .as_ref()
            .is_some_and(|served| {
                served.producer_attempt == attempt
                    && !served.end_list
                    && u64::try_from(served.last_segment).is_ok_and(|last| last < index)
            });
        if !unpublished
            || session.control.is_retired()
            || session.failed.load(Acquire)
            || session.replacing_child.load(Acquire)
            || session.control.current_producer_attempt() != attempt
            || split.active_ids().is_none()
        {
            break NATIVE_FEL_TARGET_LOST;
        }
        tokio::select! {
            () = cancellation.cancelled() => break "native splice render cancelled",
            () = changed => (),
            () = &mut budget_elapsed => break "native splice candidate budget expired",
            // The served frontier does not wake `changed`: this tick also
            // rechecks it. A return verified before rendering stays verified
            // after the producer ends, so only an unstaged return is lost
            // with the producer.
            ended = async {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if return_verified {
                    return None;
                }
                session.published_producer_ended_before(
                    attempt, Instant::now() + Duration::from_secs(1),
                ).await
            } => {
                if ended.is_some() {
                    break "native splice has no remaining ordinary return";
                }
            }
        }
    }
}

impl TranscodeManager {
    /// Admit one publication against serving authority. A refusal here is
    /// the fence's alone, so it carries the generation this node last held
    /// authority under for a buffered response to wait after.
    fn admit_publication(&self) -> Result<u64, MediaResponsePublicationRejection> {
        self.serving_authority
            .admit_or_outage_baseline()
            .map_err(
                |baseline| MediaResponsePublicationRejection::AuthorityLost {
                    admitted_generation: baseline,
                },
            )
    }

    /// Admit a fully prepared response against the exact owner that resolved
    /// its bytes. The registry identity is checked on both sides of actor
    /// admission so a replacement cannot take the reusable session id during
    /// the await and receive its predecessor's response.
    pub async fn authorize_response_publication(
        self: &Arc<Self>,
        session_id: &str,
        owner: &MediaResponseOwner,
        publication: MediaResponsePublication,
        deadline: Instant,
    ) -> Result<MediaResponseAuthorization, MediaResponsePublicationRejection> {
        let response_admission_at = Instant::now();
        if tokio::time::Instant::now().into_std() >= deadline {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        let release_gate = self
            .session_adoption_gate(session_id)
            .ok_or(MediaResponsePublicationRejection::StateChanged)?;
        if release_gate.released.load(Acquire) {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        let admitted_serving_generation = self.admit_publication()?;
        // Two separate refusals: losing serving authority is the one a
        // buffered response may wait out; a released session never is.
        macro_rules! require_publication_authority {
            () => {
                if !self.publication_authority_is_current(admitted_serving_generation) {
                    return Err(MediaResponsePublicationRejection::AuthorityLost {
                        admitted_generation: admitted_serving_generation,
                    });
                }
                if release_gate.released.load(Acquire) {
                    return Err(MediaResponsePublicationRejection::StateChanged);
                }
            };
        }
        if let MediaResponseOwnerKind::Rolling {
            session,
            producer_attempt,
        } = &owner.0
        {
            require_publication_authority!();
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(session_id)
            .cloned();
            require_publication_authority!();
            if !current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                let object = publication.rolling_object();
                let promised_object = matches!(
                    object,
                    crate::playback_control::RollingResponseObject::InitializationSegment
                        | crate::playback_control::RollingResponseObject::MediaSegment
                        | crate::playback_control::RollingResponseObject::ByteRange
                        | crate::playback_control::RollingResponseObject::NotModified
                        | crate::playback_control::RollingResponseObject::RangeNotSatisfiable
                );
                if promised_object
                    && matches!(
                        publication.binding,
                        MediaResponsePublicationBinding::AttemptMedia
                    )
                    && self
                        .retired_object_is_current(
                            session_id,
                            session,
                            *producer_attempt,
                            publication.object_name.as_deref(),
                        )
                        .await
                {
                    return Ok(MediaResponseAuthorization {
                        session_id: session_id.to_owned(),
                        owner: owner.clone(),
                        release_gate: Arc::clone(&release_gate),
                        admitted_serving_generation,
                        kind: publication.kind,
                        object_name: publication.object_name,
                        rolling_generation_metadata_fingerprint: None,
                        scratch_pin: None,
                    });
                }
                return Err(MediaResponsePublicationRejection::OwnerGone);
            }
            if !session.actor_managed_response_publication {
                if session.control.current_producer_attempt() != *producer_attempt
                    || session.control.is_retired()
                {
                    return Err(MediaResponsePublicationRejection::StateChanged);
                }
                require_publication_authority!();
                return Ok(MediaResponseAuthorization {
                    session_id: session_id.to_owned(),
                    owner: owner.clone(),
                    release_gate: Arc::clone(&release_gate),
                    admitted_serving_generation,
                    kind: publication.kind,
                    object_name: publication.object_name,
                    rolling_generation_metadata_fingerprint: None,
                    scratch_pin: None,
                });
            }
            // Keep all actor-managed publication calls for this Session
            // behind the exact first-media handoff. This is per generation,
            // not the global registry lock: a concurrent second response
            // cannot emit while the actor has closed prepublication but its
            // lifetime-ownership handoff is not yet process-locally visible.
            require_publication_authority!();
            let _response_transition = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                session.response_publication_transition.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?;
            require_publication_authority!();
            require_publication_authority!();
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(session_id)
            .cloned();
            require_publication_authority!();
            if !current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                return Err(MediaResponsePublicationRejection::OwnerGone);
            }
            if session.control.is_retired() {
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            let object = publication.rolling_object();
            let media_segment_index = publication.rolling_media_segment_index(object);
            let mut rolling_generation_metadata_fingerprint = None;
            let actor_publication = match publication.binding {
                MediaResponsePublicationBinding::GenerationMetadata => {
                    let frozen = session
                        .frozen_presentation
                        .as_ref()
                        .ok_or(MediaResponsePublicationRejection::StateChanged)?;
                    if frozen
                        .sealed_stable_master_contract
                        .as_ref()
                        .is_some_and(|sealed| sealed == &frozen.contract_fingerprint)
                    {
                        rolling_generation_metadata_fingerprint =
                            frozen.sealed_stable_master_contract.clone();
                        crate::playback_control::RollingResponsePublication::generation_metadata(
                            object,
                            frozen.contract_fingerprint.clone(),
                        )
                    } else {
                        crate::playback_control::RollingResponsePublication::attempt_media(
                            object,
                            *producer_attempt,
                            media_segment_index,
                        )
                    }
                }
                MediaResponsePublicationBinding::AttemptMedia => {
                    crate::playback_control::RollingResponsePublication::attempt_media(
                        object,
                        *producer_attempt,
                        media_segment_index,
                    )
                }
                MediaResponsePublicationBinding::AttemptStatus => {
                    crate::playback_control::RollingResponsePublication::attempt_status(
                        object,
                        *producer_attempt,
                    )
                }
                MediaResponsePublicationBinding::ProtocolOnly => {
                    crate::playback_control::RollingResponsePublication::protocol_only(
                        object,
                        *producer_attempt,
                    )
                }
            };
            let attempt_media_publication = matches!(
                &actor_publication.binding,
                crate::playback_control::RollingResponsePublicationBinding::AttemptMedia { .. }
            );
            if attempt_media_publication
                && session.actor_prepublication_producer.load(Acquire)
                && matches!(&session.kind, SessionKind::Copy { .. })
            {
                match validate_copy_init_before_publication(session, *producer_attempt, deadline)
                    .await
                {
                    Ok(layout) => {
                        let description_count = match layout {
                            plurx_core::fmp4::HevcSampleEntryLayout::NotHevc => 0,
                            plurx_core::fmp4::HevcSampleEntryLayout::Single => 1,
                            plurx_core::fmp4::HevcSampleEntryLayout::Multiple { count } => count,
                        };
                        tracing::info!(
                            target: "plurxd::transcode",
                            session = %session_log_id(session_id),
                            file_id = session.file_id,
                            start_seconds = session.start_seconds,
                            producer_attempt,
                            description_count,
                            build = self.build_label,
                            "validated copy init before first media handoff"
                        );
                    }
                    Err(CopyInitValidationError::StateChanged) => {
                        return Err(MediaResponsePublicationRejection::StateChanged);
                    }
                    Err(CopyInitValidationError::Invalid(reason)) => {
                        let failure = format!("copy output validation failed: {reason}");
                        fail_prepublication_transaction(session, failure.clone()).await;
                        return Err(MediaResponsePublicationRejection::ProducerEnded(failure));
                    }
                }
                require_publication_authority!();
            }
            let (actor_handoff, first_media_applied) = if attempt_media_publication
                && session.actor_prepublication_producer.load(Acquire)
            {
                require_publication_authority!();
                let Some((handoff, applied)) =
                    begin_first_media_publication_handoff_before(session, session_id, deadline)
                        .await
                else {
                    return Err(MediaResponsePublicationRejection::StateChanged);
                };
                require_publication_authority!();
                (Some(handoff), Some(applied))
            } else {
                (None, None)
            };
            require_publication_authority!();
            let actor_authorization = session
                .control
                .authorize_response_publication(actor_publication, actor_handoff, deadline)
                .await;
            let actor_authorization = match actor_authorization {
                Ok(authorization) => authorization,
                Err(_) => {
                    // Authorization is the final byte-publication fence. Only
                    // after it rejects may a second exact actor snapshot
                    // classify an already-open numeric segment as beyond the
                    // immutable retained frontier. This preserves the typed
                    // ProducerEnded response without a stale pre-check ever
                    // replacing actor authorization.
                    if attempt_media_publication {
                        if let Some(requested_segment) = media_segment_index {
                            require_publication_authority!();
                            if let Some((PlaylistError::ProducerEnded(reason), published_segment)) =
                                session
                                    .published_producer_ended_before(*producer_attempt, deadline)
                                    .await
                            {
                                require_publication_authority!();
                                if producer_request_beyond_frontier(
                                    Some(requested_segment),
                                    published_segment,
                                ) {
                                    let current = tokio::time::timeout_at(
                                        tokio::time::Instant::from_std(deadline),
                                        self.sessions.lock(),
                                    )
                                    .await
                                    .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
                                    .get(session_id)
                                    .cloned();
                                    require_publication_authority!();
                                    if !current
                                        .as_ref()
                                        .is_some_and(|current| Arc::ptr_eq(current, session))
                                    {
                                        return Err(MediaResponsePublicationRejection::OwnerGone);
                                    }
                                    return Err(MediaResponsePublicationRejection::ProducerEnded(
                                        reason,
                                    ));
                                }
                            }
                        }
                    }
                    return Err(MediaResponsePublicationRejection::StateChanged);
                }
            };
            require_publication_authority!();
            if actor_authorization.first_producer_media_publication {
                let Some(applied) = first_media_applied else {
                    return Err(MediaResponsePublicationRejection::StateChanged);
                };
                require_publication_authority!();
                if !tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), applied)
                    .await
                    .ok()
                    .and_then(Result::ok)
                    .unwrap_or(false)
                {
                    return Err(MediaResponsePublicationRejection::StateChanged);
                }
                require_publication_authority!();
            }
            if attempt_media_publication && session.actor_prepublication_producer.load(Acquire) {
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            if attempt_media_publication && session.actor_managed_prepublication_process {
                loop {
                    if session.first_media_handoff_applied.load(Acquire) {
                        break;
                    }
                    let applied = session.first_media_handoff_notify.notified();
                    if session.first_media_handoff_applied.load(Acquire) {
                        break;
                    }
                    require_publication_authority!();
                    if tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), applied)
                        .await
                        .is_err()
                    {
                        return Err(MediaResponsePublicationRejection::StateChanged);
                    }
                    require_publication_authority!();
                }
            }
            require_publication_authority!();
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(session_id)
            .cloned();
            require_publication_authority!();
            if !current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                return Err(MediaResponsePublicationRejection::OwnerGone);
            }
            #[cfg(target_os = "linux")]
            let core_copy_playlist = session.selected_core_copy;
            #[cfg(not(target_os = "linux"))]
            let core_copy_playlist = false;
            if object == crate::playback_control::RollingResponseObject::VideoMediaPlaylist
                && !core_copy_playlist
                && {
                    require_publication_authority!();
                    !tokio::time::timeout_at(
                        tokio::time::Instant::from_std(deadline),
                        session.publish_compatibility_playlist(*producer_attempt, deadline),
                    )
                    .await
                    .unwrap_or(false)
                }
            {
                require_publication_authority!();
                fail_prepublication_transaction(
                    session,
                    "actor-authorized playlist could not enter the exact compatibility attempt"
                        .to_owned(),
                )
                .await;
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            require_publication_authority!();
            if session.control.is_retired() {
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            if actor_authorization.first_producer_media_publication {
                tracing::info!(
                    target: "plurxd::transcode",
                    session = %session_log_id(session_id),
                    producer_attempt,
                    phase = "first_response_admission",
                    elapsed_ms = response_admission_at.elapsed().as_millis() as u64,
                    "playback startup phase completed"
                );
            }
            return Ok(MediaResponseAuthorization {
                session_id: session_id.to_owned(),
                owner: owner.clone(),
                release_gate: Arc::clone(&release_gate),
                admitted_serving_generation,
                kind: publication.kind,
                object_name: publication.object_name,
                rolling_generation_metadata_fingerprint,
                scratch_pin: None,
            });
        }

        let MediaResponseOwnerKind::Vod(vod_owner) = &owner.0 else {
            unreachable!("rolling response owner returned above")
        };
        require_publication_authority!();
        self.hooks.get().after_vod_publication_admission().await;
        require_publication_authority!();
        let owner_is_current = match publication.binding {
            MediaResponsePublicationBinding::AttemptStatus => tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.vod
                    .response_status_owner_is_current(session_id, vod_owner),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?,
            MediaResponsePublicationBinding::GenerationMetadata
            | MediaResponsePublicationBinding::AttemptMedia
            | MediaResponsePublicationBinding::ProtocolOnly => tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.vod.response_owner_is_live(session_id, vod_owner),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?,
        };
        require_publication_authority!();
        if !owner_is_current {
            return Err(MediaResponsePublicationRejection::OwnerGone);
        }
        Ok(MediaResponseAuthorization {
            session_id: session_id.to_owned(),
            owner: owner.clone(),
            release_gate,
            admitted_serving_generation,
            kind: publication.kind,
            object_name: publication.object_name,
            rolling_generation_metadata_fingerprint: None,
            scratch_pin: None,
        })
    }

    /// Fence a bodyless startup/failure response against the exact Session
    /// that classified it. A retryable 503 is actor-authorized protocol state;
    /// a final 502 is bound to the exact Session's first-writer failure cell.
    /// A true no-actor 404 has no owner and never enters this path.
    pub async fn authorize_playlist_error_publication(
        self: &Arc<Self>,
        session_id: &str,
        owner: &MediaResponseOwner,
        error: &PlaylistError,
        deadline: Instant,
    ) -> Result<(), MediaResponsePublicationRejection> {
        if self.session_release_is_active(session_id) {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        let admitted_serving_generation = self.admit_publication()?;
        macro_rules! require_error_authority {
            () => {
                if !self.publication_authority_is_current(admitted_serving_generation) {
                    return Err(MediaResponsePublicationRejection::AuthorityLost {
                        admitted_generation: admitted_serving_generation,
                    });
                }
                if self.session_release_is_active(session_id) {
                    return Err(MediaResponsePublicationRejection::StateChanged);
                }
            };
        }
        let MediaResponseOwnerKind::Rolling {
            session,
            producer_attempt,
        } = &owner.0
        else {
            return Err(MediaResponsePublicationRejection::OwnerGone);
        };
        require_error_authority!();
        let current = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.sessions.lock(),
        )
        .await
        .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
        .get(session_id)
        .cloned();
        require_error_authority!();
        let exact_current = current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, session));
        let retired_integrity_owner =
            current.is_none() && session.owns_retired_cache_integrity_failure(error);
        if !exact_current && !retired_integrity_owner {
            return Err(MediaResponsePublicationRejection::OwnerGone);
        }
        let authorized = match error {
            PlaylistError::StartupTimedOut(_) if session.actor_managed_response_publication => {
                let publication = MediaResponsePublication::protocol_only("playlist-error");
                require_error_authority!();
                let authorized = session
                    .control
                    .authorize_response_publication(
                        crate::playback_control::RollingResponsePublication::protocol_only(
                            publication.rolling_object(),
                            *producer_attempt,
                        ),
                        None,
                        deadline,
                    )
                    .await
                    .is_ok();
                require_error_authority!();
                authorized
            }
            PlaylistError::StartupTimedOut(_) => {
                session.control.current_producer_attempt() == *producer_attempt
                    && !session.control.is_retired()
            }
            PlaylistError::ProducerEnded(reason)
                if session.actor_managed_prepublication_process =>
            {
                require_error_authority!();
                let actor_failure = session
                    .published_producer_ended_before(*producer_attempt, deadline)
                    .await;
                require_error_authority!();
                let matches_actor = actor_failure.as_ref().is_some_and(|(actor_error, _)| {
                    matches!(actor_error, PlaylistError::ProducerEnded(actor_reason) if actor_reason == reason)
                });
                if !matches_actor {
                    // C5: no published media, so the published-producer
                    // proof cannot exist. The exact attempt's own
                    // pre-publication verdict, read from one coherent actor
                    // snapshot, is the proof instead. The actor refuses every
                    // response authorization once that verdict is terminal
                    // (`DecisionCommitted`), so this bodyless 502 is the
                    // verdict's own report, bound to the same attempt.
                    let outcome = session
                        .prepublication_attempt_outcome_before(*producer_attempt, deadline)
                        .await;
                    require_error_authority!();
                    matches!(
                        outcome,
                        crate::playback_control::PrepublicationAttemptOutcome::Failed(actor_reason)
                            if actor_reason == *reason
                    )
                } else {
                    session
                        .control
                        .authorize_response_publication(
                            crate::playback_control::RollingResponsePublication::attempt_status(
                                // This actor-owned verdict describes the
                                // rendition producer, whether the triggering
                                // request was a playlist reload or a segment
                                // beyond its frontier. ProtocolResponse is not
                                // a valid attempt-status binding.
                                crate::playback_control::RollingResponseObject::VideoMediaPlaylist,
                                *producer_attempt,
                            ),
                            None,
                            deadline,
                        )
                        .await
                        .is_ok()
                }
            }
            PlaylistError::ProducerEnded(_) => false,
            PlaylistError::ProducerExited(_)
            | PlaylistError::SessionFailed(_)
            | PlaylistError::InsufficientCapacity(_) => {
                session.failed.load(Relaxed) && session.failure_reason() == *error
            }
            PlaylistError::SessionGone => false,
        };
        if !authorized {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        require_error_authority!();
        let current = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.sessions.lock(),
        )
        .await
        .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
        .get(session_id)
        .cloned();
        require_error_authority!();
        let exact_current = current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, session));
        let retired_integrity_owner =
            current.is_none() && session.owns_retired_cache_integrity_failure(error);
        if !self.publication_authority_is_current(admitted_serving_generation) {
            Err(MediaResponsePublicationRejection::AuthorityLost {
                admitted_generation: admitted_serving_generation,
            })
        } else if exact_current || retired_integrity_owner {
            Ok(())
        } else {
            Err(MediaResponsePublicationRejection::OwnerGone)
        }
    }

    /// Consume an exact response authorization at advertised EOF. The token
    /// still carries the owner observed before publication, so completion can
    /// never reconstruct authority from a reusable capability string.
    pub async fn commit_authorized_media(
        self: &Arc<Self>,
        authorization: MediaResponseAuthorization,
        complete_object: bool,
        deadline: Instant,
    ) -> Result<(), MediaResponsePublicationRejection> {
        if tokio::time::Instant::now().into_std() >= deadline {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        let _release_transition = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            Arc::clone(&authorization.release_gate.transition).lock_owned(),
        )
        .await
        .map_err(|_| MediaResponsePublicationRejection::StateChanged)?;
        if authorization.release_gate.released.load(Acquire) {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        let _serving_transition = self
            .serving_authority
            .commit_guard_or_refusal_before(authorization.admitted_serving_generation, deadline)
            .await
            .map_err(|refusal| match refusal {
                crate::serving_fence::CommitGuardRefusal::AuthorityLost => {
                    MediaResponsePublicationRejection::AuthorityLost {
                        admitted_generation: authorization.admitted_serving_generation,
                    }
                }
                crate::serving_fence::CommitGuardRefusal::DeadlinePassed => {
                    MediaResponsePublicationRejection::StateChanged
                }
            })?;
        if let Some(presentation_contract_fingerprint) = authorization
            .rolling_generation_metadata_fingerprint
            .as_deref()
        {
            let MediaResponseOwnerKind::Rolling { session, .. } = &authorization.owner.0 else {
                return Err(MediaResponsePublicationRejection::StateChanged);
            };
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(&authorization.session_id)
            .cloned();
            if !current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                return Err(MediaResponsePublicationRejection::OwnerGone);
            }
            if !session
                .control
                .commit_generation_metadata(
                    presentation_contract_fingerprint,
                    authorization.kind,
                    deadline,
                )
                .await
            {
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(&authorization.session_id)
            .cloned();
            return if current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                Ok(())
            } else {
                Err(MediaResponsePublicationRejection::OwnerGone)
            };
        }
        let committed = self
            .commit_resolved_media_before(
                &authorization.session_id,
                &authorization.owner,
                authorization.kind,
                authorization.object_name.as_deref(),
                complete_object,
                deadline,
            )
            .await;
        if committed {
            Ok(())
        } else {
            Err(self
                .response_publication_rejection(
                    &authorization.session_id,
                    &authorization.owner,
                    deadline,
                )
                .await)
        }
    }

    async fn response_publication_rejection(
        &self,
        session_id: &str,
        owner: &MediaResponseOwner,
        deadline: Instant,
    ) -> MediaResponsePublicationRejection {
        match &owner.0 {
            MediaResponseOwnerKind::Rolling {
                session,
                producer_attempt,
            } => {
                let Ok(current) = tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    self.sessions.lock(),
                )
                .await
                else {
                    return MediaResponsePublicationRejection::StateChanged;
                };
                let current = current.get(session_id).cloned();
                if current
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, session))
                    || self
                        .retired_owner_is_current(session_id, session, *producer_attempt)
                        .await
                {
                    MediaResponsePublicationRejection::StateChanged
                } else {
                    MediaResponsePublicationRejection::OwnerGone
                }
            }
            MediaResponseOwnerKind::Vod(owner) => {
                if tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    self.vod.response_owner_is_live(session_id, owner),
                )
                .await
                .unwrap_or(true)
                {
                    MediaResponsePublicationRejection::StateChanged
                } else {
                    MediaResponsePublicationRejection::OwnerGone
                }
            }
        }
    }

    /// Commit a completed response against its resolved incarnation.
    ///
    /// The rolling actor or immutable registry must still own the capability
    /// when response completion linearizes. Partial objects may renew demand,
    /// but only a complete object moves the consumed frontier.
    #[cfg(test)]
    pub(crate) async fn commit_resolved_media(
        self: &Arc<Self>,
        session_id: &str,
        owner: &MediaResponseOwner,
        kind: &'static str,
        object_name: Option<&str>,
        complete_object: bool,
    ) -> bool {
        self.commit_resolved_media_before(
            session_id,
            owner,
            kind,
            object_name,
            complete_object,
            tokio::time::Instant::now().into_std() + Duration::from_secs(5),
        )
        .await
    }

    async fn commit_resolved_media_before(
        self: &Arc<Self>,
        session_id: &str,
        owner: &MediaResponseOwner,
        kind: &'static str,
        object_name: Option<&str>,
        complete_object: bool,
        deadline: Instant,
    ) -> bool {
        if tokio::time::Instant::now().into_std() >= deadline {
            return false;
        }
        if let MediaResponseOwnerKind::Rolling {
            session,
            producer_attempt,
        } = &owner.0
        {
            if self
                .retired_object_is_current(session_id, session, *producer_attempt, object_name)
                .await
            {
                // Read-only grace never renews a lease or advances a retired
                // delivery frontier. Exact owner validation is the complete
                // commit for these already-promised bytes.
                return true;
            }
            let Ok(current) = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            else {
                return false;
            };
            let current = current.get(session_id).cloned();
            if !current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
            {
                return false;
            }
            let fetched_segment = (complete_object && !kind.starts_with("audio-"))
                .then(|| object_name.and_then(segment_index))
                .flatten();
            let fetched_end_ms = if let Some(index) = fetched_segment {
                let Ok(segments) = tokio::time::timeout_at(
                    tokio::time::Instant::from_std(deadline),
                    session.segments.lock(),
                )
                .await
                else {
                    return false;
                };
                segments.end_ms_of(index)
            } else {
                None
            };
            let media_handoff = fetched_segment.map(|index| {
                self.ensure_flow_worker(session_id, Arc::clone(session));
                session.control.media_commit_handoff(
                    *producer_attempt,
                    index,
                    fetched_end_ms,
                    Arc::clone(&session.compatibility_attempt),
                    Arc::clone(&session.high_segment),
                    Arc::clone(&session.fetched_end_ms),
                )
            });
            if !session
                .control
                .commit_media(
                    kind,
                    *producer_attempt,
                    fetched_segment,
                    fetched_end_ms,
                    media_handoff,
                    deadline,
                )
                .await
            {
                return false;
            }
            if matches!(
                kind,
                "split-video-media-segment" | "split-video-segment-range"
            ) {
                if let Some((split, index)) = session
                    .native_split
                    .as_ref()
                    .zip(fetched_segment.and_then(|index| u64::try_from(index).ok()))
                {
                    split.mark_fel_delivered(index, *producer_attempt);
                }
            }
            if tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                session.hooks.get().after_media_committed(),
            )
            .await
            .is_err()
            {
                return false;
            }
            return true;
        }
        let vod_index = complete_object
            .then(|| object_name.and_then(segment_index))
            .flatten()
            .and_then(|index| u32::try_from(index).ok());
        let MediaResponseOwnerKind::Vod(owner) = &owner.0 else {
            unreachable!("rolling response owner returned above")
        };
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.vod.commit_resolved_media(session_id, owner, vod_index),
        )
        .await
        .unwrap_or(false)
    }

    /// Verify response ownership without renewing the lease or moving the
    /// consumed frontier. This is the publication fence for streamed bodies;
    /// their mutating commit happens only after the advertised bytes reach
    /// EOF, so an abandoned response cannot masquerade as client progress.
    #[allow(dead_code)] // Compatibility/test probe; production uses typed authorization.
    pub(crate) async fn response_owner_is_live(
        &self,
        session_id: &str,
        owner: &MediaResponseOwner,
    ) -> bool {
        if let MediaResponseOwnerKind::Rolling {
            session,
            producer_attempt,
        } = &owner.0
        {
            let current = self.sessions.lock().await.get(session_id).cloned();
            return (current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session))
                && session.control.current_producer_attempt() == *producer_attempt
                && !session.control.is_retired())
                || self
                    .retired_owner_is_current(session_id, session, *producer_attempt)
                    .await;
        }
        let MediaResponseOwnerKind::Vod(owner) = &owner.0 else {
            unreachable!("rolling response owner returned above")
        };
        self.vod.response_owner_is_live(session_id, owner).await
    }

    /// Resolve frozen presentation facts and the exact current attempt owner
    /// within one HTTP classification deadline. Rolling rows/probe JSON are
    /// never re-read after generation creation. A retired-but-still-registered
    /// Session is a current transition, not proof that the reusable id vanished.
    pub async fn hls_presentation_before(
        &self,
        session_id: &str,
        deadline: Instant,
    ) -> HlsPresentationResolution {
        if tokio::time::Instant::now().into_std() >= deadline {
            return HlsPresentationResolution::StateChanged;
        }
        let vod_facts = match tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.vod.hls_facts(session_id),
        )
        .await
        {
            Ok(facts) => facts,
            Err(_) => return HlsPresentationResolution::StateChanged,
        };
        if let Some(facts) = vod_facts {
            let retained_output = facts.response_owner.retained_output_facts();
            let measured_bandwidth =
                retained_output
                    .as_ref()
                    .map(|facts| plurx_core::transcode::OutputBandwidth {
                        average_bps: facts.average_bps,
                        peak_bps: facts.peak_bps,
                    });
            if let Some(encoding) = &facts.encoding {
                let height = encoding.options.target_height;
                let grade = encoding.delivered_output_grade();
                let file = encoded_vod_presentation_file(
                    facts.file,
                    height,
                    grade,
                    Some(encoding.plan.output_contract()),
                );
                let mut codecs = transcoded_hls_codecs_for_plan(&encoding.plan);
                // P81 authoring uses the verified in-band HEVC sample entry.
                // The served init still supplies its complete RFC 6381 value.
                if encoding.preserves_processed_dv() {
                    codecs = codecs.replacen("hvc1", "hev1", 1);
                }
                codecs = audio_delivery_hls_codecs(codecs, facts.audio_delivery.as_ref());
                if file.audio_streams.is_empty() {
                    codecs.truncate(codecs.find(',').unwrap_or(codecs.len()));
                }
                return HlsPresentationResolution::Ready(
                    HlsContext {
                        codec_facts: Some(
                            FrozenHlsCodecFacts::encoded(&encoding.plan)
                                .with_retained_output(retained_output),
                        ),
                        bandwidth: measured_bandwidth
                            .or_else(|| encoding.plan.output_contract().output_bandwidth()),
                        file_id: file.id,
                        start_seconds: 0.0,
                        media_origin_seconds: 0.0,
                        film_zero_seconds: 0,
                        codecs,
                        supplemental_codecs: encoding.processed_dv_supplemental(),
                        frame_rate: Some(
                            f64::from(encoding.grid.numerator)
                                / f64::from(encoding.grid.denominator),
                        ),
                    },
                    file,
                    MediaResponseOwner(MediaResponseOwnerKind::Vod(facts.response_owner)),
                );
            }
            // The VOD registry freezes the file/recipe but does not yet retain
            // raw codec side data. Preserve its existing Dolby/HEVC contract
            // until that registry grows the missing immutable probe fact;
            // rolling generations below never take this mutable-store path.
            let probe_json = match tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.store.get_file_probe_json(facts.file.id),
            )
            .await
            {
                Ok(result) => result.ok().flatten(),
                Err(_) => return HlsPresentationResolution::StateChanged,
            };
            let (codecs, supplemental_codecs) = copied_hls_codecs(
                &facts.file,
                facts.audio_index,
                CopySessionOptions {
                    transcode_audio: facts.aac,
                    preserve_dolby_vision: facts.preserve_dolby_vision,
                    // A converted stream is described by what it produces, not
                    // by the source's ffprobe record: its sample entry is
                    // `hvc1` and its configuration record says profile 8,
                    // while the source's own record says 7. Passing `false`
                    // here would advertise `dvh1.07.06` for that media.
                    convert_dolby_vision: facts.convert_dolby_vision,
                    dual_layer_as_copied: false,
                    hdr10plus_generated: false,
                },
                probe_json.as_deref(),
            );
            let codecs = audio_delivery_hls_codecs(codecs, facts.audio_delivery.as_ref());
            return HlsPresentationResolution::Ready(
                HlsContext {
                    codec_facts: Some(
                        FrozenHlsCodecFacts::audio(
                            facts.audio_delivery.as_ref(),
                            !facts.file.audio_streams.is_empty(),
                            facts.aac,
                        )
                        .with_retained_output(retained_output),
                    ),
                    // The object render's PCM is several times the TrueHD in
                    // the source's container rate; declare what is served.
                    bandwidth: measured_bandwidth.or_else(|| {
                        plurxd_media::hls_codecs::object_render_bandwidth(
                            &facts.file,
                            facts.audio_delivery.as_ref(),
                        )
                    }),
                    file_id: facts.file.id,
                    start_seconds: 0.0,
                    media_origin_seconds: 0.0,
                    film_zero_seconds: 0,
                    codecs,
                    supplemental_codecs,
                    frame_rate: frozen_video_frame_rate(probe_json.as_deref()),
                },
                facts.file,
                MediaResponseOwner(MediaResponseOwnerKind::Vod(facts.response_owner)),
            );
        }
        let session = match tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.sessions.lock(),
        )
        .await
        {
            Ok(sessions) => sessions.get(session_id).cloned(),
            Err(_) => return HlsPresentationResolution::StateChanged,
        };
        let Some(session) = session else {
            return HlsPresentationResolution::Gone;
        };
        if session.failed.load(Relaxed) {
            return HlsPresentationResolution::Failed(PlaylistPublicationError::for_session(
                session.failure_reason(),
                &session,
            ));
        }
        if session.control.is_retired() {
            return HlsPresentationResolution::StateChanged;
        }
        let Some(presentation) = session.frozen_presentation.as_ref().cloned() else {
            return HlsPresentationResolution::StateChanged;
        };
        HlsPresentationResolution::Ready(
            presentation.context,
            presentation.file,
            MediaResponseOwner(MediaResponseOwnerKind::Rolling {
                producer_attempt: session.control.current_producer_attempt(),
                session,
            }),
        )
    }

    /// Resolve immutable presentation facts through an already-fenced
    /// response owner. Rolling failures may retire their actor while the
    /// exact Session remains registered; frozen subtitle metadata must not
    /// turn that typed state into a live-facade 404 before final publication
    /// admission gets to revalidate the owner.
    pub async fn hls_presentation_for_owner_before(
        &self,
        session_id: &str,
        owner: &MediaResponseOwner,
        deadline: Instant,
    ) -> Result<(HlsContext, plurx_core::domain::MediaFile), MediaResponsePublicationRejection>
    {
        if tokio::time::Instant::now().into_std() >= deadline {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        if let MediaResponseOwnerKind::Rolling {
            session,
            producer_attempt,
        } = &owner.0
        {
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(session_id)
            .cloned();
            let exact_live = current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session));
            let exact_retired = self
                .retired_owner_is_current(session_id, session, *producer_attempt)
                .await;
            if !exact_live && !exact_retired {
                return Err(MediaResponsePublicationRejection::OwnerGone);
            }
            if !exact_retired
                && (session.failed.load(Relaxed)
                    || session.control.is_retired()
                    || session.control.current_producer_attempt() != *producer_attempt)
            {
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            let presentation = session
                .frozen_presentation
                .as_ref()
                .cloned()
                .ok_or(MediaResponsePublicationRejection::StateChanged)?;
            return Ok((presentation.context, presentation.file));
        }
        let MediaResponseOwnerKind::Vod(vod_owner) = &owner.0 else {
            unreachable!("rolling response owner returned above")
        };
        if !tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.vod.response_owner_is_live(session_id, vod_owner),
        )
        .await
        .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
        {
            return Err(MediaResponsePublicationRejection::OwnerGone);
        }
        match self.hls_presentation_before(session_id, deadline).await {
            HlsPresentationResolution::Ready(context, file, _) => Ok((context, file)),
            HlsPresentationResolution::Gone => Err(MediaResponsePublicationRejection::OwnerGone),
            HlsPresentationResolution::Failed(_) | HlsPresentationResolution::StateChanged => {
                Err(MediaResponsePublicationRejection::StateChanged)
            }
        }
    }

    /// Read the current media playlist for a session.
    ///
    /// Every terminal cause is named rather than collapsed — see
    /// [`PlaylistError`] for why an anonymous `None` was not survivable
    /// downstream.
    #[cfg(test)]
    pub async fn playlist(self: &Arc<Self>, session_id: &str) -> Result<Vec<u8>, PlaylistError> {
        self.playlist_with_owner(session_id)
            .await
            .map(|(bytes, _)| bytes)
            .map_err(|error| error.error)
    }

    /// Resolve playlist bytes together with the exact rolling attempt that
    /// supplied them. Composite resources such as native subtitle playlists
    /// must carry this owner through their own response commit rather than
    /// reconstructing ownership from a reusable session id afterward.
    #[cfg(test)]
    pub(crate) async fn playlist_with_owner(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Result<(Vec<u8>, MediaResponseOwner), PlaylistPublicationError> {
        self.playlist_with_owner_before(session_id, self.playlist_request_deadline())
            .await
            .map(|(bytes, owner)| (bytes.into_bytes().to_vec(), owner))
    }

    /// One absolute HTTP patience boundary. Reclassification may inspect a
    /// newer attempt, but it must never mint another complete startup budget.
    pub fn playlist_request_deadline(&self) -> Instant {
        tokio::time::Instant::now().into_std() + self.playlist_wait()
    }

    pub async fn playlist_with_owner_before(
        self: &Arc<Self>,
        session_id: &str,
        deadline: Instant,
    ) -> Result<(crate::vodserve::ReadyBytes, MediaResponseOwner), PlaylistPublicationError> {
        let budget = self.playlist_wait();
        if tokio::time::Instant::now().into_std() >= deadline {
            return Err(PlaylistPublicationError::without_owner(
                PlaylistError::StartupTimedOut(budget),
            ));
        }
        // Resolve the exact registry incarnation even if its actor has just
        // retired. A prepublication failure is stored before End and must
        // remain publishable as its typed 502 while that exact Session still
        // occupies the id; prefiltering retired actors here would erase the
        // failure into an anonymous 404 before the owner fence can validate it.
        let session = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.sessions.lock(),
        )
        .await
        .ok()
        .and_then(|sessions| sessions.get(session_id).cloned());
        let Some(session) = session else {
            if tokio::time::Instant::now().into_std() >= deadline {
                return Err(PlaylistPublicationError::without_owner(
                    PlaylistError::StartupTimedOut(budget),
                ));
            }
            return Err(PlaylistPublicationError::gone());
        };
        session.ensure_publication_worker(session_id);
        match tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.playlist_with_owner_for_session_before(
                session_id,
                Arc::clone(&session),
                deadline,
                budget,
            ),
        )
        .await
        {
            Ok(result) => result,
            Err(_) if session.failed.load(Relaxed) => Err(PlaylistPublicationError::for_session(
                session.failure_reason(),
                &session,
            )),
            Err(_) if session.control.is_retired() => Err(PlaylistPublicationError::for_session(
                PlaylistError::StartupTimedOut(budget),
                &session,
            )),
            Err(_) => {
                tracing::warn!(
                    target: "plurxd::transcode",
                    session = %session_log_id(session_id),
                    waited_s = budget.as_secs(),
                    "playlist preparation exhausted its one absolute HTTP budget"
                );
                Err(PlaylistPublicationError::for_session(
                    PlaylistError::StartupTimedOut(budget),
                    &session,
                ))
            }
        }
    }

    pub(super) async fn playlist_with_owner_for_session_before(
        self: &Arc<Self>,
        session_id: &str,
        session: Arc<Session>,
        deadline: Instant,
        budget: Duration,
    ) -> Result<(crate::vodserve::ReadyBytes, MediaResponseOwner), PlaylistPublicationError> {
        // Hold the request until the playlist exists. On the transcode path
        // that is a beat after ffmpeg starts; on the copy path it is the
        // publish gate filling (COPY_PUBLISH_GATE_SECS), which on a
        // NAS-bound 4K remux is production time in the double-digit seconds;
        // and on a stalled hardware start it is the whole
        // hardware→software recovery, which is why the window is
        // PLAYLIST_WAIT_BUDGET rather than a number chosen here. Holding
        // beats erroring because the client's patience is asymmetric,
        // verified against the vendored hls.js: a slow first byte is waited
        // on indefinitely (manifestLoadPolicy.maxTimeToFirstByteMs: Infinity,
        // 20 s per attempt, two timeout retries), while an error response
        // spends one of a single error retry. A failed session still returns
        // immediately — the budget below is only ever spent on a session that
        // is genuinely still starting, never on one that has already lost.
        loop {
            // `touch` resolves the Arc once, but retirement is allowed to
            // remove that session while this request is waiting. The Arc
            // keeps the scratch state alive; it does not keep the session
            // addressable. Re-check the monotonic retirement verdict before
            // reading or serving so a superseded stream is reported as gone
            // promptly rather than held until the startup budget expires.
            if session.failed.load(Relaxed) {
                return Err(PlaylistPublicationError::for_session(
                    session.failure_reason(),
                    &session,
                ));
            }
            if session.control.is_retired() {
                return Err(PlaylistPublicationError::for_session(
                    PlaylistError::StartupTimedOut(budget),
                    &session,
                ));
            }
            let Some(producer_attempt) = session.coherent_path_producer_attempt().await else {
                if tokio::time::Instant::now().into_std() >= deadline {
                    return Err(PlaylistPublicationError::for_session(
                        PlaylistError::StartupTimedOut(budget),
                        &session,
                    ));
                }
                wait_for_playlist_poll_before(deadline).await;
                continue;
            };
            // Every rejected snapshot rejoins the same terminal/deadline/poll
            // path. The outer HTTP timeout bounds blocked I/O; this loop owns
            // retry pacing even when storage and actor replies are immediate.
            'snapshot: {
                // A startup request is allowed to span a pre-publication
                // fallback. Fence each concrete read, not the whole wait, so old
                // bytes are retried while valid successor bytes keep the original
                // request alive.
                #[cfg(target_os = "linux")]
                let core_copy_output = session
                    .core_copy
                    .lock()
                    .await
                    .as_ref()
                    .map(|owner| owner.output());
                #[cfg(not(target_os = "linux"))]
                let core_copy_output: Option<()> = None;
                let playlist_bytes = if let Some(core_copy_output) = core_copy_output.as_ref() {
                    #[cfg(target_os = "linux")]
                    {
                        core_copy_output
                            .playlist_buffer(deadline)
                            .await
                            .ok()
                            .flatten()
                            .map(crate::vodserve::ReadyBytes::Finite)
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        let _ = core_copy_output;
                        None
                    }
                } else if session.selected_core_copy {
                    // The selected copy owner may have moved into its compact
                    // close ticket. Its pathname is never a legacy fallback.
                    None
                } else {
                    let legacy = if let Some(manifest) = &session.cache_manifest {
                        if session
                            .cache_location
                            .as_ref()
                            .is_some_and(|location| location.storage_class == "shared")
                        {
                            let Some(shared_cache) = self.shared_cache.as_ref() else {
                                return Err(PlaylistPublicationError::for_session(
                                    PlaylistError::SessionFailed(
                                        "shared cache coordinator is unavailable".to_owned(),
                                    ),
                                    &session,
                                ));
                            };
                            let manifest = Arc::clone(manifest);
                            let directory = session.dir.clone();
                            shared_cache
                                .run_mount_io("shared_playlist_read_timeout", async move {
                                    manifest
                                        .read_verified_playlist(&directory, "index.m3u8")
                                        .await
                                        .map_err(|error| error.to_string())
                                })
                                .await
                                .ok()
                                .flatten()
                        } else {
                            manifest
                                .read_verified_playlist(&session.dir, "index.m3u8")
                                .await
                                .ok()
                                .flatten()
                        }
                    } else if session.cached {
                        plurx_core::transcode::manifest::read_bounded_playlist(
                            &session.dir,
                            "index.m3u8",
                        )
                        .await
                        .ok()
                        .flatten()
                    } else {
                        session
                            .served_playlist(producer_attempt)
                            .await
                            .map(|bytes| bytes.as_ref().to_vec())
                    };
                    legacy.map(crate::vodserve::ReadyBytes::Local)
                };
                if session.replacing_child.load(Acquire)
                    || session.control.current_producer_attempt() != producer_attempt
                    || session.compatibility_producer_attempt() != producer_attempt
                {
                    break 'snapshot;
                }
                if let Some(bytes) = playlist_bytes {
                    if !bytes.is_empty() {
                        // A response body admitted before the actor's failure
                        // verdict owns its bytes through EOF. A later playlist
                        // reload is new demand beyond the retained frontier and
                        // must receive the typed terminal producer state rather
                        // than replay this partial EVENT playlist forever.
                        if let Some((error, _)) = session
                            .published_producer_ended_before(producer_attempt, deadline)
                            .await
                        {
                            return Err(PlaylistPublicationError::for_session(error, &session));
                        }
                        if !session.cached {
                            if let Err(reason) = validate_rolling_target(&bytes) {
                                tracing::error!(
                                    target: "plurxd::transcode",
                                    session = %session_log_id(session_id),
                                    producer_attempt,
                                    %reason,
                                    "rolling writer violated its fixed presentation target"
                                );
                                session.fail(PlaylistError::SessionFailed(reason));
                                let (_commit, _retirement) = spawn_rolling_retirement_owner(
                                    Arc::clone(&self.sessions),
                                    Arc::clone(&self.retired_presentations),
                                    Arc::clone(&self.active_session_count),
                                    Arc::clone(&self.store),
                                    Arc::clone(&self.recent_marker_ambiguities),
                                    session_id.to_owned(),
                                    Arc::clone(&session),
                                    None,
                                    "playlist_contract",
                                );
                                return Err(PlaylistPublicationError::for_session(
                                    session.failure_reason(),
                                    &session,
                                ));
                            }
                        }
                        // ffmpeg rewrites an EVENT playlist after each segment. Do
                        // not let hls.js race away with the first one-segment
                        // version: its first reload is scheduled at the exact edge
                        // of that segment, which leaves no time for request + append
                        // and creates a deterministic startup stall. This is only a
                        // first-response gate; cached VOD and copy have already
                        // opened it in their constructors, and every reload after
                        // the publication store below stays on the old fast path.
                        let Some(playlist_published) =
                            session.compatibility_playlist_published(producer_attempt)
                        else {
                            break 'snapshot;
                        };
                        if !playlist_published && !transcode_first_playlist_ready(&bytes) {
                            break 'snapshot;
                        }
                        // Actor readiness must come from the exact bytes this
                        // response owns. A best-effort second filesystem read in
                        // flow control cannot be the publication linearization
                        // point: it may fail after these bytes were validated.
                        let exact_index = SegmentIndex {
                            segs: parse_playlist(&String::from_utf8_lossy(&bytes)),
                            revision: 0,
                        };
                        session.hooks.get().before_playlist_publication().await;
                        if !session
                            .control
                            .observe_publication_before(
                                crate::playback_control::RollingPublicationObservation {
                                    producer_attempt,
                                    publication_commit: false,
                                    demand_sequence: None,
                                    produced_segment: exact_index
                                        .segs
                                        .last()
                                        .map(|segment| segment.index),
                                    produced_end_ms: exact_index.produced_playable_end_ms(),
                                    playlist_ready: true,
                                    published_segment: exact_index
                                        .segs
                                        .last()
                                        .map(|segment| segment.index),
                                    published_end_ms: exact_index.produced_playable_end_ms(),
                                    published_first_segment: None,
                                    published_start_ms: None,
                                    media_origin_ms: (session.media_origin_seconds * 1_000.0)
                                        .round()
                                        as i64,
                                    next_media_sequence: exact_index.next_media_sequence(),
                                    resolved_fetched_segment: None,
                                    resolved_fetched_end_ms: None,
                                },
                                deadline,
                            )
                            .await
                        {
                            break 'snapshot;
                        }
                        // The exact bytes above are the response prerequisite.
                        // Refreshing storage/accounting and signalling the child
                        // is consequential background work, so queue it on the
                        // session-owned worker instead of extending (or inheriting
                        // cancellation from) this HTTP request.
                        self.ensure_flow_worker(session_id, Arc::clone(&session));
                        session.control.request_flow();
                        if session.control.is_retired() {
                            if session.failed.load(Relaxed) {
                                return Err(PlaylistPublicationError::for_session(
                                    session.failure_reason(),
                                    &session,
                                ));
                            }
                            return Err(PlaylistPublicationError::for_session(
                                PlaylistError::StartupTimedOut(budget),
                                &session,
                            ));
                        }
                        if session.replacing_child.load(Acquire)
                            || session.control.current_producer_attempt() != producer_attempt
                            || session.compatibility_producer_attempt() != producer_attempt
                        {
                            break 'snapshot;
                        }
                        if session.cached {
                            return Ok((
                                bytes,
                                MediaResponseOwner(MediaResponseOwnerKind::Rolling {
                                    session: Arc::clone(&session),
                                    producer_attempt,
                                }),
                            ));
                        }
                        let first_retained = session.segments.lock().await.first_retained_index();
                        // A successor begins numbering at its epoch floor, so
                        // "has anything been pruned" is measured from that floor
                        // and a fresh takeover does not report itself as sliding.
                        let slide_baseline = session
                            .takeover
                            .as_ref()
                            .map_or(0, |takeover| takeover.media_sequence);
                        if let Some(first_retained_index) =
                            first_retained.filter(|index| *index > slide_baseline)
                        {
                            if !session.first_slide_logged.swap(true, Relaxed) {
                                let now_unix = std::time::SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|duration| duration.as_secs() as i64)
                                    .unwrap_or(session.started_unix);
                                tracing::info!(
                                    target: "plurxd::transcode",
                                    session = %session_log_id(session_id),
                                    first_retained_index,
                                    wall_seconds_since_start =
                                        now_unix.saturating_sub(session.started_unix),
                                    "served HLS playlist began sliding"
                                );
                                let manager = Arc::clone(self);
                                let event_session = Arc::clone(&session);
                                let event_session_id = session_id.to_owned();
                                tokio::spawn(async move {
                                    manager
                                        .emit_session_event(
                                            &event_session_id,
                                            &event_session,
                                            "playlist_slide",
                                            SessionEventFields {
                                                extra: Some(
                                                    serde_json::json!({
                                                        "first_retained_index": first_retained_index
                                                    })
                                                    .to_string(),
                                                ),
                                                ..SessionEventFields::default()
                                            },
                                        )
                                        .await;
                                });
                            }
                        }
                        if session.control.is_retired() {
                            if session.failed.load(Relaxed) {
                                return Err(PlaylistPublicationError::for_session(
                                    session.failure_reason(),
                                    &session,
                                ));
                            }
                            return Err(PlaylistPublicationError::for_session(
                                PlaylistError::StartupTimedOut(budget),
                                &session,
                            ));
                        }
                        return Ok((
                            bytes,
                            MediaResponseOwner(MediaResponseOwnerKind::Rolling {
                                session: Arc::clone(&session),
                                producer_attempt,
                            }),
                        ));
                    }
                }
                if session.cached {
                    tracing::error!(
                        target: "plurxd::transcode",
                        session = %session_log_id(session_id),
                        "cached playlist was missing, empty, oversized, or failed its manifest"
                    );
                    self.fail_cached_session_integrity(
                        session_id,
                        &session,
                        "playlist_object_mismatch",
                    );
                    return Err(PlaylistPublicationError::for_session(
                        session.failure_reason(),
                        &session,
                    ));
                }
            }
            if let Some((error, _)) = session
                .published_producer_ended_before(producer_attempt, deadline)
                .await
            {
                return Err(PlaylistPublicationError::for_session(error, &session));
            }
            if session.failed.load(Relaxed) {
                return Err(PlaylistPublicationError::for_session(
                    session.failure_reason(),
                    &session,
                ));
            }
            if session.control.is_retired() {
                return Err(PlaylistPublicationError::for_session(
                    PlaylistError::StartupTimedOut(budget),
                    &session,
                ));
            }
            // Checked after the terminal verdicts, never before them: a
            // session that has already lost must not be reported as one that
            // merely ran out of time, and a session that is still inside the
            // recovery path must not be reported as terminal.
            if tokio::time::Instant::now().into_std() >= deadline {
                tracing::warn!(
                    target: "plurxd::transcode",
                    session = %session_log_id(session_id),
                    waited_s = budget.as_secs(),
                    "no usable HLS playlist within the startup budget; telling the client \
                     to retry rather than that the stream failed"
                );
                return Err(PlaylistPublicationError::for_session(
                    PlaylistError::StartupTimedOut(budget),
                    &session,
                ));
            }
            wait_for_playlist_poll_before(deadline).await;
        }
    }

    /// How long one playlist request holds a still-starting session.
    ///
    /// Production always answers [`PLAYLIST_WAIT_BUDGET`]. The override exists
    /// so the deadline's *mechanics* can be exercised in milliseconds; the
    /// budget's *value* is pinned separately against the recovery graces it
    /// has to outlive, which is the relation whose absence caused #263.
    pub(super) fn playlist_wait(&self) -> Duration {
        {
            let ms = self.playlist_wait_override_ms.load(Relaxed);
            if ms > 0 {
                return Duration::from_millis(ms);
            }
        }
        PLAYLIST_WAIT_BUDGET
    }

    /// Resolve one segment against the complete session timeline.
    ///
    /// The served media playlist becomes a sliding window after retention
    /// starts, but subtitle cues still need the elapsed duration of the
    /// pruned prefix. The index keeps those duration-only entries even after
    /// their files are gone, so callers never reconstruct time from a segment
    /// number or the shortened playlist.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn segment_window(&self, session_id: &str, segment_index: i64) -> Option<(f64, f64)> {
        if let Some(window) = self.vod.segment_window(session_id, segment_index).await {
            return Some(window);
        }
        let session = self.live_session(session_id).await?;
        self.flow_control(&session, session_id).await;
        let (start_ms, end_ms) = session.segments.lock().await.window_ms_of(segment_index)?;
        Some((start_ms as f64 / 1000.0, end_ms as f64 / 1000.0))
    }

    /// Resolve subtitle timing through the same exact owner as the VTT body.
    /// The old live-only facade erased terminal/transition state before HTTP
    /// could classify it and could read a successor's catalog after an ABA.
    pub async fn segment_window_for_owner_before(
        &self,
        session_id: &str,
        segment_index: i64,
        owner: &MediaResponseOwner,
        deadline: Instant,
    ) -> Result<Option<(f64, f64)>, MediaResponsePublicationRejection> {
        if tokio::time::Instant::now().into_std() >= deadline {
            return Err(MediaResponsePublicationRejection::StateChanged);
        }
        if let MediaResponseOwnerKind::Rolling {
            session,
            producer_attempt,
        } = &owner.0
        {
            let current = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.sessions.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .get(session_id)
            .cloned();
            let exact_live = current
                .as_ref()
                .is_some_and(|current| Arc::ptr_eq(current, session));
            let exact_retired = self
                .retired_owner_is_current(session_id, session, *producer_attempt)
                .await;
            if !exact_live && !exact_retired {
                return Err(MediaResponsePublicationRejection::OwnerGone);
            }
            if !exact_retired
                && (session.failed.load(Relaxed)
                    || session.control.is_retired()
                    || session.control.current_producer_attempt() != *producer_attempt)
            {
                return Err(MediaResponsePublicationRejection::StateChanged);
            }
            if let Some(artifact) = &session.rolling_artifact {
                return Ok(artifact.segment_window_seconds(segment_index));
            }
            let window = tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                session.segments.lock(),
            )
            .await
            .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
            .window_ms_of(segment_index)
            .map(|(start_ms, end_ms)| (start_ms as f64 / 1000.0, end_ms as f64 / 1000.0));
            return Ok(window);
        }
        let MediaResponseOwnerKind::Vod(vod_owner) = &owner.0 else {
            unreachable!("rolling response owner returned above")
        };
        if !tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.vod.response_owner_is_live(session_id, vod_owner),
        )
        .await
        .map_err(|_| MediaResponsePublicationRejection::StateChanged)?
        {
            return Err(MediaResponsePublicationRejection::OwnerGone);
        }
        tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.vod.segment_window(session_id, segment_index),
        )
        .await
        .map_err(|_| MediaResponsePublicationRejection::StateChanged)
    }

    /// Open a segment for streaming, waiting for ffmpeg to produce it if
    /// necessary.
    ///
    /// Returns an open handle rather than the bytes. One segment of 4K
    /// copy is around 35 MB, and reading that into a `Vec` before Axum sends
    /// its first byte is 35 MB of allocation and a memcpy per request, per
    /// session, four times a minute — for data that is about to be copied
    /// straight back out to a socket. Handing over the open file lets the
    /// response stream, and opening it *here* closes the window where the
    /// retention sweep could unlink the path between resolving it and reading
    /// it: an unlinked file that is already open stays readable.
    pub async fn native_split_owns_fel(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .await
            .get(session_id)
            .and_then(|session| session.native_split.as_ref())
            .is_some_and(|inventory| inventory.owns_fel_processing())
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn committed_native_fel_hevc_level(&self, session_id: &str) -> Option<u8> {
        let sessions = self.sessions.lock().await;
        let split = sessions.get(session_id)?.native_split.as_ref()?;
        split
            .committed_video_format()
            .map(|format| format.hevc_level_idc())
    }

    #[cfg(target_os = "linux")]
    pub async fn rolling_supports_hdr10_picture_upgrade(
        &self,
        session_id: &str,
        require_in_band: bool,
    ) -> bool {
        self.rolling_hdr10_picture_constraints(session_id)
            .await
            .is_some_and(|constraints| !require_in_band || constraints.in_band)
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn rolling_hdr10_picture_constraints(
        &self,
        session_id: &str,
    ) -> Option<RollingHdr10PictureConstraints> {
        let sessions = self.sessions.lock().await;
        let session = sessions.get(session_id)?;
        let split = session
            .native_split
            .as_ref()
            .filter(|split| split.owns_hdr10_picture_upgrade())?;
        let video = split.active_ids()?.video_facts.as_ref()?;
        let in_band_format = split
            .committed_video_format()
            .filter(|format| format.is_clear_hdr10());
        // Keep the encoder within the actual published decoder envelope.
        let hevc_level_idc = in_band_format
            .as_ref()
            .map(|format| format.hevc_level_idc())
            .or_else(|| {
                video
                    .codec
                    .split('.')
                    .nth(3)
                    .and_then(|tier_level| tier_level.strip_prefix('H'))
                    .and_then(|level| level.parse().ok())
            });
        let budget_kbps = session
            .audio_delivery
            .as_ref()
            .map_or(640, plurx_core::playback::audio::AudioDelivery::budget_kbps);
        Some(RollingHdr10PictureConstraints {
            soundtrack_bps: u64::from(budget_kbps) * 1000,
            hevc_level_idc,
            in_band: in_band_format.is_some(),
            producer_attempt: session.control.current_producer_attempt(),
        })
    }

    #[cfg(target_os = "linux")]
    pub async fn rolling_split_has_picture_anchor(&self, session_id: &str) -> bool {
        self.sessions
            .lock()
            .await
            .get(session_id)
            .is_some_and(|session| {
                session.start_seconds == 0.0
                    || session
                        .native_split
                        .as_ref()
                        .and_then(|split| split.source_clock.get())
                        .is_some_and(|clock| {
                            clock.attempt == session.control.current_producer_attempt()
                        })
            })
    }

    #[cfg(target_os = "linux")]
    pub async fn run_native_fel_splice(
        &self,
        session_id: &str,
        incarnation_id: &str,
        file: &plurx_core::domain::MediaFile,
        root: &crate::vodserve::PreparedRootAdmission,
        cancellation: tokio_util::sync::CancellationToken,
    ) -> Result<bool, String> {
        let session = self
            .sessions
            .lock()
            .await
            .get(session_id)
            .cloned()
            .ok_or("native splice session ended")?;
        let split = session
            .native_split
            .as_ref()
            .filter(|split| split.active_ids().is_some())
            .ok_or("native split layout is not active")?;
        let permit = session
            .scratch
            .as_ref()
            .ok_or("native splice has no scratch owner")?;
        let attempt = session.control.current_producer_attempt();
        let encoding = &root.encoding;
        let runtime = encoding
            .dv_runtime
            .as_ref()
            .ok_or("native splice has no FEL renderer")?;
        use plurx_core::transcode::dv_processing::{DvDestination, DvSelection};
        let DvSelection::Selected(plan) = &encoding.dv_processing else {
            return Err("native splice has no verified processing plan".into());
        };
        let hdr10 =
            plan.destination() == DvDestination::Hdr10 && split.owns_hdr10_picture_upgrade();
        if !(hdr10 || encoding.preserves_processed_dv())
            || encoding.processed_fel() != Some(true)
            || !runtime.source.unchanged().await
        {
            return Ok(false);
        }
        if hdr10 && encoding.plan.options().input_has_audio {
            return Err("prepared HDR10 splice unexpectedly owns audio".into());
        }
        // The immutable player origin is the ordinary copy contract. Bind
        // renderer ordinals separately, from the actual child's own pictures
        // and the renderer's source fence, without moving any media timestamps.
        let source_frame_base = if session.start_seconds > 0.0 {
            let witness = split
                .source_clock
                .get()
                .filter(|witness| {
                    witness.version == runtime.source.object_version()
                        && witness.attempt == attempt
                        && witness.absolute_video_index == plan.absolute_source_video_index()
                        && witness.clock.source_tick() == runtime.source_tick
                })
                .ok_or("native splice has no same-source resume clock")?;
            let binding = witness
                .clock
                .bind(
                    runtime.source_origin,
                    encoding.grid,
                    witness.absolute_video_index,
                    witness.attempt,
                )
                .map_err(|error| error.to_string())?;
            tracing::debug!(
                target: "plurxd::http::hls",
                session = %session_log_id(session_id),
                first_source_frame = binding.first_source_frame,
                copy_media_origin_us = binding.media_origin_us,
                "native FEL resume source pictures bound"
            );
            binding.first_source_frame
        } else {
            0
        };
        let format = split.committed_video_format();
        let ordinary_init = if hdr10 && format.is_none() {
            let ordinary_name =
                init_object_name(session.takeover.as_ref().map(|epoch| epoch.owner_epoch));
            Some(
                split
                    .open_ordinary_hdr10_init(&session.dir, &ordinary_name)
                    .await?,
            )
        } else {
            None
        };
        let init = format
            .as_ref()
            .map(|format| format.init())
            .or(ordinary_init.as_ref())
            .ok_or("native splice has no committed initialization")?;
        let track = init.video().ok_or("native splice format has no video")?;
        let profile81_tail = plan.destination() == DvDestination::Profile81;
        let mut tail = profile81_tail
            .then(|| split.arm_fel_tail(attempt))
            .flatten();
        let grants = || {
            crate::copyseg::WriteGrants::new(
                Arc::clone(permit.ledger()),
                permit.key(),
                Arc::clone(&self.scratch_cap),
                session.scratch_envelope,
            )
        };
        let source_request = self.foreground_source_request(
            file,
            "native-fel-splice",
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Rolling,
        );
        let mut had_commit = false;
        let mut last_committed = split.prepared_head_frontier(attempt);
        let mut last_attempted = last_committed.unwrap_or(0);
        let mut preparation_decline_logged = false;
        let mut publication_decline_logged = false;
        let mut published_hdr10_init: Option<String> = None;
        // Wall time one picture took to render in this run. The served
        // frontier moves at viewing speed, so a render slower than that can
        // only win a segment far enough ahead of it.
        let mut render_per_sample: Option<Duration> = None;
        let session_log_id = session_log_id(session_id);
        loop {
            let changed = split.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if cancellation.is_cancelled()
                || session.control.is_retired()
                || session.failed.load(Relaxed)
                || session.control.current_producer_attempt() != attempt
                || !runtime.source.unchanged().await
            {
                return Ok(had_commit);
            }
            let frontier = {
                let clock = session.publication.lock().await;
                let Some(snapshot) = clock
                    .served
                    .as_ref()
                    .filter(|snapshot| snapshot.producer_attempt == attempt)
                else {
                    return Ok(had_commit);
                };
                if snapshot.end_list {
                    return Ok(had_commit);
                }
                u64::try_from(snapshot.last_segment)
                    .map_err(|_| "invalid native splice frontier")?
            };
            if last_committed.is_some_and(|index| frontier > index) {
                last_committed = None;
            }
            let pending = split.candidates(frontier.max(last_attempted));
            let ahead = split.candidates(frontier);
            let fits = |(index, entry): &(u64, crate::copyseg::NativeSplitEntry)| {
                let frames_ahead = ahead
                    .iter()
                    .take_while(|(sealed, _)| sealed < index)
                    .map(|(_, sealed)| sealed.samples)
                    .sum();
                native_fel_render_fits(
                    encoding.grid,
                    render_per_sample,
                    entry.samples,
                    frames_ahead,
                )
            };
            // Keep a proved ordinary successor in hand before changing the
            // producer. Its exact open picture is checked independently.
            let mut target = newest_fitting_native_fel_candidate(&pending, &fits);
            let continuation = last_committed.and_then(|index| index.checked_add(1));
            if let Some(next) = continuation {
                // A contiguous segment can render privately as soon as its
                // ordinary pictures are sealed. Its return boundary still
                // needs a separate proof before publication. A successor the
                // frontier will reach first is abandoned for one ahead.
                match pending.iter().find(|(index, _)| *index == next).copied() {
                    Some(next) if fits(&next) => target = Some(next),
                    Some(next) => {
                        tracing::debug!(target: "plurxd::transcode", session = %session_log_id,
                            attempt, index = next.0, frontier, ?render_per_sample,
                            "native FEL continuation cannot render before the frontier");
                        last_committed = None;
                        drop(tail.take());
                    }
                    None => target = None,
                }
            }
            let Some((index, entry)) = target else {
                tokio::select! {
                    () = cancellation.cancelled() => return Ok(had_commit),
                    () = &mut changed => continue,
                    ended = session.published_producer_ended_before(
                        attempt,
                        Instant::now() + Duration::from_secs(1),
                    ) => {
                        if ended.is_some() {
                            return Ok(had_commit);
                        }
                    }
                }
                tokio::select! {
                    () = cancellation.cancelled() => return Ok(had_commit),
                    () = changed => continue,
                    // Actor expiry or a closed writer can leave no future
                    // inventory change. Recheck their lifecycle without
                    // pinning a renderer permit to an abandoned session.
                    () = tokio::time::sleep(Duration::from_secs(1)) => continue,
                }
            };
            last_attempted = index;
            let started_at = tokio::time::Instant::now();
            let prepared = async {
                let segment = split
                    .open_splice_video_with_init(&session.dir, index, init)
                    .await?;
                let next_index = index.checked_add(1).ok_or("native splice index overflow")?;
                let epoch_start = session
                    .takeover
                    .as_ref()
                    .map_or(0, |epoch| epoch.media_sequence);
                let first_sequence = u64::try_from(epoch_start)
                    .ok()
                    .and_then(|first| index.checked_sub(first))
                    .and_then(|relative| u32::try_from(relative).ok())
                    .and_then(|i| i.checked_mul(256))
                    .ok_or("native splice sequence overflow")?;
                let ordinary = segment
                    .track(track.id)
                    .ok_or("native splice ordinary video is missing")?;
                if ordinary.sample_count() as u64 != entry.samples {
                    return Err("native splice ordinary picture count changed".into());
                }
                if let Some(format) = format.as_ref().filter(|format| format.is_clear_hdr10()) {
                    format
                        .verify_hdr10_ordinary_replacement(&segment)
                        .map_err(|error| error.to_string())?;
                }
                let return_ready = || {
                    split
                        .active_ids()
                        .and_then(|ids| split.observed_video(next_index, ids))
                        .is_some()
                };
                let verify_return = || async {
                    let next = split
                        .open_splice_video_with_init(&session.dir, next_index, init)
                        .await?;
                    let return_extent = next
                        .track(track.id)
                        .ok_or("native splice return video is missing")?;
                    let ordinary_return = format.as_ref().map_or_else(
                        || plurx_core::fmp4::video_splice::admits_hdr10_splice_return(init, &next),
                        |format| format.admits_ordinary_return(&next),
                    );
                    if !ordinary_return
                        || ordinary.base_decode_time.checked_add(ordinary.duration())
                            != Some(return_extent.base_decode_time)
                    {
                        return Err("native splice has no verified ordinary return boundary".into());
                    }
                    Ok::<_, String>(())
                };
                let first_source_frame = source_frame_base
                    .checked_add(entry.first_source_frame)
                    .ok_or("native splice source frame overflow")?;
                let entries = crate::copyseg::native_fel_windows(
                    first_source_frame,
                    entry.samples,
                    encoding.grid,
                    Some(first_sequence),
                )?;
                use crate::vodencode::dv_runtime::WindowDeadline;
                let continuing = continuation == Some(index);
                let rolling_deadline = (continuing && !hdr10)
                    .then(|| runtime.rolling_candidate_deadline(started_at, entries.len()));
                let render_cancel = cancellation.child_token();
                let render = runtime.render_native_fel_windows(
                    file,
                    &encoding.plan,
                    &encoding.options,
                    encoding.grid,
                    &entries,
                    &encoding.executable.path,
                    &root.permit,
                    &render_cancel,
                    Some(plan),
                    true,
                    rolling_deadline
                        .map_or(WindowDeadline::Preparation(None), WindowDeadline::Rolling),
                );
                let wait_for_return = continuing && !return_ready();
                // Every render races the loss of its unpublished target: once
                // the served frontier reaches the index, nothing can publish
                // the render, and the next candidate needs the renderer.
                let ((windows, _), render_elapsed) = {
                    // The ordinary writer can stop one cut short of a verified return
                    // when it reaches its soft time watermark. Keep this request
                    // scoped to the current Profile 8.1 candidate and exact successor.
                    let stage = (wait_for_return && !hdr10)
                        .then(|| split.request_fel_return(&session.control, attempt, next_index))
                        .flatten();
                    if wait_for_return {
                        tracing::debug!(target: "plurxd::transcode", session = %session_log_id,
                            attempt, index, frontier, hdr10,
                            "native FEL splice is rendering before its return is staged");
                    }
                    let return_after_staging = async {
                        loop {
                            let changed = split.changed.notified();
                            tokio::pin!(changed);
                            changed.as_mut().enable();
                            if return_ready() {
                                return verify_return().await;
                            }
                            if profile81_tail
                                && verified_native_fel_eof(&session, attempt, index).await?
                            {
                                return Ok(());
                            }
                            // Both the staged ENDLIST and the actor's exit
                            // classification wake this exact candidate.
                            changed.await;
                        }
                    };
                    let target_lost = wait_for_native_fel_target_loss(
                        &session,
                        split,
                        attempt,
                        index,
                        &cancellation,
                        rolling_deadline,
                        !wait_for_return,
                    );
                    tokio::pin!(render, return_after_staging, target_lost);
                    let mut rendered = None;
                    let mut render_finished = false;
                    let mut return_verified = !wait_for_return;
                    if return_verified {
                        tokio::select! {
                            outcome = verify_return() => outcome?,
                            reason = &mut target_lost => return Err(reason.into()),
                        }
                    }
                    let render_started_at = tokio::time::Instant::now();
                    let result = loop {
                        if return_verified {
                            if let Some(windows) = rendered.take() {
                                break Ok(windows);
                            }
                        }
                        tokio::select! {
                            outcome = &mut render, if !render_finished => {
                                render_finished = true;
                                match outcome {
                                    Ok(windows) => {
                                        rendered = Some((windows, render_started_at.elapsed()));
                                    }
                                    Err(error) => break Err(error),
                                }
                            }
                            outcome = &mut return_after_staging, if !return_verified => {
                                match outcome {
                                    Ok(()) => return_verified = true,
                                    Err(error) => break Err(error),
                                }
                            }
                            reason = &mut target_lost => break Err(reason.into()),
                        }
                    };
                    drop(stage);
                    if !render_finished {
                        // This incumbent can immediately try its next target.
                        // Let the renderer release its exact worker and source
                        // before that attempt can claim them.
                        render_cancel.cancel();
                        if rolling_deadline.is_some() {
                            runtime.end_window_run();
                        }
                        let _ = render.await;
                    }
                    result?
                };
                let (prepared_init, packaged) = if let Some(format) = format.as_ref() {
                    let packaged = if format.is_clear_hdr10() {
                        crate::copyseg::NativeFelSegment::package_hdr10_in_band(
                            format,
                            &segment,
                            windows,
                            first_sequence,
                        )?
                    } else {
                        crate::copyseg::NativeFelSegment::package(
                            &segment,
                            track,
                            &segment,
                            format,
                            windows,
                            first_sequence,
                        )?
                    };
                    (None, packaged)
                } else {
                    let (init, packaged) = crate::copyseg::NativeFelSegment::package_hdr10(
                        init,
                        &segment,
                        windows,
                        first_sequence,
                    )?;
                    (Some(init), packaged)
                };
                let (bytes, proof) = packaged.into_parts();
                let report = proof.report_for_publication(&bytes, plan, incarnation_id)?;
                if rolling_deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline)
                {
                    return Err("native splice candidate budget expired".into());
                }
                Ok::<_, String>((
                    bytes,
                    report,
                    prepared_init,
                    rolling_deadline,
                    render_elapsed,
                ))
            };
            let (bytes, report, prepared_init, rolling_deadline, render_elapsed) =
                match crate::source_custody::with_request(source_request.clone(), prepared).await {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        // Only completed candidates update the estimate. A
                        // target loss can occur at the return check or include
                        // time spent settling the canceled renderer.
                        let error = session_log_text(&error, session_id);
                        tracing::debug!(target: "plurxd::transcode", session = %session_log_id,
                        attempt, index, frontier, %error, "native FEL object declined");
                        if !preparation_decline_logged && !cancellation.is_cancelled() {
                            tracing::info!(target: "plurxd::transcode", session = %session_log_id,
                            attempt, index, frontier, %error, "native FEL candidate failed preparation");
                            preparation_decline_logged = true;
                        }
                        last_committed = None;
                        drop(tail.take());
                        continue;
                    }
                };
            render_per_sample = u32::try_from(entry.samples.max(1))
                .ok()
                .map(|samples| render_elapsed / samples);
            let Some(_writer) = permit.ledger().register_writer(permit.key()) else {
                return Ok(had_commit);
            };
            use sha2::Digest;
            let video_init = prepared_init
                .as_ref()
                .map(|init| hex::encode(sha2::Sha256::digest(&init.bytes)));
            if let Some(previous) = published_hdr10_init.as_ref() {
                if video_init.as_ref() != Some(previous) {
                    last_committed = None;
                    continue;
                }
            }
            let uncommitted_init = if let (Some(init), Some(id), None) = (
                prepared_init.as_ref(),
                video_init.as_ref(),
                published_hdr10_init.as_ref(),
            ) {
                let object = format!("split-hdr10-{id}.mp4");
                if crate::copyseg::write_native_split_fel(
                    session.dir.clone(),
                    grants(),
                    &object,
                    &init.bytes,
                )
                .await
                .is_err()
                {
                    let _ = tokio::fs::remove_file(session.dir.join(format!("{object}.tmp"))).await;
                    return Ok(had_commit);
                }
                Some(object)
            } else {
                None
            };
            let object = format!("split-fel-{attempt}-{index}-{}.m4s", uuid::Uuid::new_v4());
            let write = crate::copyseg::write_native_split_fel(
                session.dir.clone(),
                grants(),
                &object,
                &bytes,
            )
            .await;
            if let Err(reason) = write {
                let _ = tokio::fs::remove_file(session.dir.join(format!("{object}.tmp"))).await;
                if let Some(init) = uncommitted_init {
                    let _ = tokio::fs::remove_file(session.dir.join(init)).await;
                }
                return Err(reason);
            }
            let transition = session.child_transition.lock().await;
            let clock = session.publication.lock().await;
            let candidate_expired =
                rolling_deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline);
            let eligible = !cancellation.is_cancelled()
                && !candidate_expired
                && !session.failed.load(Acquire)
                && !session.replacing_child.load(Acquire)
                && session.control.current_producer_attempt() == attempt
                && !session.control.is_retired()
                && runtime.source.unchanged_in_place()
                && clock.served.as_ref().is_some_and(|snapshot| {
                    snapshot.producer_attempt == attempt
                        && !snapshot.end_list
                        && u64::try_from(snapshot.last_segment).is_ok_and(|last| last < index)
                });
            let installed = eligible
                && split.commit_fel(
                    index,
                    attempt,
                    incarnation_id.to_owned(),
                    crate::copyseg::PreparedNativeFelObject {
                        object: object.clone(),
                        bytes: bytes.len() as i64,
                        report,
                    },
                    video_init.clone(),
                );
            let published_attempt = clock
                .served
                .as_ref()
                .map(|snapshot| snapshot.producer_attempt);
            let published_frontier = clock.served.as_ref().map(|snapshot| snapshot.last_segment);
            drop(clock);
            drop(transition);
            if !installed {
                tracing::debug!(target: "plurxd::transcode", session = %session_log_id,
                    attempt, index, frontier, ?published_attempt, ?published_frontier, eligible, candidate_expired,
                    "native FEL candidate missed publication");
                if !publication_decline_logged && !cancellation.is_cancelled() {
                    tracing::info!(target: "plurxd::transcode", session = %session_log_id,
                        attempt, index, frontier, ?published_attempt, ?published_frontier, eligible, candidate_expired,
                        elapsed_ms = started_at.elapsed().as_millis(),
                        "native FEL candidate missed publication");
                    publication_decline_logged = true;
                }
                let _ = tokio::fs::remove_file(session.dir.join(object)).await;
                if let Some(init) = uncommitted_init {
                    let _ = tokio::fs::remove_file(session.dir.join(init)).await;
                }
                last_committed = None;
                drop(tail.take());
                continue;
            }
            last_committed = Some(index);
            if profile81_tail && tail.is_none() {
                tail = split.arm_fel_tail(attempt);
            }
            if published_hdr10_init.is_none() {
                published_hdr10_init = video_init;
            }
            had_commit = true;
            tracing::info!(target: "plurxd::transcode", session = %session_log_id, attempt, index,
                "native FEL object sealed for rolling publication");
        }
    }

    pub async fn native_split_master(
        self: &Arc<Self>,
        session_id: &str,
        deadline: Instant,
    ) -> Option<(crate::copyseg::NativeSplitInitIds, Option<i64>)> {
        let session = self.sessions.lock().await.get(session_id).cloned()?;
        let Some(split) = session.native_split.as_ref() else {
            if matches!(
                session.kind,
                SessionKind::Copy {
                    convert_dolby_vision: true,
                    ..
                }
            ) {
                tracing::info!(
                    target: "plurxd::http::hls",
                    session = %session_log_id(session_id),
                    file_id = session.file_id,
                    layout = "muxed",
                    "native HLS split inventory unavailable"
                );
            }
            return None;
        };
        if session.publication.lock().await.served.is_none()
            && self
                .playlist_with_owner_before(session_id, deadline)
                .await
                .is_err()
        {
            if split.writer_owns_layout() {
                return None;
            }
            // The handler now serves the muxed master. Record that as the
            // layout, so a prepared or resumed start stops owning FEL
            // processing and its upgrade can use the successor instead of a
            // splice that can no longer be selected.
            let _ = split.choose(None);
            tracing::info!(
                target: "plurxd::http::hls",
                session = %session_log_id(session_id),
                file_id = session.file_id,
                layout = "muxed",
                reason = split.decline_reason().unwrap_or("-"),
                "selected native HLS layout before the first publication"
            );
            return None;
        }
        let published = session.publication.lock().await;
        let range = published
            .served
            .as_ref()
            .filter(|snapshot| {
                snapshot.producer_attempt == session.control.current_producer_attempt()
            })
            .and_then(|snapshot| {
                Some((
                    u64::try_from(snapshot.first_segment).ok()?,
                    u64::try_from(snapshot.last_segment).ok()?,
                ))
            });
        let chosen = if split.writer_owns_layout() {
            let (first, last) = range?;
            split.window(first, last)?;
            split.active_ids().cloned()
        } else {
            split.choose(range)
        };
        tracing::info!(
            target: "plurxd::http::hls",
            session = %session_log_id(session_id),
            file_id = session.file_id,
            layout = if chosen.is_some() { "split" } else { "muxed" },
            reason = split.decline_reason().unwrap_or("-"),
            first_segment = range.map(|(first, _)| first),
            last_segment = range.map(|(_, last)| last),
            "selected native HLS layout"
        );
        chosen.map(|ids| (ids, split.audio_index()))
    }

    pub async fn native_split_child_playlist(
        &self,
        session_id: &str,
        role: &str,
        rendition: &str,
    ) -> Option<(Vec<u8>, MediaResponseOwner)> {
        use std::fmt::Write as _;
        let session = self.sessions.lock().await.get(session_id).cloned()?;
        let split = session.native_split.as_ref()?;
        if split.active_ids()?.for_role(role)? != rendition {
            return None;
        }
        let publication = session.publication.lock().await;
        let snapshot = publication.served.as_ref()?.clone();
        if snapshot.producer_attempt != session.control.current_producer_attempt() {
            return None;
        }
        let first = u64::try_from(snapshot.first_segment).ok()?;
        let last = u64::try_from(snapshot.last_segment).ok()?;
        let entries = split.window(first, last)?;
        let legacy = std::str::from_utf8(&snapshot.raw).ok()?;
        let target = legacy
            .lines()
            .find(|line| line.starts_with("#EXT-X-TARGETDURATION:"))?;
        let mut playlist =
            format!("#EXTM3U\n#EXT-X-VERSION:7\n{target}\n#EXT-X-MEDIA-SEQUENCE:{first}\n",);
        // Both children start at the position selected by the served rolling
        // snapshot. Without its hint, Safari can start near the live edge.
        if let Some(start) = legacy
            .lines()
            .find(|line| line.starts_with("#EXT-X-START:"))
        {
            let _ = writeln!(playlist, "{start}");
        }
        // HLS shares the discontinuity timeline between renditions. The
        // audio child repeats only the markers; its map and media stay owned
        // by the original rolling producer.
        let (discontinuities_before, discontinuities) = split.hdr10_discontinuities(first, last)?;
        drop(publication);
        let legacy_discontinuity_sequence = legacy
            .lines()
            .find_map(|line| line.strip_prefix("#EXT-X-DISCONTINUITY-SEQUENCE:"));
        if discontinuities_before != 0 || !discontinuities.is_empty() {
            let sequence = legacy_discontinuity_sequence
                .map_or(Some(0), |sequence| sequence.parse::<u64>().ok())?
                .checked_add(discontinuities_before)?;
            let _ = writeln!(playlist, "#EXT-X-DISCONTINUITY-SEQUENCE:{sequence}");
        } else if let Some(sequence) = legacy_discontinuity_sequence {
            let _ = writeln!(playlist, "#EXT-X-DISCONTINUITY-SEQUENCE:{sequence}");
        }
        let mut previous_init = if role == "video" {
            split.fel_video_init(first, snapshot.producer_attempt)
        } else {
            None
        }
        .unwrap_or_else(|| rendition.to_owned());
        if discontinuities.contains(&first) {
            playlist.push_str("#EXT-X-DISCONTINUITY\n");
        }
        let _ = writeln!(playlist, "#EXT-X-MAP:URI=\"init/{previous_init}.mp4\"");
        let mut entries = entries.into_iter();
        let mut next_index = first;
        let mut pending_duration = false;
        for line in legacy.lines().map(str::trim) {
            if line == "#EXT-X-DISCONTINUITY" || line.starts_with("#EXT-X-PROGRAM-DATE-TIME:") {
                let _ = writeln!(playlist, "{line}");
            } else if line.starts_with("#EXTINF:") {
                if pending_duration {
                    return None;
                }
                let video_init = (role == "video")
                    .then(|| split.fel_video_init(next_index, snapshot.producer_attempt))
                    .flatten();
                let init = video_init.as_deref().unwrap_or(rendition);
                if next_index != first && discontinuities.contains(&next_index) {
                    playlist.push_str("#EXT-X-DISCONTINUITY\n");
                }
                if previous_init != init {
                    let _ = writeln!(playlist, "#EXT-X-MAP:URI=\"init/{init}.mp4\"");
                    previous_init = init.to_owned();
                }
                let entry = entries.next()?;
                pending_duration = true;
                if role == "audio" {
                    let seconds = entry.audio_ticks as f64 / 48_000.0;
                    let _ = writeln!(playlist, "#EXTINF:{seconds:.6},");
                } else {
                    let _ = writeln!(playlist, "{line}");
                }
            } else if !line.starts_with('#') && !line.is_empty() {
                if !pending_duration || u64::try_from(segment_index(line)?).ok()? != next_index {
                    return None;
                }
                let _ = writeln!(playlist, "segment/{next_index}.m4s");
                next_index = next_index.checked_add(1)?;
                pending_duration = false;
            }
        }
        if pending_duration || next_index.checked_sub(1)? != last || entries.next().is_some() {
            return None;
        }
        if snapshot.end_list {
            playlist.push_str("#EXT-X-ENDLIST\n");
        }
        Some((
            playlist.into_bytes(),
            MediaResponseOwner(MediaResponseOwnerKind::Rolling {
                session,
                producer_attempt: snapshot.producer_attempt,
            }),
        ))
    }

    pub async fn segment_for_publication(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
    ) -> Result<SegmentPublication, SegmentOpenError> {
        self.segment_for_publication_before(session_id, name, Instant::now() + SEGMENT_WAIT)
            .await
    }

    pub(crate) async fn segment_for_publication_before(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
        deadline: Instant,
    ) -> Result<SegmentPublication, SegmentOpenError> {
        self.segment_for_publication_role_before(session_id, name, None, deadline)
            .await
    }

    pub async fn native_split_matches_child(
        &self,
        session_id: &str,
        child: &crate::vodserve::ChildMediaRequest,
        deadline: Instant,
    ) -> Result<bool, SegmentOpenError> {
        Ok(self
            .resolve_segment_presentation(session_id, deadline)
            .await?
            .is_some_and(|(session, _, _)| {
                session
                    .native_split
                    .as_ref()
                    .and_then(|split| split.active_ids())
                    .and_then(|ids| ids.for_role(&child.role))
                    .is_some_and(|id| id == child.rendition)
            }))
    }

    async fn resolve_segment_presentation(
        &self,
        session_id: &str,
        deadline: Instant,
    ) -> Result<Option<(Arc<Session>, bool, u64)>, SegmentOpenError> {
        let live_session = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.sessions.lock(),
        )
        .await
        .map_err(|_| SegmentOpenError::Capacity)?
        .get(session_id)
        .cloned();
        let retired = if live_session.is_none() {
            tokio::time::timeout_at(
                tokio::time::Instant::from_std(deadline),
                self.retired_presentations.lock(),
            )
            .await
            .map_err(|_| SegmentOpenError::Capacity)?
            .get(session_id)
            .filter(|retired| {
                Instant::now()
                    < retired
                        .session
                        .retired_release
                        .deadline()
                        .unwrap_or(retired.serve_until)
            })
            .cloned()
        } else {
            None
        };
        let owner = match (live_session, retired) {
            (Some(session), _) => {
                let attempt = session.control.current_producer_attempt();
                Some((session, false, attempt))
            }
            (None, Some(retired)) => Some((retired.session, true, retired.producer_attempt)),
            (None, None) => None,
        };
        Ok(owner)
    }

    pub async fn segment_for_publication_role_before(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
        child: Option<&crate::vodserve::ChildMediaRequest>,
        deadline: Instant,
    ) -> Result<SegmentPublication, SegmentOpenError> {
        self.rolling_object_for_publication_before(session_id, name, child, false, deadline)
            .await
    }

    pub async fn rolling_init_for_inspection_before(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
        deadline: Instant,
    ) -> Result<SegmentPublication, SegmentOpenError> {
        self.rolling_object_for_publication_before(session_id, name, None, true, deadline)
            .await
    }

    async fn rolling_object_for_publication_before(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
        child: Option<&crate::vodserve::ChildMediaRequest>,
        inspecting_init: bool,
        deadline: Instant,
    ) -> Result<SegmentPublication, SegmentOpenError> {
        // Guard against path traversal: segment names are `segNNNNN.ts` only.
        if !is_safe_segment(name) {
            return Ok(SegmentPublication::Missing(None));
        }
        let Some((session, retired_owner, resolved_attempt)) = self
            .resolve_segment_presentation(session_id, deadline)
            .await?
        else {
            return Ok(SegmentPublication::Missing(None));
        };
        // Negative classifications must carry the attempt that was current
        // when this lookup began. If fallback crosses any later await, HTTP's
        // AttemptStatus admission rejects this owner instead of authorizing a
        // predecessor-derived 404 against the successor attempt.
        let current_owner = || {
            MediaResponseOwner(MediaResponseOwnerKind::Rolling {
                session: Arc::clone(&session),
                producer_attempt: resolved_attempt,
            })
        };
        #[cfg(target_os = "linux")]
        let core_copy_output = session
            .core_copy
            .lock()
            .await
            .as_ref()
            .map(|owner| owner.output());
        #[cfg(not(target_os = "linux"))]
        let core_copy_output: Option<()> = None;
        #[cfg(target_os = "linux")]
        if session.selected_core_copy && core_copy_output.is_none() {
            return Ok(SegmentPublication::Missing(Some(current_owner())));
        }
        #[cfg(target_os = "linux")]
        let core_copy_file = if core_copy_output.is_some() {
            let Some(file) =
                plurx_core::adaptive_resources::runtime::copy_vod::CopyFile::from_canonical_name(
                    name,
                )
            else {
                return Ok(SegmentPublication::Missing(Some(current_owner())));
            };
            Some(file)
        } else {
            None
        };
        if !retired_owner && session.failed.load(Relaxed) {
            return Ok(SegmentPublication::Failed(
                PlaylistPublicationError::for_session(session.failure_reason(), &session),
            ));
        }
        if !retired_owner && session.control.is_retired() {
            return Ok(SegmentPublication::Pending(current_owner()));
        }
        let idx = segment_index(name);
        let path = if let Some(child) = child {
            let inventory = session.native_split.as_ref().filter(|inventory| {
                inventory
                    .active_ids()
                    .and_then(|ids| ids.for_role(&child.role))
                    .is_some_and(|id| id == child.rendition)
            });
            let Some(inventory) = inventory else {
                return Ok(SegmentPublication::Missing(Some(current_owner())));
            };
            let requested_init = child.object.strip_suffix(".mp4");
            let alternate_init = requested_init.filter(|id| {
                child.kind == "init"
                    && child.role == "video"
                    && *id != child.rendition.as_str()
                    && inventory.owns_fel_video_init(id, resolved_attempt)
            });
            if child.media_name().as_deref() != Some(name)
                || (child.kind == "init"
                    && requested_init != Some(child.rendition.as_str())
                    && alternate_init.is_none())
            {
                return Ok(SegmentPublication::Missing(Some(current_owner())));
            }
            if let Some(index) = idx {
                let index = u64::try_from(index).map_err(|_| SegmentOpenError::Capacity)?;
                if inventory.window(index, index).is_none() {
                    return Ok(SegmentPublication::Pending(current_owner()));
                }
            }
            session.dir.join(alternate_init.map_or_else(
                || {
                    inventory.child_object(
                        &child.role,
                        idx.map(|_| name),
                        &init_object_name(session.takeover.as_ref().map(|epoch| epoch.owner_epoch)),
                    )
                },
                |id| format!("split-hdr10-{id}.mp4"),
            ))
        } else {
            if let Some(split) = session
                .native_split
                .as_ref()
                .filter(|split| !split.allows_scalar())
            {
                if !split.primary_video() {
                    return Ok(SegmentPublication::Pending(current_owner()));
                }
                if !inspecting_init || idx.is_some() {
                    return Ok(SegmentPublication::Missing(Some(current_owner())));
                }
            }
            session.dir.join(name)
        };
        let (first_retained, requested_visibility) = {
            let segments = session.segments.lock().await;
            (
                segments.first_retained_index(),
                idx.and_then(|index| {
                    segments
                        .segs
                        .iter()
                        .find(|segment| segment.index == index)
                        .map(|segment| segment.visibility)
                }),
            )
        };
        if requested_visibility.is_some_and(|visibility| !visibility.is_servable(Instant::now())) {
            tracing::warn!(
                target: "plurxd::transcode",
                session = %session_log_id(session_id),
                segment = name,
                first_retained_segment = ?first_retained,
                "HLS segment request fell behind the retained playlist window"
            );
            self.emit_session_event(
                session_id,
                &session,
                "segment_unavailable",
                SessionEventFields {
                    reason: Some("segment_pruned"),
                    ms: Some(0),
                    extra: Some(
                        serde_json::json!({
                            "segment": name,
                            "requested_segment": idx,
                            "first_retained_segment": first_retained
                        })
                        .to_string(),
                    ),
                    ..SessionEventFields::default()
                },
            )
            .await;
            return Ok(SegmentPublication::Missing(Some(current_owner())));
        }

        let mut authenticated_cached_file = if let Some(manifest) = &session.cache_manifest {
            // A valid HLS-shaped name is not proof that this generation ever
            // published it. Client probes and stale playlist requests are an
            // ordinary miss; only a listed object whose bytes fail validation
            // can convict and retire the generation.
            if !manifest.contains_object(name) {
                return Ok(SegmentPublication::Missing(Some(current_owner())));
            }
            let verified_object = if session
                .cache_location
                .as_ref()
                .is_some_and(|location| location.storage_class == "shared")
            {
                let Some(shared_cache) = self.shared_cache.as_ref() else {
                    return Err(SegmentOpenError::Capacity);
                };
                let manifest = Arc::clone(manifest);
                let directory = session.dir.clone();
                let name = name.to_owned();
                match shared_cache
                    .run_mount_io("shared_segment_read_timeout", async move {
                        Ok(manifest.open_verified_object(&directory, &name).await)
                    })
                    .await
                {
                    Ok(result) => result,
                    Err(_) => return Err(SegmentOpenError::Capacity),
                }
            } else {
                manifest.open_verified_object(&session.dir, name).await
            };
            match verified_object {
                Ok(Some(opened)) => Some(opened),
                Err(error) if error.is_capacity() => return Err(SegmentOpenError::Capacity),
                Ok(None) | Err(_) => {
                    tracing::error!(
                        target: "plurxd::transcode",
                        session = %session_log_id(session_id),
                        segment = name,
                        "cached object failed its generation manifest"
                    );
                    // Ownership transfer is deliberately before telemetry:
                    // the request can be cancelled at any later await without
                    // abandoning invalidation or exact-session retirement.
                    self.fail_cached_session_integrity(
                        session_id,
                        &session,
                        "segment_object_mismatch",
                    );
                    self.emit_session_event(
                        session_id,
                        &session,
                        "segment_unavailable",
                        SessionEventFields {
                            reason: Some("cache_integrity"),
                            extra: Some(serde_json::json!({"segment": name}).to_string()),
                            ..SessionEventFields::default()
                        },
                    )
                    .await;
                    return Ok(SegmentPublication::Failed(
                        PlaylistPublicationError::for_session(session.failure_reason(), &session),
                    ));
                }
            }
        } else {
            None
        };

        let started_waiting = Instant::now();
        // Taken on the second pass, not here: a segment that is already
        // published is served on the first pass without ever counting as a
        // wait. Every later pass follows a sleep or a replacement retry, so
        // one site covers every way this loop can wait — including the
        // final sleep, the only one a cached session reaches.
        let mut parked: Option<HttpWaitGuard> = None;
        let mut first_pass = true;
        loop {
            if !std::mem::take(&mut first_pass) {
                parked.get_or_insert_with(|| HttpWaitGuard::enter(&session, idx));
            }
            let producer_attempt = if retired_owner {
                Some(resolved_attempt)
            } else {
                session.coherent_path_producer_attempt().await
            };
            let Some(producer_attempt) = producer_attempt else {
                if Instant::now() >= deadline {
                    if session.failed.load(Relaxed) {
                        return Ok(SegmentPublication::Failed(
                            PlaylistPublicationError::for_session(
                                session.failure_reason(),
                                &session,
                            ),
                        ));
                    }
                    return Ok(SegmentPublication::Pending(current_owner()));
                }
                if let Some(failed) = prepublication_failure_before(
                    &session,
                    retired_owner,
                    resolved_attempt,
                    deadline,
                )
                .await
                {
                    return Ok(failed);
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            };
            if !session.cached {
                #[cfg(target_os = "linux")]
                let core_copy_available = core_copy_output
                    .as_ref()
                    .zip(core_copy_file)
                    .map(|(output, file)| output.playlist_names(file))
                    .transpose()
                    .map_err(|_| SegmentOpenError::Capacity)?;
                #[cfg(not(target_os = "linux"))]
                let core_copy_available: Option<bool> = None;
                let current_visibility = if let Some(index) = idx {
                    session
                        .segments
                        .lock()
                        .await
                        .segs
                        .iter()
                        .find(|segment| segment.index == index)
                        .map(|segment| segment.visibility)
                } else {
                    None
                };
                if current_visibility
                    .is_some_and(|visibility| !visibility.is_servable(Instant::now()))
                {
                    return Ok(SegmentPublication::Missing(Some(current_owner())));
                }
                let within_split_frontier = if let (Some(_), Some(index)) = (child, idx) {
                    session
                        .publication
                        .lock()
                        .await
                        .served
                        .as_ref()
                        .is_some_and(|snapshot| {
                            snapshot.producer_attempt == producer_attempt
                                && index <= snapshot.last_segment
                        })
                } else {
                    true
                };
                let available = if let Some(published) = core_copy_available {
                    published
                        && (!retired_owner
                            || self
                                .retired_presentations
                                .lock()
                                .await
                                .get(session_id)
                                .is_some_and(|retired| {
                                    retired.producer_attempt == producer_attempt
                                        && Arc::ptr_eq(&retired.session, &session)
                                        && Instant::now()
                                            < retired
                                                .session
                                                .retired_release
                                                .deadline()
                                                .unwrap_or(retired.serve_until)
                                }))
                } else if retired_owner {
                    let owner_current = self
                        .retired_presentations
                        .lock()
                        .await
                        .get(session_id)
                        .is_some_and(|retired| {
                            retired.producer_attempt == producer_attempt
                                && Arc::ptr_eq(&retired.session, &session)
                                && Instant::now()
                                    < retired
                                        .session
                                        .retired_release
                                        .deadline()
                                        .unwrap_or(retired.serve_until)
                        });
                    owner_current
                        && idx.is_none_or(|_| {
                            current_visibility
                                .is_some_and(|visibility| visibility.is_servable(Instant::now()))
                        })
                } else {
                    session
                        .publication
                        .lock()
                        .await
                        .served
                        .as_ref()
                        .filter(|snapshot| snapshot.producer_attempt == producer_attempt)
                        .is_some_and(|snapshot| {
                            idx.is_none_or(|index| {
                                current_visibility.is_some_and(|visibility| {
                                    visibility.is_servable(Instant::now())
                                }) || (snapshot.first_segment <= index
                                    && index <= snapshot.last_segment)
                            })
                        })
                };
                if !available || !within_split_frontier {
                    if retired_owner {
                        return Ok(SegmentPublication::Missing(Some(current_owner())));
                    }
                    if Instant::now() >= deadline {
                        return Ok(SegmentPublication::Pending(current_owner()));
                    }
                    if let Some(failed) = prepublication_failure_before(
                        &session,
                        retired_owner,
                        resolved_attempt,
                        deadline,
                    )
                    .await
                    {
                        return Ok(failed);
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            }
            #[cfg(target_os = "linux")]
            let opened_copy =
                if let Some((output, file)) = core_copy_output.as_ref().zip(core_copy_file) {
                    output
                        .file_len(file)
                        .await
                        .map_err(|_| SegmentOpenError::Capacity)?
                        .map(|len| {
                            (
                                crate::vodserve::ReadyFile::Copy {
                                    output: output.clone(),
                                    file,
                                    len,
                                },
                                Some(len),
                                None,
                            )
                        })
                } else {
                    None
                };
            #[cfg(not(target_os = "linux"))]
            let opened_copy: Option<(
                crate::vodserve::ReadyFile,
                Option<u64>,
                Option<plurx_core::transcode::manifest::VerifiedObjectLease>,
            )> = None;
            let enhanced = child
                .filter(|child| child.role == "video")
                .and(idx)
                .and_then(|index| u64::try_from(index).ok())
                .and_then(|index| {
                    session
                        .native_split
                        .as_ref()?
                        .fel_object(index, producer_attempt)
                });
            let path = enhanced.map_or_else(|| path.clone(), |object| session.dir.join(object));
            let opened = if core_copy_output.is_some() {
                // A selected copy object is readable only through its counted
                // scratch cell. A miss cannot fall through to an uncharged
                // pathname open in the legacy rolling directory.
                opened_copy
            } else if let Some(opened) = authenticated_cached_file.take() {
                Some((opened.file.into(), Some(opened.bytes), Some(opened.lease)))
            } else if session.cached {
                plurx_core::transcode::manifest::open_bounded_regular_object(&session.dir, name)
                    .await
                    .ok()
                    .flatten()
                    .map(|(file, len)| (file.into(), Some(len), None))
            } else {
                tokio::fs::File::open(&path)
                    .await
                    .ok()
                    .map(|file| (file.into(), None, None))
            };
            if let Some((file, authenticated_len, snapshot_lease)) = opened {
                let len = match authenticated_len {
                    Some(len) => len,
                    None => match file.length().await {
                        Ok(len) => len,
                        Err(_) => {
                            return Ok(SegmentPublication::Unavailable(MediaResponseOwner(
                                MediaResponseOwnerKind::Rolling {
                                    session: Arc::clone(&session),
                                    producer_attempt,
                                },
                            )));
                        }
                    },
                };
                // The handle and its owner fence must describe the same
                // producer attempt. If replacement crossed the open, discard
                // the old handle and retry against the successor directory;
                // sampling only at EOF would let predecessor bytes advance
                // the successor's frontier.
                if retired_owner {
                    let exact = self
                        .retired_presentations
                        .lock()
                        .await
                        .get(session_id)
                        .is_some_and(|retired| {
                            retired.producer_attempt == producer_attempt
                                && Arc::ptr_eq(&retired.session, &session)
                                && Instant::now()
                                    < retired
                                        .session
                                        .retired_release
                                        .deadline()
                                        .unwrap_or(retired.serve_until)
                        });
                    if !exact {
                        return Ok(SegmentPublication::Missing(Some(current_owner())));
                    }
                } else if session.replacing_child.load(Acquire)
                    || session.control.current_producer_attempt() != producer_attempt
                    || session.compatibility_producer_attempt() != producer_attempt
                {
                    continue;
                }
                let waited = started_waiting.elapsed();
                if idx.is_some() && waited >= SEGMENT_WAIT_EVENT_MIN {
                    let waited_ms = waited.as_millis().min(i64::MAX as u128) as i64;
                    tracing::warn!(
                        target: "plurxd::transcode",
                        session = %session_log_id(session_id),
                        segment = name,
                        waited_ms,
                        progress_idle_ms = session
                            .progress
                            .stalled_for()
                            .as_millis()
                            .min(i64::MAX as u128) as i64,
                        "HLS segment became available after the client had to wait"
                    );
                    self.emit_session_event(
                        session_id,
                        &session,
                        "segment_wait",
                        SessionEventFields {
                            reason: Some("producer_late"),
                            ms: Some(waited_ms),
                            extra: Some(
                                serde_json::json!({
                                    "segment": name,
                                    "progress_idle_ms": session
                                        .progress
                                        .stalled_for()
                                        .as_millis()
                                        .min(i64::MAX as u128) as i64
                                })
                                .to_string(),
                            ),
                            ..SessionEventFields::default()
                        },
                    )
                    .await;
                }
                let encoder = (*session.encoder_label.lock().await).to_owned();
                let (segment_start_ms, segment_duration_ms) = match idx {
                    Some(index) => session.segments.lock().await.window_ms_of(index).map_or(
                        (None, None),
                        |(start_ms, end_ms)| {
                            (Some(start_ms), Some(end_ms.saturating_sub(start_ms)))
                        },
                    ),
                    None => (None, None),
                };
                let delivery = SegmentDelivery::new(
                    SegmentDeliveryContext {
                        store: Arc::clone(&self.store),
                        session: Arc::clone(&session),
                        producer_attempt,
                        session_id: session_id.to_owned(),
                        segment: name.to_owned(),
                        segment_start_ms,
                        segment_duration_ms,
                        encoder,
                    },
                    len,
                    snapshot_lease,
                );
                return Ok(SegmentPublication::Ready(Box::new(SegmentFile {
                    file,
                    len,
                    delivery,
                })));
            }
            if retired_owner {
                return Ok(SegmentPublication::Missing(Some(current_owner())));
            }
            // Give up if the session was declared dead, or ffmpeg has exited and
            // the file still isn't there.
            if session.failed.load(Relaxed) {
                let failure = session.failure_reason();
                let waited_ms = started_waiting.elapsed().as_millis().min(i64::MAX as u128) as i64;
                tracing::error!(
                    target: "plurxd::transcode",
                    session = %session_log_id(session_id),
                    segment = name,
                    waited_ms,
                    reason = failure.code(),
                    "HLS segment request ended because its producer failed"
                );
                self.emit_session_event(
                    session_id,
                    &session,
                    "segment_unavailable",
                    SessionEventFields {
                        reason: Some(failure.code()),
                        ms: Some(waited_ms),
                        extra: Some(
                            serde_json::json!({
                                "segment": name,
                                "failure": failure.message(),
                                "progress_idle_ms": session
                                    .progress
                                    .stalled_for()
                                    .as_millis()
                                    .min(i64::MAX as u128) as i64
                            })
                            .to_string(),
                        ),
                        ..SessionEventFields::default()
                    },
                )
                .await;
                return Ok(SegmentPublication::Failed(
                    PlaylistPublicationError::for_session(failure, &session),
                ));
            }
            if let Some((failure, published_segment)) = session
                .published_producer_ended_before(producer_attempt, deadline)
                .await
            {
                let beyond_frontier = producer_request_beyond_frontier(idx, published_segment);
                if beyond_frontier {
                    let waited_ms =
                        started_waiting.elapsed().as_millis().min(i64::MAX as u128) as i64;
                    tracing::warn!(
                        target: "plurxd::transcode",
                        session = %session_log_id(session_id),
                        segment = name,
                        requested_segment = ?idx,
                        published_segment = ?published_segment,
                        waited_ms,
                        reason = failure.code(),
                        "HLS request crossed the retained frontier of an ended published producer"
                    );
                    return Ok(SegmentPublication::Failed(
                        PlaylistPublicationError::for_session(failure, &session),
                    ));
                }
            }
            let timed_out = Instant::now() >= deadline;
            if timed_out {
                let waited_ms = started_waiting.elapsed().as_millis().min(i64::MAX as u128) as i64;
                let reason = "producer_timeout";
                tracing::error!(
                    target: "plurxd::transcode",
                    session = %session_log_id(session_id),
                    segment = name,
                    waited_ms,
                    reason,
                    progress_idle_ms = session
                        .progress
                        .stalled_for()
                        .as_millis()
                        .min(i64::MAX as u128) as i64,
                    "HLS segment was not available within the delivery window"
                );
                self.emit_session_event(
                    session_id,
                    &session,
                    "segment_unavailable",
                    SessionEventFields {
                        reason: Some(reason),
                        ms: Some(waited_ms),
                        extra: Some(
                            serde_json::json!({
                                "segment": name,
                                "progress_idle_ms": session
                                    .progress
                                    .stalled_for()
                                    .as_millis()
                                    .min(i64::MAX as u128) as i64
                            })
                            .to_string(),
                        ),
                        ..SessionEventFields::default()
                    },
                )
                .await;
                return Ok(SegmentPublication::Pending(current_owner()));
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Compatibility facade for internal probes and older tests. HTTP serving
    /// uses [`Self::segment_for_publication`] so negative outcomes retain their
    /// exact response owner and typed failure classification.
    #[cfg(test)]
    pub async fn segment(
        self: &Arc<Self>,
        session_id: &str,
        name: &str,
    ) -> Result<Option<SegmentFile>, SegmentOpenError> {
        self.segment_for_publication(session_id, name)
            .await
            .map(|outcome| match outcome {
                SegmentPublication::Ready(file) => Some(*file),
                SegmentPublication::Missing(_)
                | SegmentPublication::Unavailable(_)
                | SegmentPublication::Pending(_)
                | SegmentPublication::Failed(_) => None,
            })
    }
}

/// C5: while waiting for an object of exact attempt `attempt` that has no
/// served playlist yet, recognise that this attempt has ended. The producer
/// is not coming back, so the wait answers its typed `ProducerEnded`
/// stamped with *that* attempt instead of polling until the request
/// deadline. A retry or a replacement in progress keeps waiting, and a
/// superseded attempt is left to the existing owner-transition rejection.
async fn prepublication_failure_before(
    session: &Arc<Session>,
    retired_owner: bool,
    attempt: u64,
    deadline: Instant,
) -> Option<SegmentPublication> {
    if retired_owner || session.cached {
        return None;
    }
    match session
        .prepublication_attempt_outcome_before(attempt, deadline)
        .await
    {
        crate::playback_control::PrepublicationAttemptOutcome::Failed(reason) => Some(
            SegmentPublication::Failed(PlaylistPublicationError::for_attempt(
                PlaylistError::ProducerEnded(reason),
                session,
                attempt,
            )),
        ),
        crate::playback_control::PrepublicationAttemptOutcome::Superseded
        | crate::playback_control::PrepublicationAttemptOutcome::Waiting => None,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod native_fel_deadline_tests {
    use super::*;
    use futures_util::FutureExt;

    #[tokio::test(start_paused = true)]
    async fn rolling_fel_guard_stops_at_publication_owner_change_or_fixed_budget() {
        let root = crate::test_tempdir().expect("rolling fixture");
        let session = crate::transcode::test_support::test_session(root.path().to_owned());
        let split = crate::copyseg::NativeSplitInventory::default();
        split.seed_for_http_test(1);
        split.choose(Some((0, 0))).expect("active split");
        let cancellation = tokio_util::sync::CancellationToken::new();
        let attempt = session.control.current_producer_attempt();
        let snapshot = || ServedPlaylistSnapshot {
            raw: Arc::from(b"#EXTM3U\n".as_slice()),
            producer_attempt: attempt,
            revision: 1,
            first_segment: 0,
            last_segment: 8,
            end_ms: 50_000,
            duration_ms: 50_000,
            end_list: false,
            available_at: Instant::now(),
        };

        for (publish, replace) in [(true, false), (false, true), (false, false)] {
            session.publication.lock().await.served = Some(snapshot());
            let deadline = tokio::time::Instant::now() + Duration::from_secs(24);
            let watcher = wait_for_native_fel_target_loss(
                &session,
                &split,
                attempt,
                9,
                &cancellation,
                Some(deadline),
                false,
            );
            tokio::pin!(watcher);
            assert!(watcher.as_mut().now_or_never().is_none());
            tokio::time::advance(Duration::from_secs(9)).await;
            assert!(watcher.as_mut().now_or_never().is_none());

            if publish || replace {
                let mut clock = session.publication.lock().await;
                let served = clock.served.as_mut().expect("current snapshot");
                if publish {
                    served.last_segment = 9;
                } else {
                    served.producer_attempt = attempt + 1;
                }
                drop(clock);
                split.changed.notify_waiters();
                assert_eq!(
                    watcher.as_mut().now_or_never(),
                    Some("native splice lost the unpublished target"),
                );
            } else {
                split.changed.notify_waiters();
                assert!(watcher.as_mut().now_or_never().is_none());
                tokio::time::advance(Duration::from_secs(15)).await;
                assert_eq!(watcher.await, "native splice candidate budget expired");
            }
        }
    }

    /// An HDR10 render with its return already verified has no rolling
    /// budget. The frontier passing its index does not wake `changed`, so
    /// the watcher's own tick must end it: index 10 of the 2026-12-20 lab run
    /// rendered 25.5 s after the frontier had moved from 8 to 11.
    #[tokio::test(start_paused = true)]
    async fn unbudgeted_fel_render_ends_when_the_frontier_passes_without_a_wake() {
        let root = crate::test_tempdir().expect("rolling fixture");
        let session = crate::transcode::test_support::test_session(root.path().to_owned());
        let split = crate::copyseg::NativeSplitInventory::default();
        split.seed_for_http_test(1);
        split.choose(Some((0, 0))).expect("active split");
        let cancellation = tokio_util::sync::CancellationToken::new();
        let attempt = session.control.current_producer_attempt();
        session.publication.lock().await.served = Some(ServedPlaylistSnapshot {
            raw: Arc::from(b"#EXTM3U\n".as_slice()),
            producer_attempt: attempt,
            revision: 1,
            first_segment: 0,
            last_segment: 8,
            end_ms: 50_000,
            duration_ms: 50_000,
            end_list: false,
            available_at: Instant::now(),
        });
        let watcher = wait_for_native_fel_target_loss(
            &session,
            &split,
            attempt,
            10,
            &cancellation,
            None,
            true,
        );
        tokio::pin!(watcher);
        assert!(watcher.as_mut().now_or_never().is_none());
        tokio::time::advance(Duration::from_secs(30)).await;
        assert!(
            watcher.as_mut().now_or_never().is_none(),
            "no budget of its own"
        );

        session
            .publication
            .lock()
            .await
            .served
            .as_mut()
            .expect("current snapshot")
            .last_segment = 11;
        tokio::time::advance(Duration::from_millis(1_100)).await;
        assert_eq!(watcher.await, NATIVE_FEL_TARGET_LOST);
    }
}

#[cfg(test)]
mod prepublication_wait_tests {
    /// C5 (M5): both 100 ms sleep branches of the init/segment wait classify
    /// the exact attempt before sleeping again, so a producer that died
    /// before its first served playlist ends the wait on the next poll
    /// instead of at the request deadline (the 55 s master.m3u8).
    #[test]
    fn both_wait_branches_classify_the_exact_attempt_before_sleeping() {
        let source = include_str!("publication.rs");
        let wait = source
            .split_once("pub(crate) async fn segment_for_publication_before(")
            .expect("wait function")
            .1
            .split_once("let opened = if core_copy_output.is_some() {")
            .expect("the wait before any object is opened")
            .0;
        // The two branches that wait before this attempt has a served
        // snapshot: no coherent attempt yet, and no snapshot for it. The
        // later sleep waits on an attempt that has published, whose ended
        // producer `published_producer_ended_before` already recognises.
        let sleeps = wait
            .match_indices("tokio::time::sleep(Duration::from_millis(100)).await;")
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        assert_eq!(sleeps.len(), 2, "the two sleep branches");
        for sleep in sleeps {
            let before = &wait[..sleep];
            let check = before
                .rfind("prepublication_failure_before(")
                .expect("a terminal check precedes every sleep");
            assert!(
                !before[check..].contains("continue;"),
                "the check is in the same branch as the sleep it guards"
            );
            assert!(before[check..].contains("resolved_attempt"));
        }
    }
}

#[cfg(test)]
mod native_fel_lead_tests {
    use super::{native_fel_render_fits, newest_fitting_native_fel_candidate};
    use std::time::Duration;

    fn grid() -> plurx_core::transcode::VodFrameGrid {
        plurx_core::transcode::VodFrameGrid::new(24000, 1001).expect("23.976 grid")
    }

    /// The 2026-12-20 lab run: segment 9 (159 pictures) rendered in 20.0 s,
    /// about 126 ms a picture, while the frontier moved at viewing speed.
    /// Its successor sat one segment (159 pictures, 6.6 s) past the
    /// frontier and could not win; a segment 30 s ahead can.
    #[test]
    fn a_measured_render_only_targets_segments_it_can_finish_first() {
        let per_sample = Some(Duration::from_millis(20_000) / 159);
        assert!(!native_fel_render_fits(grid(), per_sample, 159, 159));
        assert!(native_fel_render_fits(grid(), per_sample, 159, 720));
    }

    #[test]
    fn the_latest_feasible_candidate_can_precede_a_longer_segment() {
        let pending = [(1, 160), (2, 24), (3, 160), (4, 48)];
        let render_per_sample = Some(Duration::from_millis(100));
        let fits = |(index, samples): &(u64, u64)| {
            let frames_ahead = pending
                .iter()
                .take_while(|(sealed, _)| sealed < index)
                .map(|(_, frames)| frames)
                .sum();
            native_fel_render_fits(grid(), render_per_sample, *samples, frames_ahead)
        };
        assert!(!fits(&pending[2]));
        assert_eq!(
            newest_fitting_native_fel_candidate(&pending, &fits),
            Some((2, 24))
        );
    }

    #[test]
    fn the_first_render_is_admitted_because_it_is_the_first_measurement() {
        assert!(native_fel_render_fits(grid(), None, 159, 0));
    }

    #[test]
    fn a_render_at_viewing_speed_needs_its_own_length_of_lead() {
        // 1001/24000 s a picture is real time for a 23.976 grid.
        let real_time = Some(Duration::from_nanos(41_708_334));
        assert!(!native_fel_render_fits(grid(), real_time, 159, 158));
        assert!(native_fel_render_fits(grid(), real_time, 159, 160));
    }

    /// Every native FEL render, HDR10 included, races the loss of its
    /// unpublished target instead of awaiting the render alone.
    #[test]
    fn every_native_fel_render_races_target_loss() {
        let source = include_str!("publication.rs");
        let splice = source
            .split_once("pub async fn run_native_fel_splice(")
            .expect("splice")
            .1
            .split_once("pub async fn native_split_master(")
            .expect("splice body")
            .0;
        assert_eq!(
            splice.matches("wait_for_native_fel_target_loss(").count(),
            1
        );
        assert!(!splice.contains("render.await?"), "an unwatched render");
    }
}
