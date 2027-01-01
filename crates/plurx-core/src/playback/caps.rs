//! What a client can actually play, as one document.
//!
//! Companion to [`super::decide`] (what the server does with it) — this is
//! *what the client said*, and the one place two wire shapes become one
//! [`DeviceProfile`].
//!
//! The shape this replaces grew a key at a time, and each key brought its own
//! absent-means-what rule (PLAYBACK-CAPS-V2-PLAN §2, edge E5). `dv=1` meant
//! "every Dolby Vision profile" only when `dvprofile` was *absent*; `hdr10t`
//! was a bespoke flag for one rung; `maxheight` was codec-agnostic, so a
//! browser that decodes 8-bit 4K but Main10 only at 1080p had to send the
//! minimum of the two and pay a needless transcode on every 4K 8-bit title.
//!
//! Two rules hold everywhere in here:
//!
//! - **Absent is never a claim.** A field the client did not send means "not
//!   claimed", never "unknown, assume yes". The failure mode of the optimistic
//!   reading is a stream a device cannot decode, which is a black screen; the
//!   failure mode of the pessimistic one is a transcode, which plays.
//! - **The legacy query keeps its exact meaning.** `from_legacy_query` is not
//!   a tidier re-reading of the old flags; it reproduces them, blanket
//!   Dolby Vision claim and all, so the same client gets the same answer
//!   before and after it learns the new shape. The deprecation is enforced by
//!   clients no longer sending the old form, not by the server refusing it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::{AudioSink, DeviceProfile};

/// A transfer function a client can *present* — decode and put on the
/// attached display as the grade it is, rather than merely accept.
///
/// This is what the `hdr` and `hdr10t` flags were each half of. `Pq` covers
/// HDR10 and HDR10+, which differ only in dynamic metadata the display reads;
/// `Hlg` is a different curve and a different answer.
pub const MAX_CLIENT_DECODER_ENTRIES: usize = 64;
pub const DECODER_COMPACTION_CONTRACT: &str = "compact-v1";
/// The server reads `video[].packaging`, with `track` one of `native` and
/// `vfw`. A new track kind ships under a new token: a value this server does
/// not know re-serializes as `unknown`, which fails the closed shared-play
/// request check, so a client sends only what a token it was shown covers.
pub const VIDEO_PACKAGING_FEATURE: &str = "video_packaging_v1";
/// Additive capability-document features this server reads, advertised in
/// `GET /api/v1/server` as `capability_features`. A client sends such a
/// field, and makes a claim that is only correct when the field is read,
/// only to a server that lists its token: an older server ignores the field
/// on `/decision` and so would read a packaging-bound codec as claimed for
/// every container.
pub const CAPABILITY_FEATURES: &[&str] = &[VIDEO_PACKAGING_FEATURE];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Transfer {
    Sdr,
    Pq,
    Hlg,
    /// A curve this server has not heard of.
    ///
    /// The alternative is that one unrecognised token — a future `hlg10`, a
    /// typo, a v2.1 client — fails the whole document, which fails the whole
    /// create, which is no playback at all. That is exactly backwards for a
    /// design whose rule is that an unknown claim is simply not a claim: this
    /// variant matches nothing, grades nothing, and costs a set entry.
    #[serde(other)]
    Unknown,
}

/// Exact measured frame-rate ceiling on this codec/profile entry.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct DecoderFrameRate {
    pub numerator: u32,
    pub denominator: u32,
}

/// One decodable video codec, and the ceilings that apply to it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VideoCaps {
    /// Normalized codec name: `h264`, `hevc`, `av1`, `vp9`.
    pub codec: String,
    /// Codec profiles the decoder proved at `max_height` — `main`, `main10`.
    ///
    /// A 10-bit ceiling lower than the 8-bit one is expressed as **two
    /// entries for the same codec** with different heights, which is exactly
    /// what the web's min-of-rungs hack was working around.
    #[serde(default)]
    pub profiles: Vec<String>,
    /// The tallest frame this codec (at these profiles) decodes.
    #[serde(default)]
    pub max_height: Option<i64>,
    /// Nullable measured coded-width limit; absent retains legacy behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_width: Option<i64>,
    /// Nullable measured rate at this entry's profiles and dimensions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_frame_rate: Option<DecoderFrameRate>,
    #[serde(default)]
    pub max_bitrate_bps: Option<i64>,
    /// Transfer functions this codec's output can be presented as.
    #[serde(default)]
    pub present: Vec<Transfer>,
    /// Dolby Vision profiles this decoder takes, exhaustively. `[]` means
    /// none — there is no blanket claim in this document, by design.
    ///
    /// `7` belongs here only when a decoder enumeration says so (Android's
    /// `MediaCodec` reporting `DolbyVisionProfileDvheDtb`), never from a
    /// display bit and never from a guess: a wrong claim here is a black
    /// screen rather than a downgrade.
    #[serde(default)]
    pub dv_profiles: Vec<u8>,
    /// Where this client can read the codec's track from, exhaustively. `[]`
    /// makes no statement: the document's `containers` list alone decides,
    /// as it does for every client that predates this field.
    ///
    /// A decoder is not a player. A client whose demuxer reads a codec from
    /// MP4 but drops the same track from Matroska decodes both and plays one,
    /// and a wrong direct play there is sound with no picture rather than a
    /// downgrade. A client that knows this lists the packagings it reads; a
    /// file packaged any other way is transcoded for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packaging: Vec<VideoPackaging>,
}

/// One container a client can read a codec's video track from, and the kind
/// of track it must be there.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct VideoPackaging {
    /// Container short name as the library stores it: `mkv`, `mp4`.
    pub container: String,
    #[serde(default)]
    pub track: VideoTrackKind,
}

/// How a container carries a video track.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum VideoTrackKind {
    /// The container's own mapping for the codec.
    #[default]
    Native,
    /// A Matroska track that wraps a Video-for-Windows header and names its
    /// codec by FourCC (`V_MS/VFW/FOURCC`), which is how a remux from AVI and
    /// a Blu-ray VC-1 track are written. Readers that handle the native
    /// mapping often do not handle this one, and the reverse.
    Vfw,
    /// A kind a newer client named. It matches no file.
    #[serde(other)]
    Unknown,
}

impl VideoTrackKind {
    /// The kind of the file's video track, from its container and the
    /// scanner's stored codec tag, or `None` when the row cannot say.
    ///
    /// Matroska gives a track a FourCC only when it is not the native
    /// mapping; every other container is native. A Matroska row with no tag
    /// is native only once every row has had its tag recorded
    /// (`tags_recorded`): the column was added to an existing catalogue, and
    /// until the backfill finishes an empty one also means "never looked".
    pub fn of(container: &str, codec_tag: Option<&str>, tags_recorded: bool) -> Option<Self> {
        let matroska = ["mkv", "mk3d", "webm"]
            .iter()
            .any(|name| container.eq_ignore_ascii_case(name));
        match (matroska, codec_tag) {
            (true, Some(_)) => Some(Self::Vfw),
            (true, None) if !tags_recorded => None,
            _ => Some(Self::Native),
        }
    }
}

impl VideoCaps {
    /// H.264 constraints narrow what a decoder proves. A broader claim
    /// accepts its constrained subset, while a constrained-only claim needs
    /// a known compatible output profile.
    pub fn accepts_h264_profile(&self, output_profile: Option<&str>) -> bool {
        self.profiles.is_empty()
            || self
                .profiles
                .iter()
                .any(|claim| h264_profile_accepts(claim, output_profile))
    }

