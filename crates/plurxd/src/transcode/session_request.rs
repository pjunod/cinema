use super::*;

/// Human-facing F+ result for the media this session actually serves.
/// It is observational metadata, never part of a rendition's byte identity.
#[derive(Debug, Clone, serde::Serialize, PartialEq)]
pub struct RefitPlaybackReport {
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gain: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl RefitPlaybackReport {
    pub fn fitted(gain: Option<f64>) -> Self {
        Self {
            state: "fitted",
            gain,
            reason: None,
        }
    }

    pub fn identity(reason: String) -> Self {
        Self {
            state: "identity",
            gain: None,
            reason: Some(reason),
        }
    }
}

/// A live session, as the activity page sees it.
#[derive(Clone, serde::Serialize)]
pub struct SessionInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dolby_vision_refit: Option<RefitPlaybackReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_refit_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_refit_identity_reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vod_observation: Option<crate::vodserve::VodActivityObservation>,
    pub id: String,
    /// `vod` for the immutable presentation; `live-recovery` for the
    /// temporary growing-HLS compatibility engine.
    pub presentation: &'static str,
    pub file_id: i64,
    pub item_id: i64,
    pub item_title: String,
    pub user_name: String,
    pub target_height: i64,
    pub encoder: &'static str,
    /// Present only when this session's delivered bytes use the CPU zscale
    /// chain. `default` is the documented policy assumption, not source truth.
    pub tone_map_peak_nits: Option<u32>,
    pub tone_map_peak_source: Option<&'static str>,
    /// The delivered picture is tone-mapped: HDR input, SDR output, on any
    /// pipeline. The peak above is optional detail that only some graphs
    /// expose; clients show tone mapping from this flag.
    pub tone_mapped: bool,
    pub started_unix: i64,
    pub idle_seconds: u64,
    /// Last capability-authenticated resource this viewer requested. A stalled
    /// client that keeps polling playlists is different from one that stopped
    /// making requests altogether, even when both have the same idle age.
    pub last_request: &'static str,
    /// Which liveness contract owns this rolling generation. `explicit`
    /// begins only after a newly accepted control sequence carries a complete
    /// demand snapshot; media-only viewers remain visible during rollout.
    pub lease_mode: &'static str,
    /// Actor lifecycle verdict. Expiry may be visible briefly while the repair
    /// pass performs process and scratch teardown; serving is already fenced.
    pub lease_state: &'static str,
    /// The timeout currently enforced by the actor. Legacy viewers retain the
    /// rollout-compatible lifetime; explicit viewers receive the shorter
    /// deadline renewed by control or authenticated media consumption.
    pub lease_timeout_ms: Option<u32>,
    /// Presentation admission is actor-owned and finite. A positive remaining
    /// value is time left for accepted Rendering progress, not lease time.
    pub startup_state: Option<&'static str>,
    pub startup_remaining_ms: Option<i64>,
    pub presentation_progress_seen: Option<bool>,
    /// Produced inventory and the immutable served snapshot are distinct.
    /// These coordinates expose that separation without making clients infer
    /// it from playlist fetch timing.
    pub produced_end_ms: Option<i64>,
    pub served_end_ms: Option<i64>,
    /// Cumulative publication-budget diagnostics. The sequence is absent in
    /// legacy bootstrap mode; every endpoint is attempt-relative.
    pub budget_anchor_sequence: Option<u64>,
    pub allowed_end_ms: Option<i64>,
    pub carried_surplus_ms: Option<i64>,
    pub demand_observation_age_ms: Option<i64>,
    pub staged_bytes: i64,
    pub playlist_target_ms: Option<i64>,
    pub served_revision: Option<u64>,
    pub last_segment_advanced_idle_ms: Option<i64>,
    pub next_publication_in_ms: Option<i64>,
    pub publication_deadline_remaining_ms: Option<i64>,
    /// Maintenance and rate provenance are labels over measured state, not
    /// feature gates or policy inputs.
    pub maintenance_state: &'static str,
    pub rate_estimate_source: &'static str,
    pub estimate_active_speed: Option<f64>,
    pub pause_grace_remaining_ms: Option<i64>,
    pub retirement_reason: Option<&'static str>,
    /// Object-lifetime accounting. Advertised and Grace bytes are both
    /// included in live bytes until physical deletion succeeds.
    pub advertised_bytes: i64,
    pub grace_bytes: i64,
    pub reserved_bytes: Option<i64>,
    pub live_bytes: i64,
    /// Last accepted viewer intent and render facts. These are observations,
    /// not inferred recovery decisions.
    pub control_demand: Option<&'static str>,
    pub reported_position_ms: Option<i64>,
    pub client_runway_ms: Option<i64>,
    pub render_state: Option<&'static str>,
    /// Contiguous, complete, retained media at the latest accepted absolute
    /// film-time anchor. `missing` carries a measured zero; `unavailable`
    /// deliberately carries no seconds.
    pub server_ready_state: &'static str,
    pub server_ready_anchor_ms: Option<i64>,
    pub server_ready_end_ms: Option<i64>,
    pub server_ready_seconds: Option<f64>,
    /// A retained interval after an unavailable anchor. Debug consumers may
    /// show it, but it is never runway at the playhead.
    pub server_next_ready_start_ms: Option<i64>,
    pub server_next_ready_end_ms: Option<i64>,
    /// The pacing authority and its measured high-water coordinates. The
    /// legacy policy is download-frontier inference; explicit policy is
    /// actor-owned demand plus reported playhead/runway.
    pub production_policy: &'static str,
    pub production_ahead_seconds: Option<i64>,
    pub production_target_seconds: Option<i64>,
    /// Bounded actor-owned producer control truth. `None` means the rolling
    /// actor was unavailable or this is immutable VOD, rather than inferring
    /// control state from compatibility fields.
    pub producer_control: Option<crate::playback_control::RollingProducerOperationalSnapshot>,
    /// Compatibility-derived producer summary retained for existing Activity
    /// consumers. `producer_control` is the actor-owned source for deadline
    /// and ingress truth; this field remains non-authoritative until the M4
    /// decision/executor cutover removes the remaining compatibility inputs.
    pub producer_state: &'static str,
    /// Actor-owned rolling attempt and delivery coordinates. Immutable VOD is
    /// `None`; an unavailable rolling actor reports the once-sampled fallback
    /// attempt so exact terminal facts remain attributable. Attempt zero is a
    /// valid compatibility cache generation with no child process.
    pub producer_attempt: Option<u64>,
    pub playlist_ready: Option<bool>,
    pub published_segment: Option<i64>,
    pub next_media_sequence: Option<i64>,
    pub pending_fetched_segment: Option<i64>,
    /// Cumulative encode rate as a multiple of realtime, as ffmpeg reports it.
    pub speed: Option<f64>,
    /// Rate over the last few seconds. This is the one that answers "is the
    /// server keeping up *now*" — the cumulative figure hides a slowdown
    /// behind a fast start, which is exactly the shape a session takes when
    /// its burst has ended and the encoder can't hold realtime.
    pub recent_speed: Option<f64>,
    /// Attempt-bound progress from an actual producer's completed media.
    pub resource_service: Option<plurx_core::resource_observation::ServiceObservation>,
    /// Content produced so far, in ms from this session's start offset.
    pub out_time_ms: Option<i64>,
    /// Wall time since ffmpeg's output timestamp last advanced. Unlike
    /// `recent_speed`, this remains decisive when the producer has stopped
    /// emitting samples entirely. `-1` is explicit unknown when neither an
    /// actor snapshot nor an exact-attempt compatibility projection exists.
    pub progress_idle_ms: i64,
    /// Exact process terminal facts for the actor attempt above. `code` is
    /// present for ordinary exits; `signal` is present for Unix signal exits.
    /// Success is kept separately because platforms may report neither code
    /// nor signal for a terminal status.
    pub producer_exit_success: Option<bool>,
    pub producer_exit_code: Option<i32>,
    pub producer_exit_signal: Option<i32>,
    pub producer_exit_idle_ms: Option<i64>,
    /// End of the newest complete, fetchable segment on the session timeline.
    pub published_end_ms: Option<i64>,
    /// End of the highest segment the client has requested.
    pub fetched_end_ms: i64,
    /// Highest segment ordinal requested by the client.
    pub fetched_segment: Option<i64>,
    /// First segment still present after retention pruning.
    pub first_retained_segment: Option<i64>,
    /// `sliding` for every rolling session from its first response, and `vod`
    /// for a completed cache hit. Retention never changes this contract.
    pub playlist_shape: &'static str,
    /// Published media beyond the client's download frontier — the reserve a
    /// hiccup gets to spend. Not measured from the playhead: the client has
    /// usually fetched further than it is showing.
    pub ahead_seconds: Option<i64>,
    /// The active limit keeping this session held. Capacity reasons take
    /// precedence when more than one limit is above its release point.
    pub hold_reason: Option<AheadHoldReason>,
    /// Present only for a time-held session.
    pub resume_below_seconds: Option<i64>,
    /// Present only for a per-session or global byte hold. For `global`, this
    /// is the release point for total live scratch across every session.
    pub resume_below_bytes: Option<i64>,
    /// The same reserve in bytes, which is what actually bounds the disk.
    pub ahead_bytes: Option<i64>,
    /// Segment bytes handed to this client since the session opened.
    pub delivered_bytes: i64,
    /// Recent delivery rate in BITS per second, or `None` before a window has
    /// closed. Measured here rather than in the player because only the server
    /// sees every transport — Safari's native HLS reports no such number, and
    /// hls.js's estimator exists only when hls.js is doing the fetching.
    pub delivered_bps: Option<i64>,
    /// How long since that rate was last recomputed. A client with a full
    /// buffer stops fetching, which is health, not a slow link — the rate keeps
    /// its last real value and this says how old it is, so a reader can tell a
    /// measurement from a memory.
    pub delivered_idle_ms: i64,
    /// Media requests parked waiting for publication right now: rolling
    /// sessions measure it in their [`HttpWaitLedger`], VOD from its bounded
    /// wait pool. The diagnostics-only VOD delivery listing does not carry the
    /// pool and reports zero.
    pub http_wait_count: usize,
    pub http_wait_oldest_ms: Option<i64>,
    pub http_wait_segment: Option<i64>,
    /// Server generation time. Clients also retain receipt time so wire age
    /// and local display age remain different observations.
    pub status_generated_unix_ms: i64,
    /// Effective ffmpeg input pace, matching `StreamInfo.readrate`.
    pub readrate: f64,
    pub suspended: bool,
    /// Number of times this producer entered a held state. This stays visible
    /// after resume so a flapping session cannot look healthy merely because
    /// the activity poll landed between transitions.
    pub suspend_count: u64,
    /// How this session reached this node, for the Activity page's cluster
    /// path. Process-private: the public `sessions` array never carries it.
    #[serde(skip)]
    pub placement: SessionPlacement,
}

/// How a session came to run on this node (CLUSTER-FEATURE-VISIBILITY.md,
/// "Activity roles"). Neither field is set for a session this node accepted
/// from a viewer and runs itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionPlacement {
    /// The peer whose authenticated remote START created this session: the
    /// node that placed the work here, which relays it to the viewer.
    pub placed_by_node_id: Option<String>,
    /// Set when this session continues an expired incarnation. The inner
    /// value names the previous owner when the takeover recorded it.
    pub taken_over_from: Option<Option<String>>,
}

impl SessionPlacement {
    pub(crate) fn requested_heap_bytes(&self) -> usize {
        self.placed_by_node_id.as_ref().map_or(0, String::capacity)
            + self
                .taken_over_from
                .as_ref()
                .and_then(Option::as_ref)
                .map_or(0, String::capacity)
    }
}

/// The two honest shapes returned by `/hls/{session}/status`. Kept untagged so
/// existing live clients see byte-for-byte the object they already consume;
/// the VOD arm adds only the fields that presentation can actually measure.
#[derive(Clone, serde::Serialize)]
#[serde(untagged)]
pub enum HlsSessionInfo {
    Live(Box<SessionInfo>),
    Vod(Box<crate::vodserve::VodSessionInfo>),
}

/// Monotone failover coordinates sampled for the owner's two-second liveness
/// batch. This intentionally excludes activity-page locks and byte accounting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SessionFrontier {
    pub produced_playable_through_ms: i64,
    pub fetched_through_ms: i64,
    pub media_sequence: i64,
}

