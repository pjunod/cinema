//! Live and on-demand playback observations shared by serving and control.

use super::RollingProducerOperationalSnapshot;

/// The active bound keeping an ahead-window session held.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AheadHoldReason {
    Demand,
    Time,
    Bytes,
    Global,
}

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
    pub vod_observation: Option<VodActivityObservation>,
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
    pub producer_control: Option<RollingProducerOperationalSnapshot>,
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
    /// sessions measure it in their HTTP wait ledger, VOD from its bounded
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
    /// What this session sends (API §9.7), from the plan it recorded when it
    /// was built. Built with the HLS status publication
    /// (`rolling_sent_stream`) for the `/hls/{session}/status` answer; the
    /// control path's preparation-settlement copy clears it, and the activity
    /// listing and stats overlay never set it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_stream: Option<plurx_core::playback::sent_stream::SentStream>,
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
    pub fn requested_heap_bytes(&self) -> usize {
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
    Vod(Box<VodSessionInfo>),
}

/// Live diagnostics for one VOD session. This is intentionally not the live
/// transcode [`SessionInfo`]: an immutable VOD
/// playlist has no encode speed or sliding publish gate, and inventing those
/// numbers would make the player diagnose the wrong system.
#[derive(Debug, Clone, serde::Serialize)]
pub struct VodSessionInfo {
    /// Actual useful-output service; Unknown stays explicit and pacing is
    /// separate from production. This diagnostic grants no admission.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_service: Option<plurx_core::resource_observation::ServiceObservation>,
    /// The attached shared soundtrack's original producer, when observed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audio_resource_service: Option<plurx_core::resource_observation::ServiceObservation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dolby_vision_refit: Option<RefitPlaybackReport>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_refit_digest: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_refit_identity_reason: Option<String>,
    /// Optional facts from this attached rendition's immutable recipe.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream_format: Option<StreamFormat>,
    /// What this session sends, keyed to it; see
    /// [`plurx_core::playback::sent_stream`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_stream: Option<plurx_core::playback::sent_stream::SentStream>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_milli_realtime: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_age_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_active_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_segments: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_encode_candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    pub id: String,
    pub file_id: i64,
    pub target_height: i64,
    pub encoder: &'static str,
    /// Explicit tone-map peak and its source, absent when this graph has no
    /// explicit peak option. `default` is policy provenance, not source metadata.
    pub tone_map_peak_nits: Option<u32>,
    pub tone_map_peak_source: Option<&'static str>,
    /// The delivered picture is tone-mapped: HDR input, SDR output, on any
    /// pipeline. The peak above is optional detail that only some graphs
    /// expose; clients show tone mapping from this flag.
    pub tone_mapped: bool,
    pub playlist_shape: &'static str,
    pub producer_state: &'static str,
    pub producer_hold: Option<&'static str>,
    pub producer_failed: Option<String>,
    /// The bounded class of that failure, in the same vocabulary rolling
    /// delivery publishes. `producer_failed` is the sentence an operator
    /// reads; this is the only part a client can act on, because
    /// `producer_state` flattens every failure to the word `failed`.
    pub producer_decision: Option<&'static str>,
    pub control_demand: Option<&'static str>,
    pub reported_position_ms: Option<i64>,
    pub client_runway_ms: Option<i64>,
    pub render_state: Option<&'static str>,
    /// Playhead-anchored, contiguous materialized media. This is deliberately
    /// separate from the fetch-anchored compatibility frontier below.
    pub server_ready_state: &'static str,
    pub server_ready_anchor_ms: Option<i64>,
    pub server_ready_end_ms: Option<i64>,
    pub server_ready_seconds: Option<f64>,
    pub server_next_ready_start_ms: Option<i64>,
    pub server_next_ready_end_ms: Option<i64>,
    pub published_end_ms: Option<i64>,
    /// The end of the contiguous materialized run measured from the segment
    /// this client was last served, rather than from segment 0.
    ///
    /// A far seek materializes segments past a hole, so `published_end_ms` can
    /// sit behind the playhead while there is real media ahead of the client.
    /// This is the frontier a stalled client could actually fetch from, and it
    /// is what the control plane reads. `published_end_ms` keeps its own
    /// meaning — how much of the title exists — because the activity page asks
    /// that question, and it is a different one.
    pub ready_ahead_end_ms: Option<i64>,
    pub fetched_end_ms: i64,
    pub fetched_segment: Option<i64>,
    pub ahead_seconds: Option<i64>,
    pub materialized_segments: usize,
    pub planned_segments: usize,
    pub materialized_bytes: u64,
    pub planned_bytes: u64,
    pub working_set_bytes: u64,
    pub working_set_budget_bytes: u64,
    pub completed_cache_bytes: u64,
    pub admitted: bool,
    /// Everything this viewer has actually been handed, and how fast.
    ///
    /// `delivered_bps` is `None` until a measurement window has closed, and
    /// stays `None` rather than being filled from the encoder's configured
    /// target: what an encoder was *asked* to produce is not what a link
    /// carried, and on VOD the presentation is a stream copy, so the target
    /// describes nothing that happened. Unknown must stay unknown so advisory
    /// fleet evidence never reports a fabricated link measurement.
    pub delivered_bytes: i64,
    /// Bits per second, to match the rolling view's units.
    pub delivered_bps: Option<i64>,
    /// How long since the rate was last recomputed, which is what tells a
    /// stale rate from a dead link.
    ///
    /// **Deliberately not serialized.** This struct is the body of
    /// `/hls/{session}/status`, and Apple's `DeliveryStarvationDetector`
    /// refuses to fire unless `delivered_idle_ms` is present and at least
    /// sixteen seconds. VOD has never carried the key, so that detector has
    /// never been armed on the primary presentation; publishing it here would
    /// turn on an automatic session reopen for every VOD viewer as a side
    /// effect of adding a measurement. That may well be the right thing — the
    /// detector was written for copy-HLS — but it is a client-behaviour change
    /// that needs its own evidence on hardware, not a rider on this one. The
    /// field is read in-process by `DeliveryView::from_status`, which is what
    /// needs it.
    #[serde(skip)]
    pub delivered_idle_ms: i64,
    pub http_wait_count: usize,
    pub http_wait_oldest_ms: Option<i64>,
    pub http_wait_segment: Option<i64>,
    pub status_generated_unix_ms: i64,
    pub suspended: bool,
    #[serde(rename = "final")]
    pub final_: bool,
}

