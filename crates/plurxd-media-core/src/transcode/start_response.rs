use plurx_core::playback::Decision;
use plurx_core::sharing_resources::SharingResourceUnsupported;
use serde::{Deserialize, Serialize};
use uuid::{Uuid, Variant};

#[derive(Clone, Serialize, Deserialize)]
pub struct StartResponse {
    /// Source offer for one processed prepared successor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processed_upgrade: Option<String>,
    /// Actual server-produced audio, not the client's proposed video plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_audio: Option<plurx_core::playback::audio::AudioDelivery>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_catalog_status: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_aware_auto_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_candidates: Option<Vec<plurx_core::playback::candidate::QualityCandidate>>,
    /// Advisory only: durable replays must reacquire live private authority.
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub measured_candidate_outputs: Option<Vec<crate::vodserve::retained::MeasuredCandidateOutput>>,
    /// Current production-qualified processing only. A durable replay must
    /// reacquire its receipt; source tags and saved settings cannot supply it.
    /// FEL / RPU / DYN: what Dolby Vision enhancement the delivered picture
    /// carries, with a detail row for each (including why one is unused).
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub enhancement: Option<plurx_core::playback::enhancement::PlaybackEnhancement>,
    /// The Playback info `HDR10+ metadata` row of an HDR10+ title: whether
    /// its dynamic metadata reached this stream, and whether the display says
    /// it uses it. Shared Start omits this local reporting row.
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub hdr10plus: Option<plurx_core::playback::hdr10plus_rows::Hdr10PlusRows>,
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub effective_processing:
        Option<plurx_core::transcode::dv_processing::DvEffectiveProcessingReport>,
    pub session_id: String,
    pub playlist_url: String,
    pub duration_ms: Option<i64>,
    pub start_seconds: f64,
    /// Source-timeline timestamp represented by player-local time zero.
    ///
    /// Additive for new clients. A copy session can start on the keyframe
    /// before `start_seconds`, while accurate transcodes start at the
    /// requested position. Old clients continue using `start_seconds`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media_origin_ms: Option<i64>,
    /// The normalized output height this request actually received. For a
    /// bound stall reopen this is the persisted one-rung-down answer, repeated
    /// unchanged on a transport replay of the same `request_id`.
    pub height: i64,
    pub encoder: String,
    /// The whole stream already exists on disk (a pre-transcode cache hit).
    /// The player treats it like direct play: seek by `currentTime`, and don't
    /// arm the stall watchdog's restart — see `StartInfo::vod`.
    pub vod: bool,
    /// Local copy attachment with an initialized, contiguous decode window at
    /// the requested resume point. A durable replay cannot reuse this observation.
    #[serde(default, skip_serializing_if = "Option::is_none", skip_deserializing)]
    pub startup_seek_ready_ms: Option<i64>,
    /// The quality ladder for this source, top rung first — the rungs the
    /// menu and the Auto controller move between, so the client never
    /// hardcodes them (ADAPTIVE-QUALITY.md Phase 1).
    pub ladder: Vec<crate::transcode::Rung>,
    /// Node-local sustained-throughput prior used for this Auto start.
    /// Additive and absent while the opt-in feature is disabled or cold.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prior_kbps: Option<u32>,
    /// What dynamic range the bytes of *this session* carry
    /// (`"dolby_vision" | "hdr10" | "hlg" | "sdr"`). It overrides the
    /// decision's answer the moment the session attaches, because a burn or
    /// a manually-picked rung forces a transcode the decision never promised
    /// (MEDIA-BADGES-PLAN §3.2). Absent when the source file vanished from
    /// the store mid-request: the client keeps whatever it had.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_dynamic_range: Option<String>,
    /// The Dolby Vision profile *this session's* bytes carry, when it is
    /// known. Absent for a transcode, a strip, a source that never had Dolby
    /// Vision — and for a pre-M2 row whose label names no profile, which is
    /// why absence means "no answer" rather than "not Dolby Vision".
    /// `delivered_dynamic_range` beside it is the field that answers that.
    ///
    /// The one thing the field above cannot say. A Profile 7 title preserved
    /// for a device that enumerates 7 and the same title converted to 8.1 for
    /// a device that does not are both `"dolby_vision"`, and the badge that
    /// spells both `DV P7` is telling one of them something untrue about its
    /// own file (MEDIA-BADGES-PLAN §2.3). It overrides the decision's answer
    /// for the same reason the range does: a burn or a forced rung produces a
    /// session the decision never promised.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivered_dolby_vision_profile: Option<u8>,
    /// Whether *this session's* bytes carry HDR10+ dynamic metadata: copied,
    /// carried into a re-encode, generated from a Dolby Vision title, or not
    /// carried. The attribute beside `delivered_dynamic_range` that the
    /// profile above is for `"dolby_vision"`: HDR10+ is an `"hdr10"` delivery
    /// with dynamic metadata, and a client composes its label from the two.
    /// It overrides the decision's answer for the same reason the range does,
    /// and it is derived with the `hdr10plus` row above, so the two agree.
    ///
    /// Absent means no answer — no HDR10+ involved, or a re-encode owned by
    /// another node, whose carriage this one cannot know — never "not
    /// carried". Shared Start omits it, as it omits that row, because an
    /// older receiver round-trips the Start strictly. Unlike the row it is a
    /// fact of the plan, not a live reading or an authority, so a durable
    /// replay and a staged successor's `Prepare` action read it back from the
    /// persisted response, as they read the range beside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_hdr10plus: Option<plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivered>,
    /// Optional behavior-neutral v1 control capability. It is persisted with
    /// the idempotent create result so a setting change cannot mutate the wire
    /// contract of an already-open session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<crate::playback_control::ControlBootstrap>,
    /// Why this session's plan is not the one the client asked for, when it
    /// isn't (PLAYBACK-CAPS-V2-PLAN §4.5). Every entry is either a named
    /// override the client itself supplied or a `plan_mismatch:` line naming
    /// the field, the client's value and the server's.
    ///
    /// Empty and omitted on the wire for every agreeing create, which is the
    /// case this exists to make visible by its absence. The stats overlay
    /// shows these next to the badge: a viewer whose Dolby Vision title is
    /// playing as HDR10 can read *why* without an admin reading the log.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plan_notes: Vec<String>,
}