/// Coordinates selected before an expired incarnation is reproduced locally.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SessionTakeoverStart {
    /// Process-local capability chosen by the settlement supervisor before
    /// creation. Knowing it in advance lets that supervisor reap an exact
    /// worker even if the creation task panics after manager registration.
    pub provisional_session_id: String,
    /// The durable incarnation this generation continues. Teardown keys off
    /// the incarnation rather than the process-local request record, because
    /// a successor is not created by any request on this node.
    pub incarnation_id: String,
    /// The replicated row's `media_origin_ms`: the fixed zero every
    /// generation's frontier is measured from. The offset a session finally
    /// records is the difference between the origin it *achieved* and this
    /// base, so a copy session's keyframe pull-back cannot over-report
    /// progress and strand media no generation ever produces.
    pub origin_base_ms: i64,
    /// Where this generation was asked to resume, relative to `origin_base_ms`.
    pub frontier_offset_ms: i64,
    pub media_sequence: i64,
    pub discontinuity_sequence: i64,
    pub owner_epoch: i64,
    /// The owner whose lease expired, when known. Observation only: the
    /// Activity page says "taken over from" it; nothing fences on it.
    pub predecessor_node_id: Option<String>,
}

#[derive(Debug)]
pub(super) enum CopyInitValidationError {
    StateChanged,
    Invalid(String),
}

pub(super) fn copy_init_attempt_is_current(session: &Session, producer_attempt: u64) -> bool {
    session.actor_prepublication_producer.load(Acquire)
        && !session.replacing_child.load(Acquire)
        && !session.control.is_retired()
        && session.control.current_producer_attempt() == producer_attempt
}

async fn read_bounded_copy_object(
    session: &Session,
    producer_attempt: u64,
    name: &str,
    deadline: tokio::time::Instant,
) -> Result<Vec<u8>, CopyInitValidationError> {
    let path = session.dir.join(name);
    let metadata = loop {
        if !copy_init_attempt_is_current(session, producer_attempt) {
            return Err(CopyInitValidationError::StateChanged);
        }
        match tokio::time::timeout_at(deadline, tokio::fs::metadata(&path)).await {
            Err(_) => return Err(CopyInitValidationError::StateChanged),
            Ok(Ok(metadata)) => break metadata,
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                if tokio::time::timeout_at(deadline, tokio::time::sleep(Duration::from_millis(10)))
                    .await
                    .is_err()
                {
                    return Err(CopyInitValidationError::StateChanged);
                }
            }
            Ok(Err(error)) => {
                return Err(CopyInitValidationError::Invalid(format!(
                    "could not inspect emitted object {name}: {error}"
                )));
            }
        }
    };
    if !metadata.file_type().is_file()
        || metadata.len() > plurx_core::transcode::manifest::MAX_OBJECT_BYTES
    {
        return Err(CopyInitValidationError::Invalid(format!(
            "emitted object {name} is not a bounded regular file"
        )));
    }
    let bytes = tokio::time::timeout_at(deadline, tokio::fs::read(&path))
        .await
        .map_err(|_| CopyInitValidationError::StateChanged)?
        .map_err(|error| {
            CopyInitValidationError::Invalid(format!(
                "could not read emitted object {name}: {error}"
            ))
        })?;
    if bytes.len() as u64 != metadata.len()
        || bytes.len() as u64 > plurx_core::transcode::manifest::MAX_OBJECT_BYTES
    {
        return Err(CopyInitValidationError::Invalid(format!(
            "emitted object {name} changed during validation"
        )));
    }
    if !copy_init_attempt_is_current(session, producer_attempt) {
        return Err(CopyInitValidationError::StateChanged);
    }
    Ok(bytes)
}

/// Validate the copy output immediately before the actor's first-media handoff.
/// FFmpeg creates init.mp4 empty and writes it in place even with `temp_file`.
/// The first completed segment is renamed only after the init is finished, so
/// wait for that publication before reading the decoder configuration.
pub(super) async fn validate_copy_init_before_publication(
    session: &Session,
    producer_attempt: u64,
    deadline: Instant,
) -> Result<plurx_core::fmp4::HevcSampleEntryLayout, CopyInitValidationError> {
    let started = Instant::now();
    let result =
        validate_copy_init_before_publication_inner(session, producer_attempt, deadline).await;
    tracing::info!(
        target: "plurxd::transcode",
        file_id = session.file_id,
        producer_attempt,
        phase = "copy_init_validation",
        elapsed_ms = started.elapsed().as_millis() as u64,
        outcome = match &result {
            Ok(_) => "validated",
            Err(CopyInitValidationError::StateChanged) => "state_changed",
            Err(CopyInitValidationError::Invalid(_)) => "invalid",
        },
        "playback startup phase completed"
    );
    result
}

async fn validate_copy_init_before_publication_inner(
    session: &Session,
    producer_attempt: u64,
    deadline: Instant,
) -> Result<plurx_core::fmp4::HevcSampleEntryLayout, CopyInitValidationError> {
    if !copy_init_attempt_is_current(session, producer_attempt) {
        return Err(CopyInitValidationError::StateChanged);
    }
    let init_name = init_object_name(
        session
            .takeover
            .as_ref()
            .map(|takeover| takeover.owner_epoch),
    );
    let deadline = tokio::time::Instant::from_std(deadline);
    let first_index = session
        .takeover
        .as_ref()
        .map_or(0, |takeover| takeover.media_sequence);
    let first_index = u64::try_from(first_index)
        .map_err(|_| CopyInitValidationError::Invalid("negative first media sequence".into()))?;
    let segment_name = plurx_core::fmp4::segment_name(first_index);
    let segment =
        read_bounded_copy_object(session, producer_attempt, &segment_name, deadline).await?;
    let bytes = read_bounded_copy_object(session, producer_attempt, &init_name, deadline).await?;

    let mut reader = plurx_core::fmp4::FragmentReader::new();
    reader.push(&bytes);
    let init = match reader.next_unit().map_err(|error| {
        CopyInitValidationError::Invalid(format!("emitted init {init_name} is malformed: {error}"))
    })? {
        Some(plurx_core::fmp4::Unit::Init(init)) => init,
        Some(_) | None => {
            return Err(CopyInitValidationError::Invalid(format!(
                "emitted init {init_name} does not contain a complete initialization segment"
            )));
        }
    };
    let layout = plurx_core::fmp4::validate_hevc_sample_entries(&init).map_err(|error| {
        CopyInitValidationError::Invalid(format!(
            "emitted init {init_name} has an unusable decoder configuration: {error}"
        ))
    })?;
    let expects_hevc = session
        .frozen_presentation
        .as_ref()
        .and_then(|presentation| presentation.file.video_codec.as_deref())
        == Some("hevc");
    if expects_hevc && layout == plurx_core::fmp4::HevcSampleEntryLayout::NotHevc {
        return Err(CopyInitValidationError::Invalid(
            "emitted init omitted the frozen HEVC video track".into(),
        ));
    }
    if expects_hevc {
        reader.push(&segment);
        let first = match reader.next_unit().map_err(|error| {
            CopyInitValidationError::Invalid(format!(
                "first media segment {segment_name} is malformed: {error}"
            ))
        })? {
            Some(plurx_core::fmp4::Unit::Fragment(fragment)) => fragment,
            Some(_) | None => {
                return Err(CopyInitValidationError::Invalid(format!(
                    "first media segment {segment_name} has no complete fragment"
                )));
            }
        };
        plurx_core::fmp4::validate_hevc_sample_description_reference(&init, &first).map_err(
            |error| {
                CopyInitValidationError::Invalid(format!(
                    "first media segment {segment_name} has an unusable decoder reference: {error}"
                ))
            },
        )?;
    }
    Ok(layout)
}

/// The fMP4 init object a given ownership generation publishes.
///
/// Epoch 1 — every session that has never been taken over — keeps the
/// historical `init.mp4`, so no existing URL changes meaning. A fenced
/// successor names its own object: §7.3 forbids overwriting an init a client
/// may already have cached, and requires every URI in a newly served playlist
/// to stay retrievable once the old disk is gone.
pub(crate) fn init_object_name(owner_epoch: Option<i64>) -> String {
    match owner_epoch {
        Some(epoch) if epoch > 1 => format!("init-e{epoch}.mp4"),
        _ => "init.mp4".to_owned(),
    }
}

/// True for the init object of any generation. Every filename allowlist,
/// codec probe, and Apple tier rewrite compares through this, so a
/// generation-specific init is never mistaken for an arbitrary file.
pub(crate) fn is_init_object(name: &str) -> bool {
    if name == "init.mp4" {
        return true;
    }
    name.strip_prefix("init-e")
        .and_then(|rest| rest.strip_suffix(".mp4"))
        .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Cheap identity used to choose the globally newest activity before walking
/// any session telemetry locks.
#[derive(Clone, Debug)]
pub struct DeliveryCandidate {
    pub id: String,
    pub started_unix: i64,
    /// The session's [`crate::delivery::client_label`], when its create
    /// named one.
    pub client: Option<&'static str>,
}

/// The durable identity a session reserves its recovery budget against.
///
/// Three values that travel together because they are one thing: the ledger
/// `media_session_producer_recovery` is keyed by `(owner_key, playback_id,
/// recovery_epoch)`, and a reservation additionally names the incarnation that
/// failed. `playback_id` is already on [`SessionRequest`] because a client
/// supplies it; these three are not, and deliberately.
///
/// **Not on [`SessionRequest`].** That type is `deny_unknown_fields` and it
/// crosses the cluster relay, so a field added to it is refused outright by a
/// node that has not been upgraded — a fleet rollout, taken on behalf of a
/// value the client never sends. Its own doc says what it carries: what a
/// client asked for. The recovery epoch is server-minted and is never
/// client-supplied, which is the entire property that makes it a budget rather
/// than a suggestion.
///
/// The epoch may be empty, for a session that predates the column. An empty
/// epoch is refused by the store's own validator, so it means *this playback
/// has no budget* rather than *this playback has an unused one* — a caller
/// must treat it as "no reservation is possible" and not as a fresh grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionRecoveryIdentity {
    pub principal: plurx_core::playback_principal::PlaybackPrincipal,
    /// The coordination identity of the generation being started, which is
    /// what a reservation records as the attempt that failed.
    pub incarnation_id: String,
    /// The server-owned budget identity. Empty means no budget.
    pub recovery_epoch: String,
}

impl SessionRecoveryIdentity {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        self.principal
            .requested_heap_bytes()?
            .checked_add(self.incarnation_id.capacity())?
            .checked_add(self.recovery_epoch.capacity())
    }
}

pub(crate) fn principal_supersession_scope(
    principal: &plurx_core::playback_principal::PlaybackPrincipal,
) -> String {
    match principal {
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id } => {
            serde_json::json!(["user_id", user_id]).to_string()
        }
        plurx_core::playback_principal::PlaybackPrincipal::Sharing { .. } => {
            serde_json::json!(["principal", principal.owner_key()]).to_string()
        }
    }
}

impl SessionRecoveryIdentity {
    /// Retain the existing local gate encoding; sharing gets a separate
    /// typed namespace and never a synthetic numeric user.
    pub(crate) fn supersession_scope(&self) -> String {
        principal_supersession_scope(&self.principal)
    }
}

/// What a client asked for, normalised. Two requests with the same
/// fingerprint would produce byte-identical output, which is what makes a
/// repeated create safe to answer with the session that already exists.
/// Reconstructed from the retained worker envelope and validated recipe.
/// Never emitted inside the strict legacy request envelope.
#[derive(Debug, Clone)]
pub struct CandidateExecutionContext {
    /// A same-play qualification continuation may consume only this exact
    /// receipt; it cannot enqueue a different recipe while refreshing plans.
    /// Process-private and never restored from durable or client wire data.
    pub(crate) required_fel_qualification: Option<super::PendingFelQualification>,
    /// Accepted descriptive query before delivery-route resolution. This
    /// contains no executable, principal, admission or source descriptor.
    pub(crate) catalog_query: Option<crate::media_pool::QualityCatalogRequest>,
    /// The already-resolved ordinary request a processed Auto candidate
    /// enhances. Dispatch serves it, and reports why, when the prepared
    /// processing cannot be consumed; a processed candidate the client named
    /// itself carries none and is refused instead. Process-private: durable
    /// and remote reconstruction never carry it.
    pub(crate) ordinary_request: Option<Box<SessionRequest>>,
    /// Private exact artifact chosen using a live measured-cost proof. The
    /// actual dispatch reacquires it; this is never client-supplied authority.
    pub(crate) retained_output: Option<super::RetainedOutputFacts>,
    /// Explicit live-only policy, derived from current admitted caps and the
    /// fenced complete-title probe and resolved source mastering. The effective
    /// floor is fixed before preparation identity; ordinary VOD/pre-encode use None.
    // Its processing consumer is Linux-only, like ProcessedUpgradeTrial.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) display_target: Option<plurx_core::transcode::dv_processing::DvDisplayTarget>,
    pub(crate) display_target_note: Option<String>,
    /// The title facts the Playback info rows report, frozen beside the
    /// display-target policy from the same probe snapshot. Observation only.
    pub(crate) dv_row_facts: Option<plurx_core::playback::dv_provenance::DvRowFacts>,
    pub(crate) canonical_caps: Option<plurx_core::playback::DeviceCaps>,
    pub(crate) selected_candidate: plurx_core::playback::candidate::QualityCandidate,
    pub(crate) planning_binding: Option<crate::media_pool::PlanningBinding>,
    /// Actual accepted atomic inputs, process-private like this whole context.
    /// Worker restore reconstructs them from the authenticated binding.
    pub(crate) planning_snapshot:
        Option<std::sync::Arc<plurx_core::store::PlaybackPlanningSnapshot>>,
    /// Dispatch location for the exact process-bound recipe, never client wire.
    pub owner_node_id: Option<String>,
    pub candidate_id: plurx_core::playback::candidate::CandidateId,
    pub recipe_digest: [u8; 32],
    pub normalized_geometry: bool,
    pub grade: plurx_core::transcode::OutputGrade,
    pub profile: Option<plurx_core::transcode::AutoQualityRateProfile>,
}