    /// Check this entry's actual coded/output dimensions and rate. A known
    /// violation always refuses; incomplete legacy claims remain unknown.
    /// The caller must separately match this entry's codec/profile/grade.
    pub fn geometry_admission(
        &self,
        width: u32,
        height: u32,
        rate: Option<(u32, u32)>,
    ) -> Option<bool> {
        if width == 0 || height == 0 {
            return None;
        }
        let width_limit = self.max_width.filter(|limit| *limit > 0);
        let height_limit = self.max_height.filter(|limit| *limit > 0);
        if width_limit.is_some_and(|limit| i64::from(width) > limit)
            || height_limit.is_some_and(|limit| i64::from(height) > limit)
        {
            return Some(false);
        }
        let measured_rate = self
            .max_frame_rate
            .filter(|limit| limit.numerator > 0 && limit.denominator > 0);
        let actual_rate =
            rate.filter(|(numerator, denominator)| *numerator > 0 && *denominator > 0);
        if let (Some(limit), Some((numerator, denominator))) = (measured_rate, actual_rate) {
            if u64::from(numerator) * u64::from(limit.denominator)
                > u64::from(limit.numerator) * u64::from(denominator)
            {
                return Some(false);
            }
        }
        (width_limit.is_some()
            && height_limit.is_some()
            && measured_rate.is_some()
            && actual_rate.is_some())
        .then_some(true)
    }
}

pub fn h264_profile_accepts(claim: &str, output: Option<&str>) -> bool {
    fn normalize(value: &str) -> String {
        value
            .chars()
            .filter(|character| !character.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect()
    }
    let claim = normalize(claim);
    match output.map(normalize).as_deref() {
        Some(profile) => {
            claim == profile
                || matches!(
                    (claim.as_str(), profile),
                    ("baseline", "constrainedbaseline") | ("high", "constrainedhigh")
                )
        }
        None => !matches!(claim.as_str(), "constrainedbaseline" | "constrainedhigh"),
    }
}

/// Facts about the attached output, as distinct from what decodes.
///
/// A display that shows HDR and a decoder that emits it are different
/// questions, and conflating them is how a PQ stream reaches an SDR panel and
/// renders grey — which plays, so nobody reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayPeakSource {
    Platform,
    Viewer,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DisplayCaps {
    #[serde(default)]
    pub hdr: bool,
    #[serde(default)]
    pub dolby_vision: bool,
    #[serde(default)]
    pub max_nits: Option<i64>,
    /// The display applies HDR10+ (ST 2094-40) dynamic metadata. Absent when
    /// the client cannot ask its display, which is most platforms: browsers
    /// and Apple expose no such signal. Diagnostic only; it never changes
    /// route selection, because every HDR10+ stream is also valid HDR10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr10plus: Option<bool>,
    /// Provenance is diagnostic only; it never changes bucket selection.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_source: Option<DisplayPeakSource>,
    /// Active render-container backing pixels, independent of panel grade.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_target: Option<super::candidate::PresentationTarget>,
    /// How the client's display takes Dolby Vision when `dolby_vision` is
    /// claimed. Diagnostic only; it never changes route selection, because
    /// in every mode the client maps or forwards the same streams it claims.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dolby_vision_mode: Option<DolbyVisionMode>,
}

/// The Linux player sends `lldv` when it maps Dolby Vision itself for a
/// television that takes low-latency Dolby Vision over HDMI
/// (clients/linux-player/plurx_player/tv_route.py). `tv_led` is reserved for
/// a television that runs display management itself. Any other value reads
/// as `unknown` rather than refusing the whole document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DolbyVisionMode {
    Lldv,
    TvLed,
    #[serde(other)]
    Unknown,
}

impl DisplayCaps {
    /// Round down to the supported HDR target; Unknown and the future SDR
    /// range retain the master grade. No display minimum is collected.
    pub fn hdr10_target_bucket(&self) -> Option<u32> {
        let peak = u32::try_from(self.max_nits?).ok()?;
        let buckets = crate::transcode::dv_processing::DISPLAY_TARGET_BUCKETS;
        // Above the highest target is not a credible panel report.
        if peak > *buckets.last()? {
            return None;
        }
        buckets.into_iter().rev().find(|bucket| *bucket <= peak)
    }
}

/// Which client build sent this. Diagnostic only — it never influences a
/// decision, and it is what makes a fleet-wide "who is still on the old
/// shape" answerable.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientInfo {
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub build: String,
    #[serde(default)]
    pub ua: String,
    /// The system-on-chip as the platform names it (Android's
    /// `Build.SOC_MANUFACTURER` and `Build.SOC_MODEL`), or empty when the
    /// platform does not say. It tells which silicon a device record
    /// describes. No decision reads it: an ability comes from what the device
    /// reports about itself, never from a chip or model name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub soc: String,
}

/// A decode limit a client learned the hard way and now applies itself.
///
/// The web stores these in `localStorage` after a stuttery session and routes
/// every matching title to a forced transcode for the next month — invisibly
/// to the server, which then cannot explain its own answer. Carried verbatim
/// so the server's reason can be the browser's own words.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LearnedLimit {
    /// The client's own identity string for the source shape it gave up on.
    ///
    /// Defaulted like every other field here. The web stores these entries in
    /// a map keyed BY the identity (PLAYBACK-CAPS-V2-PLAN §4.6), so the
    /// obvious client serialization — the map's values — omits it. A
    /// diagnostic field must never be the reason a create is refused.
    #[serde(default)]
    pub identity: String,
    /// A human label for the same, as the client would word it.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub lost: i64,
    #[serde(default)]
    pub secs: i64,
    /// Lost frames per minute, as the client measured it.
    ///
    /// **`f64`, and that is the whole of this field's history.** The browser
    /// computes it as `+(lost / (playedSeconds / 60)).toFixed(1)`
    /// (`playback-policy.js`, `lostFrameRate`) — one decimal place, so
    /// fractional for most real measurements — and `serde_json` refuses a
    /// floating-point literal for an integer field, including `4.0`. It is not
    /// a lenient refusal: the error aborts the *whole* document, so an `i64`
    /// here meant that any viewer whose browser had recorded one decode rescue
    /// in the last thirty days could not have their capabilities read at all.
    /// `/decision` survived it only because `askDecision` catches the 400 and
    /// retries as the flat query, silently dropping to caps v1; a create has no
    /// such fallback and would have failed the play outright.
    ///
    /// Nothing compares it — it is read once, into the sentence
    /// `learned client-performance limit for … (N/min)` — so the fraction the
    /// client measured is also the honest thing to print.
    #[serde(default)]
    pub rate: f64,
    /// Spelled `at` by the web (§4.6); accepted under both names so the
    /// timestamp does not silently read zero.
    #[serde(default, alias = "at")]
    pub at_ms: i64,
}