#[derive(Serialize)]
pub struct AudioTrackDto {
    /// Position among audio streams (`a:{index}` for ffmpeg mapping).
    pub index: i64,
    pub codec: String,
    pub channels: Option<i64>,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    /// Object audio from the probed profile, never from the title. Absent
    /// when the probe did not say: unknown, not "no objects".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub object_audio: Option<plurx_core::domain::ObjectAudio>,
}

#[derive(Serialize)]
pub struct SubTrackDto {
    /// Acquired/generated captions are sidecars and are absent from direct media.
    pub source: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_subtitle_id: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub ai: bool,
    /// Position among subtitle streams (`s:{index}`).
    pub index: i64,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub default: bool,
    pub forced: bool,
    /// **This track has text a client can be handed.** True for every
    /// non-bitmap codec, so it answers exactly one question: can the server
    /// extract a WebVTT sidecar for it (`GET /files/{id}/subs/{index}.vtt`,
    /// a `<track>` on a direct/remux `<video>`)? Bitmap subs (PGS/VobSub) are
    /// pictures and have nothing to extract. Their non-text delivery, when
    /// available, is described independently by `overlay` below.
    ///
    /// **`text` is not permission to ask for a native HLS rendition** — see
    /// `native`. A `mov_text` or ASS/SSA track is `text: true, native: false`:
    /// the sidecar works, the rendition does not.
    pub text: bool,
    /// Can this track become a native HLS WebVTT rendition?
    ///
    /// NOT the same question as `text`, and the difference has bitten every
    /// client that assumed it was: ASS/SSA carry text, so `text` is true, but
    /// their authored positioning and typefaces do not survive WebVTT
    /// conversion — so the master never advertises them and
    /// `POST …/hls/sessions` rejects one with "the selected subtitle requires
    /// burn-in". A client that routes on `text` therefore asks for a session
    /// the server refuses, and the natural recovery from that refusal is the
    /// burn this whole arc exists to avoid.
    ///
    /// Computed by the same `is_native_text_subtitle` the HLS master and that
    /// 400 use, so there is one classifier rather than a copy of the codec
    /// list in each client. Additive: older clients ignore it.
    pub native: bool,
    /// Optional application-overlay protocol. This remains distinct from a
    /// native HLS text rendition and is omitted unless this process can serve
    /// the advertised PGS contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub overlay: Option<&'static str>,
}