impl CandidateExecutionContext {
    pub(crate) fn bind_canonical_caps(&mut self, caps: plurx_core::playback::DeviceCaps) {
        self.canonical_caps = Some(caps);
        if self.uses_constrained_baseline() {
            self.profile = None;
        }
    }

    pub(in crate::transcode) fn uses_constrained_baseline(&self) -> bool {
        let candidate = &self.selected_candidate;
        candidate.route == plurx_core::playback::candidate::CandidateRoute::Encode
            && candidate.planned_codec.as_deref() == Some("h264")
            && candidate.normalized_geometry
            && candidate.grade == plurx_core::transcode::OutputGrade::Sdr
            && self
                .canonical_caps
                .as_ref()
                .is_some_and(plurx_core::playback::DeviceCaps::needs_constrained_baseline_avc)
    }
}

/// Current ordinary source-owner selection, private to first preparation.
/// An unavailable descriptor permits normal production, never cached acquisition.
#[derive(Clone)]
pub(crate) struct PreparedVodOwner {
    pub(crate) node_id: String,
    pub(crate) source_authority: Option<std::sync::Arc<crate::AppState>>,
}

/// Versioned worker media role for one continuous family generation.
/// Legacy request JSON omits this field; older strict workers refuse it rather
/// than silently materializing a muxed rendition under a video-only identity.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuousMediaRequest {
    pub version: u32,
    /// A controlled loader prepares a cold video child before requesting it.
    /// Autonomous engines retain all advertised capacity through detach.
    #[serde(default, skip_serializing_if = "continuous_media_is_autonomous")]
    pub controlled: bool,
    pub family_generation: String,
    pub role: ContinuousMediaRole,
    /// One additional catalog rung for a capacity-reserved autonomous master.
    /// Omitted for a standalone role or the controlled active video/audio pair.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomous_companion: Option<plurx_core::playback::candidate::CandidateId>,
    /// Exact second recipe from the same canonical catalog. Worker revalidation
    /// scopes to these two shapes rather than discovering a new whole catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_catalog: Option<Box<plurx_core::playback::candidate::QualityCandidate>>,
    /// Owner-verified immutable output proof, bound once in the durable parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub family_descriptor: Option<plurx_core::store::ContinuousFamilyDescription>,
    /// Reconstructed from the same worker catalog and retained decoder caps.
    #[serde(skip)]
    pub companion_context: Option<Box<ContinuousCompanionContext>>,
}

#[derive(Debug, Clone)]
pub struct ContinuousCompanionContext {
    pub height: i64,
    pub candidate: CandidateExecutionContext,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuousMediaRole {
    Video,
    SharedAudio,
}

fn continuous_media_is_autonomous(controlled: &bool) -> bool {
    !*controlled
}

impl ContinuousMediaRequest {
    pub fn valid_for(&self, request: &SessionRequest) -> bool {
        (self.version == 1 || self.version == 2 && self.controlled)
            && self.family_descriptor.as_ref().is_none_or(|description| {
                description.valid()
                    && u32::from(description.version) == self.version
                    && description.mode
                        == if self.controlled {
                            "controlled"
                        } else {
                            "autonomous_reserved"
                        }
                    && self.role == ContinuousMediaRole::Video
                    && (description.version == 2 && description.video.len() == 1
                        || self.autonomous_companion.is_some_and(|companion| {
                            description
                                .video
                                .iter()
                                .any(|row| row.candidate_id == companion)
                        }))
                    && request.candidate_context.as_ref().is_none_or(|primary| {
                        description
                            .video
                            .iter()
                            .any(|row| row.candidate_id == primary.candidate_id)
                    })
            })
            && uuid::Uuid::parse_str(&self.family_generation).is_ok()
            && request.presentation == Presentation::Vod
            && matches!(request.kind, SessionKind::Transcode { .. })
            && !request.hdr10
            && request.subtitle_burn.is_none()
            && self.autonomous_companion.is_none_or(|id| {
                self.role == ContinuousMediaRole::Video
                    && request
                        .candidate_context
                        .as_ref()
                        .is_none_or(|primary| primary.candidate_id != id)
            })
            && self.companion_catalog.as_ref().is_none_or(|companion| {
                self.autonomous_companion == Some(companion.id)
                    && companion.identity_matches()
                    && companion.route == plurx_core::playback::candidate::CandidateRoute::Encode
                    && companion.normalized_geometry
                    && companion.grade == plurx_core::transcode::OutputGrade::Sdr
            })
            && self.companion_context.as_ref().is_none_or(|companion| {
                self.autonomous_companion == Some(companion.candidate.candidate_id)
                    && companion.height >= 2
                    && companion.candidate.normalized_geometry
                    && companion.candidate.grade == plurx_core::transcode::OutputGrade::Sdr
                    && companion.candidate.profile.is_none_or(|profile| {
                        profile == transcode::AutoQualityRateProfile::H264Sdr1440P30V1
                            && companion.height == 1440
                    })
            })
            && request.candidate_context.as_ref().is_none_or(|context| {
                context.normalized_geometry
                    && context.grade == plurx_core::transcode::OutputGrade::Sdr
                    && context.profile.is_none_or(|profile| {
                        profile == plurx_core::transcode::AutoQualityRateProfile::H264Sdr1440P30V1
                            && matches!(request.kind, SessionKind::Transcode { height: 1440 })
                    })
            })
    }
}

/// A promise to report accepted film demand: a client's own, or the server's
/// for a successor it stages under the control protocol, which the viewer's
/// control stream commits. This is source service metadata, independent of
/// HLS teardown and media recipe identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SourceTelemetry {
    #[serde(rename = "film-v1")]
    FilmV1,
    #[serde(other)]
    Unknown,
}

pub(crate) use plurx_core::transcode::{
    VodCopyLayout, VodSoundtrackIdentity, VodSplitVideoIdentity,
};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub continuous_media: Option<Box<ContinuousMediaRequest>>,
    #[serde(skip)]
    pub(crate) quality_catalog: Option<std::sync::Arc<crate::media_pool::QualityCatalogResult>>,
    #[serde(skip)]
    pub candidate_context: Option<Box<CandidateExecutionContext>>,
    /// The processed-upgrade ask of a start without an Auto candidate
    /// (Original or a manual rung), derived at create from its accepted
    /// capabilities. An Auto start leaves it `None`: its candidate context
    /// is the ask. Read both through [`SessionRequest::processed_upgrade_ask`].
    /// Process-private, like the candidate context it stands in for.
    #[serde(skip)]
    pub(crate) accepted_processed_ask: Option<Box<super::ProcessedUpgradeAsk>>,
    /// The accepted display has a targetable peak for a source that could
    /// otherwise acquire generated HDR10+. The same decision follows the
    /// session across worker dispatch and recovery. Older recipes omit it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) hdr10plus_known_peak: bool,
    /// The viewer's per-playback output-retention choice from the HTTP
    /// create (`CreateOverrides::retain_output`). `Some(false)` means this
    /// playback queues no complete-output preparation and does no rolling
    /// retention; `None` or `Some(true)` follows the server setting. Never on
    /// the wire: a request rebuilt from a durable recipe (owner takeover, a
    /// remote worker, VOD resurrection) carries `None` and so falls back to
    /// the server setting, and mixed fleets never see the field.
    #[serde(skip)]
    pub(crate) retain_output: Option<bool>,
    /// The fitted copy table selected from a typed session platform at a
    /// generation boundary. Service-owned; absent preserves v1 semantics and
    /// old durable recipe bytes. A newer fit does not mutate this session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dv_refit_digest: Option<String>,
    /// Trusted service policy, retained by durable and worker envelopes. Native
    /// HTTP create never takes this from the client. A VOD-only request may
    /// not allocate the rolling recovery engine, even when globally enabled.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) vod_only: bool,
    /// Trusted passive route retention, independently selected by service ingress.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) passive_vod: bool,
    /// Service-owned finite delivery ceiling. The ordinary native HTTP body
    /// cannot set this. Worker envelopes retain it and require passive VOD.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) finite_bitrate_limit_bps: Option<u32>,
    pub file_id: i64,
    /// Stable for one player instance; the supersession key.
    pub playback_id: String,
    /// Optional idempotency key for one creation attempt.
    pub request_id: Option<String>,
    /// The control exchange this start was decided from, when the client has
    /// one. Orders this ask against the destination the client has since
    /// settled on; `None` means there is no earlier exchange to be stale
    /// against, so the work is done.
    pub control_sequence: Option<u64>,
    /// True when the VIEWER chose Auto and left the rung to server policy.
    /// The resolved numeric height alone cannot distinguish Auto from a
    /// viewer's sticky manual pick, and neither can the presence of `height`
    /// on the wire — a subtitle burn sends the source height as a promise
    /// about the output, not as a quality answer. `CreateSession::quality_auto`
    /// carries the real intent; wire presence is only the fallback.
    pub automatic: bool,
    /// The exact predecessor a recovery is bound to. Present only with a
    /// typed [`ReopenReason`].
    pub previous_session_id: Option<String>,
    pub reopen_reason: Option<ReopenReason>,
    pub kind: SessionKind,
    pub start_seconds: f64,
    pub audio_index: Option<i64>,
    /// Server-resolved audio bytes, frozen across cluster ownership, offline
    /// production and prepared successors. No public create field accepts it.
    /// Initial transcodes carry only `audio_claim` until the actual producer
    /// chooses its route; this field then carries the retained producer answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_claim: Option<plurx_core::playback::audio::AudioClaim>,
    /// Subtitle stream to burn into the picture, chosen by the viewer.
    ///
    /// Only ever a *burn*: a text subtitle the client can render itself never
    /// comes through here — it fetches the VTT and shows it locally, which
    /// costs the server nothing and can be toggled without restarting a
    /// stream. This is for the ones that have no other way in, above all the
    /// PGS tracks a UHD Blu-ray remux carries and which plurx simply had no
    /// answer for before.
    pub subtitle_burn: Option<i64>,
    /// Manual A/V correction for this playback only (positive delays audio).
    pub audio_offset_ms: i64,
    /// The client attaches copy video and selects a soundtrack itself: serve
    /// one video-only copy rendition with every soundtrack as an alternate
    /// audio rendition, so a language change never opens a session. Admitted
    /// only for indexed copy; any other route keeps the muxed presentation.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub split_audio: bool,
    /// Absent on P49 recipes, which use the original AAC grid on recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) vod_copy_layout: Option<VodCopyLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) rolling_hls_layout: Option<RollingHlsLayout>,
    /// The client asked for the HDR10 re-encode grade rather than the SDR
    /// ladder: it decodes and presents HEVC Main10 PQ (`hdr10t=1` at
    /// `/decision`, `CreateSession::hdr10` here).
    ///
    /// A request, not a verdict. The server still refuses it for any source
    /// that does not *prove* a Dolby Vision RPU through the production
    /// renderer — see `TranscodeManager::hdr10_grade_for`. A client that
    /// asks for it on an HDR10 source gets today's tone-mapped SDR rung,
    /// because the passthrough filter on a non-DV input emits a broken
    /// picture at exit 0 rather than failing (measured).
    pub hdr10: bool,
    /// Service-selected processed output. Describes semantics, never executable
    /// authority; a remote/restarted owner still needs fresh qualification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) dv_processing_destination:
        Option<plurx_core::transcode::dv_processing::DvDestination>,
    /// Which presentation this durable request names. `Live` remains the
    /// serde default solely so recipes written by an older binary retain
    /// their identity and can be refused rather than misread as VOD. Public
    /// session ingress maps an omitted field to `Vod`; no new live request is
    /// admitted.
    #[serde(default, skip_serializing_if = "Presentation::is_live")]
    pub presentation: Presentation,
    /// Client's ceiling for one blocking segment GET, in seconds. Clamped to
    /// the server's own cap; `None` takes the server default. VOD only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_budget_secs: Option<f64>,
    /// How this client will play and tear down the stream — `"hlsjs"`,
    /// `"native"`, or absent.
    ///
    /// Retention-relevant request semantics, carried in the durable recipe so
    /// a remote owner, a replay and an owner takeover all read the same class
    /// as the create did. Deliberately **not** part of the intent
    /// fingerprint: an added field there would change every existing
    /// fingerprint and make a mixed-version cluster disagree about request
    /// identity, and the durable recipe already answers "what class is this
    /// exact session" without that cost.
    ///
    /// Absent, unknown, or anything but the audited hls.js contract reads as
    /// [`ReleaseClass::Conservative`]. Omitted when absent so an old node's
    /// recipe and a new node's recipe for the same request are byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transport: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_telemetry: Option<SourceTelemetry>,
    /// The source object version (`fragment_index_cluster::inspect_source`)
    /// this session's create fenced, pinned for speaker-sidecar eligibility
    /// only: `/api/v1/hls/{session}/speaker-atmos` serves a render solely
    /// while the current source still equals it. Absence never fails
    /// playback; it only means the session has no speaker sidecar. Carried in
    /// the durable recipe so a successor or remote owner binds the same pin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) speaker_atmos_source: Option<String>,
}