/// Everything a client claims it can play.
///
/// Posted as the body of `POST /api/v1/files/:id/decision`, and again as
/// `caps` on session create so the server can re-derive rather than trust an
/// echo.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DeviceCaps {
    /// Advertised only after the server negotiates compact-v1. Legacy v2 alone
    /// makes no entry-count promise and retains direct/copy/manual admission.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decoder_compaction: Option<String>,
    /// Document version. `2` is this shape; anything else is refused rather
    /// than guessed at.
    #[serde(default)]
    pub v: u8,
    #[serde(default)]
    pub client: Option<ClientInfo>,
    #[serde(default)]
    pub video: Vec<VideoCaps>,
    #[serde(default)]
    pub audio: Vec<String>,
    /// Codecs and channel ceilings proved on the client's current output
    /// route. Empty preserves the legacy codec-only behavior.
    #[serde(default)]
    pub audio_sinks: Vec<AudioSink>,
    /// Version of the `audio_sinks` claim. Absent is the legacy claim and
    /// keeps the legacy contract exactly. `2` states that every sink carries
    /// separate decode, offload, passthrough and object evidence.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_sink_version: Option<u8>,
    /// Qualified muxed HLS audio sample entries and object type identifiers.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hls_audio_sample_entries: Vec<String>,
    /// Encoded receiver routes for the muxed HLS claim. Rates are source rates.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hls_audio_sinks: Vec<AudioSink>,
    #[serde(default)]
    pub containers: Vec<String>,
    #[serde(default)]
    pub transports: Vec<String>,
    /// Sample-entry labels admitted for original progressive HEVC in an
    /// ISO-BMFF container. `None` preserves the legacy unconstrained path;
    /// `Some([])` is an explicit claim that no progressive label is admitted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progressive_hevc_sample_entries: Option<Vec<String>>,
    /// HEVC sample entries proved for the actual HLS fragmented-MP4 playback
    /// path. Absent or empty admits no newly encoded HEVC output. This claim
    /// is independent of original progressive-file decoding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hls_hevc_sample_entries: Option<Vec<String>>,
    /// TrueHD sample entry proved on this client's split fMP4 HLS route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hls_truehd_sample_entry: Option<String>,
    /// Bitmap-subtitle overlay protocols this client can draw, by name —
    /// `pgs-v1` today.
    ///
    /// A list rather than a boolean, for the same reason `transports` is one:
    /// it names the protocol, so a later `pgs-v2` is a new entry rather than a
    /// second flag, and it lines up with `SubTrackDto.overlay`, which already
    /// carries that string rather than a yes.
    ///
    /// Empty is the conservative answer and the only one an older client can
    /// give: absent *within a document* is never a claim, so a client that has
    /// not been taught to draw bitmaps is told a PGS track needs burning in,
    /// which is true for it. An absent *document* is a different answer
    /// entirely — see `overlay_for_caller` in `http/stream.rs`, which reads
    /// silence as the server's own answer rather than as a refusal, because
    /// the legacy query path is a mixed-fleet one.
    ///
    /// Getting that backwards is cheap in one direction and expensive in the
    /// other. A claim that is dropped — misspelled, or lost to a key strategy
    /// — costs a needless burn: the viewer still sees subtitles, but an HDR
    /// source has been re-encoded to SDR to draw pictures the device could
    /// have drawn itself. A refusal read as a claim is what leaves a viewer
    /// with no subtitles at all.
    ///
    /// Whether the *server* can serve the protocol is a separate question held
    /// by the `subtitles.pgs_overlay` setting; a track is only offered as an
    /// overlay when both are yes.
    #[serde(default)]
    pub subtitle_overlays: Vec<String>,
    /// `hls` when preserved Dolby Vision has to ride the copy-video HLS
    /// envelope rather than a progressive MP4. Apple's AVPlayer can report a
    /// healthy Profile 8 pipeline, advance the raw file's timeline, and still
    /// render black.
    #[serde(default)]
    pub dv_transport: Option<String>,
    #[serde(default)]
    pub display: Option<DisplayCaps>,
    #[serde(default)]
    pub learned_limits: Vec<LearnedLimit>,
    /// An all-profiles Dolby Vision claim, which **only** the legacy
    /// translation sets.
    ///
    /// `dv=1` with no `dvprofile` used to mean "every profile, including the
    /// dual-layer ones no consumer decoder takes". Safari sent exactly that
    /// until 2026-07-31 and got Profile 7 preserved, which only ever changed
    /// the badge — it never rendered. The rule survives here so a client that
    /// has not learned the new shape gets byte-for-byte the answer it got
    /// yesterday, and it is deliberately unspellable in the v2 JSON: a client
    /// that cannot enumerate profiles claims none.
    #[serde(skip)]
    pub legacy_blanket_dolby_vision: bool,
    /// The codec-agnostic ceiling the legacy `maxheight` carried.
    ///
    /// v2 expresses ceilings per codec, but the translation needs somewhere
    /// to put a global one, and a client that sends both should get both
    /// applied — `min`, as `evaluate` has always done.
    #[serde(default)]
    pub max_height: Option<i64>,
}

/// The `transports` token a client sends when it plays a split HLS
/// presentation: one master with an alternate audio group of fMP4 renditions,
/// selected in place (P62 S2, `docs/streaming/SPLIT-HLS-RENDITION-CONTRACT.md`
/// §3). A list entry, like `hls-bounded-range-v1`, so a later shape is a new
/// token rather than a second flag.
pub const HLS_SPLIT_AV_TRANSPORT: &str = "hls-split-av-v1";

/// The legacy `CAPS_Q` query, as far as the profile is concerned.
///
/// Lives here rather than in the HTTP layer so both wire shapes reach
/// [`DeviceProfile`] through one function. The daemon fills it from its own
/// query type; nothing else knows the flat form exists.
#[derive(Debug, Clone, Default)]
pub struct LegacyCaps {
    pub containers: Vec<String>,
    pub video_codecs: Vec<String>,
    pub audio_codecs: Vec<String>,
    pub max_audio_channels: Option<u8>,
    pub max_height: Option<i64>,
    pub codec_max_heights: HashMap<String, i64>,
    pub hdr: bool,
    pub dv: bool,
    pub dv_profiles: Vec<u8>,
    pub dv_profiles_sent: bool,
    pub dvhls: bool,
    pub hdr10t: bool,
}

impl DeviceCaps {
    /// The version this server understands.
    pub const VERSION: u8 = 2;

    /// Whether the device reported a narrower AVC decoder profile explicitly.
    pub fn reports_constrained_avc(&self) -> bool {
        self.video.iter().any(|entry| {
            entry.codec == "h264"
                && entry
                    .profiles
                    .iter()
                    .any(|profile| !h264_profile_accepts(profile, None))
        })
    }

    pub fn admits_h264_sdr_output(
        &self,
        profile: &str,
        (width, height): (u32, u32),
        rate: Option<(u32, u32)>,
        peak_bps: Option<u64>,
    ) -> bool {
        self.video.iter().any(|entry| {
            entry.codec == "h264"
                && entry.present.contains(&Transfer::Sdr)
                && entry.accepts_h264_profile(Some(profile))
                && self.video_geometry_admission(entry, width, height, rate) != Some(false)
                && (entry.max_frame_rate.is_none() || rate.is_some())
                && entry.max_bitrate_bps.is_none_or(|limit| {
                    peak_bps.is_some_and(|peak| peak <= u64::try_from(limit).unwrap_or(0))
                })
        })
    }

    /// [`VideoCaps::geometry_admission`] for one of this document's entries,
    /// read against the whole document. An entry with no measured width (a
    /// legacy claim, or a decoder level whose profile the client could not
    /// name) is bounded by the widest width this document measured for the
    /// same codec at a height at least its own: a decoder that proved
    /// 1920x1080 does not admit a 2592x1080 rung through a sibling entry that
    /// only stated `max_height=1080`. A shorter sibling (Main10 measured at
    /// 1920x1080 beside a width-less Main at 2160) says nothing about the
    /// taller entry's width and bounds nothing. With no such measured width,
    /// the entry stays as unknown as before.
    pub fn video_geometry_admission(
        &self,
        entry: &VideoCaps,
        width: u32,
        height: u32,
        rate: Option<(u32, u32)>,
    ) -> Option<bool> {
        if entry.max_width.is_none_or(|limit| limit <= 0) {
            let height_claim = entry.max_height.filter(|limit| *limit > 0);
            let measured = self
                .video
                .iter()
                .filter(|other| other.codec == entry.codec)
                .filter(|other| {
                    height_claim
                        .is_none_or(|claim| other.max_height.is_some_and(|height| height >= claim))
                })
                .filter_map(|other| other.max_width.filter(|limit| *limit > 0))
                .max();
            if width > 0 && measured.is_some_and(|limit| i64::from(width) > limit) {
                return Some(false);
            }
        }
        entry.geometry_admission(width, height, rate)
    }