/// A compact description of the source file's video, for the stats overlay's
/// "source → target" line. Numbers the player already has no cheap way to learn
/// (the browser only sees the transcoded output).
#[derive(Serialize)]
pub struct SourceSummary {
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub video_profile: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bit_depth: Option<i64>,
    /// "hdr10" | "hlg" | "dolby_vision" | null (SDR/unknown).
    pub hdr: Option<String>,
    /// Rich HDR label for display ("Dolby Vision · Profile 7 (HDR10-compatible)").
    pub hdr_format: Option<String>,
    /// The Dolby Vision profile as a number, from the configuration record
    /// rather than parsed back out of the label above. Null for a non-DV file
    /// and for a row the M2 backfill has not reached.
    ///
    /// Sent because clients and the stats overlay have been reading it off the
    /// display string, which cannot express "Dolby Vision, profile unknown" —
    /// the state that makes a file unclaimable by every client.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_profile: Option<i64>,
    /// Does this Dolby Vision source carry an enhancement layer? True for the
    /// dual-layer profiles, which no consumer decoder takes — so it is the
    /// fact that says whether a disc remux needs converting rather than
    /// merely stripping.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dv_el_present: Option<bool>,
    /// Does this Dolby Vision title's HDR10 base carry HDR10+ (ST 2094-40) of
    /// its own? Its label stays Dolby Vision. Absent until the server has
    /// checked the file's current identity, and for every non-Dolby-Vision
    /// title, whose `hdr_format` already says "HDR10+". It is what lets a
    /// client offer the title's own HDR10+ as an output choice (an `hdr10`
    /// delivery). Never sent to a peer: the shared wire is closed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hdr10plus_authored: Option<bool>,
    /// Overall bitrate in bits/sec, if the container reported one.
    pub bitrate: Option<i64>,
    pub duration_ms: Option<i64>,
    /// First playable video stream cadence, preserving ffprobe's rational so
    /// clients can distinguish 24000/1001 from 24/1 before they prepare.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<String>,
}