/// The longest source object version a request may pin. Real versions are
/// short `device:inode:generation`-style strings; the bound lets a rolling
/// session reserve the pin's heap before the pin is bound.
pub(crate) const SPEAKER_ATMOS_SOURCE_MAX_BYTES: usize = 256;

/// What a speaker sidecar for one HLS session is bound to: the session's own
/// file, its pinned source version, its selected source soundtrack and the
/// achieved media origin its responses report as `media_origin_ms`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SpeakerAtmosSessionFacts {
    pub(crate) file_id: i64,
    pub(crate) source_version: String,
    /// The soundtrack the session's producer resolved (0-based among the
    /// file's audio streams). A session whose soundtrack is unknown has no
    /// facts at all.
    pub(crate) audio_index: i64,
    pub(crate) media_origin_seconds: f64,
}

/// How long a retired presentation is kept readable after the exact viewer
/// releases it.
///
/// This is a *release* class, not a capability label. It says what is known
/// about one client's teardown ordering and retry tail, and nothing else. A
/// class is admitted to the short window only when the client's own release
/// site has been audited to destroy its player before it sends the DELETE.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseClass {
    /// Nothing is known, or what is known does not bound the retry tail:
    /// native HLS, AirPlay, Apple, a legacy client that sends no transport,
    /// an unrecognized value, or a session whose transport could still fall
    /// back. Original grace.
    #[default]
    Conservative,
    /// hls.js on the web player. `retirePlaybackPredecessor` destroys the
    /// instance before `releaseSession` sends the DELETE
    /// (`decode-margin.js:399-408`), and a destroyed instance issues no
    /// further requests, so its promise can end one segment target after the
    /// release rather than one whole advertised playlist later.
    HlsJs,
}

/// One session segment target. The allowance for a class whose teardown is
/// known: enough for a request already in flight when the DELETE was sent,
/// and no more. The 20 s server `SEGMENT_WAIT` is a server-side blocking
/// budget, not a client retry allowance, and is deliberately not used here.
pub(crate) const EXACT_RELEASE_ALLOWANCE: Duration =
    Duration::from_secs(plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS as u64);

impl ReleaseClass {
    /// Map the create-time transport metadata to a class.
    ///
    /// Everything that is not exactly the audited hls.js contract is
    /// conservative — an omitted field, an unknown string, a native
    /// transport. Missing information never shortens a promise.
    pub(crate) fn from_transport(transport: Option<&str>) -> Self {
        match transport {
            Some("hlsjs") => Self::HlsJs,
            _ => Self::Conservative,
        }
    }

    pub(super) fn allowance(self) -> Option<Duration> {
        match self {
            Self::Conservative => None,
            Self::HlsJs => Some(EXACT_RELEASE_ALLOWANCE),
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Conservative => "conservative",
            Self::HlsJs => "hlsjs",
        }
    }
}

/// True for a transport string this build is willing to store.
///
/// Bounded and lower-case-ascii so an arbitrary client string cannot become
/// a metric label or a log injection. An unrecognized but well-formed value
/// is accepted and read as [`ReleaseClass::Conservative`]; a malformed one is
/// refused at the door with every other invalid field.
pub(crate) fn session_transport_is_valid(transport: &str) -> bool {
    (1..=32).contains(&transport.len())
        && transport
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
}

/// Whether a Dolby Vision conversion copy may start as native FEL split
/// output. Planning, the worker and intent identity all ask this one question
/// before the audio carrier is chosen, so a muxed soundtrack claim admitted
/// at planning matches the route the worker takes.
///
/// `split_audio` is the normalized request value: HTTP reads omission as the
/// client's split capability, and an explicit false is a split-capable
/// client's muxed retry. Tokenless `hev1` clients keep the legacy admission
/// rule, which does not consult the split flag.
pub(crate) fn native_fel_eligible(
    caps: &plurx_core::playback::DeviceCaps,
    transport: Option<&str>,
    automatic: bool,
    split_audio: bool,
) -> bool {
    transport.filter(|value| session_transport_is_valid(value)) == Some("native")
        && automatic
        && (split_audio || !caps.plays_split_av())
        && caps.accepts_in_band_hevc_hls()
}

/// The retired object promise, shared between the session and its cleanup
/// owner so an exact same-viewer release can shorten it — once.
pub(super) struct RetiredRelease {
    /// The promise the retirement computed, and the only value cleanup
    /// sleeps on. `None` until retirement sets it.
    serve_until: std::sync::Mutex<Option<Instant>>,
    /// The accepted release: when it arrived and what its class allows. Held
    /// for the case where the release lands before retirement finishes, so
    /// `prepare_retired_object_promise` can publish an already-short promise
    /// rather than racing the cleanup owner's sleep.
    released: std::sync::Mutex<Option<(Instant, Duration)>>,
    /// First writer wins. A duplicate DELETE cannot extend, renew or
    /// re-shorten the deadline.
    shortened: AtomicBool,
    /// Wakes the cleanup owner when the deadline moves in.
    pub(super) wake: tokio::sync::Notify,
}

impl RetiredRelease {
    pub(super) fn new() -> Self {
        Self {
            serve_until: std::sync::Mutex::new(None),
            released: std::sync::Mutex::new(None),
            shortened: AtomicBool::new(false),
            wake: tokio::sync::Notify::new(),
        }
    }

    pub(super) fn deadline(&self) -> Option<Instant> {
        *self
            .serve_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub(super) fn publish(&self, serve_until: Instant) {
        *self
            .serve_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(serve_until);
    }

    /// Record an accepted release. Returns true only for the first one, so a
    /// duplicate DELETE can neither extend nor re-shorten the deadline.
    pub(super) fn accept_release(&self, at: Instant, allowance: Duration) -> bool {
        if self.shortened.swap(true, AcqRel) {
            return false;
        }
        *self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((at, allowance));
        true
    }

    pub(super) fn released(&self) -> Option<(Instant, Duration)> {
        *self
            .released
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Pull the published deadline in, never out. Returns the new value when
    /// it actually moved.
    pub(super) fn shorten_to(&self, deadline: Instant) -> Option<Instant> {
        let mut serve_until = self
            .serve_until
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let current = (*serve_until)?;
        if deadline >= current {
            return None;
        }
        *serve_until = Some(deadline);
        drop(serve_until);
        self.wake.notify_waiters();
        Some(deadline)
    }
}

/// The two presentations a session can be created under (plan §2.7).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presentation {
    /// Today's behaviour: an EVENT playlist that grows, prunes and rewrites.
    #[default]
    Live,
    /// The film-addressed immutable playlist served from a segment plan.
    Vod,
}

impl Presentation {
    /// Serialization skips the default so every legacy request and stored
    /// recipe stays byte-identical to what an older binary wrote — a rolling
    /// upgrade's old workers and a rollback's takeover parses both read
    /// `deny_unknown_fields` envelopes, and only a genuine VOD request should
    /// ever be new to them.
    fn is_live(&self) -> bool {
        *self == Presentation::Live
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionKind {
    Transcode {
        height: i64,
    },
    /// Copy the source video; `aac` re-encodes the audio the client can't take.
    Copy {
        aac: bool,
        preserve_dolby_vision: bool,
        /// Rewrite Profile 7 RPUs to Profile 8.1 on the way through.
        ///
        /// Beside `preserve_dolby_vision` rather than inside it because they
        /// answer different questions of the same copy: preserving decides
        /// whether the RPU NAL units survive the bitstream filter, converting
        /// decides whether they are rewritten in the fragments that copy
        /// writes. Only ever true when preserving is — there is nothing to
        /// rewrite in a stream the filter removed.
        convert_dolby_vision: bool,
        /// The reviewed plan hands this client a dual-layer source (Profile 4
        /// or 7) as copied — its configuration record, RPUs and enhancement
        /// layer intact — because the client's own capabilities enumerate
        /// that profile (plurx Player composes the enhancement layer itself).
        ///
        /// Without it a copy narrows every dual-layer source it does not
        /// convert to its base layer (`served_copy_options`). Set only by
        /// `apply_plan_review`, from the server's derivation, never from a
        /// wire field; only ever true beside `preserve_dolby_vision` and
        /// without `convert_dolby_vision`. Omitted when false, so a recipe
        /// written by this build stays readable by one without the field.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        dual_layer_as_copied: bool,
    },
}

/// Why a client is replacing an existing session. This is deliberately typed
/// with closed cause vocabulary: unknown future values must be refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReopenReason {
    Stall,
    Link,
    Encode,
    Decode,
    Hold,
    Authority,
    /// The client's audio output route changed and its canonical audio claim
    /// no longer matches the incumbent's. Not a failure: the successor carries
    /// the new claim, keeps position and track, and the incumbent retires only
    /// after it starts. Staleness is fenced by the predecessor CAS every
    /// activation and every prepared commit already performs.
    Route,
}

impl ReopenReason {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Stall => "stall",
            Self::Link => "link",
            Self::Encode => "encode",
            Self::Decode => "decode",
            Self::Hold => "hold",
            Self::Authority => "authority",
            Self::Route => "route",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct CopySessionOptions {
    pub(super) transcode_audio: bool,
    pub(super) preserve_dolby_vision: bool,
    /// Rewrite Profile 7 RPUs to Profile 8.1 in the fragments the copy pipe
    /// writes. Only ever set beside `preserve_dolby_vision`.
    pub(super) convert_dolby_vision: bool,
    /// See `SessionKind::Copy::dual_layer_as_copied`.
    pub(super) dual_layer_as_copied: bool,
    /// The stripped copy should carry the title's generated HDR10+: the
    /// request's display reported no peak to target
    /// (`hdr10plus_copy_serving::wants_generated`). The start still needs a
    /// current scan and a proved clock before it carries it.
    pub(super) hdr10plus_generated: bool,
}

#[derive(Clone, Copy)]
pub(super) struct SessionOwner<'a> {
    pub(super) user_name: &'a str,
    pub(super) supersession_user: &'a str,
    pub(super) playback_id: &'a str,
    pub(super) automatic: bool,
}

impl SessionKind {
    pub(crate) fn copy_contract(self) -> Option<(bool, bool, bool)> {
        match self {
            Self::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                ..
            } => Some((aac, preserve_dolby_vision, convert_dolby_vision)),
            Self::Transcode { .. } => None,
        }
    }
}

impl SessionRequest {
    pub(crate) fn native_fel_split_requested(&self) -> bool {
        self.candidate_context
            .as_deref()
            .and_then(|context| context.canonical_caps.as_ref())
            .is_some_and(|caps| {
                native_fel_eligible(
                    caps,
                    self.transport.as_deref(),
                    self.automatic,
                    self.split_audio,
                )
            })
    }