    /// Rebuild the v2 document from the flat query a legacy client sends.
    ///
    /// Every mapping here is a restatement of an existing rule, not a
    /// reinterpretation of one:
    ///
    /// - `hdr=1` is a **display** fact, so it lands on `display.hdr` rather
    ///   than on any codec's `present`. It never meant "this decoder emits
    ///   PQ"; that is what `hdr10t` meant, and only for HEVC.
    /// - `hdr10t=1` therefore adds `Pq` to HEVC alone. Absent means not
    ///   proven, which is the field's whole contract.
    /// - `dv=1` with no `dvprofile` sets the blanket flag; with `dvprofile`
    ///   it is ignored, exactly as `stream.rs` has always read it.
    /// - `maxheight` stays a global ceiling and `vmaxheight` a per-codec one,
    ///   because `evaluate` takes the `min` of the two and a client that sent
    ///   both meant both. A `vmaxheight` entry for a codec absent from
    ///   `vcodec` is dropped rather than carried: the v2 shape has nowhere to
    ///   put a ceiling for a codec the client does not decode, and it cannot
    ///   change a verdict that `video_ok` has already refused on the codec.
    pub fn from_legacy_query(legacy: &LegacyCaps) -> Self {
        let video = legacy
            .video_codecs
            .iter()
            .map(|codec| {
                let codec = codec.trim().to_ascii_lowercase();
                let mut present = vec![Transfer::Sdr];
                if legacy.hdr10t && codec == "hevc" {
                    present.push(Transfer::Pq);
                }
                VideoCaps {
                    max_height: legacy.codec_max_heights.get(&codec).copied(),
                    present,
                    dv_profiles: legacy.dv_profiles.clone(),
                    codec,
                    ..VideoCaps::default()
                }
            })
            .collect();
        Self {
            audio_sink_version: None,
            decoder_compaction: None,
            // A legacy query has no slot for an overlay claim, so this is
            // empty — but a reader must not take that as a refusal. The
            // legacy path is a MIXED-FLEET path, not an old-client one: both
            // native clients fall back to it on any 400/404/405, so a client
            // that can paint the overlay arrives here routinely. `/decision`
            // distinguishes "no document at all" from "a document claiming
            // nothing"; see the binding in `stream.rs`.
            subtitle_overlays: Vec::new(),
            v: Self::VERSION,
            client: None,
            video,
            audio: legacy.audio_codecs.clone(),
            audio_sinks: legacy
                .max_audio_channels
                .into_iter()
                .flat_map(|max_channels| {
                    legacy.audio_codecs.iter().map(move |codec| AudioSink {
                        limits: None,
                        evidence: None,
                        codec: codec.clone(),
                        max_channels,
                        passthrough: false,
                        sample_rates_hz: Vec::new(),
                    })
                })
                .collect(),
            hls_audio_sample_entries: Vec::new(),
            hls_audio_sinks: Vec::new(),
            containers: legacy.containers.clone(),
            transports: Vec::new(),
            progressive_hevc_sample_entries: None,
            hls_hevc_sample_entries: None,
            hls_truehd_sample_entry: None,
            dv_transport: legacy.dvhls.then(|| "hls".to_owned()),
            display: Some(DisplayCaps {
                hdr: legacy.hdr,
                dolby_vision: legacy.dv || !legacy.dv_profiles.is_empty(),
                max_nits: None,
                hdr10plus: None,
                peak_source: None,
                presentation_target: None,
                dolby_vision_mode: None,
            }),
            learned_limits: Vec::new(),
            legacy_blanket_dolby_vision: legacy.dv && !legacy.dv_profiles_sent,
            max_height: legacy.max_height,
        }
    }

    /// Whether this client claims it can draw `protocol` itself.
    ///
    /// Deliberately an exact match on the protocol name. A client that says
    /// `pgs-v1` has not claimed anything about a future revision, and reading
    /// it as though it had is how a viewer ends up staring at a subtitle track
    /// their player cannot paint.
    pub fn renders_subtitle_overlay(&self, protocol: &str) -> bool {
        self.subtitle_overlays.iter().any(|named| named == protocol)
    }

    /// Whether this client plays a split HLS presentation.
    pub fn plays_split_av(&self) -> bool {
        self.transports
            .iter()
            .any(|token| token == HLS_SPLIT_AV_TRANSPORT)
    }

    /// Native FEL split HLS carries its HEVC configuration in-band.
    pub fn accepts_in_band_hevc_hls(&self) -> bool {
        self.hls_hevc_sample_entries
            .as_ref()
            .is_some_and(|entries| entries.iter().any(|entry| entry == "hev1"))
    }

    /// Whether this client plays newly encoded HEVC over HLS: fMP4 segments
    /// with an `hvc1` sample entry. Processed HDR output needs it.
    pub fn accepts_hvc1_fmp4_hls(&self) -> bool {
        self.hls_hevc_sample_entries
            .as_ref()
            .is_some_and(|entries| entries.iter().any(|entry| entry == "hvc1"))
            && self.containers.iter().any(|container| container == "mp4")
            && self.transports.iter().any(|transport| transport == "hls")
    }

    /// True when this document claims nothing at all — the shape a client
    /// that sent only a named profile produces, which must keep taking the
    /// named-profile path rather than being read as "decodes nothing".
    pub fn is_empty(&self) -> bool {
        self.video.is_empty()
            && self.audio.is_empty()
            && self.audio_sinks.is_empty()
            && self.hls_audio_sample_entries.is_empty()
            && self.hls_audio_sinks.is_empty()
            && self.containers.is_empty()
            && self.progressive_hevc_sample_entries.is_none()
            && self.hls_hevc_sample_entries.is_none()
            && self.hls_truehd_sample_entry.is_none()
    }