/// Cheap, bounded, additive Activity observations. No manifest or lease renewal.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct VodActivityObservation {
    pub control_demand: Option<String>,
    pub render_state: Option<String>,
    pub position_ms: Option<i64>,
    pub client_runway_ms: Option<i64>,
    /// Fresh accepted client runway clamped to the server's contiguous,
    /// materialized frontier. Missing proof is absent, never zero capacity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub policy_runway_ms: Option<u64>,
    pub control_age_ms: Option<u64>,
    pub producer_state: Option<String>,
    pub producer_hold: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_target: Option<DisplayTargetActivity>,
    /// The Dolby Vision processing this session's GPU is doing, and why.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processing: Option<ProcessingActivity>,
}

/// What a processed rendition spends the node's hardware on, in an
/// operator's words: the delivered picture, the work, and the reason it was
/// chosen. Stopping the session (Activity → Stop playback) ends the graph.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ProcessingActivity {
    pub delivered: String,
    pub work: String,
    pub reason: String,
    /// The served base layer is the FEL-composed picture.
    pub fel_composed: bool,
    pub live_rendering: bool,
}

impl ProcessingActivity {
    pub const MAX_TEXT: usize = 256;
    pub fn bounded(&self) -> bool {
        [&self.delivered, &self.work, &self.reason]
            .iter()
            .all(|text| text.len() <= Self::MAX_TEXT)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DisplayTargetActivity {
    pub reported_peak_nits: Option<i64>,
    pub peak_source: Option<plurx_core::playback::caps::DisplayPeakSource>,
    pub bucket_nits: Option<u32>,
    pub live_rendering: bool,
    pub note: String,
}

impl VodActivityObservation {
    pub fn bounded(&self) -> bool {
        self.processing
            .as_ref()
            .is_none_or(ProcessingActivity::bounded)
            && self.display_target.as_ref().is_none_or(|target| {
                target.note.len() <= 512
                    && target.bucket_nits.is_none_or(|nits| {
                        nits == 100
                            || plurx_core::transcode::dv_processing::DISPLAY_TARGET_BUCKETS
                                .contains(&nits)
                    })
            })
            && [
                &self.control_demand,
                &self.render_state,
                &self.producer_state,
                &self.producer_hold,
            ]
            .iter()
            .all(|value| value.as_ref().is_none_or(|text| text.len() <= 32))
    }
    pub fn demand(&self) -> Option<&'static str> {
        match self.control_demand.as_deref() {
            Some("active") => Some("active"),
            Some("hold") => Some("hold"),
            Some("end") => Some("end"),
            _ => None,
        }
    }
    pub fn render(&self) -> Option<&'static str> {
        match self.render_state.as_deref() {
            Some("starting") => Some("starting"),
            Some("rendering") => Some("rendering"),
            Some("waiting") => Some("waiting"),
            Some("stalled") => Some("stalled"),
            Some("seeking") => Some("seeking"),
            Some("ended") => Some("ended"),
            Some("failed") => Some("failed"),
            _ => None,
        }
    }
    pub fn producer(&self) -> &'static str {
        match self.producer_state.as_deref() {
            Some("failed") => "failed",
            Some("held") => "held",
            Some("running") => "running",
            Some("absent") => "absent",
            _ => "unknown",
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct StreamFormat {
    pub rendition_id: String,
    pub video_codec: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_action: &'static str,
    pub dimensions_basis: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_aspect_ratio: Option<SampleAspectRatio>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_label: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffmpeg_build: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SampleAspectRatio {
    pub numerator: u32,
    pub denominator: u32,
}