    /// The browser's HLS decoder and display capabilities for a PQ video
    /// replacement. The caller checks the requested or issued split layout.
    #[cfg(target_os = "linux")]
    pub(crate) fn hlsjs_hdr10_split_capable(&self) -> bool {
        use plurx_core::playback::Transfer;

        let caps = self
            .candidate_context
            .as_ref()
            .and_then(|context| context.canonical_caps.as_ref())
            .or_else(|| {
                self.accepted_processed_ask
                    .as_ref()
                    .and_then(|ask| ask.canonical_caps.as_ref())
            });
        self.transport.as_deref() == Some("hlsjs")
            && caps.is_some_and(|caps| {
                caps.plays_split_av()
                    && caps.display.as_ref().is_some_and(|display| display.hdr)
                    && caps.audio.iter().any(|codec| codec == "aac")
                    && caps
                        .hls_hevc_sample_entries
                        .as_ref()
                        .is_some_and(|entries| entries.iter().any(|entry| entry == "hvc1"))
                    && caps.video.iter().any(|video| {
                        video.codec == "hevc"
                            && video.profiles.iter().any(|profile| profile == "main10")
                            && video.present.contains(&Transfer::Pq)
                    })
            })
    }

    /// Negotiate a private split attempt for a fresh finite VOD request.
    pub(crate) fn prepare_vod_copy_layout(&mut self) {
        self.vod_copy_layout = if self.split_audio
            && self.presentation == Presentation::Vod
            && self.continuous_media.is_none()
        {
            match self.kind {
                SessionKind::Copy {
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    ..
                } if self.subtitle_burn.is_none() => Some(VodCopyLayout::PendingV1),
                SessionKind::Transcode { .. } => Some(VodCopyLayout::PendingEncodedV1),
                SessionKind::Copy { .. } => None,
            }
        } else {
            None
        };
    }

    /// Freeze the rolling worker's actual layout, route, and audio for recovery.
    pub(crate) fn seal_rolling_delivery(
        &mut self,
        layout: RollingHlsLayout,
        kind: SessionKind,
        audio: Option<plurx_core::playback::audio::AudioDelivery>,
    ) {
        self.rolling_hls_layout = Some(layout);
        self.vod_only = false;
        self.kind = kind;
        self.audio_delivery = audio;
        if matches!(kind, SessionKind::Transcode { .. }) {
            self.discard_muxed_audio();
        }
    }

    /// The presentation this session actually delivers.
    ///
    /// A VOD request whose prerequisite was refused falls back to the rolling
    /// engine and keeps `presentation = Vod`; `seal_rolling_delivery` marks it
    /// with its `rolling_hls_layout`. Anything that must keep a session on the
    /// engine it is playing from (a prepared successor, a takeover) reads the
    /// delivery here, where a sealed layout is rolling, not the request.
    pub(crate) fn delivery_presentation(&self) -> Presentation {
        if self.rolling_hls_layout.is_some() {
            Presentation::Live
        } else {
            self.presentation
        }
    }

    pub(crate) fn discard_muxed_audio(&mut self) {
        self.audio_claim = self
            .audio_claim
            .take()
            .and_then(plurx_core::playback::audio::AudioClaim::without_muxed_copy);
        if self
            .audio_delivery
            .as_ref()
            .is_some_and(|audio| audio.muxed_fmp4_copy_codec().is_some())
        {
            self.audio_delivery = None;
        }
    }

    pub(crate) fn vod_copy_layout_valid(&self) -> bool {
        self.vod_copy_layout.as_ref().is_none_or(|layout| {
            self.presentation == Presentation::Vod
                && layout.encoded() == matches!(self.kind, SessionKind::Transcode { .. })
                && self.continuous_media.is_none()
                && (layout.encoded() || self.subtitle_burn.is_none())
                && self.split_audio == (layout.pending() || layout.split())
                && layout.valid()
        })
    }

    /// Freeze the owner's verdict for first activation or replay it exactly.
    pub(crate) fn seal_vod_copy_layout(
        &mut self,
        issued: Option<VodCopyLayout>,
        matching_vod: bool,
    ) -> bool {
        if let Some(pending) = self
            .vod_copy_layout
            .as_ref()
            .filter(|layout| layout.pending())
        {
            let valid = match issued.as_ref() {
                Some(layout) => matching_vod && pending.accepts(layout),
                None => !matching_vod,
            };
            if valid {
                self.split_audio = issued.as_ref().is_some_and(VodCopyLayout::split);
                self.vod_copy_layout = issued;
            }
            return valid;
        }
        self.vod_copy_layout == issued
    }

    /// The one processed-upgrade ask for this request: its Auto candidate's,
    /// or the accepted ask of a start that has none. `None` only for a start
    /// that reported no capabilities, which no processed route can serve.
    pub(crate) fn processed_upgrade_ask(&self) -> Option<super::ProcessedUpgradeAsk> {
        self.candidate_context
            .as_deref()
            .map(super::ProcessedUpgradeAsk::from_candidate)
            .or_else(|| self.accepted_processed_ask.as_deref().cloned())
    }

    /// The rendition height the processed ask describes, if there is one.
    pub(crate) fn processed_ask_target_height(&self) -> Option<u32> {
        self.candidate_context
            .as_ref()
            .map(|context| context.selected_candidate.target_height)
            .or_else(|| {
                self.accepted_processed_ask
                    .as_ref()
                    .map(|ask| ask.target_height)
            })
    }

    /// Record a completed FEL qualification on whichever ask this request
    /// carries. `None` when it carries neither.
    pub(crate) fn require_fel_qualification(
        &mut self,
        qualification: super::PendingFelQualification,
    ) -> Option<()> {
        if let Some(context) = self.candidate_context.as_mut() {
            context.required_fel_qualification = Some(qualification);
        } else {
            self.accepted_processed_ask
                .as_mut()?
                .required_fel_qualification = Some(qualification);
        }
        Some(())
    }

    /// Resolve legacy routes and explicit encoded destinations in one place so
    /// preflight and the completed-window runtime cannot disagree.
    pub(crate) fn dv_processing_route(
        &self,
    ) -> Result<
        (
            plurx_core::transcode::dv_processing::DvExistingRoute,
            plurx_core::transcode::dv_processing::DvDestination,
            bool,
        ),
        String,
    > {
        use plurx_core::transcode::dv_processing::{DvDestination, DvExistingRoute};
        if let Some(destination) = self.dv_processing_destination {
            if self.presentation != Presentation::Vod
                || !matches!(self.kind, SessionKind::Transcode { height } if (32..=super::MAX_HEIGHT).contains(&height) && height % 2 == 0)
                || !self.hdr10 && destination != DvDestination::Sdr
                || self.subtitle_burn.is_some()
                || self.continuous_media.is_some()
            {
                return Err("invalid processed destination contract: finite PQ transcode at an even height without burn or continuous media required".into());
            }
            return Ok((DvExistingRoute::Other, destination, true));
        }
        Ok(match self.kind {
            SessionKind::Copy {
                preserve_dolby_vision: true,
                convert_dolby_vision: false,
                ..
            } => (
                DvExistingRoute::NativeDvCopy,
                DvDestination::Profile81,
                true,
            ),
            SessionKind::Copy {
                convert_dolby_vision: true,
                ..
            } => (
                DvExistingRoute::P7BaseConversion,
                DvDestination::Profile81,
                true,
            ),
            SessionKind::Copy { .. } => (
                DvExistingRoute::CompatibleBaseHdr10,
                DvDestination::Hdr10,
                true,
            ),
            SessionKind::Transcode { .. } => {
                (DvExistingRoute::Other, DvDestination::Hdr10, self.hdr10)
            }
        })
    }

    /// The client's request intent before server-owned Auto normalization.
    /// This is the only idempotency identity: it is what `claim_request`
    /// compares when a `request_id` is replayed, so every field that changes
    /// the output bytes has to be in here. Start position is included — two
    /// creates at different offsets are different streams, and answering the
    /// second with the first would silently seek the viewer somewhere they
    /// didn't ask to be.
    ///
    /// For an Auto transcode the numeric height is excluded on purpose: a
    /// network-prior refresh between transport attempts may recompute it, but
    /// the same `request_id` must still recover the first persisted answer.
    fn intent_fingerprint_with_user_scope(
        &self,
        user_name: Option<&str>,
        audio_index: Option<i64>,
    ) -> String {
        let kind = match self.kind {
            SessionKind::Transcode { height: _ }
                if self.automatic && self.continuous_media.is_none() =>
            {
                "ta".to_owned()
            }
            SessionKind::Transcode { height } => format!("t{height}"),
            SessionKind::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                dual_layer_as_copied,
            } => {
                // A converted stream is different bytes, so it must not answer
                // a replay for an unconverted one, and a dual-layer source
                // handed over as copied is different bytes from its base
                // layer. Appended rather than folded into the existing digits
                // so an unconverted request fingerprints to exactly the string
                // it always did — a replay in flight across a deploy still
                // recovers its session.
                let base = format!("c{}d{}", u8::from(aac), u8::from(preserve_dolby_vision));
                if convert_dolby_vision {
                    format!("{base}+p81")
                } else if dual_layer_as_copied {
                    format!("{base}+dl")
                } else {
                    base
                }
            }
        };
        // A different grade is different bytes, so it cannot share an
        // idempotency identity. Appended rather than folded into every arm so
        // that an SDR request fingerprints to exactly the string it always
        // did — a replay in flight across a deploy still recovers its session.
        let kind = if self.hdr10 {
            format!("{kind}+hdr10")
        } else {
            kind
        };
        let kind = if self.hdr10plus_known_peak {
            format!("{kind}+hdr10plus-known-peak-v1")
        } else {
            kind
        };
        // Same append-only discipline: a VOD-presented session answers a
        // different playlist shape, so it cannot recover a live session's id
        // (or vice versa), while every legacy request keeps the exact
        // fingerprint it always had.
        let kind = if self.presentation == Presentation::Vod {
            format!("{kind}+vod")
        } else {
            kind
        };
        let kind = if self.vod_only {
            format!("{kind}+vod-only")
        } else {
            kind
        };
        let kind = if self.passive_vod {
            format!("{kind}+passive-vod-600-64-4096")
        } else {
            kind
        };
        let kind = if let Some(limit) = self.finite_bitrate_limit_bps {
            format!("{kind}+finite-bitrate-v1:{limit}")
        } else {
            kind
        };
        let kind = if let Some(destination) = self.dv_processing_destination {
            let tag = match destination {
                plurx_core::transcode::dv_processing::DvDestination::Hdr10 => "hdr10",
                plurx_core::transcode::dv_processing::DvDestination::Sdr => "processed_sdr",
                plurx_core::transcode::dv_processing::DvDestination::Profile81 => "profile81",
            };
            format!("{kind}+dv-processing-v1:{tag}")
        } else {
            kind
        };
        let kind = if let Some(context) = self.candidate_context.as_ref() {
            format!(
                "{kind}+candidate:{}:{}",
                context.candidate_id.to_hex(),
                hex::encode(context.recipe_digest)
            )
        } else {
            kind
        };
        let kind = if let Some(media) = self.continuous_media.as_ref() {
            let role = match media.role {
                ContinuousMediaRole::Video => "video",
                ContinuousMediaRole::SharedAudio => "shared_audio",
            };
            let role_identity = format!(
                "{kind}+continuous:{}:{}:{role}",
                media.version, media.family_generation
            );
            match media.autonomous_companion {
                Some(id) => format!("{role_identity}:autonomous:{}", id.to_hex()),
                None => role_identity,
            }
        } else {
            kind
        };
        // These strings are client-controlled. A typed JSON tuple keeps a
        // colon inside a username, playback id, or session id from producing
        // the same fingerprint as a different set of fields.
        let legacy = serde_json::json!([
            user_name,
            self.file_id,
            self.playback_id,
            u8::from(self.automatic),
            kind,
            format!("{:.3}", self.start_seconds),
            audio_index,
            self.subtitle_burn,
            self.audio_offset_ms,
            self.previous_session_id,
            self.reopen_reason.map(ReopenReason::as_str),
        ])
        .to_string();
        match &self.audio_claim {
            Some(claim) => serde_json::json!([legacy, claim]).to_string(),
            None => legacy,
        }
    }

    pub(super) fn intent_fingerprint(&self, user_name: &str) -> String {
        self.intent_fingerprint_with_user_scope(Some(user_name), self.audio_index)
    }