    /// Validate bounded HEVC packaging claims at the common admission seam.
    /// The existing caller name also validates the additive HLS claim.
    ///
    /// Syntax/type errors are rejected by Serde. This covers semantic errors
    /// that would otherwise turn a restrictive claim into a different one.
    pub fn validate_progressive_hevc_sample_entries(&self) -> Result<(), &'static str> {
        self.validate_hls_hevc_sample_entries()?;
        self.validate_hls_audio()?;
        let Some(entries) = self.progressive_hevc_sample_entries.as_ref() else {
            return Ok(());
        };
        if entries.len() > 4 {
            return Err("progressive_hevc_sample_entries must contain at most 4 entries");
        }
        let mut seen = BTreeSet::new();
        for entry in entries {
            if !matches!(entry.as_str(), "hvc1" | "hev1" | "dvh1" | "dvhe") {
                return Err("progressive_hevc_sample_entries contains an unsupported entry");
            }
            if !seen.insert(entry.as_str()) {
                return Err("progressive_hevc_sample_entries contains a duplicate entry");
            }
        }
        Ok(())
    }

    /// Validate the separately negotiated HLS/fMP4 HEVC packaging claim.
    pub fn validate_hls_hevc_sample_entries(&self) -> Result<(), &'static str> {
        let Some(entries) = self.hls_hevc_sample_entries.as_ref() else {
            return Ok(());
        };
        if entries.len() > 2 {
            return Err("hls_hevc_sample_entries must contain at most 2 entries");
        }
        let mut seen = BTreeSet::new();
        for entry in entries {
            if !matches!(entry.as_str(), "hvc1" | "hev1") {
                return Err("hls_hevc_sample_entries contains an unsupported entry");
            }
            if !seen.insert(entry.as_str()) {
                return Err("hls_hevc_sample_entries contains a duplicate entry");
            }
        }
        Ok(())
    }

    /// Older clients also listed receiver-only codecs in `audio`. For each
    /// versioned sink the explicit evidence supersedes that flat list.
    pub(super) fn audio_decoders(&self) -> std::collections::HashSet<String> {
        let mut decoders: std::collections::HashSet<_> = self
            .audio
            .iter()
            .map(|codec| codec.trim().to_ascii_lowercase())
            .filter(|codec| !codec.is_empty())
            .collect();
        for sink in &self.audio_sinks {
            if let Some(evidence) = sink.evidence {
                let codec = sink.codec.trim().to_ascii_lowercase();
                if evidence.decode || evidence.offload {
                    decoders.insert(codec);
                } else {
                    decoders.remove(&codec);
                }
            }
        }
        decoders
    }

    pub fn validate_hls_audio(&self) -> Result<(), &'static str> {
        let mut entries = BTreeSet::new();
        for entry in &self.hls_audio_sample_entries {
            if !matches!(entry.as_str(), "mlpa" | "mp4a.A9") || !entries.insert(entry) {
                return Err("hls_audio_sample_entries contains an unsupported or duplicate entry");
            }
        }
        if self.hls_audio_sinks.iter().any(|sink| {
            !matches!(sink.codec.as_str(), "truehd" | "dts" | "dts-hd-ma")
                || !sink.passthrough
                || sink.sample_rates_hz.is_empty()
                || sink.evidence.is_some()
                || sink.limits.is_some()
        }) {
            return Err(
                "hls_audio_sinks requires a supported passthrough codec and source sample rates",
            );
        }
        Self::validate_audio_sink_list(&self.hls_audio_sinks, true)
    }

    /// Validate the bounded, unambiguous audio-sink vocabulary before it can
    /// influence a playback decision.
    pub fn validate_audio_sinks(&self) -> Result<(), &'static str> {
        if self
            .hls_truehd_sample_entry
            .as_deref()
            .is_some_and(|entry| entry != "mlpa")
        {
            return Err("hls_truehd_sample_entry must be mlpa when present");
        }
        Self::validate_audio_sink_list(&self.audio_sinks, false)?;
        self.validate_audio_sink_evidence()
    }

    /// The only `audio_sink_version` this server reads.
    pub const AUDIO_SINK_EVIDENCE_VERSION: u8 = 2;

    /// A versioned claim is all-or-nothing: every sink states its evidence,
    /// the evidence names a way to reproduce the codec, a decode ceiling
    /// belongs to a decoder, objects need a codec that carries them, and the
    /// legacy `passthrough` flag agrees with it so
    /// readers that predate the evidence reach the same answer. Evidence
    /// without the version is refused rather than half-read.
    fn validate_audio_sink_evidence(&self) -> Result<(), &'static str> {
        let versioned = match self.audio_sink_version {
            None => false,
            Some(Self::AUDIO_SINK_EVIDENCE_VERSION) => true,
            Some(_) => return Err("audio_sink_version is not supported"),
        };
        for sink in &self.audio_sinks {
            sink.validate_limits()?;
            let Some(evidence) = sink.evidence else {
                if versioned {
                    return Err("audio_sinks entries require evidence under audio_sink_version");
                }
                continue;
            };
            if !versioned {
                return Err("audio_sinks evidence requires audio_sink_version");
            }
            if !evidence.any() {
                return Err("audio_sinks evidence must name decode, offload or passthrough");
            }
            if evidence.passthrough != sink.passthrough {
                return Err("audio_sinks passthrough must match its evidence");
            }
            if let Some(ceiling) = evidence.decode_max_channels {
                if !(evidence.decode || evidence.offload) {
                    return Err("audio_sinks decode_max_channels requires decode or offload");
                }
                if !(1..=16).contains(&ceiling) {
                    return Err("audio_sinks decode_max_channels must be between 1 and 16");
                }
            }
            let codec = sink.codec.trim().to_ascii_lowercase();
            if evidence.objects && !matches!(codec.as_str(), "truehd" | "eac3" | "dts") {
                return Err("audio_sinks objects require a codec that carries object audio");
            }
            if !evidence.lossless_encode_layouts.is_empty()
                && !(matches!(codec.as_str(), "flac" | "alac")
                    && (evidence.decode || evidence.offload))
            {
                return Err(
                    "audio_sinks lossless_encode_layouts requires a decoded flac or alac sink",
                );
            }
            if !evidence.lossless_encode_layouts.names().all(|layout| {
                super::audio::LosslessLayouts::channels(layout)
                    .is_some_and(|channels| super::audio::lossless_layout(&codec, channels, layout))
            }) {
                return Err("audio_sinks lossless_encode_layouts names a layout the codec is not written at");
            }
            if !evidence.object_render_layouts.is_empty()
                && !(codec == super::audio::OBJECT_RENDER_CODEC
                    && evidence.decode
                    && evidence.decode_max_channels.unwrap_or(sink.max_channels)
                        >= super::audio::OBJECT_RENDER_CHANNELS)
            {
                return Err(
                    "audio_sinks object_render_layouts requires a pcm_s24le sink that decodes 12 channels",
                );
            }
        }
        Ok(())
    }

    fn validate_audio_sink_list(sinks: &[AudioSink], muxed_hls: bool) -> Result<(), &'static str> {
        if sinks.len() > 16 {
            return Err("audio_sinks must contain at most 16 entries");
        }
        let mut seen = BTreeSet::new();
        for sink in sinks {
            let codec = sink.codec.trim().to_ascii_lowercase();
            if codec.is_empty()
                || codec.len() > 16
                || !codec
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
                    && !(muxed_hls && codec == "dts-hd-ma")
            {
                return Err("audio_sinks contains an invalid codec");
            }
            if !(1..=16).contains(&sink.max_channels) {
                return Err("audio_sinks max_channels must be between 1 and 16");
            }
            if sink.sample_rates_hz.len() > 16 {
                return Err("audio_sinks sample_rates_hz must contain at most 16 entries");
            }
            let mut rates = BTreeSet::new();
            for rate in &sink.sample_rates_hz {
                if !(8_000..=768_000).contains(rate) {
                    return Err("audio_sinks contains an invalid sample rate");
                }
                if !rates.insert(*rate) {
                    return Err("audio_sinks contains a duplicate sample rate");
                }
            }
            if !seen.insert(codec) {
                return Err("audio_sinks contains a duplicate codec");
            }
        }
        Ok(())
    }
}