/// The server-owned execution plan for a verdict.
///
/// `method` says what was decided; this says what to *do* about it, so a
/// client executes the plan instead of re-deriving policy from the verdict —
/// which is how Android came to play transcode verdicts through a copy path
/// and Apple came to re-encode remux verdicts at a hardcoded 1080p. Every
/// URL and flag a client needs is here — including the caller's audio
/// selection, so a track choice is executed rather than re-derived; the only
/// things a client adds to a session create are its own identity
/// (`playback_id`, `request_id`) and its position (`start`).
#[derive(Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DeliveryPlan {
    /// Play the original file over HTTP range.
    Direct { url: String },
    /// Copy the video untouched. `url` is the progressive fMP4 for players
    /// whose `<video>` accepts one; a player that needs HLS transport
    /// (AVPlayer) POSTs `sessions_url` with `copy: true` and this `aac`
    /// instead — same bytes, different envelope. `aac` is whether the copy
    /// session must re-encode the audio (the client said it can't take the
    /// source codec); it is the session-shaped spelling of
    /// `transcode_audio`.
    Remux {
        url: String,
        sessions_url: String,
        aac: bool,
        /// The progressive copy output carries a sample entry the caller did
        /// not admit, so this remux must use the HLS envelope. Omitted when
        /// false to preserve the plan read by older clients.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        requires_hls: bool,
        /// Keep Dolby Vision signaling and dynamic metadata through the copy
        /// remux. False means expose the compatible HDR base for this client.
        preserve_dolby_vision: bool,
        /// The audio stream index this plan carries, when the caller selected
        /// one. Already applied to `url`; repeated here because the HLS
        /// transport takes it in the session-create body instead of a query.
        #[serde(skip_serializing_if = "Option::is_none")]
        audio: Option<i64>,
    },
    /// Re-encode. POST `sessions_url`, omitting `height`: Auto is the
    /// server's choice because the rung depends on which encoder wins, and
    /// only the create response knows that (`TranscodeManager::auto_height`).
    Transcode {
        sessions_url: String,
        /// The audio stream index to put in the session-create body, when the
        /// caller selected one.
        #[serde(skip_serializing_if = "Option::is_none")]
        audio: Option<i64>,
    },
}

/// Effective request-local choices returned only when the caller supplied an
/// audio or subtitle selection. Omitting both query parameters preserves the
/// existing `/decision` JSON shape for older clients.
#[derive(Serialize)]
pub struct DecisionSelection {
    pub audio_index: Option<i64>,
    pub subtitle_index: Option<i64>,
    /// True when the selected subtitle is bitmap data with no enabled
    /// application-overlay route, so showing it requires drawing into a video
    /// transcode. Text sidecars and an advertised PGS overlay remain false.
    pub subtitle_requires_burn_in: bool,
    /// The existing HDR guard refuses that burn instead of silently replacing
    /// HDR/Dolby Vision with SDR. False when no burn is needed.
    pub subtitle_burn_in_blocked_by_hdr: bool,
    /// How this selection's cues reach the viewer: `native`, `overlay`,
    /// `sidecar` or `burn`. See `subtitle_route`. Absent when nothing is
    /// selected; additive, so older clients ignore it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subtitle_route: Option<&'static str>,
}

#[derive(Serialize)]
pub struct DecisionResponse {
    /// Source-only encode choice. The peer receives the negotiated fit summary.
    #[serde(skip)]
    pub shared_rung: Option<super::Rung>,
    #[serde(skip)]
    pub shared_peak_kbps: Option<u32>,
    #[serde(skip)]
    pub shared_link_bound: bool,