    /// Fixed-width durable identity used by the replicated session claim.
    ///
    /// Replicated request rows are scoped by the canonical playback principal.
    /// Exclude the mutable username so an account rename cannot turn an
    /// otherwise identical idempotent replay into a conflict. The established
    /// process-local identity above keeps the username scope it has always had.
    pub(crate) fn durable_intent_fingerprint(
        &self,
        principal: &plurx_core::playback_principal::PlaybackPrincipal,
    ) -> String {
        self.hash_durable_intent(
            principal,
            self.intent_fingerprint_with_user_scope(None, self.audio_index),
        )
    }

    pub(crate) fn durable_intent_fingerprint_with_muxed_audio(
        &self,
        principal: &plurx_core::playback_principal::PlaybackPrincipal,
        requested_audio: Option<i64>,
        authority: &serde_json::Value,
    ) -> String {
        let intent = self.intent_fingerprint_with_user_scope(None, requested_audio);
        self.hash_durable_intent(
            principal,
            serde_json::json!([intent, "muxed-hls-audio-v1", authority]).to_string(),
        )
    }

    fn hash_durable_intent(
        &self,
        principal: &plurx_core::playback_principal::PlaybackPrincipal,
        intent: String,
    ) -> String {
        // Keep local hashes byte-for-byte stable across the ownership upgrade.
        let durable = match principal {
            plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id } => {
                serde_json::json!([user_id, intent])
            }
            plurx_core::playback_principal::PlaybackPrincipal::Sharing { .. } => {
                serde_json::json!([principal.owner_key(), intent])
            }
        };
        hex::encode(Sha256::digest(durable.to_string().as_bytes()))
    }
}

/// The writer's first committed rolling presentation. Split identities are
/// frozen across ownership changes, while media sequence ranges advance.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "layout", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum RollingHlsLayout {
    FragmentedMuxedV1,
    SplitV1 {
        video: String,
        audio: String,
        audio_index: i64,
    },
}

impl RollingHlsLayout {
    pub(crate) fn valid(&self) -> bool {
        fn valid_id(id: &str) -> bool {
            id.len() == 64
                && id
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
        }
        match self {
            Self::FragmentedMuxedV1 => true,
            Self::SplitV1 {
                video,
                audio,
                audio_index,
            } => *audio_index >= 0 && video != audio && valid_id(video) && valid_id(audio),
        }
    }

    pub(crate) fn split(&self) -> bool {
        matches!(self, Self::SplitV1 { .. })
    }

    pub(crate) fn audio_index(&self) -> Option<i64> {
        match self {
            Self::SplitV1 { audio_index, .. } => Some(*audio_index),
            Self::FragmentedMuxedV1 => None,
        }
    }

    pub(crate) fn playlist_filename(&self) -> &'static str {
        if self.split() {
            "master.m3u8"
        } else {
            "index.m3u8"
        }
    }
}

pub struct StartInfo {
    pub(crate) vod_copy_layout: Option<VodCopyLayout>,
    pub(crate) rolling_hls_layout: Option<RollingHlsLayout>,
    /// Profile of an admitted, prepared processed presentation. Independent
    /// of the physical transcode kind and its PQ base grade; never source tags.
    pub(crate) processed_dv_profile: Option<u8>,
    /// The admitted processing plan reconstructs the full enhancement layer
    /// (`Some(true)`) or only the base reshaping (`Some(false)`); `None` when
    /// no processing plan was selected or this node does not hold it.
    pub(crate) processed_fel: Option<bool>,
    /// The delivered encoding writes the source's HDR10+ messages into its
    /// pictures (`vodencode::Encoding::hdr10plus`). False for every copy and
    /// every encoding that does not.
    pub(crate) hdr10plus_carried: bool,
    /// The delivered encoding writes HDR10+ plurx generated from the title's
    /// Dolby Vision scan (`vodencode::Encoding::hdr10plus_generated`).
    pub(crate) hdr10plus_generated: bool,
    /// The request was dispatched with a processed Auto candidate that could
    /// not be consumed, and this session serves the ordinary request it
    /// enhanced instead; the reason, for the create's plan notes.
    pub(crate) degraded_processing: Option<String>,
    pub(crate) retained_output: Option<super::RetainedOutputFacts>,
    pub audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    pub session_id: String,
    pub playlist_url: String,
    pub duration_ms: Option<i64>,
    pub start_seconds: f64,
    /// The source timestamp represented by player-local time zero.
    ///
    /// Copy sessions may begin at the keyframe before `start_seconds`; an
    /// accurate transcode begins at the requested position, and a cached VOD
    /// begins at zero. Clients use this value for progress and timed overlays.
    pub media_origin_seconds: f64,
    /// The resolved output height. This is the server's persisted answer for
    /// an Auto request and is repeated unchanged on an idempotent recovery.
    pub target_height: i64,
    /// The normalized route that actually created the session. A stall reopen
    /// may turn an Auto copy session into a lower transcode rung, so callers
    /// must report this answer rather than the pre-normalization request.
    pub kind: SessionKind,
    pub encoder: &'static str,
    /// The dynamic range this session's bytes carry. `StartResponse` turns it
    /// into `delivered_dynamic_range`, overriding whatever `/decision` said —
    /// a burn, a forced rung, or a refused HDR10 grade all produce a session
    /// the decision never promised.
    pub grade: OutputGrade,
    /// Served from the cache: every segment already exists, so this is a VOD
    /// asset rather than a stream being written.
    ///
    /// The player needs to know, because the difference is visible. A live
    /// session seeks by restarting the encoder somewhere else; a finished one
    /// seeks by moving `currentTime`, like direct play, in well under a second.
    /// No rolling producer recovery applies here — a segment that is late was
    /// never going to be produced faster.
    pub vod: bool,
    /// Legacy activity lifetime enforced by the registry that owns this
    /// session. A finished transcode-cache hit is seekable VOD to the client
    /// but still belongs to the 60-second rolling registry.
    pub control_lease_timeout_ms: u32,
}

/// Requested-capacity projection of one retained request. Every struct is
/// destructured without `..`, so adding an owned field fails to compile until
/// it is measured here. Boxed payloads count the boxed value and its own
/// heap. An `Arc` pointee is counted whole, inline value plus the two Arc
/// counters, as the finite session counts its media file and a selected
/// candidate counts its planning snapshot: the holder may be the pointee's
/// only owner, so a shared alias is charged conservatively rather than
/// assumed paid elsewhere.
///
/// Pinned Rust 1.97.1 `ArcInner` is two pointer-sized counters followed by
/// `T`, padded to its alignment, as `playback_control::arc_requested_layout`
/// computes on Linux; this every-platform copy keeps the projection portable.
fn requested_arc_bytes<T>() -> Option<usize> {
    std::alloc::Layout::new::<[std::sync::atomic::AtomicUsize; 2]>()
        .extend(std::alloc::Layout::new::<T>())
        .ok()
        .map(|(layout, _)| layout.pad_to_align().size())
}

/// The same pinned Rust 1.97.1 BTreeMap (B=6) node bound the planning
/// snapshot projection uses: entries+1 maximally sized nodes of 11 slots and
/// 12 child pointers. An empty set has no node allocation.
fn requested_btree_set_bytes<T>(values: &std::collections::BTreeSet<T>) -> Option<usize> {
    if values.is_empty() {
        return Some(0);
    }
    let node = std::mem::size_of::<T>()
        .checked_mul(11)?
        .checked_add(16 * std::mem::size_of::<usize>())?;
    values.len().checked_add(1)?.checked_mul(node)
}

fn requested_vec_capacity_bytes<T>(values: &Vec<T>) -> Option<usize> {
    values.capacity().checked_mul(std::mem::size_of::<T>())
}

fn requested_optional_string_bytes(value: &Option<String>) -> usize {
    value.as_ref().map_or(0, String::capacity)
}

fn quality_candidate_heap_bytes(
    candidate: &plurx_core::playback::candidate::QualityCandidate,
) -> usize {
    let plurx_core::playback::candidate::QualityCandidate {
        id: _,
        recipe_digest: _,
        route: _,
        planned_codec,
        processed_dv: _,
        normalized_geometry: _,
        width: _,
        height: _,
        target_height: _,
        average_bps: _,
        peak_bps: _,
        grade: _,
        decoder_compatible: _,
        complete_cache: _,
        sustainable: _,
    } = candidate;
    requested_optional_string_bytes(planned_codec)
}

fn planning_binding_heap_bytes(binding: &crate::media_pool::PlanningBinding) -> usize {
    let crate::media_pool::PlanningBinding {
        generation: _,
        source_digest,
    } = binding;
    source_digest.capacity()
}

fn pending_fel_qualification_heap_bytes(pending: &super::PendingFelQualification) -> Option<usize> {
    let super::PendingFelQualification {
        file_id: _,
        settings_generation: _,
        source_object_version,
        request,
    } = pending;
    let plurx_core::transcode::dv_fel_qualification::FelRecipeRequest {
        identity,
        backend_identity,
        source_size: _,
        source_mtime: _,
        envelope: _,
        output: _,
        recipe_version: _,
    } = request;
    source_object_version
        .capacity()
        .checked_add(identity.capacity())?
        .checked_add(backend_identity.capacity())
}

fn dv_row_facts_heap_bytes(
    facts: &plurx_core::playback::dv_provenance::DvRowFacts,
) -> Option<usize> {
    let plurx_core::playback::dv_provenance::DvRowFacts {
        levels,
        title_peak_nits: _,
        title_fits_nits: _,
    } = facts;
    match levels {
        Some(plurx_core::scan::dv_levels::DvTitleLevels {
            levels,
            untyped,
            cm_v40: _,
        }) => requested_btree_set_bytes(levels)?.checked_add(requested_btree_set_bytes(untyped)?),
        None => Some(0),
    }
}

/// `DvDisplayTarget` keeps private fields, so it cannot be destructured
/// here; it is `Copy` and therefore owns no heap. This fails to compile if it
/// ever stops being `Copy`.
const _: fn() = || {
    fn copy<T: Copy>() {}
    copy::<plurx_core::transcode::dv_processing::DvDisplayTarget>();
};

fn continuous_family_heap_bytes(
    family: &plurx_core::store::ContinuousFamilyDescription,
) -> Option<usize> {
    let plurx_core::store::ContinuousFamilyDescription {
        version: _,
        family_revision: _,
        family_id,
        mode,
        master,
        video,
        audio,
    } = family;
    let mut bytes = family_id
        .capacity()
        .checked_add(mode.capacity())?
        .checked_add(master.capacity())?
        .checked_add(requested_vec_capacity_bytes(video)?)?;
    for row in video {
        let plurx_core::store::ContinuousVideoDescription {
            candidate_id: _,
            rendition_id,
            init_id,
            width: _,
            height: _,
            codec,
            timescale: _,
            frame_ticks: _,
            segment_ticks: _,
            peak_bps: _,
            playlist,
        } = row;
        bytes = bytes
            .checked_add(rendition_id.capacity())?
            .checked_add(init_id.capacity())?
            .checked_add(codec.capacity())?
            .checked_add(playlist.capacity())?;
    }
    if let Some(plurx_core::store::ContinuousAudioDescription {
        rendition_id,
        init_id,
        codec,
        channels: _,
        timescale: _,
        peak_bps: _,
        playlist,
    }) = audio
    {
        bytes = bytes
            .checked_add(rendition_id.capacity())?
            .checked_add(init_id.capacity())?
            .checked_add(codec.capacity())?
            .checked_add(playlist.capacity())?;
    }
    Some(bytes)
}

pub(crate) fn vod_copy_layout_heap_bytes(layout: &VodCopyLayout) -> Option<usize> {
    fn soundtrack_heap_bytes(
        soundtrack: &plurx_core::transcode::VodSoundtrackIdentity,
    ) -> Option<usize> {
        let plurx_core::transcode::VodSoundtrackIdentity {
            source_index: _,
            rendition_id,
            init_id,
            source_copy: _,
            prepared_truehd,
        } = soundtrack;
        rendition_id
            .capacity()
            .checked_add(init_id.capacity())?
            .checked_add(prepared_truehd.as_ref().map_or(0, String::capacity))
    }

    match layout {
        VodCopyLayout::PendingV1
        | VodCopyLayout::Muxed
        | VodCopyLayout::PendingEncodedV1
        | VodCopyLayout::EncodedMuxed => Some(0),
        VodCopyLayout::EncodedSplitV1 {
            producer_id,
            video_rendition_id,
            video_init_id,
            soundtrack,
        } => producer_id
            .capacity()
            .checked_add(video_rendition_id.capacity())?
            .checked_add(video_init_id.capacity())?
            .checked_add(soundtrack_heap_bytes(soundtrack)?),
        VodCopyLayout::SplitV1 { video, soundtracks } => {
            let plurx_core::transcode::VodSplitVideoIdentity {
                rendition_id,
                index_key,
            } = video;
            let mut bytes = rendition_id
                .capacity()
                .checked_add(requested_optional_string_bytes(index_key))?
                .checked_add(requested_vec_capacity_bytes(soundtracks)?)?;
            for soundtrack in soundtracks {
                bytes = bytes.checked_add(soundtrack_heap_bytes(soundtrack)?)?;
            }
            Some(bytes)
        }
    }
}