impl DeviceProfile {
    /// One capabilities document, one device profile.
    ///
    /// The point of routing both wire shapes through here is that they cannot
    /// answer differently: a client that upgrades from the flat query to the
    /// v2 document must get the same verdict for the same hardware, and the
    /// only way to be sure of that is for there to be one translation.
    ///
    /// Empty collections keep the defaults the flat form applied, because a
    /// client that names no containers is one that has not been taught to,
    /// not one that plays nothing.
    pub fn from_caps_v2(caps: &DeviceCaps) -> Self {
        let containers = if caps.containers.is_empty() {
            vec!["mp4".into(), "webm".into(), "mov".into()]
        } else {
            caps.containers.clone()
        };
        let audio_codecs = if caps.audio.is_empty() {
            vec!["aac".into(), "mp3".into()]
        } else {
            caps.audio.clone()
        };
        let claimed_audio_decoders = caps.audio_decoders();
        let max_audio_channels = caps
            .audio_sinks
            .iter()
            .map(|sink| (sink.codec.trim().to_ascii_lowercase(), sink.max_channels))
            .collect();
        let audio_sink_claims = caps
            .audio_sinks
            .iter()
            .map(|sink| {
                let codec = sink.codec.trim().to_ascii_lowercase();
                let mut sink = sink.clone();
                sink.codec.clone_from(&codec);
                (codec, sink)
            })
            .collect();
        let mut video_codecs: Vec<String> = Vec::new();
        // Membership is a set lookup rather than a scan of `video_codecs`.
        // The document arrives from the network with no per-field bound, and
        // a linear scan per entry is quadratic in a body an authenticated
        // caller chooses the size of — seconds of a pinned worker thread for
        // one request.
        let mut seen_codecs: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut video_max_heights: HashMap<String, i64> = HashMap::new();
        let mut profile_max_heights: BTreeMap<(String, String), i64> = BTreeMap::new();
        let mut presents: BTreeMap<String, BTreeSet<Transfer>> = BTreeMap::new();
        let mut dolby_vision_profiles: Vec<u8> = Vec::new();
        let mut max_bitrate: Option<i64> = None;
        let mut video_packaging: BTreeMap<String, BTreeSet<VideoPackaging>> = BTreeMap::new();
        // A codec is constrained only when every entry for it says where it
        // reads from: one entry that makes no statement leaves the codec to
        // the `containers` list, which is what that entry meant.
        let mut unpackaged_codecs: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        for entry in &caps.video {
            let codec = entry.codec.trim().to_ascii_lowercase();
            if codec.is_empty() {
                continue;
            }
            if seen_codecs.insert(codec.clone()) {
                video_codecs.push(codec.clone());
            }
            if entry.packaging.is_empty() {
                unpackaged_codecs.insert(codec.clone());
            } else {
                let readable = video_packaging.entry(codec.clone()).or_default();
                for packaging in entry.packaging.iter().take(MAX_VIDEO_PACKAGINGS) {
                    let container = packaging.container.trim().to_ascii_lowercase();
                    if !container.is_empty() {
                        readable.insert(VideoPackaging {
                            container,
                            track: packaging.track,
                        });
                    }
                }
            }
            if let Some(height) = entry.max_height.filter(|height| *height > 0) {
                // Several entries for one codec are a ceiling ladder, not a
                // contradiction: the codec's own ceiling is the tallest any
                // of its entries reached, and the narrower ones are recorded
                // per profile below.
                let codec_ceiling = video_max_heights.entry(codec.clone()).or_insert(height);
                *codec_ceiling = (*codec_ceiling).max(height);
                for profile in &entry.profiles {
                    let profile = profile.trim().to_ascii_lowercase();
                    if profile.is_empty() {
                        continue;
                    }
                    let slot = profile_max_heights
                        .entry((codec.clone(), profile))
                        .or_insert(height);
                    *slot = (*slot).max(height);
                }
            }
            if let Some(bitrate) = entry.max_bitrate_bps.filter(|bitrate| *bitrate > 0) {
                max_bitrate =
                    Some(max_bitrate.map_or(bitrate, |current: i64| current.max(bitrate)));
            }
            let slot = presents.entry(codec).or_default();
            for transfer in &entry.present {
                slot.insert(*transfer);
            }
            for profile in &entry.dv_profiles {
                if !dolby_vision_profiles.contains(profile) {
                    dolby_vision_profiles.push(*profile);
                }
            }
        }
        if video_codecs.is_empty() {
            video_codecs.push("h264".into());
        }
        video_packaging.retain(|codec, _| !unpackaged_codecs.contains(codec));
        dolby_vision_profiles.sort_unstable();

        // The display, when the client described one, is the authority — and
        // it has to be, in both directions. A decoder that emits PQ into an
        // SDR panel shows grey, and a panel that shows HDR through a decoder
        // that cannot is not an HDR path either. Only a document with no
        // `display` block falls back to what its codecs present.
        //
        // This is also what keeps the legacy translation byte-identical:
        // `from_legacy_query` always emits a display block, so `hdr=1` alone
        // decides `supports_hdr` exactly as it did before caps v2 existed —
        // and `hdr10t=1&hdr=0`, which the out-of-tree clients can produce
        // because they compute the two bits from different sources, keeps
        // tone-mapping to SDR rather than newly direct-playing PQ.
        let supports_hdr = match caps.display.as_ref() {
            Some(display) => display.hdr,
            None => presents
                .values()
                .any(|set| set.contains(&Transfer::Pq) || set.contains(&Transfer::Hlg)),
        };
        // Deliberately narrower than the flat `hdr10t` bit it replaces: the
        // claim is "decodes HEVC Main10 and presents it as PQ", and a client
        // that did not list `hevc` at all has not made it. The old code stored
        // `hdr10t=1` from such a client and `target_grade` then refused the
        // rung anyway on the codec check, so the verdict is unchanged; only
        // the reason string moves, and it moves to the accurate one.
        let supports_hdr10_transcode = presents
            .get("hevc")
            .is_some_and(|set| set.contains(&Transfer::Pq));

        DeviceProfile {
            name: "client-caps".to_owned(),
            description: "runtime-probed client capabilities".to_owned(),
            containers,
            video_codecs,
            audio_codecs,
            max_audio_channels,
            claimed_audio_decoders,
            audio_sink_claims,
            max_height: caps.max_height,
            video_max_heights,
            max_bitrate,
            supports_hdr,
            supports_dolby_vision: caps.legacy_blanket_dolby_vision,
            dolby_vision_profiles,
            supports_hdr10_transcode,
            remux_dolby_vision: caps.dv_transport.as_deref() == Some("hls"),
            progressive_hevc_sample_entries: caps.progressive_hevc_sample_entries.clone(),
            presents,
            profile_max_heights,
            video_packaging,
            learned_limits: caps
                .learned_limits
                .iter()
                .take(MAX_LEARNED_LIMITS)
                .map(LearnedLimit::bounded)
                .collect(),
        }
    }
}

/// The bucket width the browser groups source bitrates into, in bits per
/// second (`DECODE_LIMIT_DEFAULTS.bitrateBucketBps`).
const DECODE_LIMIT_BITRATE_BUCKET_BPS: i64 = 10_000_000;

/// The identity schema the browser stamps into every key it writes
/// (`DECODE_LIMIT_DEFAULTS.schema`). Bumping it in one place and not the
/// other silently stops every learned limit from matching, which looks like
/// the feature quietly not working rather than like a version skew — so the
/// shared fixture pins both spellings together.
const DECODE_LIMIT_SCHEMA: &str = "v2";

/// JavaScript's `Number.MAX_SAFE_INTEGER`, which `positiveInteger` and
/// `bitrateBucket` both clamp to.
///
/// Reproduced because the browser cannot represent an integer above it and
/// therefore writes the clamp into its key. A server that did not clamp would
/// key every such source one apart from the browser — for values no real
/// probe produces, which is exactly the kind of divergence that survives
/// review and then surfaces years later on one weird file.
const JS_MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// The whitespace class JavaScript's `String.prototype.trim` and `\s` use.
///
/// It is *not* Rust's `char::is_whitespace`, and the difference is two
/// codepoints in opposite directions: U+FEFF (zero-width no-break space) is
/// whitespace to JS and not to Rust, and U+0085 (NEL) is whitespace to Rust
/// and not to JS. Both appear in text scraped out of container metadata.
fn js_whitespace(character: char) -> bool {
    character == '\u{feff}' || (character.is_whitespace() && character != '\u{85}')
}

/// A JavaScript regex `\b` word character: ASCII letters, digits, underscore.
///
/// Rust's `char::is_alphanumeric` is the Unicode answer and therefore the
/// wrong one here. Using it makes `"HDR_DV_HLG"` key as Dolby Vision where
/// the browser reads no word boundary at all, and makes `"dv中"` key as
/// nothing where the browser reads one.
fn js_word_char(character: char) -> bool {
    character.is_ascii_alphanumeric() || character == '_'
}

/// `\bword\b` as JavaScript matches it, against an already-normalized string.
fn js_word_match(haystack: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(offset) = haystack[from..].find(word) {
        let start = from + offset;
        let end = start + word.len();
        let before_is_word = haystack[..start]
            .chars()
            .next_back()
            .is_some_and(js_word_char);
        let after_is_word = haystack[end..].chars().next().is_some_and(js_word_char);
        if !before_is_word && !after_is_word {
            return true;
        }
        from = start + word.chars().next().map_or(1, char::len_utf8);
        if from >= haystack.len() {
            break;
        }
    }
    false
}

/// The browser's `decodeLimitIdentity(source)`, in Rust.
///
/// This is a deliberate second implementation of a function that already
/// exists in `web/playback-policy.js`, and the reason is that the browser
/// computes the key from the source it is *looking at* while the server has
/// to compute it from the source row it is *deciding about*. They have to
/// agree byte for byte or nothing matches, and nothing matching is invisible:
/// the limit is simply never applied and the viewer keeps stuttering.
///
/// `tests/playback/decode-limit-identity.json` is the contract between the
/// two. Both this function and the browser's are run against every row in it,
/// so a change to either spelling fails in both languages at once — and the
/// rows deliberately include the shapes where two implementations of one
/// function drift: the label that contains *both* "dolby vision" and "hdr10",
/// non-ASCII case folding, the two whitespace codepoints the languages
/// disagree about, underscores against word boundaries, and both integer
/// clamps.
pub fn decode_limit_identity(file: &crate::domain::MediaFile) -> String {
    fn text(value: Option<&str>, fallback: &str) -> String {
        // `String(value).trim().toLowerCase().replace(/\s+/g, " ")`, in that
        // order, with JavaScript's whitespace class throughout.
        let normalized: String = value
            .map(|value| {
                let trimmed = value.trim_matches(js_whitespace).to_lowercase();
                let mut out = String::with_capacity(trimmed.len());
                let mut in_space = false;
                for character in trimmed.chars() {
                    if js_whitespace(character) {
                        if !in_space {
                            out.push(' ');
                            in_space = true;
                        }
                    } else {
                        out.push(character);
                        in_space = false;
                    }
                }
                out
            })
            .unwrap_or_default();
        if normalized.is_empty() {
            fallback.to_owned()
        } else {
            normalized
        }
    }
    // `positiveInteger`: anything not strictly positive is zero, and anything
    // JavaScript could not have represented exactly is clamped where it
    // clamps.
    fn positive(value: Option<i64>) -> i64 {
        value
            .filter(|value| *value > 0)
            .map(|value| value.min(JS_MAX_SAFE_INTEGER))
            .unwrap_or(0)
    }

    let hdr_format = file.hdr_format.as_deref();
    // `sourceDynamicRange`: the declared range wins; otherwise the rich label
    // is read for the words the browser reads, **in the browser's order**.
    // "Dolby Vision · Profile 7 (HDR10-compatible)" contains both, and it is
    // the exact label this whole feature exists for, so the order is not a
    // detail.
    let dynamic_range = {
        let declared = text(file.hdr.as_deref(), "");
        if !declared.is_empty() {
            declared
        } else {
            let rich = text(hdr_format, "");
            if rich.contains("dolby vision") || js_word_match(&rich, "dv") {
                "dolby_vision".to_owned()
            } else if rich.contains("hdr10") {
                "hdr10".to_owned()
            } else if js_word_match(&rich, "hlg") {
                "hlg".to_owned()
            } else {
                "sdr_or_unknown".to_owned()
            }
        }
    };
    // `bitrateBucket`: `"unknown"` rather than a number when there is no
    // positive bitrate to bucket — a string where the other rows are integers,
    // which is exactly what the browser writes.
    let bucket = match file.bitrate.filter(|bitrate| *bitrate > 0) {
        Some(bitrate) => serde_json::Value::from(
            bitrate
                .min(JS_MAX_SAFE_INTEGER)
                .div_euclid(DECODE_LIMIT_BITRATE_BUCKET_BPS),
        ),
        None => serde_json::Value::from("unknown"),
    };

    let fields = serde_json::Value::Array(vec![
        text(file.video_codec.as_deref(), "unknown").into(),
        text(file.video_profile.as_deref(), "unknown").into(),
        positive(file.width).into(),
        positive(file.height).into(),
        positive(file.bit_depth).into(),
        dynamic_range.into(),
        text(hdr_format, "none").into(),
        bucket,
    ]);
    format!("decode-{DECODE_LIMIT_SCHEMA}:{fields}")
}