    /// Metadata preserved by original-file delivery. This is delivery evidence,
    /// not a claim of server processing or measured panel output; clients must
    /// reconcile it with their active playback format. HLS supplies its own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enhancement: Option<plurx_core::playback::enhancement::PlaybackEnhancement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_aware_auto_protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality_candidates: Option<Vec<plurx_core::playback::candidate::QualityCandidate>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_candidate_outputs: Option<Vec<crate::vodserve::retained::MeasuredCandidateOutput>>,
    pub file_id: i64,
    /// Whether this node has a fragment index matching the current file and
    /// the copy-video identity selected by this decision.
    pub vod_indexed: bool,
    /// A subtitle burned into an HDR10 encode on this server keeps HDR10. It
    /// says nothing about a copied or original picture, which a burn would
    /// replace. Absent otherwise, which is also how an older server answers.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub subtitle_burn_keeps_hdr10: bool,
    #[serde(flatten)]
    pub decision: Decision,
    /// The URL the client should use to play, given the verdict.
    ///
    /// Legacy: predates `delivery`, and for a transcode verdict it points at
    /// the remux endpoint (the only progressive URL there is). Clients should
    /// execute `delivery`; this stays for ones that don't yet.
    pub play_url: String,
    /// What to actually do about the verdict — see [`DeliveryPlan`].
    pub delivery: DeliveryPlan,
    /// What the server sends, present only when [`DeliveryPlan::Direct`]
    /// sends the original file unchanged. A remux or transcode is described
    /// by its session's status, because no session exists yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_stream: Option<plurx_core::playback::sent_stream::SentStream>,
    /// Source video/container facts for the stats overlay.
    pub source: SourceSummary,
    /// Selectable audio tracks (for the player's audio-language menu).
    pub audio: Vec<AudioTrackDto>,
    /// Selectable text subtitle tracks (served as WebVTT sidecars).
    pub subtitles: Vec<SubTrackDto>,
    /// Effective audio/subtitle choices for a selection-aware request.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection: Option<DecisionSelection>,
    /// Skippable intro/credits regions (chapter-derived where possible).
    pub markers: Vec<crate::chapter_markers::Marker>,
    /// Initial manual A/V correction. Always zero: corrections belong to one
    /// active playback and travel on that playback's stream/session requests.
    /// Retained in the response for older client compatibility.
    pub audio_offset_ms: i64,
    /// What the container itself declares (audio start − video start), when
    /// nonzero. Diagnostic only — declared offsets are already honored.
    pub declared_offset_ms: Option<i64>,
    /// The quality ladder for this source, top rung first (ADAPTIVE-QUALITY.md
    /// Phase 1): each rung's height, nominal wire cost, and rate-control peak,
    /// filtered to what the source can feed — so the client's quality menu and
    /// Auto controller stop hardcoding any of it.
    pub ladder: Vec<crate::transcode::Rung>,
    /// Node-local sustained-throughput prior for this coarse client/network
    /// tuple. Additive and absent while the opt-in feature is disabled or the
    /// tuple has no history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prior_kbps: Option<u32>,
    /// Why this remux should be delivered as HLS segments rather than
    /// progressively (PERF-PLAN §4.3bis). `None` means the progressive path is
    /// fine, which is the common case.
    ///
    /// A hint and not an instruction: the server knows the bitrate and what
    /// the storage under the file reads at, but only the browser knows whether
    /// its MSE implementation will accept this codec — Chrome decodes plenty
    /// through `<video src>` that it refuses through MediaSource. So the
    /// server says "this one would be better segmented" and the client
    /// verifies before acting, falling back to the progressive path it would
    /// otherwise have used.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefer_segmented: Option<String>,
}

/// Exactly the audio/video media types Local direct play's content type
/// table can name, plus its unknown-extension fallback.
pub const DIRECT_MIMES: &[&str] = &[
    "video/mp4",
    "video/webm",
    "video/x-matroska",
    "video/mp2t",
    "video/x-msvideo",
    "audio/mp4",
    "audio/aac",
    "audio/mpeg",
    "audio/flac",
    "audio/ogg",
    "audio/wav",
    "audio/x-ms-wma",
    "application/octet-stream",
];

pub fn is_direct_uuid(id: Uuid) -> bool {
    !id.is_nil() && id.get_version_num() == 4 && id.get_variant() == Variant::RFC4122
}

/// The Source's published direct session: its lineage and the represented
/// file's length and media type. No control URL is advertised because no
/// control exchange exists for direct play, Local or shared.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDirectStart {
    pub session_id: String,
    pub control_epoch: i64,
    pub length: u64,
    pub mime: String,
}
impl SourceDirectStart {
    pub fn validate(&self) -> Result<(), SharingResourceUnsupported> {
        const MAX_SAFE: i64 = 9_007_199_254_740_991;
        let session = Uuid::parse_str(&self.session_id).map_err(|_| SharingResourceUnsupported)?;
        if !is_direct_uuid(session)
            || session.to_string() != self.session_id
            || !(1..=MAX_SAFE).contains(&self.control_epoch)
            || self.length > MAX_SAFE as u64
            || !DIRECT_MIMES.contains(&self.mime.as_str())
        {
            return Err(SharingResourceUnsupported);
        }
        Ok(())
    }
}