pub(crate) fn rolling_hls_layout_heap_bytes(layout: &RollingHlsLayout) -> Option<usize> {
    match layout {
        RollingHlsLayout::FragmentedMuxedV1 => Some(0),
        RollingHlsLayout::SplitV1 {
            video,
            audio,
            audio_index: _,
        } => video.capacity().checked_add(audio.capacity()),
    }
}

fn measured_output_heap_bytes(
    output: &crate::vodserve::retained::MeasuredCandidateOutput,
) -> Option<usize> {
    let crate::vodserve::retained::MeasuredCandidateOutput {
        candidate_id: _,
        recipe_digest: _,
        route: _,
        artifact_id,
        output_identity,
        qualification: _,
        average_bps: _,
        peak_bps: _,
    } = output;
    artifact_id
        .capacity()
        .checked_add(output_identity.capacity())
}

fn quality_catalog_result_heap_bytes(
    catalog: &crate::media_pool::QualityCatalogResult,
) -> Option<usize> {
    let crate::media_pool::QualityCatalogResult {
        candidates,
        authority_refused: _,
        complete: _,
        causes,
        local_measurements,
    } = catalog;
    let mut bytes = requested_vec_capacity_bytes(candidates)?
        .checked_add(requested_vec_capacity_bytes(causes)?)?;
    for row in candidates {
        let crate::media_pool::WorkerQualityCandidate {
            node_id,
            candidate,
            binding,
            partial: _,
            dispatch_supported: _,
        } = row;
        bytes = bytes
            .checked_add(node_id.capacity())?
            .checked_add(quality_candidate_heap_bytes(candidate))?
            .checked_add(binding.as_ref().map_or(0, planning_binding_heap_bytes))?;
    }
    for cause in causes {
        if let crate::media_pool::CatalogCause::RequestInvalid(
            crate::media_pool::CatalogValidationError {
                clause,
                observed: _,
                limit: _,
            },
        ) = cause
        {
            bytes = bytes.checked_add(clause.capacity())?;
        }
    }
    if let Some(crate::media_pool::LocalCatalogMeasurements {
        binding,
        outputs,
        create_receipts,
    }) = local_measurements
    {
        bytes = bytes
            .checked_add(planning_binding_heap_bytes(binding))?
            .checked_add(requested_vec_capacity_bytes(outputs)?)?;
        for output in outputs {
            bytes = bytes.checked_add(measured_output_heap_bytes(output)?)?;
        }
        if let Some(crate::media_pool::CreateReceiptMeasurements {
            audio_index: _,
            audio_offset_ms: _,
            subtitle_burn: _,
            copy_contract: _,
            copy_matches_default: _,
            outputs,
        }) = create_receipts
        {
            bytes = bytes.checked_add(requested_vec_capacity_bytes(outputs)?)?;
            for row in outputs {
                let crate::vodserve::retained::CatalogMeasuredOutput {
                    audio_identity,
                    canonical_audio: _,
                    output,
                } = row;
                bytes = bytes
                    .checked_add(audio_identity.capacity())?
                    .checked_add(measured_output_heap_bytes(output)?)?;
            }
        }
    }
    Some(bytes)
}

/// The retained planning snapshot's own projection lives in the Linux-only
/// adaptive attempt module, as do this request projection's only consumers.
fn planning_snapshot_heap_bytes(
    snapshot: &std::sync::Arc<plurx_core::store::PlaybackPlanningSnapshot>,
) -> Option<usize> {
    let inline = requested_arc_bytes::<plurx_core::store::PlaybackPlanningSnapshot>()?;
    #[cfg(target_os = "linux")]
    {
        inline.checked_add(
            crate::transcode::TranscodeManager::selected_planning_snapshot_heap_bytes(snapshot)?,
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (inline, snapshot);
        None
    }
}

fn audio_heap_bytes(
    claim: &Option<plurx_core::playback::audio::AudioClaim>,
    delivery: &Option<plurx_core::playback::audio::AudioDelivery>,
) -> Option<usize> {
    let claim = match claim {
        Some(claim) => claim.requested_heap_bytes()?,
        None => 0,
    };
    let delivery = match delivery {
        Some(delivery) => delivery.requested_heap_bytes()?,
        None => 0,
    };
    claim.checked_add(delivery)
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The finite session record that charges a parked child's request is Linux-only; keep this portable projection compiled and tested on every platform."
    )
)]
impl SessionRequest {
    /// Requested heap capacity this request owns beyond its inline value:
    /// strings, vectors, boxed payloads and the Arc-shared catalog, walked
    /// recursively. `None` is an overflow or an unmeasurable nested value;
    /// a caller charging it must refuse rather than undercount.
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        // No `..`: adding any field forces this inventory to be reviewed.
        let SessionRequest {
            continuous_media,
            quality_catalog,
            candidate_context,
            accepted_processed_ask,
            hdr10plus_known_peak: _,
            retain_output: _,
            dv_refit_digest,
            vod_only: _,
            passive_vod: _,
            finite_bitrate_limit_bps: _,
            file_id: _,
            playback_id,
            request_id,
            control_sequence: _,
            automatic: _,
            previous_session_id,
            reopen_reason: _,
            kind: _,
            start_seconds: _,
            audio_index: _,
            audio_delivery,
            audio_claim,
            subtitle_burn: _,
            audio_offset_ms: _,
            split_audio: _,
            vod_copy_layout,
            rolling_hls_layout,
            hdr10: _,
            dv_processing_destination: _,
            presentation: _,
            block_budget_secs: _,
            transport,
            source_telemetry: _,
            speaker_atmos_source,
        } = self;
        let mut bytes = playback_id
            .capacity()
            .checked_add(requested_optional_string_bytes(dv_refit_digest))?
            .checked_add(requested_optional_string_bytes(request_id))?
            .checked_add(requested_optional_string_bytes(previous_session_id))?
            .checked_add(requested_optional_string_bytes(transport))?
            .checked_add(requested_optional_string_bytes(speaker_atmos_source))?
            .checked_add(audio_heap_bytes(audio_claim, audio_delivery)?)?;
        if let Some(layout) = vod_copy_layout {
            bytes = bytes.checked_add(vod_copy_layout_heap_bytes(layout)?)?;
        }
        if let Some(layout) = rolling_hls_layout {
            bytes = bytes.checked_add(rolling_hls_layout_heap_bytes(layout)?)?;
        }
        if let Some(media) = continuous_media {
            bytes = bytes
                .checked_add(std::mem::size_of::<ContinuousMediaRequest>())?
                .checked_add(media.requested_heap_bytes()?)?;
        }
        if let Some(catalog) = quality_catalog {
            bytes = bytes
                .checked_add(requested_arc_bytes::<
                    crate::media_pool::QualityCatalogResult,
                >()?)?
                .checked_add(quality_catalog_result_heap_bytes(catalog)?)?;
        }
        if let Some(context) = candidate_context {
            bytes = bytes
                .checked_add(std::mem::size_of::<CandidateExecutionContext>())?
                .checked_add(context.requested_heap_bytes()?)?;
        }
        if let Some(ask) = accepted_processed_ask {
            bytes = bytes
                .checked_add(std::mem::size_of::<super::ProcessedUpgradeAsk>())?
                .checked_add(ask.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The finite session record that charges a parked child's request is Linux-only; keep this portable projection compiled and tested on every platform."
    )
)]
impl ContinuousMediaRequest {
    /// Requested heap capacity beyond the inline value; see
    /// [`SessionRequest::requested_heap_bytes`].
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        let ContinuousMediaRequest {
            version: _,
            controlled: _,
            family_generation,
            role: _,
            autonomous_companion: _,
            companion_catalog,
            family_descriptor,
            companion_context,
        } = self;
        let mut bytes = family_generation.capacity();
        if let Some(candidate) = companion_catalog {
            bytes = bytes
                .checked_add(std::mem::size_of::<
                    plurx_core::playback::candidate::QualityCandidate,
                >())?
                .checked_add(quality_candidate_heap_bytes(candidate))?;
        }
        if let Some(family) = family_descriptor {
            bytes = bytes.checked_add(continuous_family_heap_bytes(family)?)?;
        }
        if let Some(companion) = companion_context {
            let ContinuousCompanionContext {
                height: _,
                candidate,
            } = &**companion;
            bytes = bytes
                .checked_add(std::mem::size_of::<ContinuousCompanionContext>())?
                .checked_add(candidate.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The finite session record that charges a parked child's request is Linux-only; keep this portable projection compiled and tested on every platform."
    )
)]
impl CandidateExecutionContext {
    /// Requested heap capacity beyond the inline value; see
    /// [`SessionRequest::requested_heap_bytes`].
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        let CandidateExecutionContext {
            required_fel_qualification,
            catalog_query,
            ordinary_request,
            retained_output,
            display_target: _,
            display_target_note,
            dv_row_facts,
            canonical_caps,
            selected_candidate,
            planning_binding,
            planning_snapshot,
            owner_node_id,
            candidate_id: _,
            recipe_digest: _,
            normalized_geometry: _,
            grade: _,
            profile: _,
        } = self;
        let mut bytes = requested_optional_string_bytes(display_target_note)
            .checked_add(requested_optional_string_bytes(owner_node_id))?
            .checked_add(quality_candidate_heap_bytes(selected_candidate))?
            .checked_add(
                planning_binding
                    .as_ref()
                    .map_or(0, planning_binding_heap_bytes),
            )?;
        if let Some(pending) = required_fel_qualification {
            bytes = bytes.checked_add(pending_fel_qualification_heap_bytes(pending)?)?;
        }
        if let Some(query) = catalog_query {
            bytes = bytes.checked_add(query.requested_heap_bytes()?)?;
        }
        if let Some(request) = ordinary_request {
            bytes = bytes
                .checked_add(std::mem::size_of::<SessionRequest>())?
                .checked_add(request.requested_heap_bytes()?)?;
        }
        if let Some(super::RetainedOutputFacts {
            artifact_id,
            output_identity,
            average_bps: _,
            peak_bps: _,
        }) = retained_output
        {
            bytes = bytes
                .checked_add(artifact_id.capacity())?
                .checked_add(output_identity.capacity())?;
        }
        if let Some(facts) = dv_row_facts {
            bytes = bytes.checked_add(dv_row_facts_heap_bytes(facts)?)?;
        }
        if let Some(caps) = canonical_caps {
            bytes = bytes.checked_add(
                crate::media_sessions::selected_finite_device_caps_heap_bytes(caps)?,
            )?;
        }
        if let Some(snapshot) = planning_snapshot {
            bytes = bytes.checked_add(planning_snapshot_heap_bytes(snapshot)?)?;
        }
        Some(bytes)
    }
}

#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "The finite session record that charges a parked child's request is Linux-only; keep this portable projection compiled and tested on every platform."
    )
)]
impl super::ProcessedUpgradeAsk {
    /// Requested heap capacity beyond the inline value; see
    /// [`SessionRequest::requested_heap_bytes`].
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        let super::ProcessedUpgradeAsk {
            canonical_caps,
            target_height: _,
            grade: _,
            names_processed: _,
            route: _,
            average_bps: _,
            peak_bps: _,
            recipe_digest: _,
            required_fel_qualification,
            catalog_query,
            display_target: _,
            display_target_note,
            dv_row_facts,
        } = self;
        let mut bytes = requested_optional_string_bytes(display_target_note);
        if let Some(caps) = canonical_caps {
            bytes = bytes.checked_add(
                crate::media_sessions::selected_finite_device_caps_heap_bytes(caps)?,
            )?;
        }
        if let Some(pending) = required_fel_qualification {
            bytes = bytes.checked_add(pending_fel_qualification_heap_bytes(pending)?)?;
        }
        if let Some(query) = catalog_query {
            bytes = bytes.checked_add(query.requested_heap_bytes()?)?;
        }
        if let Some(facts) = dv_row_facts {
            bytes = bytes.checked_add(dv_row_facts_heap_bytes(facts)?)?;
        }
        Some(bytes)
    }
}