/// How many learned limits a client may have applied to it in one decision.
///
/// The browser's own map is bounded by how many distinct media loads one
/// person stutters through in a month; this is a bound on what an
/// authenticated caller may *send*, which is a different question. The body
/// limit already caps the bytes — this caps what gets cloned into a profile
/// and scanned once per decision, and it is far above any real client.
const MAX_LEARNED_LIMITS: usize = 256;
/// Packagings read from one video entry. A client reads a codec from a
/// handful of containers; the bound only stops a body from choosing the work.
const MAX_VIDEO_PACKAGINGS: usize = 16;

/// How long a client-supplied label may be before it stops being a label.
///
/// It is reprinted verbatim into a reason string that reaches the badge, the
/// stats overlay, the admin session list and the server log. The browser
/// builds these from `mediaLoadLabel`, which is under a hundred characters;
/// a caller that sends sixty thousand is not describing a media load.
const MAX_LEARNED_LIMIT_TEXT: usize = 160;

/// How long the browser keeps a learned limit before discarding it entirely
/// (`DECODE_LIMIT_DEFAULTS.ttlMs`): 30 days.
pub const LEARNED_LIMIT_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1_000;

/// How long the browser applies a learned limit before it insists on
/// re-measuring instead (`DECODE_LIMIT_DEFAULTS.retestMs`): 7 days.
pub const LEARNED_LIMIT_RETEST_MS: i64 = 7 * 24 * 60 * 60 * 1_000;

impl LearnedLimit {
    /// The same entry with its two free-text fields made safe to reprint.
    ///
    /// Control characters go first, then the length. The order matters: this
    /// text ends up in a log line, and a newline inside it is how one log
    /// line becomes two forged ones. The length cap is second because a
    /// truncated label is still a useful label, while an unbounded one is a
    /// client choosing how much of the server's log and every `/decision`
    /// response it gets to occupy.
    fn bounded(&self) -> Self {
        fn clean(value: &str) -> String {
            let cleaned: String = value
                .chars()
                .filter(|character| !character.is_control())
                .take(MAX_LEARNED_LIMIT_TEXT)
                .collect();
            cleaned.trim().to_owned()
        }
        Self {
            identity: clean(&self.identity),
            label: clean(&self.label),
            ..*self
        }
    }

    /// Whether this entry may steer a decision *right now*.
    ///
    /// The browser's own policy, reproduced, and reproducing it is not
    /// optional: `learnedDecodeLimitAction` returns `"retest"` rather than
    /// `"apply"` once an entry is older than `retestMs`, and
    /// `pruneDecodeLimits` drops it outright past `ttlMs` or when its shape is
    /// junk. A server that matched on identity alone would be **stricter than
    /// the client that owns the policy** for the whole 23-day window between
    /// those two ages — honouring limits the browser had already decided to
    /// stop trusting.
    ///
    /// It is also the only thing that keeps the re-test loop alive. The
    /// browser only consults its own limits when the server answered
    /// `direct_play` or `remux`; once the server starts answering `transcode`
    /// first, the weekly one-session re-measure — the fix for limits that
    /// were "in practice permanent" — never runs again unless the server
    /// stands aside exactly when the browser would have. So an expired entry
    /// is not merely ignored here: ignoring it is what hands the decision
    /// back to the client that can actually re-measure it.
    ///
    /// A `now_ms` of zero or less means the caller has no clock, and an
    /// unknown age is not evidence of freshness: nothing applies.
    pub fn applies_at(&self, now_ms: i64) -> bool {
        if now_ms <= 0 || self.at_ms <= 0 {
            return false;
        }
        let age = now_ms - self.at_ms;
        // A negative age is a clock disagreement, not a very fresh entry.
        (0..=LEARNED_LIMIT_RETEST_MS).contains(&age)
    }
}

impl LearnedLimit {
    /// The browser's own sentence for this demotion
    /// (`learnedDecodeLimitView().reason`, `playback-policy.js:969-995`).
    ///
    /// Reproduced rather than paraphrased so the badge, the stats overlay and
    /// the admin's session list all say what the browser would have said on
    /// its own. Two wordings for one decision is how a viewer ends up
    /// reconciling the server against their own client.
    ///
    /// `lost_range` is the grade the ordinary decision would have delivered,
    /// when this demotion is what costs it — the browser appends that
    /// consequence and so must this. `None` when nothing was lost.
    ///
    /// The measurement degrades exactly where the browser's does: the browser
    /// gates on the rate being a finite number, **not** on it being positive,
    /// and `pruneDecodeLimits` deliberately keeps a zero-rate entry. Gating
    /// on `> 0` here would print "measured unstable original playback" over a
    /// measurement the browser prints in full.
    pub fn reason(&self, lost_range: Option<&str>) -> String {
        let label = if self.label.trim().is_empty() {
            // The browser always has a label; a client that sent none is
            // showing its identity instead, which is ugly and still better
            // than a sentence with a hole where the subject goes.
            self.identity.trim()
        } else {
            self.label.trim()
        };
        let label = if label.is_empty() {
            "this media load"
        } else {
            label
        };
        let measurement = format!(
            "lost {} frames in {}s ({}/min)",
            self.lost, self.secs, self.rate
        );
        let consequence = match lost_range {
            Some(range) => format!("; {} \u{2192} SDR", Self::range_label(range)),
            None => String::new(),
        };
        format!("learned client-performance limit for {label}: {measurement}{consequence}")
    }

    /// `dynamicRangeLabel`, for the handful of values that reach it.
    fn range_label(range: &str) -> &str {
        match range {
            "dolby_vision" => "Dolby Vision",
            "hdr10" => "HDR10",
            "hlg" => "HLG",
            other => other,
        }
    }
}

#[cfg(test)]
mod display_geometry_tests {
    use super::*;

    /// A decoder that trades size for cadence sends one entry per rectangle
    /// (Android: 3840x2160 at 30 beside 1920x1080 at 60, same profile). The
    /// entries are read as a union: 1080p at the broadcast cadence fits the
    /// second, and neither admits 2160p60.
    #[test]
    fn same_profile_entries_for_two_rectangles_are_read_as_a_union() {
        let caps: DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2,
            "video": [
                {"codec":"h264","profiles":["high"],"present":["sdr"],"max_width":3840,"max_height":2160,"max_frame_rate":{"numerator":30,"denominator":1}},
                {"codec":"h264","profiles":["high"],"present":["sdr"],"max_width":1920,"max_height":1080,"max_frame_rate":{"numerator":60,"denominator":1}}
            ]
        }))
        .expect("two-rectangle capabilities");
        let admits = |size, rate| caps.admits_h264_sdr_output("high", size, Some(rate), None);
        assert!(admits((1920, 1080), (60000, 1001)));
        assert!(admits((1920, 1080), (60, 1)));
        assert!(admits((3840, 2160), (30, 1)));
        assert!(admits((3840, 2160), (24000, 1001)));
        assert!(!admits((3840, 2160), (60000, 1001)));
        assert!(!admits((2560, 1440), (60, 1)));
    }

    #[test]
    fn decoder_geometry_limits_remain_per_profile_and_missing_claims_unknown() {
        let caps: DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2,
            "video": [
                {"codec":"hevc","profiles":["main"],"max_width":3840,"max_height":2160,"max_frame_rate":{"numerator":60,"denominator":1}},
                {"codec":"hevc","profiles":["main10"],"max_width":1920,"max_height":1080,"max_frame_rate":{"numerator":30000,"denominator":1001}}
            ],
            "display":{"presentation_target":{"width_px":2400,"height_px":1600,"revision":1}}
        })).expect("compatible create capabilities");
        assert_eq!(caps.video[0].geometry_admission(0, 0, Some((30, 1))), None);
        assert_eq!(
            caps.video[0].geometry_admission(3840, 2160, Some((60, 1))),
            Some(true)
        );
        assert_eq!(
            caps.video[1].geometry_admission(3840, 2160, Some((30, 1))),
            Some(false)
        );
        assert_eq!(
            caps.video[1].geometry_admission(1920, 1080, Some((30, 1))),
            Some(false)
        );
        assert_eq!(
            caps.video[1].geometry_admission(1920, 1080, Some((30000, 1001))),
            Some(true)
        );
        assert_eq!(
            VideoCaps::default().geometry_admission(1920, 1080, Some((30, 1))),
            None
        );

        // A width-less sibling (an Android decoder level with an unmapped
        // profile) is bounded by the width the document measured for its
        // codec, and stays unknown inside it.
        let scope: DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2,
            "video": [
                {"codec":"h264","profiles":["high"],"max_width":1920,"max_height":1080,"max_frame_rate":{"numerator":60,"denominator":1}},
                {"codec":"h264","max_height":1080}
            ]
        }))
        .expect("tablet capabilities");
        let widthless = &scope.video[1];
        assert_eq!(
            widthless.geometry_admission(2592, 1080, Some((24, 1))),
            None
        );
        assert_eq!(
            scope.video_geometry_admission(widthless, 2592, 1080, Some((24, 1))),
            Some(false)
        );
        assert_eq!(
            scope.video_geometry_admission(widthless, 1728, 720, Some((24, 1))),
            None
        );
        // A shorter measured sibling bounds nothing: Main10 proved 1920x1080,
        // Main only stated 2160, and a 3840x2160 Main source stays admitted.
        let tall: DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2,
            "video": [
                {"codec":"hevc","profiles":["main10"],"max_width":1920,"max_height":1080},
                {"codec":"hevc","profiles":["main"],"max_height":2160}
            ]
        }))
        .expect("Main 4K beside Main10 1080");
        assert_eq!(
            tall.video_geometry_admission(&tall.video[1], 3840, 2160, None),
            None
        );
        // No measured width anywhere for the codec: unchanged.
        let legacy: DeviceCaps = serde_json::from_value(serde_json::json!({
            "v": 2, "video": [{"codec":"h264","max_height":1080}]
        }))
        .expect("legacy capabilities");
        assert_eq!(
            legacy.video_geometry_admission(&legacy.video[0], 2592, 1080, None),
            None
        );
        assert_eq!(
            caps.display
                .expect("display")
                .presentation_target
                .expect("target")
                .rectangle(),
            Some((2400, 1600))
        );
    }
}

#[cfg(test)]
mod display_target_tests {
    use super::*;
    #[test]
    fn split_av_is_claimed_only_by_its_exact_token() {
        let caps = |transports: &[&str]| DeviceCaps {
            v: 2,
            transports: transports.iter().map(|token| (*token).to_owned()).collect(),
            ..Default::default()
        };
        assert!(caps(&["hls", HLS_SPLIT_AV_TRANSPORT]).plays_split_av());
        assert!(!caps(&["hls", "hls-bounded-range-v1"]).plays_split_av());
        assert!(!caps(&["hls-split-av-v2", "HLS-SPLIT-AV-V1"]).plays_split_av());
        assert!(!caps(&[]).plays_split_av());
    }

    #[test]
    fn dolby_vision_mode_is_optional_and_tolerates_new_values() {
        let lldv: DisplayCaps =
            serde_json::from_str(r#"{"hdr":true,"dolby_vision":true,"dolby_vision_mode":"lldv"}"#)
                .expect("lldv caps");
        assert_eq!(lldv.dolby_vision_mode, Some(DolbyVisionMode::Lldv));
        assert!(lldv.dolby_vision);
        let tv_led: DisplayCaps =
            serde_json::from_str(r#"{"dolby_vision_mode":"tv_led"}"#).expect("tv-led caps");
        assert_eq!(tv_led.dolby_vision_mode, Some(DolbyVisionMode::TvLed));
        let later: DisplayCaps =
            serde_json::from_str(r#"{"dolby_vision":true,"dolby_vision_mode":"source_led"}"#)
                .expect("an unknown mode keeps the document");
        assert_eq!(later.dolby_vision_mode, Some(DolbyVisionMode::Unknown));
        assert!(later.dolby_vision);
        let absent: DisplayCaps = serde_json::from_str("{}").expect("old caps");
        assert_eq!(absent.dolby_vision_mode, None);
        assert!(!serde_json::to_string(&absent)
            .expect("caps serialize")
            .contains("dolby_vision_mode"));
    }

    #[test]
    fn display_peak_bucket_rounds_down_and_unknown_stays_master() {
        for (peak, expected) in [
            (None, None),
            (Some(-1), None),
            (Some(0), None),
            (Some(399), None),
            (Some(400), Some(400)),
            (Some(499), Some(400)),
            (Some(500), Some(500)),
            (Some(599), Some(500)),
            (Some(600), Some(600)),
            (Some(799), Some(600)),
            (Some(800), Some(800)),
            (Some(999), Some(800)),
            (Some(1000), Some(1000)),
            (Some(1399), Some(1000)),
            (Some(1400), Some(1400)),
            (Some(1599), Some(1400)),
            (Some(1600), Some(1600)),
            (Some(1999), Some(1600)),
            (Some(2000), Some(2000)),
            (Some(2499), Some(2000)),
            (Some(2500), Some(2500)),
            (Some(2999), Some(2500)),
            (Some(3000), Some(3000)),
            (Some(3999), Some(3000)),
            (Some(4000), Some(4000)),
            (Some(4999), Some(4000)),
            (Some(5000), Some(5000)),
            (Some(5001), None),
            (Some(i64::MAX), None),
        ] {
            for source in [
                None,
                Some(DisplayPeakSource::Platform),
                Some(DisplayPeakSource::Viewer),
            ] {
                let caps = DisplayCaps {
                    max_nits: peak,
                    peak_source: source,
                    ..Default::default()
                };
                assert_eq!(caps.hdr10_target_bucket(), expected);
                let wire = serde_json::to_string(&caps).expect("caps serialize");
                assert!(!wire.contains("min_nits"));
                let restored: DisplayCaps = serde_json::from_str(&wire).expect("caps parse");
                assert_eq!(restored.peak_source, source);
            }
        }
        let old: DisplayCaps = serde_json::from_str("{}").expect("old caps");
        assert_eq!(old.hdr10_target_bucket(), None);
        assert!(serde_json::from_str::<DisplayCaps>(r#"{"max_nits":"1000"}"#).is_err());
    }
}