#[cfg(test)]
pub(crate) fn continuous_test_candidate_context(
    id: plurx_core::playback::candidate::CandidateId,
    digest: [u8; 32],
    height: u32,
) -> CandidateExecutionContext {
    super::TranscodeManager::candidate_context(&plurx_core::playback::candidate::QualityCandidate {
        processed_dv: false,
        id,
        recipe_digest: digest,
        route: plurx_core::playback::candidate::CandidateRoute::Encode,
        planned_codec: None,
        normalized_geometry: true,
        width: height * 16 / 9,
        height,
        target_height: height,
        average_bps: None,
        peak_bps: None,
        grade: plurx_core::transcode::OutputGrade::Sdr,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    })
}

#[cfg(test)]
mod prepared_candidate_tests {
    use super::*;

    fn destination_request() -> SessionRequest {
        serde_json::from_value(serde_json::json!({
            "file_id":1,"playback_id":"destination","automatic":true,
            "kind":{"kind":"transcode","height":720},"start_seconds":0.0,
            "audio_offset_ms":0,"hdr10":true,"presentation":"vod"
        }))
        .expect("legacy encoded request")
    }

    #[test]
    fn processed_destination_wire_and_identity_are_explicit_and_legacy_stable() {
        use plurx_core::transcode::dv_processing::DvDestination;
        // Frozen legacy wire field set, not the new SessionRequest decoder.
        #[derive(serde::Deserialize)]
        #[serde(deny_unknown_fields)]
        #[allow(dead_code)]
        struct LegacyRequest {
            file_id: serde_json::Value,
            playback_id: serde_json::Value,
            request_id: serde_json::Value,
            control_sequence: serde_json::Value,
            automatic: serde_json::Value,
            previous_session_id: serde_json::Value,
            reopen_reason: serde_json::Value,
            kind: serde_json::Value,
            start_seconds: serde_json::Value,
            audio_index: serde_json::Value,
            subtitle_burn: serde_json::Value,
            audio_offset_ms: serde_json::Value,
            hdr10: serde_json::Value,
            presentation: serde_json::Value,
        }
        let ordinary = destination_request();
        let wire = serde_json::to_value(&ordinary).expect("wire");
        assert!(wire.get("dv_processing_destination").is_none());
        assert!(serde_json::from_value::<LegacyRequest>(wire.clone()).is_ok());
        let mut null = wire.clone();
        null["dv_processing_destination"] = serde_json::Value::Null;
        let null: SessionRequest = serde_json::from_value(null).expect("null default");
        assert_eq!(serde_json::to_value(&null).expect("null wire"), wire);
        assert_eq!(
            ordinary.intent_fingerprint("viewer"),
            null.intent_fingerprint("viewer")
        );
        assert_eq!(
            ordinary.intent_fingerprint("viewer"),
            serde_json::json!([
                "viewer",
                1,
                "destination",
                1,
                "ta+hdr10+vod",
                "0.000",
                null,
                null,
                0,
                null,
                null
            ])
            .to_string()
        );
        let principal = plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 };
        let mut identities = std::collections::HashSet::new();
        identities.insert(ordinary.durable_intent_fingerprint(&principal));
        for destination in [DvDestination::Hdr10, DvDestination::Profile81] {
            let mut request = ordinary.clone();
            request.dv_processing_destination = Some(destination);
            let encoded = serde_json::to_value(&request).expect("explicit wire");
            let restored: SessionRequest =
                serde_json::from_value(encoded.clone()).expect("round trip");
            assert_eq!(restored.dv_processing_destination, Some(destination));
            assert!(restored.candidate_context.is_none());
            assert!(identities.insert(restored.durable_intent_fingerprint(&principal)));
            // A strict old receiver knows precisely the old field set. Reject
            // either explicit value rather than silently decoding wrong bytes.
            assert!(serde_json::from_value::<LegacyRequest>(encoded).is_err());
        }
        for value in [
            serde_json::json!("unknown"),
            serde_json::json!(true),
            serde_json::json!(81),
        ] {
            let mut bad = wire.clone();
            bad["dv_processing_destination"] = value;
            assert!(serde_json::from_value::<SessionRequest>(bad).is_err());
        }
    }

    #[test]
    fn processed_destination_requires_finite_even_pq_transcode_and_routes_profile81() {
        use plurx_core::transcode::dv_processing::{DvDestination, DvExistingRoute};
        let mut request = destination_request();
        request.dv_processing_destination = Some(DvDestination::Profile81);
        assert_eq!(
            request.dv_processing_route().expect("explicit"),
            (DvExistingRoute::Other, DvDestination::Profile81, true)
        );
        for height in [0, 31, 33, 719, MAX_HEIGHT + 2] {
            let mut invalid = request.clone();
            invalid.kind = SessionKind::Transcode { height };
            assert!(invalid.dv_processing_route().is_err(), "{height}");
        }
        for native in [false, true] {
            let mut invalid = request.clone();
            invalid.kind = SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: native,
                convert_dolby_vision: !native,
                dual_layer_as_copied: false,
            };
            assert!(invalid.dv_processing_route().is_err());
            invalid.dv_processing_destination = None;
            assert_eq!(
                invalid.dv_processing_route().expect("legacy").0,
                if native {
                    DvExistingRoute::NativeDvCopy
                } else {
                    DvExistingRoute::P7BaseConversion
                }
            );
        }
        let mut invalid = request.clone();
        invalid.hdr10 = false;
        assert!(invalid.dv_processing_route().is_err());
        invalid = request.clone();
        invalid.presentation = Presentation::Live;
        assert!(invalid.dv_processing_route().is_err());
        invalid = request.clone();
        invalid.subtitle_burn = Some(0);
        assert!(invalid.dv_processing_route().is_err());
        let mut continuous: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id":1,"playback_id":"destination","automatic":true,
            "kind":{"kind":"transcode","height":720},"start_seconds":0.0,
            "audio_offset_ms":0,"hdr10":true,"presentation":"vod",
            "continuous_media":{"version":1,"family_generation":"generation","role":"video"}
        }))
        .expect("continuous descriptor");
        continuous.dv_processing_destination = Some(DvDestination::Profile81);
        assert!(continuous.dv_processing_route().is_err());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn serialized_processed_destination_cannot_enter_an_ordinary_producer() {
        let root = crate::test_tempdir().expect("source-free refusal");
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let manager = TranscodeManager::new(
            store,
            root.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let mut request = destination_request();
        request.dv_processing_destination =
            Some(plurx_core::transcode::dv_processing::DvDestination::Profile81);
        let request: SessionRequest =
            serde_json::from_slice(&serde_json::to_vec(&request).expect("wire")).expect("restore");
        let error = manager
            .create_session(&request, "viewer")
            .await
            .err()
            .expect("no authority");
        assert!(
            error.contains("fresh admitted owner qualification"),
            "{error}"
        );
        assert!(manager.active_session_ids().await.is_empty());
    }
}

#[cfg(test)]
mod requested_heap_tests {
    use super::*;

    fn bare_request() -> SessionRequest {
        let mut request: SessionRequest = serde_json::from_value(serde_json::json!({
            "file_id":1,"playback_id":"parked","automatic":true,
            "kind":{"kind":"transcode","height":72},"start_seconds":0.0,
            "audio_offset_ms":0,"hdr10":false,"presentation":"vod"
        }))
        .expect("bare request");
        request.playback_id.shrink_to_fit();
        request
    }

    /// A parked child's retained request is charged for every boxed and
    /// shared payload it owns, not only its own strings.
    #[test]
    fn session_request_heap_counts_boxed_and_shared_payloads() {
        let mut request = bare_request();
        assert_eq!(
            request.requested_heap_bytes(),
            Some(request.playback_id.capacity())
        );
        let base = request.requested_heap_bytes().expect("bare bytes");

        request.speaker_atmos_source = Some(String::with_capacity(40));
        assert_eq!(request.requested_heap_bytes(), Some(base + 40));
        request.speaker_atmos_source = None;

        let mut soundtracks = Vec::with_capacity(2);
        soundtracks.push(VodSoundtrackIdentity {
            source_index: 0,
            rendition_id: String::with_capacity(16),
            init_id: String::with_capacity(24),
            source_copy: false,
            prepared_truehd: None,
        });
        request.vod_copy_layout = Some(VodCopyLayout::SplitV1 {
            video: VodSplitVideoIdentity {
                rendition_id: String::with_capacity(32),
                index_key: Some(String::with_capacity(40)),
            },
            soundtracks,
        });
        request.rolling_hls_layout = Some(RollingHlsLayout::SplitV1 {
            video: String::with_capacity(48),
            audio: String::with_capacity(56),
            audio_index: 0,
        });
        assert_eq!(
            request.requested_heap_bytes(),
            Some(
                base + 16
                    + 24
                    + 32
                    + 40
                    + 48
                    + 56
                    + 2 * std::mem::size_of::<VodSoundtrackIdentity>()
            )
        );
        request.vod_copy_layout = None;
        request.rolling_hls_layout = None;

        let generation = String::with_capacity(64);
        request.continuous_media = Some(Box::new(ContinuousMediaRequest {
            version: 2,
            controlled: true,
            family_generation: generation,
            role: ContinuousMediaRole::Video,
            autonomous_companion: None,
            companion_catalog: None,
            companion_context: None,
            family_descriptor: None,
        }));
        let with_media = request.requested_heap_bytes().expect("media bytes");
        assert_eq!(
            with_media,
            base + std::mem::size_of::<ContinuousMediaRequest>() + 64
        );

        let id = plurx_core::playback::candidate::CandidateId([9; 16]);
        let mut context = continuous_test_candidate_context(id, [10; 32], 72);
        context.owner_node_id = Some(String::with_capacity(32));
        request.candidate_context = Some(Box::new(context));
        let with_context = request.requested_heap_bytes().expect("context bytes");
        assert_eq!(
            with_context,
            with_media + std::mem::size_of::<CandidateExecutionContext>() + 32
        );

        // A nested ordinary request is a boxed SessionRequest with its heap.
        let ordinary = bare_request();
        let ordinary_heap = ordinary.requested_heap_bytes().expect("ordinary bytes");
        request
            .candidate_context
            .as_mut()
            .expect("context")
            .ordinary_request = Some(Box::new(ordinary));
        assert_eq!(
            request.requested_heap_bytes(),
            Some(with_context + std::mem::size_of::<SessionRequest>() + ordinary_heap)
        );
        let with_ordinary = request.requested_heap_bytes().expect("ordinary total");

        // An Arc-shared catalog is charged whole: counters, value and rows.
        request.quality_catalog = Some(std::sync::Arc::new(
            crate::media_pool::QualityCatalogResult {
                candidates: Vec::with_capacity(2),
                authority_refused: false,
                complete: true,
                causes: Vec::new(),
                local_measurements: Some(crate::media_pool::LocalCatalogMeasurements {
                    binding: crate::media_pool::PlanningBinding {
                        generation: 1,
                        source_digest: String::with_capacity(40),
                    },
                    outputs: Vec::with_capacity(3),
                    create_receipts: Some(crate::media_pool::CreateReceiptMeasurements {
                        audio_index: None,
                        audio_offset_ms: 0,
                        subtitle_burn: None,
                        copy_contract: None,
                        copy_matches_default: false,
                        outputs: Vec::with_capacity(4),
                    }),
                }),
            },
        ));
        assert_eq!(
            request.requested_heap_bytes(),
            Some(
                with_ordinary
                    + 40
                    + 3 * std::mem::size_of::<crate::vodserve::retained::MeasuredCandidateOutput>()
                    + 4 * std::mem::size_of::<crate::vodserve::retained::CatalogMeasuredOutput>()
                    + requested_arc_bytes::<crate::media_pool::QualityCatalogResult>()
                        .expect("arc layout")
                    + 2 * std::mem::size_of::<crate::media_pool::WorkerQualityCandidate>()
            )
        );
    }

    #[test]
    fn viewer_demand_heap_counts_its_playback_id() {
        let viewer = crate::state::PlaybackViewerDemand {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
            playback_id: String::with_capacity(40),
        };
        assert_eq!(viewer.requested_heap_bytes(), Some(40));
    }
}

#[cfg(test)]
mod reopen_reason_tests {
    use super::ReopenReason;

    /// A route change is its own typed reopen on the wire, spelled the way
    /// clients send it, and unknown causes are still refused.
    #[test]
    fn a_route_reopen_is_a_closed_typed_cause() {
        let route: ReopenReason = serde_json::from_str("\"route\"").expect("route is a cause");
        assert_eq!(route, ReopenReason::Route);
        assert_eq!(route.as_str(), "route");
        assert_eq!(
            serde_json::to_string(&route).expect("serialize"),
            "\"route\""
        );
        assert!(serde_json::from_str::<ReopenReason>("\"hdmi\"").is_err());
    }
}
