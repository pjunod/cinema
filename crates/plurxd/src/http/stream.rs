//! Media delivery: direct-play (HTTP range serving of the raw file), remux
//! (on-the-fly fragmented MP4 via ffmpeg `-c copy`), and the execution plan
//! that sends a transcode verdict to an HLS session.

use axum::body::Body;
use axum::extract::{Path as AxPath, Query, State};
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use plurx_core::domain::{ItemKind, MediaFile};
use plurx_core::playback::{self, Decision};
use plurx_core::tracks::{
    is_bitmap_subtitle, is_native_text_subtitle, is_pgs_subtitle, is_text_subtitle,
    prefers_original_audio, subtitle_kind, SubtitleKind,
};
use serde::{Deserialize, Serialize};
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::process::Stdio;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use super::error::ApiError;
use super::extract::AuthUser;
use crate::ffmpeg::{ffmpeg_bin, ffprobe_bin, pacing_caps, PacingCaps};
use crate::state::AppState;

/// Keep the original egress owner through both body polling and any frames
/// handed to the HTTP connection before cancellation or end-of-stream.
pub(crate) fn protect_body<L: Clone + Send + Sync + Unpin + 'static>(
    response: Response,
    lane: L,
) -> Response {
    response.map(|body| Body::new(ProtectedBody { body, lane }))
}

struct ProtectedBody<L> {
    body: Body,
    lane: L,
}

struct ProtectedFrame<L> {
    bytes: bytes::Bytes,
    _lane: L,
}

impl<L> AsRef<[u8]> for ProtectedFrame<L> {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

impl<L: Clone + Send + Sync + Unpin + 'static> http_body::Body for ProtectedBody<L> {
    type Data = bytes::Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        let frame = std::pin::Pin::new(&mut self.body).poll_frame(cx);
        match frame {
            std::task::Poll::Ready(Some(Ok(frame))) => std::task::Poll::Ready(Some(Ok(frame
                .map_data(|bytes| {
                    bytes::Bytes::from_owner(ProtectedFrame {
                        bytes,
                        _lane: self.lane.clone(),
                    })
                })))),
            other => other,
        }
    }

    fn size_hint(&self) -> http_body::SizeHint {
        self.body.size_hint()
    }

    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
}

/// The original lifetimes that follow a relayed response on this node.
#[derive(Clone, Default)]
pub(crate) struct RelayLifetime {
    restart: Option<std::sync::Arc<crate::serving_fence::RestartAdmission>>,
    #[cfg(target_os = "linux")]
    playback: Option<std::sync::Arc<crate::admission::ProtectedPlaybackLane>>,
}

impl RelayLifetime {
    pub(crate) fn new(
        restart: Option<std::sync::Arc<crate::serving_fence::RestartAdmission>>,
        #[cfg(target_os = "linux")] playback: Option<
            std::sync::Arc<crate::admission::ProtectedPlaybackLane>,
        >,
    ) -> Self {
        Self {
            restart,
            #[cfg(target_os = "linux")]
            playback,
        }
    }

    pub(crate) fn is_owned(&self) -> bool {
        #[cfg(target_os = "linux")]
        if self.playback.is_some() {
            return true;
        }
        self.restart.is_some()
    }

    pub(crate) fn protect(self, response: Response) -> Response {
        if self.restart.is_some() {
            return protect_body(response, self);
        }
        #[cfg(target_os = "linux")]
        if let Some(lane) = self.playback {
            return protect_body(response, lane);
        }
        response
    }
}

/// One actual lane spans its original native owner and the work it spawned.
#[cfg(target_os = "linux")]
pub(crate) struct ProtectedOriginalWork {
    lane: crate::admission::ProtectedPlaybackLane,
    native_possible: std::sync::atomic::AtomicBool,
    uncertain_helper: std::sync::atomic::AtomicBool,
}

#[cfg(target_os = "linux")]
impl ProtectedOriginalWork {
    fn try_acquire(state: &AppState) -> Result<std::sync::Arc<Self>, ApiError> {
        let lane = state
            .transcode
            .admissions()
            .try_acquire_protected_playback_lane()
            .map_err(|reason| ApiError::ServiceUnavailable(reason.into()))?;
        Ok(Self::new(lane))
    }

    pub(crate) fn new(lane: crate::admission::ProtectedPlaybackLane) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            lane,
            native_possible: std::sync::atomic::AtomicBool::new(false),
            uncertain_helper: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub(crate) fn track_original(&self, possible: bool) {
        self.native_possible
            .store(possible, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
impl plurx_core::process::bounded::OriginalWorkKeeper for ProtectedOriginalWork {
    fn retain_uncertainty(&self, _reason: plurx_core::process::bounded::OriginalWorkUncertainty) {
        self.uncertain_helper
            .store(true, std::sync::atomic::Ordering::Release);
    }

    fn requires_group_quiescence(&self) -> bool {
        true
    }
}

#[cfg(target_os = "linux")]
impl Drop for ProtectedOriginalWork {
    fn drop(&mut self) {
        if *self.native_possible.get_mut() || *self.uncertain_helper.get_mut() {
            self.lane.arm_physical();
        }
    }
}

/// How fast a remux is allowed to run, as a multiple of real time, and how much
/// it may deliver flat-out before that limit engages.
///
/// An unpaced `-c copy` remux is a disk-to-socket pipe: it will push a two-hour
/// film into the client's buffer as fast as TCP will carry it — measured at
/// ~200x real time on a local link. The client's own buffering is the only
/// brake, so every play and every seek becomes a line-rate burst. On wired
/// gigabit that is merely rude. Over Wi-Fi it monopolises airtime for the whole
/// burst, and a client whose DHCP lease happens to need renewing during one can
/// lose the lease and then fail to get it back, because DISCOVER is broadcast at
/// the lowest basic rate and is the first thing an air-starved AP drops.
///
/// So: burst enough to fill a comfortable buffer immediately (seeks stay
/// instant), then settle to a few times real time — fast enough to absorb the
/// peaks of a variable-bitrate film and to keep building reserve, slow enough to
/// leave the link usable for everything else on it.
pub(crate) const READRATE_DEFAULT: f64 = 4.0;
/// Seconds of content delivered flat-out before the rate limit engages.
const READRATE_BURST_SECS: f64 = 30.0;
/// The source-timeline timestamp represented by local time zero in a
/// progressive remux. Kept as a response header because the body is the MP4
/// byte stream rather than a JSON session envelope.
pub(crate) const MEDIA_ORIGIN_MS_HEADER: HeaderName =
    HeaderName::from_static("x-plurx-media-origin-ms");
/// A progressive response must not wait behind the HLS copy path's full
/// five-second media-origin budget. ffmpeg is already opening the source in
/// parallel; after one second the requested seek is the safe historic answer.
const PROGRESSIVE_MEDIA_ORIGIN_PROBE_TIMEOUT: std::time::Duration =
    std::time::Duration::from_secs(1);

async fn bounded_progressive_media_origin<F>(
    start_seconds: f64,
    budget: std::time::Duration,
    probe: F,
) -> f64
where
    F: std::future::Future<Output = f64>,
{
    match tokio::time::timeout(budget, probe).await {
        Ok(origin) => origin,
        Err(_) => {
            tracing::warn!(
                start_seconds,
                timeout_ms = budget.as_millis() as u64,
                "progressive media-origin probe exceeded startup budget; using requested start"
            );
            start_seconds
        }
    }
}

/// The configured remux pace, in multiples of real time. `0` disables pacing.
/// Admin-settable because the right answer depends on the link: a 10GbE lab
/// wants it off, a marginal Wi-Fi bridge wants it lower.
async fn readrate_setting(state: &AppState) -> f64 {
    match state
        .applied
        .setting(plurx_core::store::keys::STREAM_READRATE)
        .await
    {
        Ok(Some(v)) => parse_readrate(&v),
        _ => None,
    }
    .unwrap_or(READRATE_DEFAULT)
}

fn parse_readrate(value: &str) -> Option<f64> {
    value
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|rate| rate.is_finite() && *rate >= 0.0)
}

/// Push `-readrate`/`-readrate_initial_burst` for one input, if this build
/// supports them and pacing is enabled. Must be called before that input's
/// `-i`, like `-ss`: these are input options.
///
/// The flags themselves come from `Pacing`, shared with the HLS builders, so
/// the two delivery paths can't drift on what pacing means. `legacy_realtime_ok`
/// is false here: a progressive remux is consumed by the browser's own
/// back-pressure, so an old ffmpeg is better off unpaced than pinned to 1x.
fn push_pacing(args: &mut Vec<String>, caps: PacingCaps, rate: f64) {
    for arg in caps.resolve(rate, READRATE_BURST_SECS, false).args() {
        args.push(arg);
    }
}

pub(super) async fn load_file(state: &AppState, id: i64) -> Result<MediaFile, ApiError> {
    state
        .store
        .get_file(id)
        .await?
        .ok_or(ApiError::NotFound("file"))
}

fn content_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .as_deref()
    {
        Some("mp4") | Some("m4v") | Some("mov") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mkv") => "video/x-matroska",
        Some("ts") | Some("m2ts") => "video/mp2t",
        Some("avi") => "video/x-msvideo",
        Some("m4a") | Some("m4b") => "audio/mp4",
        Some("aac") => "audio/aac",
        Some("mp3") => "audio/mpeg",
        Some("flac") => "audio/flac",
        Some("ogg") | Some("opus") => "audio/ogg",
        Some("wav") => "audio/wav",
        Some("wma") => "audio/x-ms-wma",
        Some("epub") => "application/epub+zip",
        Some("pdf") => "application/pdf",
        Some("mobi") => "application/x-mobipocket-ebook",
        Some("azw") | Some("azw3") => "application/vnd.amazon.ebook",
        Some("fb2") => "application/x-fictionbook+xml",
        Some("cbz") => "application/vnd.comicbook+zip",
        Some("cbr") => "application/vnd.comicbook-rar",
        // Home libraries serve stills through the same range-capable helper.
        Some("jpg") | Some("jpeg") => "image/jpeg",
        Some("png") => "image/png",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        // Safari renders HEIC natively; everyone else falls back to the
        // generated JPEG thumbnail (see http/photos.rs).
        Some("heic") => "image/heic",
        Some("heif") => "image/heif",
        _ => "application/octet-stream",
    }
}

/// Runtime client capabilities + a manual quality override, sent by web and
/// native players so the server only transcodes what this specific device
/// can't play.
/// All optional and back-compatible: absent caps fall back to the named
/// `profile` (default `web-h264`). CSV fields are lowercase codec/container
/// short names.
#[derive(Deserialize, Default, Clone)]
pub struct Caps {
    /// Client family and device label, used only to correlate capability and
    /// delivery diagnostics. They never influence the playback decision.
    pub client: Option<String>,
    pub device: Option<String>,
    /// Named fallback profile when no caps are reported (e.g. `web-h264`).
    pub profile: Option<String>,
    /// Video codecs the browser can decode, e.g. `h264,hevc,av1`.
    pub vcodec: Option<String>,
    /// Audio codecs, e.g. `aac,ac3,eac3,opus,flac`.
    pub acodec: Option<String>,
    /// Current output-route channel ceiling for the legacy flat capability
    /// shape. Omission preserves the codec-only behavior older clients use.
    #[serde(default, deserialize_with = "deserialize_audio_channels")]
    pub achannels: Option<u8>,
    /// Containers playable via `<video src>` (never mkv), e.g. `mp4,webm`.
    pub container: Option<String>,
    /// Max height to direct-play (omit = uncapped; a decodable 4K stream
    /// direct-plays and the browser downscales).
    pub maxheight: Option<i64>,
    /// Per-codec direct-play height ceilings, e.g.
    /// `h264:1080,hevc:2160,av1:1080`. A codec entry narrows `maxheight` for
    /// that codec, while omission keeps older clients byte-for-byte stable.
    pub vmaxheight: Option<String>,
    /// 1 when HDR may be shown directly (browser decodes it AND display is HDR).
    pub hdr: Option<u8>,
    /// `1` when this client decodes Dolby Vision (Safari does; Chrome does
    /// not, at any profile). Absent means no — an old client that never sends
    /// it is exactly one that has not been taught to ask.
    pub dv: Option<u8>,
    /// Comma-separated Dolby Vision profiles the client has actually probed,
    /// e.g. `5,8`. When present this is authoritative over the legacy `dv`
    /// all-or-nothing bit.
    pub dvprofile: Option<String>,
    /// `1` when supported DV profiles need a normalized copy-video HLS
    /// envelope instead of raw progressive direct play.
    pub dvhls: Option<u8>,
    /// `1` means, exactly: this client can DECODE HEVC Main10 and PRESENT it
    /// as PQ, at the height reported in `maxheight`, on the display attached
    /// right now.
    ///
    /// Strictly narrower than `hdr`, which any HDR-capable codec satisfies —
    /// the web client computes it as the conjunction of a `MediaCapabilities`
    /// query carrying `transferFunction:'pq'` and `(dynamic-range: high)`.
    /// `0` is therefore "not proven", never "proven false": a browser with no
    /// `MediaCapabilities` cannot ask about transfer functions and sends 0
    /// rather than guess, and absent (an older client) reads the same. A `0`
    /// or absent value must take the tone-mapped path.
    pub hdr10t: Option<u8>,
    /// Android capability probe evidence. Diagnostic only: these fields are
    /// logged so a remote SDR decision can be distinguished from an old app,
    /// missing decoder, or non-DV display route.
    pub capver: Option<String>,
    pub hdrtypes: Option<String>,
    pub dvdecoders: Option<String>,
    pub dvraw: Option<String>,
    pub dvstatus: Option<String>,
    /// Manual override: `auto` (default) | `original` | `transcode`.
    pub force: Option<String>,
    /// Planned session transport, using the same values as session creation.
    pub transport: Option<String>,
    /// Request-local audio choice (`a:{index}`). Absent keeps the shared
    /// playback-default policy; it never writes the server setting.
    pub audio: Option<i64>,
    /// Request-local synchronization adjustment; never changes stored media.
    pub audio_offset_ms: Option<i64>,
    /// Request-local subtitle choice (`s:{index}`), or `-1` for Off. Absent
    /// keeps the shared playback-default policy.
    pub subtitle: Option<i64>,
    /// The v2 capabilities document, when the client posted one.
    ///
    /// Never read from the query string — it is a JSON body — so it is
    /// skipped by the deserializer and filled in by the POST handler. When
    /// present it replaces every flat flag above; when absent the flat flags
    /// are translated into the same document and reach the same translation,
    /// which is what stops the two wire shapes from ever answering
    /// differently.
    #[serde(skip)]
    pub caps_v2: Option<playback::DeviceCaps>,
}

fn deserialize_audio_channels<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde::de::Error as _;

    let value = Option::<u8>::deserialize(deserializer)?;
    match value {
        Some(value @ 1..=16) => Ok(Some(value)),
        Some(_) => Err(D::Error::custom("achannels must be between 1 and 16")),
        None => Ok(None),
    }
}

fn csv(s: &Option<String>) -> Vec<String> {
    s.as_deref()
        .map(|v| {
            v.split(',')
                .map(|t| t.trim().to_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn codec_max_heights(s: &Option<String>) -> std::collections::HashMap<String, i64> {
    s.as_deref()
        .into_iter()
        .flat_map(|value| value.split(','))
        .filter_map(|entry| {
            let (codec, height) = entry.split_once(':')?;
            let codec = codec.trim().to_ascii_lowercase();
            let height = height.trim().parse::<i64>().ok()?;
            (!codec.is_empty() && height > 0).then_some((codec, height))
        })
        .collect()
}

impl Caps {
    /// True when the client reported real capabilities (vs. only a named profile).
    fn has_caps(&self) -> bool {
        self.vcodec.is_some()
            || self.acodec.is_some()
            || self.achannels.is_some()
            || self.container.is_some()
    }

    /// The effective device profile: a runtime-probed one when caps were
    /// sent, else the named/default profile (cloned to a single owned type).
    ///
    /// Both wire shapes land on `DeviceProfile::from_caps_v2`. That is the
    /// point rather than a tidiness: a client that upgrades from the flat
    /// query to the v2 document has to get the same verdict for the same
    /// hardware, and the only way to be sure is for there to be one
    /// translation with one set of absent-means-what rules.
    /// `now_ms` is the wall clock, and it is a parameter rather than a call
    /// to `unix_ms()` inside because it decides which of the client's learned
    /// limits still apply — a decision that reads the clock invisibly is one
    /// nobody can reproduce from the log line it produced.
    fn profile(&self, now_ms: i64) -> playback::DeviceProfile {
        let applicable = |profile: playback::DeviceProfile| {
            let mut profile = profile;
            profile.retain_applicable_learned_limits(now_ms);
            profile
        };
        if let Some(caps) = self.caps_v2.as_ref().filter(|caps| !caps.is_empty()) {
            return applicable(playback::DeviceProfile::from_caps_v2(caps));
        }
        if self.has_caps() {
            let containers = {
                let c = csv(&self.container);
                if c.is_empty() {
                    vec!["mp4".into(), "webm".into(), "mov".into()]
                } else {
                    c
                }
            };
            let vcodec = {
                let v = csv(&self.vcodec);
                if v.is_empty() {
                    vec!["h264".into()]
                } else {
                    v
                }
            };
            let acodec = {
                let a = csv(&self.acodec);
                if a.is_empty() {
                    vec!["aac".into(), "mp3".into()]
                } else {
                    a
                }
            };
            let legacy = playback::LegacyCaps {
                containers,
                video_codecs: vcodec,
                audio_codecs: acodec,
                max_audio_channels: self.achannels,
                max_height: self.maxheight,
                codec_max_heights: codec_max_heights(&self.vmaxheight),
                hdr: self.hdr == Some(1),
                dv: self.dv == Some(1),
                dv_profiles: csv(&self.dvprofile)
                    .into_iter()
                    .filter_map(|value| value.parse::<u8>().ok())
                    .collect(),
                dv_profiles_sent: self.dvprofile.is_some(),
                dvhls: self.dvhls == Some(1),
                // Only a client that PROVED it. Absent is not proven, and not
                // proven tone-maps — see the field's doc comment.
                hdr10t: self.hdr10t == Some(1),
            };
            applicable(playback::DeviceProfile::from_caps_v2(
                &playback::DeviceCaps::from_legacy_query(&legacy),
            ))
        } else {
            self.profile
                .as_deref()
                .and_then(playback::profile)
                .unwrap_or_else(playback::default_profile)
                .clone()
        }
    }

    fn force(&self) -> playback::Force {
        self.force
            .as_deref()
            .map(playback::Force::parse)
            .unwrap_or(playback::Force::Auto)
    }

    /// The decision this client should get for `file`.
    ///
    /// `node` carries the server's own capabilities (see [`playback::decide`])
    /// — passed in because only the caller holds the system info that records
    /// what this ffmpeg proved at boot.
    fn decide(&self, file: &MediaFile, node: &playback::RenderCaps, now_ms: i64) -> Decision {
        playback::decide_forced(file, &self.profile(now_ms), self.force(), node)
    }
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
    /// Overall bitrate in bits/sec, if the container reported one.
    pub bitrate: Option<i64>,
    pub duration_ms: Option<i64>,
    /// First playable video stream cadence, preserving ffprobe's rational so
    /// clients can distinguish 24000/1001 from 24/1 before they prepare.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_rate: Option<String>,
}

/// A skippable region of the timeline (opening titles, end credits). Derived
/// from a chapter title that names it when the file has one, otherwise inferred
/// for end credits only (`chapter: false`) — from the file's final chapter
/// boundary if it lands in a plausible tail, and from the runtime if not.
#[derive(Serialize, Debug)]
pub struct Marker {
    /// "intro" | "credits".
    pub kind: String,
    /// Button label, e.g. "Skip Intro".
    pub label: String,
    pub start_ms: i64,
    pub end_ms: i64,
    /// Source-timeline coordinates retained for replicated persistence. These
    /// are intentionally not part of the compatibility wire object.
    #[serde(skip)]
    start_ticks: i64,
    #[serde(skip)]
    end_ticks: i64,
    #[serde(skip)]
    timescale: u32,
    /// True when a chapter title named this region; false for either inferred
    /// credits window, boundary-derived or duration-derived (so the UI can
    /// hedge the wording). The wire shape is fixed — three clients decode it.
    pub chapter: bool,
    /// Additive semantic metadata. Optional until every shipped client has
    /// migrated; the five fields above remain the compatibility contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub generation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detector_version: Option<String>,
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

/// Turn the pure playback verdict into the API execution plan every client
/// consumes. Kept pure so adding a fourth verdict cannot silently leave one
/// client inventing its own URL or session flags.
///
/// `selected_audio` is the caller's request-local track choice, and `None`
/// when no `audio=` was sent — which keeps the plan of an unselected request
/// byte-for-byte what it was. A selection has to reach the *delivery*, not
/// only the verdict: a bare `stream.mp4` re-derives the policy default
/// (`remux_audio_index`), so a plan that omitted it answered a French request
/// with the English track it had just decided against.
fn delivery_plan(
    file_id: i64,
    decision: &Decision,
    selected_audio: Option<i64>,
    requires_hls: bool,
) -> (String, DeliveryPlan) {
    let direct_url = format!("/api/v1/files/{file_id}/direct");
    let remux_url = match selected_audio {
        Some(index) => format!("/api/v1/files/{file_id}/stream.mp4?audio={index}"),
        None => format!("/api/v1/files/{file_id}/stream.mp4"),
    };
    let sessions_url = format!("/api/v1/files/{file_id}/hls/sessions");
    match decision.method {
        playback::PlaybackMethod::DirectPlay => {
            (direct_url.clone(), DeliveryPlan::Direct { url: direct_url })
        }
        playback::PlaybackMethod::Remux => (
            remux_url.clone(),
            DeliveryPlan::Remux {
                url: remux_url,
                sessions_url,
                aac: decision.transcode_audio,
                requires_hls,
                preserve_dolby_vision: decision.preserve_dolby_vision,
                audio: selected_audio,
            },
        ),
        playback::PlaybackMethod::Transcode => (
            // Legacy clients still receive the only progressive URL in
            // `play_url`; current clients execute `delivery` and POST HLS.
            remux_url,
            DeliveryPlan::Transcode {
                sessions_url,
                audio: selected_audio,
            },
        ),
    }
}

/// Enhancement facts for original-file delivery, before any HLS session exists.
/// Direct play sends the source unchanged: only a preserved, profile-matching
/// Dolby Vision delivery with a probed RPU can claim dynamic metadata. Session
/// routes publish their own facts after their actual processing plan is known.
fn direct_enhancement(
    file: &MediaFile,
    decision: &Decision,
    delivery: &DeliveryPlan,
    title: Option<&plurx_core::playback::enhancement::TitleScanFacts>,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    use plurx_core::playback::enhancement::{EnhancementFacts, EnhancementRoute};
    let profile = file
        .dolby_vision
        .profile
        .and_then(|value| u8::try_from(value).ok())?;
    if !matches!(delivery, DeliveryPlan::Direct { .. })
        || decision.method != playback::PlaybackMethod::DirectPlay
        || file.hdr.as_deref() != Some("dolby_vision")
        || !decision.preserve_dolby_vision
        || decision.convert_dolby_vision
        || decision.delivered_dynamic_range != "dolby_vision"
        || decision.delivered_dolby_vision_profile != Some(profile)
        || file.dolby_vision.rpu_present != Some(true)
    {
        return None;
    }
    plurx_core::playback::enhancement::playback_enhancement(&EnhancementFacts {
        source_profile: Some(profile),
        source_el_present: file.dolby_vision.el_present,
        el_kind: title.and_then(|title| title.el_kind),
        route: EnhancementRoute::NativeDolbyVision,
        hdr_processing_enabled: None,
        fel_reencode_enabled: None,
        decline_reason: None,
        levels: title.and_then(|title| title.levels.as_ref()),
    })
}

/// The sample entry the progressive copy builder will actually write.
///
/// This deliberately mirrors `progressive_hevc_copy_args` rather than the
/// segmented builder: the admission question is whether that exact
/// progressive alternative is safe for this caller.
pub(crate) fn progressive_hevc_output_tag(
    file: &MediaFile,
    preserve_dolby_vision: bool,
    promote_hevc_parameter_sets: bool,
) -> Option<&'static str> {
    let hevc = file
        .video_codec
        .as_deref()
        .is_some_and(|codec| matches!(codec.to_ascii_lowercase().as_str(), "hevc" | "h265"));
    if !hevc {
        return None;
    }
    if promote_hevc_parameter_sets {
        return Some(
            if file.hdr.as_deref() == Some("dolby_vision") && preserve_dolby_vision {
                "dvhe"
            } else {
                "hev1"
            },
        );
    }
    Some(plurx_core::transcode::hevc_copy_tag_for_source(
        file,
        preserve_dolby_vision,
    ))
}

/// Enforce an explicit progressive HEVC packaging constraint at the delivery
/// boundary. The caller either receives the same copy through HLS or a typed
/// refusal before any session is allocated.
pub(crate) fn hevc_copy_requires_hls(
    file: &MediaFile,
    caps: &playback::DeviceCaps,
    preserve_dolby_vision: bool,
    promote_hevc_parameter_sets: bool,
) -> Result<bool, ApiError> {
    let Some(admitted) = caps.progressive_hevc_sample_entries.as_ref() else {
        return Ok(false);
    };
    let Some(actual) =
        progressive_hevc_output_tag(file, preserve_dolby_vision, promote_hevc_parameter_sets)
    else {
        return Ok(false);
    };
    if admitted.iter().any(|entry| entry == actual) {
        return Ok(false);
    }
    if caps.transports.iter().any(|transport| transport == "hls") {
        return Ok(true);
    }
    Err(ApiError::typed(
        StatusCode::CONFLICT,
        "unsupported_hevc_delivery",
        format!(
            "progressive HEVC output uses {actual}, which this client did not admit, and HLS was not claimed"
        ),
    ))
}

/// Dolby Vision–enhanced HDR10 is produced only for a segmented session:
/// the HLS create is where the processed rendition replaces the copy. A DV
/// source that a non-DV client would receive as its HDR10 base therefore has
/// to come over HLS while the Developer setting is on. A direct file or a
/// progressive copy never reaches the helper, so the client would get plain
/// HDR10 with nothing said about it.
fn routes_through_processed_hdr10(
    file: &MediaFile,
    decision: &Decision,
    caps: Option<&playback::DeviceCaps>,
    processing_enabled: bool,
) -> bool {
    processing_enabled
        && matches!(
            decision.method,
            playback::PlaybackMethod::DirectPlay | playback::PlaybackMethod::Remux
        )
        && !decision.preserve_dolby_vision
        && !decision.convert_dolby_vision
        && decision.delivered_dynamic_range == "hdr10"
        && matches!(file.dolby_vision.profile, Some(5 | 7 | 8))
        && caps.is_some_and(|caps| caps.transports.iter().any(|transport| transport == "hls"))
}

/// Route a Dolby Vision source a non-DV client receives as HDR10 over HLS
/// while Dolby Vision-enhanced HDR10 is on ([`routes_through_processed_hdr10`]).
/// Returns whether it did.
fn apply_processed_hdr10(
    decision: &mut Decision,
    file: &MediaFile,
    caps: Option<&playback::DeviceCaps>,
    processing_enabled: bool,
) -> bool {
    if !routes_through_processed_hdr10(file, decision, caps, processing_enabled) {
        return false;
    }
    // The same source bytes, copied into HLS instead of served as a file.
    decision.method = playback::PlaybackMethod::Remux;
    decision.reasons.push(
        "served over HLS so the server can apply Dolby Vision-enhanced HDR10 (Developer setting)"
            .into(),
    );
    true
}

/// The audio track the server's language policy plays when the viewer chose
/// none.
fn policy_audio_index(file: &MediaFile, prefs: &plurx_core::tracks::LangPrefs) -> Option<i64> {
    plurx_core::tracks::select_tracks(
        &file.audio_streams,
        &file.subtitle_streams,
        prefers_original_audio(&file.audio_streams),
        prefs,
    )
    .audio_index
}

/// Whether a capability document limits decoder width or cadence, so the
/// verdict needs the source's measured geometry.
pub(super) fn caps_limit_geometry(caps: Option<&playback::DeviceCaps>) -> bool {
    caps.is_some_and(|caps| {
        caps.video
            .iter()
            .any(|entry| entry.max_width.is_some() || entry.max_frame_rate.is_some())
    })
}

/// Play's capability verdict for `file`, whose audio defaults already name
/// the track playback will carry: the device profile with only the learned
/// limits still in force at `now_ms` ([`Caps::profile`]), this node's
/// producers narrowed to the transports the document offers
/// ([`decision_render_caps`]), and the decoder geometry measured from the
/// source (`geometry`, when the document limits it). Pure.
fn capability_verdict(
    file: &MediaFile,
    q: &Caps,
    node: playback::RenderCaps,
    now_ms: i64,
    geometry: Option<&plurx_core::transcode::DecodeFacts>,
) -> Decision {
    let node = decision_render_caps(node, q.caps_v2.as_ref());
    let mut decision = q.decide(file, &node, now_ms);
    let (Some(caps), Some(facts)) = (q.caps_v2.as_ref(), geometry) else {
        return decision;
    };
    if !caps_limit_geometry(Some(caps)) {
        return decision;
    }
    let (Some(width), Some(height)) = (facts.width(), facts.height()) else {
        return decision;
    };
    let rate = facts
        .frame_rate()
        .value()
        .map(|rate| (rate.numerator(), rate.denominator()));
    let geometry_fits = caps
        .video
        .iter()
        .filter(|entry| file.video_codec.as_deref() == Some(entry.codec.as_str()))
        .any(|entry| {
            caps.video_geometry_admission(entry, width, height, rate) != Some(false)
                && (entry.max_frame_rate.is_none() || rate.is_some())
        });
    if !geometry_fits && decision.method != playback::PlaybackMethod::Transcode {
        decision.method = playback::PlaybackMethod::Transcode;
        decision.preserve_dolby_vision = false;
        decision.convert_dolby_vision = false;
        decision.delivered_dynamic_range = "sdr";
        decision.delivered_dolby_vision_profile = None;
        decision.reasons.push(
            "the measured coded frame exceeds the current decoder geometry or cadence".to_owned(),
        );
    }
    decision
}

fn remux_requires_hls(
    file: &MediaFile,
    decision: &Decision,
    caps: Option<&playback::DeviceCaps>,
    promote_hevc_parameter_sets: bool,
) -> Result<bool, ApiError> {
    if decision.method != playback::PlaybackMethod::Remux {
        return Ok(false);
    }
    Ok(decision.convert_dolby_vision
        || caps
            .map(|caps| {
                hevc_copy_requires_hls(
                    file,
                    caps,
                    decision.preserve_dolby_vision,
                    promote_hevc_parameter_sets,
                )
            })
            .transpose()?
            .unwrap_or(false))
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
    pub(crate) measured_candidate_outputs:
        Option<Vec<crate::vodserve::retained::MeasuredCandidateOutput>>,
    pub file_id: i64,
    /// Whether this node has a fragment index matching the current file and
    /// the copy-video identity selected by this decision.
    pub vod_indexed: bool,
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
    pub markers: Vec<Marker>,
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

/// What this server proved of its own ffmpeg at boot.
///
/// One authority — what the daemon *probed*, not what it parsed out of a
/// version line — because these answers decide a verdict now, not just a
/// filter argument, and a second copy of them somewhere else is a second
/// answer waiting to disagree.
///
/// `dovi_passthrough` covers the Profile 5 RPU route; `hdr10_passthrough`
/// covers every other PQ source. Both are boot probes that run the real graph
/// into the real encoder, so `false` means this node has not been shown to
/// produce those bytes — never that it refuses to.
pub(super) async fn render_caps(state: &AppState) -> playback::RenderCaps {
    render_caps_with(
        state,
        // Asked of the transcoder rather than derived here: the ceiling
        // depends on which encoder this node will actually choose, which is a
        // runtime answer the system snapshot does not carry.
        state.transcode.hdr10_ceiling().await,
        // Asked of the transcoder for the same reason as the ceiling above:
        // the operator can turn the conversion off in Settings, and a value
        // latched at boot would keep telling clients this node converts long
        // after it stopped.
        state.transcode.dv_convert_enabled().await,
    )
}

/// [`render_caps`] from the two settings answers a caller already read.
pub(super) fn render_caps_with(
    state: &AppState,
    hdr10_max_height: i64,
    dolby_vision_convert: bool,
) -> playback::RenderCaps {
    playback::RenderCaps {
        dv_strippable: state.system.dovi_rpu,
        dolby_vision_p5_render: state.system.dovi_passthrough,
        hdr10_passthrough: state.system.hdr10_passthrough,
        hdr10_max_height,
        dolby_vision_convert,
    }
}

pub(super) fn render_caps_from_snapshot(
    state: &AppState,
    snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
) -> playback::RenderCaps {
    render_caps_with(
        state,
        state.transcode.hdr10_ceiling_with_preference(
            snapshot
                .settings
                .get(plurx_core::store::keys::HWACCEL)
                .map(String::as_str)
                .unwrap_or_default(),
        ),
        plurx_core::store::stored_switch(
            snapshot
                .settings
                .get(plurx_core::store::keys::DV_CONVERT)
                .map(String::as_str),
            true,
        ),
    )
}

/// Narrow one request's producer facts without changing the persisted switch.
///
/// Profile 7 conversion exists only in the copy-HLS producer. A decision made
/// for an explicit v2 document that does not advertise HLS, or for the
/// concrete progressive endpoint, therefore has to be re-decided with that
/// operation unavailable. Legacy decision queries retain the historical
/// eligibility because they never carried an explicit transport document.
fn render_caps_with_conversion_transport(
    mut node: playback::RenderCaps,
    conversion_producer_available: bool,
) -> playback::RenderCaps {
    node.dolby_vision_convert &= conversion_producer_available;
    node
}

fn decision_render_caps(
    node: playback::RenderCaps,
    caps: Option<&playback::DeviceCaps>,
) -> playback::RenderCaps {
    render_caps_with_conversion_transport(
        node,
        caps.is_none_or(|caps| caps.transports.iter().any(|transport| transport == "hls")),
    )
}

fn source_frame_rate(probe_json: Option<&str>) -> Option<String> {
    fn valid_fraction(raw: &str) -> bool {
        let Some((numerator, denominator)) = raw.trim().split_once('/') else {
            return false;
        };
        let Ok(numerator) = numerator.parse::<f64>() else {
            return false;
        };
        let Ok(denominator) = denominator.parse::<f64>() else {
            return false;
        };
        numerator.is_finite() && numerator > 0.0 && denominator.is_finite() && denominator > 0.0
    }

    let probe: serde_json::Value = serde_json::from_str(probe_json?).ok()?;
    probe.get("streams")?.as_array()?.iter().find_map(|stream| {
        (stream.get("codec_type")?.as_str()? == "video")
            .then(|| {
                ["avg_frame_rate", "r_frame_rate"]
                    .into_iter()
                    .filter_map(|key| stream.get(key)?.as_str())
                    .find(|rate| valid_fraction(rate))
                    .map(|rate| rate.trim().to_owned())
            })
            .flatten()
    })
}

fn source_summary(file: &MediaFile, probe_json: Option<&str>) -> SourceSummary {
    SourceSummary {
        container: file.container.clone(),
        video_codec: file.video_codec.clone(),
        video_profile: file.video_profile.clone(),
        width: file.width,
        height: file.height,
        bit_depth: file.bit_depth,
        hdr: file.hdr.clone(),
        hdr_format: file.hdr_format.clone(),
        dv_profile: file.dolby_vision.profile,
        dv_el_present: file.dolby_vision.el_present,
        bitrate: file.bitrate,
        duration_ms: file.duration_ms,
        frame_rate: source_frame_rate(probe_json),
    }
}

fn audio_tracks(file: &MediaFile) -> Vec<AudioTrackDto> {
    file.audio_streams
        .iter()
        .enumerate()
        .map(|(i, a)| AudioTrackDto {
            index: i as i64,
            codec: a.codec.clone(),
            channels: a.channels,
            language: a.language.clone(),
            title: a.title.clone(),
            default: a.default,
        })
        .collect()
}

/// Whether THIS caller gets the PGS overlay, given that this server serves it.
///
/// A caps document is how a client says what it can paint, so a document that
/// does not claim the protocol is a client that cannot. **No document at all
/// is not the same answer.** The legacy `GET /decision` query has no slot for
/// a claim, and that path is a mixed-fleet one rather than an old-client one —
/// both native clients fall back to it on any 400/404/405, and Android's
/// fallback has no refusal-code exemption at all. Reading silence as "cannot"
/// would take a client that can paint the overlay and send it off to re-encode
/// a whole film, losing the grade on an HDR source on the way. Silence keeps
/// the answer this server gave before the claim existed: the switch alone.
fn overlay_for_caller(served: bool, caps: Option<&plurx_core::playback::DeviceCaps>) -> bool {
    served && caps.is_none_or(|caps| caps.renders_subtitle_overlay(crate::pgs_overlay::PROTOCOL))
}

/// The subtitle tracks a client may offer. A track no decoder here can read
/// (`SubtitleKind::Undeliverable`, e.g. DVB teletext) is left out: every
/// client reads `text: false` as "burn it", and a burn of such a track can
/// only be refused, so listing it would turn a pick into a failed start.
/// `index` stays the track's position among the probe's subtitle streams, so
/// the list may be sparse; an explicit `subtitle=N` for a left-out track still
/// answers `subtitle_route: "unavailable"`.
fn sub_tracks(file: &MediaFile, overlay_enabled: bool) -> Vec<SubTrackDto> {
    file.subtitle_streams
        .iter()
        .enumerate()
        .filter(|(_, s)| subtitle_kind(&s.codec) != SubtitleKind::Undeliverable)
        .map(|(i, s)| SubTrackDto {
            ai: file
                .downloaded_subtitle(i as i64)
                .is_some_and(|caption| caption.is_ai()),
            source: if file.downloaded_subtitle(i as i64).is_some() {
                "downloaded"
            } else {
                "embedded"
            },
            downloaded_subtitle_id: file
                .downloaded_subtitle(i as i64)
                .map(|subtitle| subtitle.stable_id()),
            index: i as i64,
            codec: s.codec.clone(),
            language: s.language.clone(),
            title: super::hls::subtitle_names::playback_subtitle_title(file, i).map(str::to_owned),
            default: s.default,
            forced: s.forced,
            text: is_text_subtitle(&s.codec),
            native: is_native_text_subtitle(&s.codec),
            overlay: (overlay_enabled && is_pgs_subtitle(&s.codec))
                .then_some(crate::pgs_overlay::PROTOCOL),
        })
        .collect()
}

fn effective_audio_selection(
    file: &MediaFile,
    requested: Option<i64>,
    policy_default: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    match requested {
        Some(index)
            if index >= 0 && file.audio_streams.iter().any(|track| track.index == index) =>
        {
            Ok(Some(index))
        }
        Some(_) => Err(ApiError::BadRequest("unknown audio track".into())),
        None => Ok(policy_default),
    }
}

fn effective_subtitle_selection(
    file: &MediaFile,
    requested: Option<i64>,
    policy_default: Option<i64>,
) -> Result<Option<i64>, ApiError> {
    match requested {
        Some(-1) => Ok(None),
        Some(index)
            if index >= 0
                && file
                    .subtitle_streams
                    .iter()
                    .any(|track| track.index == index) =>
        {
            Ok(Some(index))
        }
        Some(_) => Err(ApiError::BadRequest("unknown subtitle track".into())),
        None => Ok(policy_default),
    }
}

fn subtitle_requires_burn_in(
    file: &MediaFile,
    selected: Option<i64>,
    overlay_enabled: bool,
) -> bool {
    selected
        .and_then(|index| {
            file.subtitle_streams
                .iter()
                .find(|track| track.index == index)
        })
        .is_some_and(|track| {
            is_bitmap_subtitle(&track.codec) && !(overlay_enabled && is_pgs_subtitle(&track.codec))
        })
}

/// How this selected subtitle's cues reach the viewer.
///
/// One classifier, on the wire, because until now every client derived this
/// for itself from `text`, `native` and `overlay` — and they derived it
/// differently. The web client burns on `text === false`, so ASS/SSA are
/// handed to a `<track>`; Android burns on `!isNativeHls`, so the same file
/// re-encodes. Two clients, one file, two answers, and neither of them is
/// the server's.
///
/// The five values, one per `plurx_core::tracks::SubtitleKind` (an exhaustive
/// match, so a new kind cannot reach the wire unrouted):
///
/// - `overlay` — a PGS track while this server is serving the `pgs-v1`
///   application overlay. The client draws the bitmaps; the video is
///   untouched.
/// - `native` — a codec that survives WebVTT conversion, so the server can
///   publish it as an HLS rendition and the player renders text the server
///   never drew.
/// - `sidecar` — text the server can extract but cannot publish as a
///   rendition: ASS/SSA and `mov_text`, whose authored positioning and
///   typefaces do not survive the conversion. `GET /files/{id}/subs/{i}.vtt`
///   is the route, and it is a *manual* pick only — see
///   `plurx_core::tracks::deliverable_as_default`.
/// - `burn` — an image format with no overlay route (VobSub, XSUB, DVB, or
///   PGS without the overlay). The server draws the track into the picture,
///   which costs an encode and, on an HDR delivery, the grade.
/// - `unavailable` — a codec no decoder here can read (teletext, ARIB, TTML,
///   or one nobody has classified). Listed so the viewer can see it exists;
///   the `.vtt` route answers 400 and a session refuses it with
///   `vod_subtitle_undeliverable`. Older clients, which read `text:false` as
///   "burn", get that refusal instead of a broken picture.
///
/// This names the route by **codec**, which is a deliberate limit and the one
/// thing a client must not misread. `sidecar` means "this server can hand you
/// this track as text at `GET /files/{id}/subs/{i}.vtt`" — it does not
/// promise your player can use a fetched sidecar in the delivery you are on.
/// A client that can attach its own text track (the web player does, on every
/// route) uses it and pays nothing; a client that cannot must ask for a burn,
/// and `POST …/hls/sessions` will refuse the same track as a native rendition
/// with "the selected subtitle requires burn-in". `TranscodeManager` likewise
/// burns an explicitly selected ASS track inside a session, because there is
/// no rendition for it.
///
/// So: this says how the cues can be *produced*, not which transport carries
/// them. A `native` track is an HLS rendition on a session and the
/// container's own text track on direct play; a `sidecar` track is a fetch on
/// any route that has somewhere to put it, and a burn everywhere else.
/// `subtitle_requires_burn_in` beside it stays the answer to "must the server
/// draw this into the picture". Additive; older clients ignore it.
fn subtitle_route(
    file: &MediaFile,
    selected: Option<i64>,
    overlay_enabled: bool,
) -> Option<&'static str> {
    let track = selected.and_then(|index| {
        file.subtitle_streams
            .iter()
            .find(|track| track.index == index)
    })?;
    Some(match subtitle_kind(&track.codec) {
        SubtitleKind::Pgs if overlay_enabled => "overlay",
        SubtitleKind::NativeText => "native",
        SubtitleKind::Text | SubtitleKind::StyledText => "sidecar",
        SubtitleKind::Pgs | SubtitleKind::Bitmap => "burn",
        SubtitleKind::Undeliverable => "unavailable",
    })
}

/// The audio track a raw direct play actually delivers: the container's own
/// default, else its first stream — the same "default, else first" rule
/// `playback::evaluate` judges the audio codec on.
///
/// Read this *before* [`set_selected_audio_default`] rewrites the flags for
/// the compatibility evaluation, because afterwards every track's `default`
/// describes the selection rather than the container.
fn container_default_audio_index(audio: &[plurx_core::domain::AudioStream]) -> Option<i64> {
    audio
        .iter()
        .find(|track| track.default)
        .or_else(|| audio.first())
        .map(|track| track.index)
}

/// Direct play hands over the original file untouched, so the viewer gets
/// whatever track the container flags — a `<video src>` exposes no audio
/// selector to override it with. An explicit choice of any other track can
/// therefore only be honored by ffmpeg, and a copy remux is the cheapest
/// delivery that maps it: the same "only ffmpeg can apply this, so remux at
/// minimum" rule [`playback::decide`] already applies to an A/V sync
/// correction.
///
/// Without this the plan claims direct play for a selection it cannot carry,
/// and the viewer who asked for the Japanese track silently gets the English
/// one. Only an explicit `audio=` reaches here, so an unselected request keeps
/// its previous verdict.
fn apply_unselectable_direct_audio(
    decision: &mut Decision,
    file: &MediaFile,
    selected: Option<i64>,
    container_default: Option<i64>,
) {
    if decision.method != playback::PlaybackMethod::DirectPlay {
        return;
    }
    let Some(selected) = selected else { return };
    if container_default == Some(selected) {
        return;
    }
    let language = file
        .audio_streams
        .iter()
        .find(|track| track.index == selected)
        .and_then(|track| track.language.as_deref())
        .unwrap_or("untagged");
    // Only the transport changes: the video is still copied and the selected
    // codec already passed the profile check (or the verdict would not have
    // been direct play), so `transcode_audio`, `preserve_dolby_vision` and the
    // delivered dynamic range all read the same for a remux as they did here.
    decision.method = playback::PlaybackMethod::Remux;
    decision.reasons.push(format!(
        "selected audio track {selected} ({language}) is not the container default; \
         direct play cannot map it"
    ));
}

/// Apply a chosen burn-only subtitle to the plan, unless doing so would cost
/// the viewer their dynamic range.
///
/// `base_delivered_range` is this decision's grade as it stood before this
/// function was reached — the caller reads it once, because the last line
/// here overwrites the field it came from.
fn apply_selected_subtitle(
    decision: &mut Decision,
    file: &MediaFile,
    selected: Option<i64>,
    requires_burn_in: bool,
    base_delivered_range: &str,
) {
    if !requires_burn_in {
        return;
    }
    let codec = selected
        .and_then(|index| {
            file.subtitle_streams
                .iter()
                .find(|track| track.index == index)
        })
        .map(|track| track.codec.as_str())
        .unwrap_or("unknown");

    // Refuse only when adding the subtitle would downgrade the picture the
    // base decision actually delivers. An HDR source that is already being
    // tone-mapped to SDR (for example because the display has `hdr=0`) loses
    // no dynamic range by drawing its forced PGS subtitle into that SDR
    // transcode. Looking at `file.hdr` here used to reject that valid plan.
    if plurx_core::playback::burn_would_discard_hdr(base_delivered_range, requires_burn_in) {
        return;
    }

    decision.method = playback::PlaybackMethod::Transcode;
    decision.transcode_audio = true;
    decision.preserve_dolby_vision = false;
    decision.delivered_dynamic_range = "sdr";
    decision
        .reasons
        .push(format!("selected subtitle codec {codec} requires burn-in"));
}

/// Classify a chapter title as an intro, end-credits, or next-episode-preview
/// marker. Case-insensitive substring match against the conventions used by
/// MakeMKV, anime releases, and hand-authored chapters. Returns the marker kind
/// + button label, or `None`.
///
/// **A trailing preview is not the credits**, and it used to be: `"preview"`
/// and `"next episode"` sat in the credits keyword list, so a chapter titled
/// "Next Episode Preview" produced a `Skip Credits` button over a region that
/// is not the credits. The distinction is not cosmetic — the two regions want
/// opposite treatment. Credits are the same every week and a viewer who skips
/// them is done with the episode; a preview is new footage each time, and a
/// viewer who skips it is going *on*, not finishing. `AnnotationKind::Preview`
/// has existed since the analysis index landed with nothing to produce it; this
/// is what produces it.
/// Whether a lowercased title *opens* with `phrase` as a whole word-run.
///
/// A teaser chapter announces what is coming, so the phrase leads the title:
/// "Next Time", "Next Time On Deadwood", "Next On:". An ordinary tail story
/// chapter puts the identical words at the end, where they are a sign-off and
/// not an announcement — "Until Next Time", "Till Next Time". Plain substring
/// matching cannot tell those apart, and getting it wrong in the *tail* is the
/// expensive direction: `CREDITS_MIN_START_PCT` only rejects a match below 70%
/// of the runtime, so a false preview in the last act is unbounded by position,
/// takes the file's real Skip Credits marker with it, and on the web offers a
/// button that marks the episode watched several minutes early.
///
/// The trailing word boundary is what stops "next week" also accepting "Next
/// Weekend".
fn opens_with_phrase(title: &str, phrase: &str) -> bool {
    title
        .strip_prefix(phrase)
        .is_some_and(|rest| rest.chars().next().is_none_or(|c| !c.is_alphanumeric()))
}

fn classify_chapter(title: &str) -> Option<(&'static str, &'static str)> {
    let t = title.trim().to_lowercase();
    // Exact single-token anime conventions (OP/ED, non-credit variants).
    if matches!(t.as_str(), "op" | "ncop") {
        return Some(("intro", "Skip Intro"));
    }
    if matches!(t.as_str(), "ed" | "nced") {
        return Some(("credits", "Skip Credits"));
    }
    let intro_kw = [
        "intro",
        "opening",
        "cold open",
        "previously on",
        "recap",
        "title sequence",
        "main titles",
    ];
    let credit_kw = ["end credit", "credits", "ending", "outro", "closing"];
    // Anime discs and TV rips label the tail teaser several ways, in two
    // grammatical shapes that need different matching.
    //
    // These name the region outright wherever they appear in the title, so a
    // plain substring is right: "Next Episode Preview", "Preview", "Previews".
    let preview_kw = ["next episode", "preview"];
    // These are ordinary English that only means "a teaser follows" when it
    // *leads* the title. As a suffix the same words are a sign-off on a story
    // chapter — "Until Next Time", "Till Next Time" — and matching those was a
    // shipping defect, not a hypothetical: `CREDITS_MIN_START_PCT` rejects a
    // match below 70% of the runtime and nothing else, so a false preview in
    // the last act deleted the file's real Skip Credits marker and offered a
    // button that finished the episode minutes early. See `opens_with_phrase`.
    //
    // Leading-form matching is also what lets "next on" back in. It was
    // withdrawn for substring-matching "The Next One", which is story; as a
    // prefix it accepts "Next On" and "Next On: Better Call Saul" and rejects
    // that, so the teaser it names stops being labelled credits.
    let preview_lead = ["next time", "next week", "next on", "on the next"];
    // Two words that look like they belong are absent, for opposite reasons.
    // "Trailer" is a judgement call: on a disc rip it is usually the
    // bonus-features reel, and although the position bound would catch a
    // front-of-disc one, a *tail* extras reel on a single-title rip would slip
    // through and skip a viewer into supplements. That judgement is admittedly
    // half-kept — "Previews", the same reel's North American label, does match
    // `preview` and is left matching, because the alternative is losing the
    // spelling most next-episode teasers actually use. "Coming up" is absent
    // because unscripted television uses it for the act-break tease before an
    // ad, which is a mid-programme label the position bound cannot always
    // reject on a short episode.
    // "Opening Credits" is the front titles, not the tail — intro wins.
    let is_opening_titles = t.contains("opening") && t.contains("credits");
    if is_opening_titles || (intro_kw.iter().any(|k| t.contains(k)) && !t.contains("credit")) {
        return Some(("intro", "Skip Intro"));
    }
    // Credits win a title that names both, because such a chapter *starts* in
    // the credits: the viewer sees those first, so that is the honest button,
    // and pressing it skips the whole span either way.
    if credit_kw.iter().any(|k| t.contains(k)) {
        return Some(("credits", "Skip Credits"));
    }
    if preview_kw.iter().any(|k| t.contains(k))
        || preview_lead.iter().any(|k| opens_with_phrase(&t, k))
    {
        return Some(("preview", "Skip Preview"));
    }
    None
}

/// How long the end credits plausibly run on a file of this length.
///
/// 2.5% of runtime: ~33s on a 22-minute episode, ~68s on a 45-minute one, ~82s
/// on a 55-minute hour, and the three-minute ceiling only from feature length
/// (two hours) up. The floor catches shorts.
///
/// The predecessor was `(dur / 12).clamp(45s, 150s)`, whose ceiling bound for
/// every runtime at or above 30 minutes — a 50-minute episode and a 3-hour film
/// were handed the identical 2m30s window. TV end credits run 20–60s, so that
/// put "Skip Credits" on screen a minute and a half into the last act.
///
/// Erring late is the deliberate choice in both the proportion and the ceiling.
/// A window that opens late merely shortens a button the viewer was going to
/// press anyway; one that opens early interrupts the show, and there is no
/// content analysis here (`docs/ARCHITECTURE.md` §6) to tell us which it did.
fn plausible_credits_tail_ms(duration_ms: i64) -> i64 {
    (duration_ms / 40).clamp(20_000, 180_000)
}

/// Where a title-classified marker is allowed to sit, as a percentage of the
/// timeline. `intro_kw`/`credit_kw` are deliberately broad substrings, so a
/// mid-file chapter called "Closing Time" or "The Ending" classifies as
/// credits. Markers are sorted by start and every client takes the *first*
/// marker containing the playhead, so an unbounded spurious match does not
/// merely coexist with the real one — it replaces it. These bounds sit far
/// outside where real intros and credits fall (an anime ED lands past 80%, a
/// film's credits past 90%), so they only ever catch the pathological case.
const INTRO_MAX_START_PCT: i64 = 50;
const CREDITS_MIN_START_PCT: i64 = 70;

/// One chapter of the probed file, kept whether or not its title classified.
/// An unclassified span still carries the boundary that places the credits.
#[derive(Clone, Copy)]
struct ChapterSpan {
    start_ms: i64,
    end_ms: i64,
    start_ticks: i64,
    end_ticks: i64,
    timescale: u32,
    /// The `(kind, label)` its title named, if any.
    class: Option<(&'static str, &'static str)>,
}

fn integer_field(value: &serde_json::Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_str()?.parse::<i64>().ok())
}

fn ticks_to_ms_checked(ticks: i64, timescale: u32) -> Option<i64> {
    if ticks < 0 || timescale == 0 {
        return None;
    }
    i64::try_from(i128::from(ticks) * 1_000 / i128::from(timescale)).ok()
}

fn ms_to_ticks_checked(milliseconds: i64, timescale: u32) -> Option<i64> {
    if milliseconds < 0 || timescale == 0 {
        return None;
    }
    i64::try_from(i128::from(milliseconds) * i128::from(timescale) / 1_000).ok()
}

fn common_timebase(left: u32, right: u32) -> Option<u32> {
    fn gcd(mut left: u32, mut right: u32) -> u32 {
        while right != 0 {
            (left, right) = (right, left % right);
        }
        left
    }

    left.checked_div(gcd(left, right))?.checked_mul(right)
}

fn chapter_span(chapter: &serde_json::Value) -> Option<ChapterSpan> {
    let exact = (|| {
        let time_base = chapter.get("time_base")?.as_str()?;
        let (numerator, denominator) = time_base.split_once('/')?;
        let numerator = numerator.parse::<i64>().ok()?;
        let denominator = denominator.parse::<u32>().ok()?;
        if numerator <= 0 || denominator == 0 {
            return None;
        }
        let start_ticks = integer_field(chapter.get("start")?)?.checked_mul(numerator)?;
        let end_ticks = integer_field(chapter.get("end")?)?.checked_mul(numerator)?;
        let start_ms = ticks_to_ms_checked(start_ticks, denominator)?;
        let end_ms = ticks_to_ms_checked(end_ticks, denominator)?;
        (end_ticks > start_ticks && end_ms > start_ms).then_some(ChapterSpan {
            start_ms,
            end_ms,
            start_ticks,
            end_ticks,
            timescale: denominator,
            class: None,
        })
    })();
    if exact.is_some() {
        return exact;
    }

    let seconds_ms = |key: &str| -> Option<i64> {
        let value = chapter.get(key)?;
        let seconds = value
            .as_f64()
            .or_else(|| value.as_str()?.parse::<f64>().ok())?;
        if !seconds.is_finite() || seconds < 0.0 {
            return None;
        }
        let milliseconds = seconds * 1_000.0;
        if !milliseconds.is_finite() || milliseconds > i64::MAX as f64 {
            return None;
        }
        Some(milliseconds as i64)
    };
    let start_ms = seconds_ms("start_time")?;
    let end_ms = seconds_ms("end_time")?;
    (end_ms > start_ms).then_some(ChapterSpan {
        start_ms,
        end_ms,
        start_ticks: start_ms,
        end_ticks: end_ms,
        timescale: 1_000,
        class: None,
    })
}

/// Turn an ffprobe `chapters` array into skippable intro/credits markers.
/// Pure, so the classification and the bounds checks are testable without a
/// file or a subprocess.
/// How far past the declared runtime a chapter's end may land and still be
/// treated as rounding rather than as broken metadata.
///
/// MKV chapter atoms and `format.duration` are computed from different places
/// and disagree by a millisecond or two routinely; five seconds also covers a
/// trailing black frame or a padded final atom.
const CHAPTER_END_SLACK_MS: i64 = 5_000;

/// Where the run of teaser chapters that *ends the file* begins, if there is
/// one.
///
/// A preview earns its kind on position and on structure, not on its title
/// alone. `CREDITS_MIN_START_PCT` rejects a keyword match below 70% of the
/// runtime and imposes nothing above it, so the last act is exactly where a
/// false positive is unbounded — and a false positive there is not a spare
/// button. It deletes the file's real Skip Credits marker (the preview bounds
/// the inferred credits, and with no chapter boundary before it there is
/// nothing to infer from) and on the web it offers a button that reports the
/// episode watched, irreversibly and pushed to Trakt, minutes early.
///
/// So the teaser has to be the last thing there is. A mid-tail match — a
/// keyword hit followed by more story — is refused however well positioned.
///
/// It is a *run* and not a single span because some rips mark the teaser and
/// its title card separately, and both halves belong to the same teaser: the
/// credits must stop at the first of them, not partway through.
///
/// Slack, not equality, on each link: the last chapter may overrun
/// `format.duration`, and consecutive chapters may leave a black-frame gap.
fn trailing_teaser_start(spans: &[ChapterSpan], timeline_ms: i64) -> Option<i64> {
    let mut reach = timeline_ms;
    let mut first = None;
    for span in spans.iter().rev() {
        let is_preview = span.class.map(|c| c.0) == Some("preview");
        let ends_the_run = span.end_ms + CHAPTER_END_SLACK_MS >= reach;
        let in_credits_window = i128::from(span.start_ms) * 100
            >= i128::from(timeline_ms) * i128::from(CREDITS_MIN_START_PCT);
        if !(is_preview && ends_the_run && in_credits_window) {
            break;
        }
        reach = span.start_ms;
        first = Some(span.start_ms);
    }
    first
}

pub(crate) fn markers_from_chapters(
    chapters: &[serde_json::Value],
    duration_ms: Option<i64>,
) -> Vec<Marker> {
    // Every chapter with a sane span, classified or not. The unclassified ones
    // are not noise: the last boundary among them is the only positional
    // evidence a chaptered file offers when no title says "credits".
    let mut spans: Vec<ChapterSpan> = Vec::new();
    for ch in chapters {
        let title = ch
            .get("tags")
            .and_then(|t| t.get("title"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        if let Some(mut span) = chapter_span(ch) {
            span.class = classify_chapter(title);
            spans.push(span);
        }
    }
    spans.sort_by_key(|s| s.start_ms);

    // The runtime is the yardstick for every bound below. A file probed without
    // one still has the chapters' own extent, which is close enough to place a
    // marker as a fraction. With neither there is nothing to place and nothing
    // to guess from.
    let Some(timeline_ms) = duration_ms
        .filter(|duration_ms| *duration_ms > 0)
        .or_else(|| spans.iter().map(|s| s.end_ms).max())
    else {
        return Vec::new();
    };

    let teaser_start = trailing_teaser_start(&spans, timeline_ms);

    let mut out = Vec::new();
    for &ChapterSpan {
        start_ms,
        end_ms,
        start_ticks,
        end_ticks,
        timescale,
        class,
    } in &spans
    {
        let Some((kind, label)) = class else { continue };
        // A preview must additionally belong to the run of teaser chapters
        // that ends the file. Position alone is not enough for this kind: the
        // credits bound rejects a match below 70% and nothing above it, and a
        // false preview in the tail is the expensive failure — it takes the
        // real Skip Credits marker with it and, on the web, offers a button
        // that marks the episode watched. See `trailing_teaser_start`.
        if kind == "preview" && !matches!(teaser_start, Some(first) if start_ms >= first) {
            continue;
        }
        // Every tail kind shares the credits bound. Written as "not intro"
        // rather than "is credits" so a kind added later inherits the tail
        // rule instead of silently getting the intro one.
        let in_bounds = if kind == "intro" {
            i128::from(start_ms) * 100 <= i128::from(timeline_ms) * i128::from(INTRO_MAX_START_PCT)
        } else {
            i128::from(start_ms) * 100
                >= i128::from(timeline_ms) * i128::from(CREDITS_MIN_START_PCT)
        };
        if !in_bounds {
            continue;
        }
        // A trailing chapter whose end overruns the declared runtime by a hair
        // is an ordinary MKV/ffprobe artefact — the chapter atom and
        // `format.duration` are computed from different places — not broken
        // metadata. Dropping the marker for it costs the viewer the button
        // entirely, and silently demotes an authored credits chapter to the
        // proportional estimate below, which is a worse marker wearing an
        // "Estimated" badge. Clamp the end to the timeline instead, and drop
        // only an overrun too large to be rounding.
        let (end_ms, end_ticks) = if end_ms > timeline_ms {
            match ms_to_ticks_checked(timeline_ms, timescale) {
                Some(clamped)
                    if end_ms - timeline_ms <= CHAPTER_END_SLACK_MS && clamped > start_ticks =>
                {
                    (timeline_ms, clamped)
                }
                _ => continue,
            }
        } else {
            (end_ms, end_ticks)
        };
        out.push(Marker {
            kind: kind.to_owned(),
            label: label.to_owned(),
            start_ms,
            end_ms,
            start_ticks,
            end_ticks,
            timescale,
            chapter: true,
            provenance: None,
            confidence: None,
            generation: None,
            detector_version: None,
        });
    }

    // No chapter title said "credits" — either because the file has no chapters
    // at all, or because it has them and none is the credits. Both used to take
    // the same blind duration guess, throwing away real boundaries in the
    // chaptered case. Both are inferences, so both stay `chapter:false` and the
    // UI keeps hedging; only the chaptered one gets an exact start.
    let has_credits = out.iter().any(|m| m.kind == "credits");
    if !has_credits {
        if let Some(dur) = duration_ms.filter(|d| *d > 5 * 60_000) {
            // A labelled preview ends the credits; it does not start them.
            //
            // This is the whole reason splitting the two kinds is more than a
            // relabelling. A file whose only tail chapter is "Next Episode
            // Preview" used to satisfy `has_credits` and stop here. Now it does
            // not, and the guess below would otherwise do two wrong things at
            // once: take that preview's own boundary as the exact start of the
            // credits, and run the span to the end of the file — labelling the
            // preview as credits, which is what this change exists to stop.
            //
            // So the credits are inferred over what is left: up to where the
            // preview begins, from the last boundary before it.
            //
            // The same run the emit loop used, and deliberately the same value:
            // one rule decides both which spans become Skip Preview buttons and
            // where the credits stop, so the two can never disagree about what
            // the teaser is. Read off `spans` rather than the emitted markers —
            // a chapter whose end overruns the runtime past the clamp is
            // dropped from `out`, and forgetting it here would not merely lose
            // the Skip Preview button, it would revert `credits_end` to the end
            // of the file and offer the estimate over next week's footage,
            // which is the exact bug this change exists to stop. Only the
            // span's *start* is used, and an overrunning end says nothing about
            // that.
            let preview_start = teaser_start;
            let credits_end = preview_start.unwrap_or(dur);
            let tail = plausible_credits_tail_ms(dur);
            // A final chapter boundary that lands inside a plausible tail is
            // almost certainly where the credits begin, and it is exact where
            // the proportion is not. "Plausible" is that same tail doubled, so
            // an unusually generous credits chapter still qualifies while a
            // last *story* chapter — minutes of runtime, not seconds — does
            // not, and falls back to the estimate rather than opening the
            // button early. The 15s floor keeps a post-credits stinger from
            // becoming the button.
            let boundary = if preview_start.is_some() {
                // Walk back past the preview's own boundary to the one before
                // it: the preview's start is `credits_end`, not a candidate.
                spans
                    .iter()
                    .rev()
                    .find(|span| span.start_ms < credits_end)
                    .copied()
            } else {
                // No preview, so this is unchanged from before this slice.
                // Walking back here would be a silent behaviour change on
                // every ordinary file: a container whose chapters overrun its
                // declared duration used to fall through to the estimate, and
                // a walk-back would newly accept an earlier boundary as exact.
                spans
                    .last()
                    .copied()
                    .filter(|span| span.start_ms <= credits_end)
            }
            .filter(|span| (15_000..=tail * 2).contains(&(credits_end - span.start_ms)));
            let exact_boundary = boundary.and_then(|span| {
                let timescale = common_timebase(span.timescale, 1_000)?;
                let start_ticks = span
                    .start_ticks
                    .checked_mul(i64::from(timescale / span.timescale))?;
                let end_ticks = ms_to_ticks_checked(credits_end, timescale)?;
                (end_ticks > start_ticks).then_some((
                    span.start_ms,
                    start_ticks,
                    end_ticks,
                    timescale,
                ))
            });
            // Without a chapter boundary to anchor on, the start is a
            // proportion of runtime. That is defensible when the credits run to
            // the end of the file — the estimate is bounded by the end, and the
            // worst case is a button that opens slightly early over credits
            // that are really there.
            //
            // It is not defensible when a labelled preview bounds them. The
            // muxer named the preview and did not name the credits, so there is
            // no evidence they are the length this estimate assumes;
            // `credits_end - tail` then lands inside *story*, and an invented
            // "Skip Credits" there seeks a viewer out of the episode. Saying
            // nothing is right.
            //
            // The earlier form of this guard tested the computed start against
            // `credits_end` and could never fire: a preview clears
            // CREDITS_MIN_START_PCT of the runtime, `tail` is at most a
            // fortieth of it or 180s, and the exact branch already filters
            // `start_ms < credits_end`. Every file with a labelled preview and
            // no labelled credits got the invented marker the comment said it
            // was preventing.
            let inferred = match exact_boundary {
                Some(exact) => Some(exact),
                None if preview_start.is_none() => {
                    Some((credits_end - tail, credits_end - tail, credits_end, 1_000))
                }
                None => None,
            };
            let Some((start_ms, start_ticks, end_ticks, timescale)) = inferred else {
                out.sort_by_key(|m| m.start_ms);
                return out;
            };
            out.push(Marker {
                kind: "credits".to_owned(),
                label: "Skip Credits".to_owned(),
                start_ms,
                end_ms: credits_end,
                start_ticks,
                end_ticks,
                timescale,
                chapter: false,
                provenance: None,
                confidence: None,
                generation: None,
                detector_version: None,
            });
        }
    }

    out.sort_by_key(|m| m.start_ms);
    out
}

/// The file's skippable regions, from the chapters captured at scan time.
///
/// This used to run its own `ffprobe -show_chapters` on every single `/decision`
/// — i.e. on every press of Play, against a file that is usually on a NAS, for
/// a fact that only changes when the file does. On a cold attribute cache that
/// is seconds of dead time at the front of the click-to-first-frame path.
///
/// Chapters now come from the scan probe. A file probed before that landed has
/// no `chapters` key at all (a chapterless file has an empty array, which is a
/// different and perfectly good answer), so those get the old live probe
/// exactly once and the result is written back — the next play reads it like
/// any other. A file whose probe never succeeded has no document to graft
/// onto and simply keeps probing live; it has larger problems, and the
/// reanalyze button is the fix for them.
///
/// **It is deliberately NOT bumped for the 2026-08-31 preview split**, and the
/// reason is the one thing about this constant that is easy to get wrong twice
/// — as this branch did, in both directions, before checking.
///
/// It is not a label. `annotation_source_identity` hashes it into the
/// `argv_fingerprint`, and both store backends select the set with
/// `WHERE … AND argv_fingerprint = ?`. So bumping it does not mark old sets
/// stale; it makes them **invisible**. Three consequences follow, and only the
/// first is the intended one:
///
/// 1. every automatic set re-derives on next play and is overwritten, because
///    the `ON CONFLICT … WHERE … argv_fingerprint <> ?` clause now fires;
/// 2. **every manual override is orphaned.** `set_manual_timeline_annotation`
///    keys on this same identity (`http/analysis.rs`), so a viewer's own
///    correction stops being found — silently, with the row still in the
///    table and nothing in the UI to say it was dropped;
/// 3. a queued job still carrying the old version is refused terminally as
///    `pipeline_version_unavailable` rather than producing old output on a new
///    node (`state.rs`).
///
/// Trading (2) for (1) is a bad trade. A stale automatic marker is wrong and
/// visibly wrong and one `POST /api/v1/files/{file}/analysis` fixes it; a
/// silently discarded manual correction is the viewer's own work, and they
/// have no way to tell it happened. So files analysed before this deploy keep
/// their old markers — with a trailing preview still labelled credits — until
/// re-analysed through that endpoint, which is the documented remedy and the
/// only one that respects the manual-wins invariant #700 established.
///
/// Bump it when the *identity* of the analysis genuinely changes and orphaning
/// overrides is the point. A classifier correction is not that.
pub(crate) const CHAPTER_ANNOTATION_VERSION: &str = "chapter-classifier-v1";

pub(crate) fn annotation_source_identity(file: &MediaFile) -> plurx_core::segplan::SourceIdentity {
    plurx_core::segplan::SourceIdentity::new(
        u64::try_from(file.size).unwrap_or_default(),
        file.mtime,
        plurx_core::segplan::argv_fingerprint(&[
            "timeline-annotations".to_owned(),
            CHAPTER_ANNOTATION_VERSION.to_owned(),
        ]),
    )
}

pub(crate) fn annotation_set_from_markers(
    source_identity: plurx_core::segplan::SourceIdentity,
    markers: &[Marker],
) -> plurx_core::segplan::TimelineAnnotationSet {
    use plurx_core::segplan::{
        AnnotationKind, AnnotationProvenance, TimelineAnnotation, TimelineAnnotationSet,
    };

    TimelineAnnotationSet {
        source_identity,
        generation_id: uuid::Uuid::new_v4().to_string(),
        version: 1,
        annotations: markers
            .iter()
            .filter_map(|marker| {
                let kind = match marker.kind.as_str() {
                    "intro" => AnnotationKind::Intro,
                    "recap" => AnnotationKind::Recap,
                    "credits" => AnnotationKind::Credits,
                    "preview" => AnnotationKind::Preview,
                    _ => return None,
                };
                let provenance = if marker.chapter {
                    AnnotationProvenance::Authored
                } else {
                    AnnotationProvenance::Estimated
                };
                Some(TimelineAnnotation {
                    kind,
                    start_ticks: marker.start_ticks,
                    end_ticks: marker.end_ticks,
                    timescale: marker.timescale,
                    start_ms: marker.start_ms,
                    end_ms: marker.end_ms,
                    provenance,
                    confidence_millis: if marker.chapter { 1_000 } else { 250 },
                    detector_version: CHAPTER_ANNOTATION_VERSION.to_owned(),
                    manual_override_revision: None,
                })
            })
            .collect(),
    }
}

fn markers_from_annotation_set(set: plurx_core::segplan::TimelineAnnotationSet) -> Vec<Marker> {
    use plurx_core::segplan::AnnotationProvenance;

    let generation = set.generation_id;
    set.annotations
        .into_iter()
        .map(|annotation| Marker {
            kind: annotation.kind.as_str().to_owned(),
            label: annotation.kind.label().to_owned(),
            start_ms: annotation.start_ms,
            end_ms: annotation.end_ms,
            start_ticks: annotation.start_ticks,
            end_ticks: annotation.end_ticks,
            timescale: annotation.timescale,
            // `chapter` is the compatibility exactness bit for clients that
            // predate provenance. A manual correction is just as exact as an
            // authored chapter and must not be mislabeled as an estimate.
            chapter: matches!(
                annotation.provenance,
                AnnotationProvenance::Authored | AnnotationProvenance::Manual
            ),
            provenance: Some(annotation.provenance.as_str().to_owned()),
            confidence: Some(annotation.confidence_millis),
            generation: Some(generation.clone()),
            detector_version: Some(annotation.detector_version),
        })
        .collect()
}

#[cfg(test)]
struct ChapterProbeFixture {
    pause: std::sync::Arc<tokio::sync::Barrier>,
    timeout: Option<std::time::Duration>,
}

#[cfg(test)]
fn chapter_probe_fixtures(
) -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, ChapterProbeFixture>> {
    static FIXTURES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, ChapterProbeFixture>>,
    > = std::sync::OnceLock::new();
    FIXTURES.get_or_init(Default::default)
}

/// Pause one background chapter probe by its unique fixture path.
#[cfg(test)]
pub(super) fn pause_next_chapter_probe_for_test(
    path: &Path,
    timeout: Option<std::time::Duration>,
) -> std::sync::Arc<tokio::sync::Barrier> {
    let pause = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    chapter_probe_fixtures()
        .lock()
        .expect("chapter probe fixture registry")
        .insert(
            path.to_owned(),
            ChapterProbeFixture {
                pause: std::sync::Arc::clone(&pause),
                timeout,
            },
        );
    pause
}

/// Base sets at this version are published only after a successful chapter
/// read. The source identity stays unchanged so that manual edits still apply.
pub(crate) const CHAPTER_EVIDENCE_VERSION: u32 = 2;

#[derive(Clone, Copy)]
enum PlanningReadPolicy {
    LocalDerivation,
    StoredLocalEvidence,
    StoredSourceEvidence,
}

pub(crate) async fn markers_for(state: &AppState, file: &MediaFile) -> Vec<Marker> {
    markers_for_policy(state, file, PlanningReadPolicy::LocalDerivation).await
}

async fn stored_markers_for_source(state: &AppState, file: &MediaFile) -> Vec<Marker> {
    markers_for_policy(state, file, PlanningReadPolicy::StoredSourceEvidence).await
}

async fn markers_for_policy(
    state: &AppState,
    file: &MediaFile,
    policy: PlanningReadPolicy,
) -> Vec<Marker> {
    let identity = annotation_source_identity(file);
    let (set, verified) = match state
        .store
        .timeline_annotation_set_with_evidence(file.id, &identity)
        .await
    {
        Ok(Some((set, verified))) => (Some(set), verified),
        Ok(None) => (None, false),
        Err(error) => {
            // Without the composed read, we cannot know whether an automatic
            // boundary would contravene a manual correction.
            tracing::warn!(file_id = file.id, %error, "could not read timeline annotations");
            return Vec::new();
        }
    };
    if verified {
        return set.map(markers_from_annotation_set).unwrap_or_default();
    }
    if let Some(chapters) = stored_chapters(state, file).await {
        match set {
            Some(set) if chapters.is_empty() => return markers_from_annotation_set(set),
            Some(set) => {
                // A later scan can record named chapters without replacing an
                // old fallback set. Use that new evidence and keep manual
                // markers authoritative for their own kinds.
                let mut markers = markers_from_chapters(&chapters, file.duration_ms);
                let manual = manual_markers(Some(set));
                markers
                    .retain(|marker| !manual.iter().any(|override_| override_.kind == marker.kind));
                markers.extend(manual);
                markers.sort_by_key(|marker| marker.start_ms);
                return markers;
            }
            None => return markers_from_chapters(&chapters, file.duration_ms),
        }
    }

    // Old estimate-only (or empty) sets can be either a genuine chapterless
    // result or a failed probe. Keep the row until a fenced successful read
    // can publish evidence, and serve any manual correction in the meantime.
    if matches!(policy, PlanningReadPolicy::LocalDerivation)
        && file.duration_ms.is_some_and(|duration| duration > 0)
    {
        state.jobs.request_playback_chapters(file);
    }
    manual_markers(set)
}

fn manual_markers(set: Option<plurx_core::segplan::TimelineAnnotationSet>) -> Vec<Marker> {
    set.map(markers_from_annotation_set)
        .unwrap_or_default()
        .into_iter()
        .filter(|marker| marker.provenance.as_deref() == Some("manual"))
        .collect()
}

/// A stored empty chapter array is evidence. A missing, malformed or stale
/// probe document leaves chapters unknown.
async fn stored_chapters(state: &AppState, file: &MediaFile) -> Option<Vec<serde_json::Value>> {
    let raw = state
        .store
        .get_file_probe_chapters_json(file.id, file.size, file.mtime)
        .await
        .ok()
        .flatten()?;
    bounded_chapter_array(&raw).ok()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ChapterProbeFailure {
    Failed,
    Timeout,
    Cancelled,
}

const MAX_CHAPTER_PROBE_BYTES: usize = 256 * 1_024;
const MAX_PROBED_CHAPTERS: usize = 256;

#[cfg(test)]
pub(crate) fn bounded_stored_chapters(
    raw: &str,
) -> Result<Option<Vec<serde_json::Value>>, ChapterProbeFailure> {
    let probe: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| ChapterProbeFailure::Failed)?;
    let Some(chapters) = probe.get("chapters").and_then(|value| value.as_array()) else {
        return Ok(None);
    };
    if chapters.len() > MAX_PROBED_CHAPTERS
        || serde_json::to_vec(chapters)
            .map_err(|_| ChapterProbeFailure::Failed)?
            .len()
            > MAX_CHAPTER_PROBE_BYTES
    {
        return Err(ChapterProbeFailure::Failed);
    }
    Ok(Some(chapters.clone()))
}

pub(crate) fn bounded_chapter_array(
    raw: &str,
) -> Result<Vec<serde_json::Value>, ChapterProbeFailure> {
    if raw.len() > MAX_CHAPTER_PROBE_BYTES {
        return Err(ChapterProbeFailure::Failed);
    }
    let chapters: Vec<serde_json::Value> =
        serde_json::from_str(raw).map_err(|_| ChapterProbeFailure::Failed)?;
    if chapters.len() > MAX_PROBED_CHAPTERS {
        return Err(ChapterProbeFailure::Failed);
    }
    Ok(chapters)
}

pub(crate) async fn probe_chapters_until(
    #[cfg(test)] path: &Path,
    source: &std::fs::File,
    cancel: &tokio_util::sync::CancellationToken,
    timeout: std::time::Duration,
) -> Result<Vec<serde_json::Value>, ChapterProbeFailure> {
    #[cfg(test)]
    let fixture = chapter_probe_fixtures()
        .lock()
        .expect("chapter probe fixture registry")
        .remove(path);
    #[cfg(test)]
    let timeout = fixture
        .as_ref()
        .and_then(|fixture| fixture.timeout)
        .unwrap_or(timeout);
    let deadline = tokio::time::Instant::now() + timeout;
    #[cfg(test)]
    if let Some(fixture) = fixture {
        tokio::select! {
            () = async {
                fixture.pause.wait().await;
                fixture.pause.wait().await;
            } => {},
            () = cancel.cancelled() => return Err(ChapterProbeFailure::Cancelled),
            () = tokio::time::sleep_until(deadline) => return Err(ChapterProbeFailure::Timeout),
        }
    }

    #[cfg(windows)]
    let input =
        crate::ffmpeg::windows_source_path(source).map_err(|_| ChapterProbeFailure::Failed)?;
    #[cfg(unix)]
    let input = Path::new("/dev/fd/3");
    let mut command = tokio::process::Command::new(ffprobe_bin());
    #[cfg(unix)]
    crate::ffmpeg::inherit_file_descriptors(&mut command, &[(source, 3)]);
    command
        .args([
            "-v",
            "error",
            "-print_format",
            "json",
            "-show_chapters",
            "-i",
        ])
        .arg(input.as_os_str())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    crate::ffmpeg::verify_windows_source_path(source, &input)
        .map_err(|_| ChapterProbeFailure::Failed)?;
    let (mut child, _child_job) = crate::process_control::spawn_job_owned(
        &mut command,
        crate::process_control::ChildWork::realtime("chapter list probe"),
    )
    .map_err(|_| ChapterProbeFailure::Failed)?;
    let stdout = child.stdout.take().ok_or(ChapterProbeFailure::Failed)?;
    let mut bytes = Vec::new();
    let read_result = tokio::select! {
        read = async {
            stdout.take((MAX_CHAPTER_PROBE_BYTES + 1) as u64)
                .read_to_end(&mut bytes).await.map_err(|_| ChapterProbeFailure::Failed)?;
            if bytes.len() > MAX_CHAPTER_PROBE_BYTES {
                return Err(ChapterProbeFailure::Failed);
            }
            let status = child.wait().await.map_err(|_| ChapterProbeFailure::Failed)?;
            if !status.success() {
                return Err(ChapterProbeFailure::Failed);
            }
            Ok(())
        } => read,
        () = cancel.cancelled() => Err(ChapterProbeFailure::Cancelled),
        () = tokio::time::sleep_until(deadline) => Err(ChapterProbeFailure::Timeout),
    };
    if let Err(failure) = read_result {
        let _ = child.kill().await;
        let _ = child.wait().await;
        return Err(failure);
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| ChapterProbeFailure::Failed)?;
    let chapters = value
        .get("chapters")
        .and_then(|chapters| chapters.as_array())
        .cloned()
        .ok_or(ChapterProbeFailure::Failed)?;
    if chapters.len() > MAX_PROBED_CHAPTERS {
        return Err(ChapterProbeFailure::Failed);
    }
    Ok(chapters)
}

/// GET /api/v1/files/:id/decision — players send `?vcodec=…&vmaxheight=…&
/// acodec=…&container=…&hdr=…&force=…&audio=…&subtitle=…` (runtime
/// capabilities + request-local track/quality choices); native clients still
/// pass `?profile=`. `subtitle=-1` explicitly selects Off.
/// The body of `POST /api/v1/files/:id/decision`.
///
/// The same question the GET asks, with the capabilities as a document
/// instead of a growing bag of query keys. `force`, `audio` and `subtitle`
/// stay where they are — they are request-local choices, not capabilities —
/// and may still ride the query string.
#[derive(Deserialize)]
pub struct DecisionBody {
    pub caps: playback::DeviceCaps,
}

/// Validate the additive packaging claim before any caller can fall through
/// to a legacy trust path or allocate playback work.
pub(crate) fn validate_device_caps(caps: &playback::DeviceCaps) -> Result<(), ApiError> {
    if let Some(contract) = caps.decoder_compaction.as_deref() {
        if contract != playback::DECODER_COMPACTION_CONTRACT
            || caps.v != playback::DeviceCaps::VERSION
        {
            return Err(ApiError::typed(
                StatusCode::BAD_REQUEST,
                "invalid_capabilities",
                "unsupported decoder compaction contract",
            ));
        }
        if caps.video.len() > playback::MAX_CLIENT_DECODER_ENTRIES {
            return Err(ApiError::typed_detail(
                StatusCode::BAD_REQUEST,
                "invalid_capabilities",
                "compacted decoder evidence exceeds its negotiated bound",
                serde_json::json!({"clause": "video_entries", "observed": caps.video.len(), "limit": playback::MAX_CLIENT_DECODER_ENTRIES}),
            ));
        }
    }

    if let Err(message) = caps.validate_audio_sinks() {
        return Err(ApiError::typed(
            StatusCode::BAD_REQUEST,
            "invalid_capabilities",
            message,
        ));
    }
    if let Err(message) = caps.validate_progressive_hevc_sample_entries() {
        return Err(ApiError::typed(
            StatusCode::BAD_REQUEST,
            "invalid_capabilities",
            message,
        ));
    }
    if caps.progressive_hevc_sample_entries.is_some() && caps.v != playback::DeviceCaps::VERSION {
        return Err(ApiError::typed(
            StatusCode::BAD_REQUEST,
            "invalid_capabilities",
            "progressive_hevc_sample_entries requires capabilities document version 2",
        ));
    }
    Ok(())
}

/// POST /api/v1/files/:id/decision — the same verdict, from a capabilities
/// document.
///
/// Refuses an unknown document version outright rather than guessing at it. A
/// client that sends `v: 3` knows something this server does not, and reading
/// its fields as if they meant what v2's mean is how a device ends up handed
/// a stream it never claimed.
pub async fn decision_post(
    auth: AuthUser,
    state: State<AppState>,
    path: AxPath<i64>,
    Query(q): Query<Caps>,
    headers: HeaderMap,
    remote: super::network::RemoteAddress,
    Json(body): Json<DecisionBody>,
) -> Result<Json<DecisionResponse>, ApiError> {
    decision(
        auth,
        state,
        path,
        Query(decision_document(q, body)?),
        headers,
        remote,
    )
    .await
}

fn decision_document(mut q: Caps, body: DecisionBody) -> Result<Caps, ApiError> {
    validate_device_caps(&body.caps)?;
    if body.caps.v != playback::DeviceCaps::VERSION {
        return Err(ApiError::BadRequest(format!(
            "capabilities document version {} is not understood by this server (expected {})",
            body.caps.v,
            playback::DeviceCaps::VERSION
        )));
    }
    q.caps_v2 = Some(body.caps);
    Ok(q)
}

/// Detail preparation may plan from stored evidence before a source owner is
/// admitted. A separate route keeps older servers from running Play's probes.
pub async fn startup_decision_post(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Query(q): Query<Caps>,
    headers: HeaderMap,
    super::network::RemoteAddress(remote): super::network::RemoteAddress,
    Json(body): Json<DecisionBody>,
) -> Result<Json<DecisionResponse>, ApiError> {
    local_decision(
        &state,
        &user,
        id,
        decision_document(q, body)?,
        &headers,
        remote,
        PlanningReadPolicy::StoredLocalEvidence,
    )
    .await
}

/// `POST /api/v1/files/{id}/picture`: the item window's Picture row for the
/// device whose capabilities are in the body (`super::picture`). Planned from
/// stored evidence like `hls/startup-decision`, with no network prior, so
/// opening an item never launches a probe; Play's own `/decision` and shared
/// decisions carry no Picture row.
pub async fn picture_post(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Query(q): Query<Caps>,
    Json(body): Json<DecisionBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let caps = decision_document(q, body)?;
    let device = caps.caps_v2.clone();
    let file = load_file(&state, id).await?;
    let answer = decision_for_file(
        &state,
        file.clone(),
        caps,
        None,
        Some(&user),
        (None, None),
        PlanningReadPolicy::StoredLocalEvidence,
    )
    .await?;
    let probe_json = state.store.get_file_probe_json(id).await?;
    let picture = super::picture::picture_for_decision(
        &state,
        &file,
        &answer.decision,
        device.as_ref(),
        probe_json.as_deref(),
    )
    .await;
    Ok(Json(serde_json::json!({"file_id": id, "picture": picture})))
}

/// Legacy priors have neither completed-body nor candidate-recipe provenance.
/// Only legacy policy may read them; catalog negotiation itself is not proof.
pub(super) fn prior_for_candidate_policy(
    prior: Option<&plurx_core::domain::NetworkPrior>,
    candidate_policy: bool,
) -> Option<&plurx_core::domain::NetworkPrior> {
    if candidate_policy {
        None
    } else {
        prior
    }
}

pub async fn decision(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Query(q): Query<Caps>,
    headers: HeaderMap,
    super::network::RemoteAddress(remote): super::network::RemoteAddress,
) -> Result<Json<DecisionResponse>, ApiError> {
    local_decision(
        &state,
        &user,
        id,
        q,
        &headers,
        remote,
        PlanningReadPolicy::LocalDerivation,
    )
    .await
}

async fn local_decision(
    state: &AppState,
    user: &plurx_core::domain::User,
    id: i64,
    q: Caps,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
    policy: PlanningReadPolicy,
) -> Result<Json<DecisionResponse>, ApiError> {
    let mut identity = super::network::identity(headers, remote);
    if let Some(ref mut id) = identity {
        id.user_id = Some(user.id);
        id.credential_generation = Some(plurx_core::domain::CredentialGeneration::derive(
            user.id,
            user.created_at,
            &user.password_hash,
        ));
    }
    let network_prior =
        super::network::stored_prior(state.store.as_ref(), identity.as_ref()).await?;
    let file = load_file(state, id).await?;
    decision_for_file(
        state,
        file,
        q,
        network_prior,
        Some(user),
        (
            identity.as_ref(),
            super::hls::link_receipts::requested_receipt(headers),
        ),
        policy,
    )
    .await
    .map(Json)
}

/// The actual engine for both local and authorized Source media. Source callers
/// never supply a local account or its node-local network prior.
pub(super) async fn decision_for_source_file(
    state: &AppState,
    file: MediaFile,
    q: Caps,
) -> Result<DecisionResponse, ApiError> {
    // Source Start prepares a missing non-Dolby HEVC index under its owned
    // admission. Keep the common capability plan: an absent index does not
    // require video encoding or an HDR10 encoder for HDR10 copy delivery.
    let mut result = decision_for_file(
        state,
        file,
        q,
        None,
        None,
        (None, None),
        PlanningReadPolicy::StoredSourceEvidence,
    )
    .await?;
    // The Source export envelope is a closed protocol on older peers.
    for track in &mut result.subtitles {
        track.ai = false;
    }
    Ok(result)
}

async fn decision_for_file(
    state: &AppState,
    mut file: MediaFile,
    q: Caps,
    network_prior: Option<plurx_core::domain::NetworkPrior>,
    user: Option<&plurx_core::domain::User>,
    link_evidence: (Option<&crate::telemetry::NetworkIdentity>, Option<&str>),
    marker_policy: PlanningReadPolicy,
) -> Result<DecisionResponse, ApiError> {
    let (identity, incumbent_receipt) = link_evidence;
    let id = file.id;
    // Older builds stored this against the file. A fresh playback must never
    // inherit that historical value; its client starts at zero and carries
    // any adjustment on each stream request for this one playback only.
    file.audio_offset_ms = q.audio_offset_ms.unwrap_or(0).clamp(-15_000, 15_000);
    // Never hand back a play URL for a file that isn't on disk — the client
    // would open a player that can never load (the unmounted-share case).
    // Cached briefly: on a cold NAS this stat is remote I/O sitting between
    // the click and the answer, for a fact that rarely changes. Presence is
    // cached, absence never is, and the open that follows stays authoritative.
    if !state.availability.is_present(id, &file.path).await {
        return Err(ApiError::Conflict(
            "this media file is missing on the server — its library path may be \
             unmounted, moved, or renamed"
                .into(),
        ));
    }

    // Select tracks before evaluating compatibility. The container's default
    // audio is only a fallback; the execution plan must describe the codec
    // selected by the same language policy exposed to the clients below.
    let prefs = crate::ai_subtitles::preferences::playback(state, user).await;
    let prefer_original = prefers_original_audio(&file.audio_streams);
    let policy_audio = policy_audio_index(&file, &prefs);
    let selected_audio = effective_audio_selection(&file, q.audio, policy_audio)?;
    let selection_requested = q.audio.is_some() || q.subtitle.is_some();
    // One read, two answers. `overlay_served` is this process: can a PGS track
    // be delivered as `pgs-v1` here at all. `pgs_overlay` narrows that by the
    // caller's own claim: will THIS client paint one. Reading the switch twice
    // would let it flip between the two inside a single request.
    //
    // The switch alone used to answer both, which made `/decision` issue a
    // plan the caller could not execute: a browser — which has no PGS
    // renderer at all — was offered a PGS default, told the delivery needed
    // no burn, and had to override the server's plan locally to get a picture.
    // The narrowed answer governs the two claims a client acts on: it is not
    // offered the track as a default, and it IS told that selecting it burns
    // the video. The `overlay` field on the track itself deliberately keeps
    // the wider answer; see the comment where `sub_tracks` is called.
    let overlay_served = state.pgs_overlay_enabled().await?;
    let pgs_overlay = overlay_for_caller(overlay_served, q.caps_v2.as_ref());
    let container_default_audio = container_default_audio_index(&file.audio_streams);
    // The policy subtitle is chosen against the plan, so the plan has to exist
    // first — and the audio rules are what the subtitle rules read, so the
    // audio pick has to come first in turn. `set_selected_audio_default`
    // rewrites the container flags for the compatibility evaluation, so the
    // second selection runs on the streams as the container described them;
    // otherwise the two calls could disagree about the audio language and
    // therefore about whether `Auto` wants full subtitles at all.
    let container_audio_streams = file.audio_streams.clone();
    set_selected_audio_default(&mut file.audio_streams, selected_audio);
    let decision_now_ms = crate::media_sessions::unix_ms();
    // The decoder geometry is measured from the stored probe, read only when
    // the document carries a width or cadence limit for it to answer.
    let geometry = if caps_limit_geometry(q.caps_v2.as_ref()) {
        state.transcode.quality_source_facts(&file).await
    } else {
        None
    };
    let mut decision = capability_verdict(
        &file,
        &q,
        render_caps(state).await,
        decision_now_ms,
        geometry.as_ref(),
    );

    // The grade of the plan **with no subtitle burn**. Read here, before
    // `apply_selected_subtitle` can rewrite it, because both users below are
    // asking what adding a burn would cost — and a plan that is already SDR
    // because of the burn answers that question with its own effect.
    let base_delivered_range = decision.delivered_dynamic_range;
    let base_is_hdr = plurx_core::playback::burn_would_discard_hdr(base_delivered_range, true);
    // A default nobody asked for must be one the viewer can actually see on
    // *this* delivery. The clients already refuse to auto-start a burn for a
    // non-forced track; saying it here is what stops the server proposing one
    // in the first place, so all four parties agree.
    let policy_subtitle = plurx_core::tracks::select_tracks_with(
        &container_audio_streams,
        &file.subtitle_streams,
        prefer_original,
        &prefs,
        |track| {
            plurx_core::tracks::deliverable_as_default(
                &track.codec,
                track.forced,
                pgs_overlay,
                base_is_hdr,
            )
        },
    )
    .subtitle_index;
    let selected_subtitle = effective_subtitle_selection(&file, q.subtitle, policy_subtitle)?;
    let selected_subtitle_requires_burn =
        subtitle_requires_burn_in(&file, selected_subtitle, pgs_overlay);
    let subtitle_burn_in_blocked_by_hdr = plurx_core::playback::burn_would_discard_hdr(
        base_delivered_range,
        selected_subtitle_requires_burn,
    );
    // Only an explicit subtitle choice may change the delivery verdict. An
    // audio-only request still echoes the effective policy subtitle below,
    // but delivery does not burn that track unless the caller chose it.
    if q.subtitle.is_some() {
        apply_selected_subtitle(
            &mut decision,
            &file,
            selected_subtitle,
            selected_subtitle_requires_burn,
            base_delivered_range,
        );
    }
    // Likewise, only an explicit `audio=` may change the transport: criterion 4
    // pins the unselected response byte-for-byte, so a *policy* default that
    // differs from the container default still reports direct play here. That
    // remaining gap is recorded on #265 rather than closed silently under a
    // criterion that forbids it.
    let requested_audio = q.audio.and(selected_audio);
    apply_unselectable_direct_audio(
        &mut decision,
        &file,
        requested_audio,
        container_default_audio,
    );
    let processed_hdr10 = apply_processed_hdr10(
        &mut decision,
        &file,
        q.caps_v2.as_ref(),
        plurx_core::store::stored_switch(
            state
                .applied
                .setting(plurx_core::store::keys::DV_HDR_PROCESSING)
                .await?
                .as_deref(),
            false,
        ),
    );
    // Subtitle burn and an explicit non-default track can change the method
    // after the pure decision ran. Resolve audio again against that final
    // method. The legacy bool intentionally keeps its old compatibility
    // meaning until M2 moves every create path to the richer contract.
    decision.delivered_audio =
        playback::resolve_audio_for_method(&file, &q.profile(decision_now_ms), decision.method);
    // Only a copy needs the census; an encode never carries the source's
    // parameter sets, and a direct play serves them untouched.
    let local_derivation = matches!(marker_policy, PlanningReadPolicy::LocalDerivation);
    let probe_json = if local_derivation && decision.method == playback::PlaybackMethod::Remux {
        crate::hevc_census::probe_json_for_copy(state.store.as_ref(), &file).await?
    } else {
        // Source planning must not mutate its revision witness or launch an
        // anonymous census. Actual Source preparation owns physical work.
        state.store.get_file_probe_json(id).await?
    };
    // Local planning (derived or from this node's stored evidence) asks this
    // node's FFmpeg. Source planning uses the node's boot-measured `dovi_rpu`
    // — the value the strip decision above was made from and Source
    // preparation cuts with — so a Dolby Vision copy indexed locally is the
    // one it finds.
    let have_dovi = if matches!(marker_policy, PlanningReadPolicy::StoredSourceEvidence) {
        state.system.dovi_rpu
    } else {
        crate::ffmpeg::has_dovi_rpu().await
    };
    let vod_video = plurx_core::transcode::CopyVideoOptions::from_probe(
        &file,
        probe_json.as_deref(),
        have_dovi,
        decision.preserve_dolby_vision,
    )
    .with_dolby_vision_conversion(decision.convert_dolby_vision);
    let vod_identity = crate::fragindex::identity_for(&file, vod_video);
    let vod_indexed = state
        .store
        .fragment_index(id, &vod_identity)
        .await?
        .is_some();
    let requires_hls = processed_hdr10
        || remux_requires_hls(
            &file,
            &decision,
            q.caps_v2.as_ref(),
            vod_video.promotes_parameter_sets(),
        )?;

    let hls_copy_scope = (decision.method != playback::PlaybackMethod::Transcode).then_some((
        decision.preserve_dolby_vision,
        decision.convert_dolby_vision,
    ));
    let hls_audio_claim = q
        .caps_v2
        .as_ref()
        .map(|caps| {
            super::hls::muxed_catalog_audio_claim(
                &file,
                caps,
                selected_audio,
                file.audio_offset_ms,
                caps.plays_split_av(),
                hls_copy_scope,
                // The preview knows neither the quality mode nor a muxed
                // retry, so it asks for the automatic default start: the
                // case that can still be native FEL. Clients that omit the
                // transport here may still send `native` at create, so an
                // unknown transport previews as native and only
                // under-promises a source-audio copy.
                crate::transcode::native_fel_eligible(
                    caps,
                    Some(q.transport.as_deref().unwrap_or("native")),
                    true,
                    caps.plays_split_av(),
                ),
            )
        })
        .transpose()
        .map_err(|error| ApiError::BadRequest(error.to_owned()))?
        .flatten();
    if requires_hls {
        if let Some(claim) = hls_audio_claim
            .as_ref()
            .filter(|claim| claim.muxed_copy.is_some())
        {
            decision.delivered_audio = plurx_core::playback::audio::resolve_program_audio(
                &file.audio_streams,
                selected_audio
                    .and_then(|index| {
                        file.audio_streams
                            .iter()
                            .find(|stream| stream.index == index)
                    })
                    .or_else(|| file.audio_streams.first()),
                &claim.profile(),
                claim.muxed_copy_route(),
                file.audio_offset_ms,
            );
            decision.transcode_audio = decision.delivered_audio.transcodes();
        }
    }

    let caps_v2_version = q.caps_v2.as_ref().map(|caps| caps.v);
    let caps_v2_transports = q.caps_v2.as_ref().map(|caps| caps.transports.as_slice());
    let caps_v2_dv_transport = q
        .caps_v2
        .as_ref()
        .and_then(|caps| caps.dv_transport.as_deref());
    let caps_v2_dv_profiles = q
        .caps_v2
        .as_ref()
        .map(|caps| {
            caps.video
                .iter()
                .flat_map(|video| video.dv_profiles.iter().copied())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    tracing::info!(
        user_id = user.map(|user| user.id),
        username = user.map(|user| user.username.as_str()),
        file_id = id,
        client = q.client.as_deref().unwrap_or("unknown"),
        device = q.device.as_deref().unwrap_or("unknown"),
        vcodec = q.vcodec.as_deref().unwrap_or(""),
        vmaxheight = q.vmaxheight.as_deref().unwrap_or(""),
        acodec = q.acodec.as_deref().unwrap_or(""),
        container = q.container.as_deref().unwrap_or(""),
        hdr = q.hdr.unwrap_or_default(),
        dv = q.dv.unwrap_or_default(),
        dvprofile = q.dvprofile.as_deref().unwrap_or(""),
        dvhls = q.dvhls.unwrap_or_default(),
        hdr10t = q.hdr10t.unwrap_or_default(),
        capver = q.capver.as_deref().unwrap_or(""),
        hdrtypes = q.hdrtypes.as_deref().unwrap_or(""),
        dvdecoders = q.dvdecoders.as_deref().unwrap_or(""),
        dvraw = q.dvraw.as_deref().unwrap_or(""),
        dvstatus = q.dvstatus.as_deref().unwrap_or(""),
        caps_v2_version,
        caps_v2_transports = ?caps_v2_transports,
        caps_v2_dv_transport = caps_v2_dv_transport.unwrap_or(""),
        caps_v2_dv_profiles = ?caps_v2_dv_profiles,
        force = q.force.as_deref().unwrap_or("auto"),
        audio = selected_audio,
        subtitle = selected_subtitle,
        subtitle_requires_burn_in = selected_subtitle_requires_burn,
        subtitle_burn_in_blocked_by_hdr,
        source_hdr = file.hdr.as_deref().unwrap_or("sdr"),
        source_hdr_format = file.hdr_format.as_deref().unwrap_or(""),
        method = ?decision.method,
        delivered_dynamic_range = decision.delivered_dynamic_range,
        delivered_dolby_vision_profile = decision.delivered_dolby_vision_profile,
        preserve_dolby_vision = decision.preserve_dolby_vision,
        convert_dolby_vision = decision.convert_dolby_vision,
        requires_hls,
        reasons = ?decision.reasons,
        "playback capability decision"
    );

    let (play_url, delivery) = delivery_plan(id, &decision, requested_audio, requires_hls);
    // Only a remux has a transport choice to make. Direct play is already a
    // range-served file, which is the case Chrome buffers *well* — it was the
    // control in §4.3bis, at 10.8 s against the progressive path's 2.2 — and a
    // transcode is HLS already.
    let prefer_segmented = if decision.method == playback::PlaybackMethod::Remux {
        playback::prefer_segmented(file.bitrate)
    } else {
        None
    };
    let markers = match marker_policy {
        PlanningReadPolicy::LocalDerivation => markers_for(state, &file).await,
        PlanningReadPolicy::StoredLocalEvidence | PlanningReadPolicy::StoredSourceEvidence => {
            stored_markers_for_source(state, &file).await
        }
    };

    // DTO defaults and the verdict now come from the same selection above.
    let audio = audio_tracks(&file);
    // Deliberately the server's switch, not the narrowed answer. `overlay`
    // describes the track and this process — "could this be delivered as
    // pgs-v1 here" — and it is the only surface that answers it. A client
    // that did not claim the protocol simply does not read the field, while
    // an operator checking the Developer switch, or a client on an older
    // build, has nowhere else to look. What that client must not be told is
    // that the delivery needs no burn, and that is `subtitle_requires_burn_in`
    // and `subtitle_route`, both of which stay narrowed.
    let mut subtitles = sub_tracks(&file, overlay_served);
    for s in &mut subtitles {
        s.default = selected_subtitle == Some(s.index);
    }

    // No "watching now" from here. Deciding how a file would be delivered is
    // not watching it: a stream that never started had still announced itself
    // to Trakt, and a third-party call belongs nowhere near the click path.
    // The media endpoints announce it once delivery is actually happening.

    let mut measured_candidate_outputs = None;
    // One advisory deadline for every link-evidence read this decision makes
    // (measured costs, recorded negatives, the live incumbent proof), taken
    // once the catalogue itself is in hand so its enumeration cannot spend
    // it. Missing evidence is Unknown; it never refuses the decision.
    let mut advisory = None;
    let stored_local_evidence = matches!(marker_policy, PlanningReadPolicy::StoredLocalEvidence);
    let quality_candidates = if let Some(caps) = q.caps_v2.as_ref() {
        let request = crate::media_pool::QualityCatalogRequest {
            audio_claim: hls_audio_claim,
            audio_delivery: None,
            copy_contract: None,
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            caps: caps.clone(),
            audio_index: selected_audio,
            audio_offset_ms: file.audio_offset_ms,
            subtitle_burn: selected_subtitle.filter(|_| selected_subtitle_requires_burn),
            presentation: crate::transcode::Presentation::Vod,
        };
        let accepted = if stored_local_evidence {
            state
                .media_pool
                .stored_quality_catalog(state, &request)
                .await
                .candidates
        } else {
            state
                .media_pool
                .quality_candidates(state, request.clone())
                .await
        };
        // Costs are advisory, but their source/settings must be the exact
        // accepted local row. Acquisition and projection share one deadline.
        if !stored_local_evidence {
            let deadline = *advisory.insert(super::hls::link_receipts::advisory_deadline());
            measured_candidate_outputs = tokio::time::timeout_at(deadline, async {
                let planning = state
                    .store
                    .playback_planning_snapshot(file.id, &crate::transcode::QUALITY_PLANNING_KEYS)
                    .await
                    .ok()??;
                let binding = crate::media_pool::PlanningBinding::from_snapshot(&planning);
                if planning.file.id != file.id
                    || planning.file.size != file.size
                    || planning.file.mtime != file.mtime
                    || !accepted.iter().any(|entry| {
                        entry.node_id == state.node_id && entry.binding.as_ref() == Some(&binding)
                    })
                {
                    return None;
                }
                let local: Vec<_> = accepted
                    .iter()
                    .filter(|entry| {
                        entry.node_id == state.node_id && entry.binding.as_ref() == Some(&binding)
                    })
                    .cloned()
                    .collect();
                super::hls::link_receipts::measured_outputs(
                    state,
                    &file,
                    &request,
                    &local,
                    Some(&planning),
                    deadline,
                )
                .await
            })
            .await
            .ok()
            .flatten();
        }

        Some(plurx_core::playback::candidate::unique_public_candidates(
            accepted
                .into_iter()
                .filter(|entry| !entry.candidate.processed_dv || entry.dispatch_supported)
                .map(|entry| entry.candidate),
        ))
    } else {
        None
    };
    // Keep the public menu/explicit choices. This narrows only this warm Auto
    // advisory selection, never the feature switch or a manual request.
    let selection_candidates = if stored_local_evidence {
        quality_candidates.clone()
    } else if q.force.as_deref().unwrap_or("auto") == "auto" {
        if let Some(catalog) = quality_candidates.as_ref() {
            let advisory = advisory.unwrap_or_else(super::hls::link_receipts::advisory_deadline);
            // One source fence for every advisory read of this Decision, as
            // a create gets; and one live positive proof, taken in
            // `decision_catalog` and reused by the warm-Auto narrowing below.
            super::hls::link_receipts::with_decision_source_link(async {
                let (catalog, positive) = super::hls::candidate_recovery::decision_catalog(
                    state,
                    identity,
                    &file,
                    incumbent_receipt,
                    catalog.clone(),
                    advisory,
                )
                .await;
                let catalog = super::hls::link_receipts::filter_catalog(
                    state, identity, &file, catalog, advisory,
                )
                .await;
                // Cold start only: with an incumbent receipt the live transfer
                // below is fresher evidence than a stored verdict.
                let catalog = if incumbent_receipt.is_none() {
                    super::hls::link_receipts::link_starved_catalog(
                        network_prior.as_ref(),
                        catalog,
                        crate::media_sessions::unix_ms(),
                    )
                } else {
                    catalog
                };
                Some(super::hls::link_receipts::positive_catalog_with_proof(
                    positive.as_ref(),
                    catalog,
                    measured_candidate_outputs.as_deref(),
                ))
            })
            .await
        } else {
            None
        }
    } else {
        quality_candidates.clone()
    };
    // A negotiated catalog cannot reinterpret coarse legacy supply history
    // as completed-transfer evidence for its candidate recipes.
    let candidate_prior =
        prior_for_candidate_policy(network_prior.as_ref(), quality_candidates.is_some());
    let fallback_height = state
        .transcode
        .auto_height_for_request(Some(&file), candidate_prior, q.hdr10t == Some(1))
        .await;
    let display_aspect = state.transcode.quality_display_aspect(&file).await;
    let quality_candidate_id = selection_candidates.as_ref().and_then(|catalog| {
        decision_quality_candidate_id(
            catalog,
            decision.method == playback::PlaybackMethod::Transcode,
            display_aspect,
            q.caps_v2.as_ref().and_then(|caps| {
                caps.display
                    .as_ref()
                    .and_then(|display| display.presentation_target)
            }),
            fallback_height,
        )
    });
    Ok(DecisionResponse {
        enhancement: direct_enhancement(
            &file,
            &decision,
            &delivery,
            Some(
                &plurx_core::playback::enhancement::TitleScanFacts::from_probe(
                    probe_json.as_deref(),
                ),
            ),
        ),
        display_aware_auto_protocol: Some("route-v1".to_owned()),
        quality_candidate_id,
        quality_candidates,
        measured_candidate_outputs,
        file_id: id,
        vod_indexed,
        source: source_summary(&file, probe_json.as_deref()),
        sent_stream: direct_sent_stream(id, &delivery),
        decision,
        play_url,
        delivery,
        audio,
        subtitles,
        selection: selection_requested.then_some(DecisionSelection {
            audio_index: selected_audio,
            subtitle_index: selected_subtitle,
            subtitle_requires_burn_in: selected_subtitle_requires_burn,
            subtitle_burn_in_blocked_by_hdr,
            subtitle_route: subtitle_route(&file, selected_subtitle, pgs_overlay),
        }),
        markers,
        audio_offset_ms: file.audio_offset_ms,
        declared_offset_ms: declared_av_offset(state, id).await,
        ladder: crate::transcode::ladder(file.height),
        prior_kbps: candidate_prior.and_then(|prior| prior.sustained_kbps),
        prefer_segmented,
    })
}

/// Direct play's description: the original file, sent unchanged. Every other
/// delivery waits for the session that will describe it.
pub(crate) fn direct_sent_stream(
    file_id: i64,
    delivery: &DeliveryPlan,
) -> Option<plurx_core::playback::sent_stream::SentStream> {
    matches!(delivery, DeliveryPlan::Direct { .. })
        .then(|| plurx_core::playback::sent_stream::SentStream::direct_file(file_id))
}

/// The container's own per-stream start-time story: audio start minus video
/// start, in ms, from the scan-time ffprobe JSON. Display-only — a *declared*
/// offset is usually correct sync (ffmpeg honors it), so it's never
/// auto-applied; it's shown in the player's sync menu as a diagnostic.
async fn declared_av_offset(state: &AppState, file_id: i64) -> Option<i64> {
    let raw = state
        .store
        .get_file_probe_json(file_id)
        .await
        .ok()
        .flatten()?;
    let probe: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let streams = probe.get("streams")?.as_array()?;
    let start_of = |kind: &str| -> Option<f64> {
        streams
            .iter()
            .find(|s| s.get("codec_type").and_then(|v| v.as_str()) == Some(kind))
            .and_then(|s| s.get("start_time"))
            .and_then(|v| v.as_str())
            .and_then(|v| v.parse::<f64>().ok())
    };
    let (v, a) = (start_of("video")?, start_of("audio")?);
    let ms = ((a - v) * 1000.0).round() as i64;
    (ms != 0).then_some(ms)
}

#[derive(Deserialize)]
pub struct AudioOffsetRequest {
    pub offset_ms: i64,
}

/// Deprecated compatibility endpoint. Audio sync is now session-scoped and
/// supplied on stream/session creation, so this validates and echoes an old
/// client's value without persisting it to the file or affecting future plays.
pub async fn set_audio_offset(
    _user: AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(req): Json<AudioOffsetRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    if state.store.get_file(id).await?.is_none() {
        return Err(ApiError::NotFound("file"));
    }
    // ±15s covers any real-world desync; beyond that it's a different problem.
    let offset = req.offset_ms.clamp(-15_000, 15_000);
    Ok(Json(serde_json::json!({ "audio_offset_ms": offset })))
}

/// GET /api/v1/files/:id/subs/{index}.vtt — subtitle stream `index` as
/// WebVTT, for a native `<track>`. Auth is by `?token=` (a `<track>` element
/// can't set headers). Text subs only; a bitmap sub (PGS/VobSub) can't
/// become VTT and returns 415.
///
/// Cached (review §3.3). Extraction used to run ffmpeg over the whole source
/// — a full read of a 60 GB remux across the NAS — on *every* request, and a
/// player fetches the track on every playback of the same film. The cache
/// key is (file id, stream index, size, mtime): a replaced or re-muxed file
/// changes its fingerprint and misses, and the stale entry ages out of the
/// cap. A miss also stops buffering the whole track in memory: ffmpeg writes
/// the file itself, to a temp name renamed into place once whole — two
/// racing misses write identical bytes, and the loser's rename is a no-op
/// worth nothing to fight over.
/// A viewer turned this text track on and the player is waiting for it
/// (plan P-02 §3.2.2).
pub(crate) const SUBTITLE_TRACK_FOR_A_VIEWER: crate::process_control::ChildWork =
    crate::process_control::ChildWork::realtime("subtitle track a viewer turned on");

pub async fn subtitles_vtt(
    _user: AuthUser,
    State(state): State<AppState>,
    AxPath((id, subtitle)): AxPath<(i64, String)>,
    Query(query): Query<SubtitleVttQuery>,
) -> Result<Response, ApiError> {
    if subtitle == "stored.vtt" {
        if query.revision.is_some() {
            return Err(ApiError::BadRequest(
                "a stored subtitle ID cannot be combined with a readiness revision".into(),
            ));
        }
        // Select and read from one source-revision snapshot. A publication or
        // deletion may have moved this track since the viewer chose it.
        let file = load_file(&state, id).await?;
        let index = query
            .track_id
            .as_deref()
            .and_then(|id| crate::ai_subtitles::routes::stored_track(&file, id))
            .ok_or(ApiError::NotFound("subtitle track"))?;
        return subtitle_vtt_for_file_revision(&state, &file, index, None).await;
    }
    let index = subtitle
        .strip_suffix(".vtt")
        .unwrap_or(&subtitle)
        .parse::<i64>()
        .map_err(|_| ApiError::NotFound("subtitle track"))?;
    let file = load_file(&state, id).await?;
    subtitle_vtt_for_file_revision(&state, &file, index, query.revision.as_deref()).await
}

/// An optional readiness revision asks for already-published bytes only.
#[derive(Default, Deserialize)]
pub struct SubtitleVttQuery {
    pub revision: Option<String>,
    pub track_id: Option<String>,
}

/// One text track of an already-resolved file as WebVTT. Local callers resolve
/// the file by ID after login; the shared Source resolves it only after its
/// grant/item/file/revision witness.
pub(crate) async fn subtitle_vtt_for_file_revision(
    state: &AppState,
    file: &MediaFile,
    index: i64,
    revision: Option<&str>,
) -> Result<Response, ApiError> {
    let id = file.id;
    let stream = file
        .subtitle_streams
        .get(index as usize)
        .ok_or(ApiError::NotFound("subtitle track"))?;
    match subtitle_kind(&stream.codec) {
        SubtitleKind::NativeText | SubtitleKind::Text | SubtitleKind::StyledText => {}
        SubtitleKind::Pgs | SubtitleKind::Bitmap => {
            return Err(ApiError::BadRequest(
                "this is a bitmap subtitle (PGS/VobSub/DVB) and can't be shown as text; \
                 it can only be burned in during transcode"
                    .into(),
            ));
        }
        SubtitleKind::Undeliverable => {
            return Err(ApiError::BadRequest(format!(
                "this subtitle ({}) can't be shown: this server has no decoder for it",
                stream.codec
            )));
        }
    }

    if let Some(revision) = revision {
        if revision.len() > 192 {
            return Err(ApiError::BadRequest("invalid subtitle revision".into()));
        }
        let cached = crate::subtitles::read_cached_revision(
            &state.subs_dir,
            file,
            index,
            revision,
            Some(&state.subtitle_source_access()),
        )
        .await
        .map_err(|_| ApiError::Internal("subtitle cache read failed".into()))?;
        return Ok(match cached {
            Some((bytes, complete)) => {
                let mut response = vtt_response(
                    crate::ai_subtitles::timing::shifted(state, file, index, bytes).await?,
                );
                response.headers_mut().insert(
                    HeaderName::from_static("x-plurx-subtitle-complete"),
                    HeaderValue::from_static(if complete { "true" } else { "false" }),
                );
                response
            }
            None => (
                StatusCode::NO_CONTENT,
                [(header::CACHE_CONTROL, "no-store")],
            )
                .into_response(),
        });
    }

    let bytes = crate::subtitles::ensure_vtt_bytes_with_store(
        &state.subs_dir,
        file,
        index,
        &state.subtitle_source_access(),
        SUBTITLE_TRACK_FOR_A_VIEWER,
    )
    .await
    .map_err(|why| {
        // Keep the endpoint's existing diagnostic while sharing the
        // extraction/cache implementation with text subtitle burns.
        tracing::warn!(file_id = id, index, "subtitle extraction failed: {why}");
        ApiError::Internal("subtitle extraction failed".into())
    })?;
    Ok(vtt_response(
        crate::ai_subtitles::timing::shifted(state, file, index, bytes).await?,
    ))
}

fn vtt_response(bytes: Vec<u8>) -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/vtt; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

/// What a direct play may say about itself. Additive and optional: every
/// client that exists today sends none of it and is served exactly as before.
#[derive(Deserialize)]
pub struct DirectQuery {
    /// The player's own stream id, spelled the same as `/stream.mp4`'s so a
    /// client learns one name. It groups the *range storm* — a seeking browser
    /// makes dozens of 206 requests for one film, and without an id from the
    /// player they are grouped by file instead, which merges two simultaneous
    /// plays of one title by one person into one row. Merging is the safe
    /// error; the other direction puts phantom viewers on the activity page.
    pub stream: Option<String>,
    /// Digest of the native source generation paired with a speaker render.
    pub speaker_source: Option<String>,
}

/// GET /api/v1/files/:id/download — download the original file without treating the transfer as playback.
/// Authentication and range handling are identical to the direct media route.
pub async fn download(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let file = load_file(&state, id).await?;
    let mut response =
        serve_authorized_file_range(&state, user.id, &file, &headers, &method).await?;
    response.headers_mut().insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    Ok(response)
}

/// GET /api/v1/files/:id/direct — raw file with HTTP range support.
pub async fn direct(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Query(q): Query<DirectQuery>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    // A GET the server could not serve at all is a refused start (C-08 M5
    // row 4); a HEAD carries no media and is not a start.
    let refused = |state: &AppState, error: &ApiError| {
        if method == Method::GET {
            state.start_attempts.refused(
                user.id,
                id,
                Some("direct_play"),
                error.code(),
                std::time::Instant::now(),
            );
        }
    };
    let file = match load_file(&state, id).await {
        Ok(file) => file,
        Err(error) => {
            refused(&state, &error);
            return Err(error);
        }
    };
    // An administrator's Activity Stop ends this player and refuses the
    // range requests its retry logic sends after it (`DirectPlays::stop`).
    let player = crate::delivery::Key::new(user.id, id, q.stream.as_deref());
    if method == Method::GET && !state.direct_plays.admits(&player) {
        return Err(playback_stopped_error());
    }
    let served = serve_bound_file_range(
        &state,
        DirectRangeAuthority {
            user_id: user.id,
            file_id: file.id,
            grant_id: None,
        },
        &file,
        &headers,
        &method,
        q.speaker_source.as_deref(),
    )
    .await;
    let mut body_stop = None;
    match &served {
        // Bytes are going out: this is the moment playback is real. Every
        // request in the storm reports, and the registry collapses them — the
        // repetition is what keeps a live viewer listed, since a direct play
        // has no session to end and a closed tab announces nothing.
        Ok(response) if method == Method::GET && response.status().is_success() => {
            body_stop = state.direct_plays.body_stop(&player);
            if body_stop.is_none() {
                // Stopped while this range was being opened.
                return Err(playback_stopped_error());
            }
            crate::playstart::note_request_started(
                &state,
                user.id,
                &user.username,
                id,
                crate::delivery::Method::Direct,
                q.stream.as_deref(),
                crate::playstart::request_client_build(&headers),
                crate::delivery::client_label(&headers),
            )
        }
        // HEAD and rejected ranges carry no media and are not playback.
        Ok(_) => {}
        // The open failed, so whatever the availability cache believes is
        // wrong — the unmounted-share case, arriving as it actually arrives.
        Err(error) => {
            state.availability.forget(id);
            refused(&state, error);
        }
    }
    if method == Method::GET {
        served
            .map(count_direct_play_bytes)
            .map(|response| match body_stop {
                Some(stop) => end_body_on_stop(response, stop),
                None => response,
            })
    } else {
        served
    }
}

/// The refusal a stopped player's next request receives. 410: this playback
/// is gone, and a client must not retry its way back into it.
pub(crate) fn playback_stopped_error() -> ApiError {
    ApiError::typed(
        StatusCode::GONE,
        "playback_stopped",
        "An administrator stopped this playback.",
    )
}

/// End a media body when an administrator stops its player. The body stops
/// short of its `Content-Length`, so the connection is closed as incomplete
/// and the player sees its stream end rather than a quiet pause.
pub(crate) fn end_body_on_stop(
    response: Response,
    stop: std::sync::Arc<tokio_util::sync::CancellationToken>,
) -> Response {
    use futures_util::StreamExt;
    response.map(|body| {
        Body::from_stream(
            body.into_data_stream()
                .take_until(Box::pin(async move { stop.cancelled().await })),
        )
    })
}

/// Credit a direct play's body to `plurx_delivered_bytes_total
/// {method="direct_play"}` as each chunk is handed to the connection.
///
/// A direct play has no session and no meter, so this is its only count. The
/// body was already a stream with its length in `Content-Length`, so wrapping
/// it loses no size hint the connection was using. A body that is not a
/// success (a 416, say) carries no media and is left alone.
fn count_direct_play_bytes(response: Response) -> Response {
    use futures_util::TryStreamExt;
    if !response.status().is_success() {
        return response;
    }
    response.map(|body| {
        Body::from_stream(body.into_data_stream().inspect_ok(|chunk| {
            crate::telemetry::record_delivered_bytes("direct_play", chunk.len() as u64);
        }))
    })
}

/// GET /api/v1/files/:id/content — original bytes for a text book.
///
/// Separate from `direct` because opening an EPUB/PDF is not timed playback:
/// it must not announce a viewer, scrobble, or manufacture audio progress.
pub async fn book_content(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    serve_book_content(&state, user.id, id, &method, &headers).await
}

pub(super) async fn serve_book_content(
    state: &AppState,
    authenticated_user_id: i64,
    id: i64,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    serve_bound_book_content(
        state,
        DirectRangeAuthority {
            user_id: authenticated_user_id,
            file_id: id,
            grant_id: None,
        },
        id,
        method,
        headers,
    )
    .await
}

pub(super) async fn serve_verified_grant_book_content(
    state: &AppState,
    verified_grant_id: uuid::Uuid,
    user_id: i64,
    id: i64,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    serve_bound_book_content(
        state,
        DirectRangeAuthority {
            user_id,
            file_id: id,
            grant_id: Some(verified_grant_id),
        },
        id,
        method,
        headers,
    )
    .await
}

async fn serve_bound_book_content(
    state: &AppState,
    authority: DirectRangeAuthority,
    id: i64,
    method: &Method,
    headers: &HeaderMap,
) -> Result<Response, ApiError> {
    let file = load_file(state, id).await?;
    let item = state
        .store
        .get_item(file.item_id)
        .await?
        .ok_or(ApiError::NotFound("item"))?;
    if item.kind != ItemKind::Book {
        return Err(ApiError::NotFound("book content"));
    }
    let mut response =
        serve_bound_file_range(state, authority, &file, headers, method, None).await?;
    if response.status().is_success() {
        let name = file
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("book");
        let safe_name = name.replace(['\\', '"', '\r', '\n'], "_");
        if let Ok(disposition) = HeaderValue::from_str(&format!("inline; filename=\"{safe_name}\""))
        {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, disposition);
        }
    }
    Ok(response)
}

// The caps fields are inlined (not `#[serde(flatten)]`ed) because axum's
// urlencoded Query decoder doesn't support flatten.
#[derive(Deserialize)]
pub struct StreamQuery {
    /// Start offset in seconds (used for resume; remux fast-seeks the input).
    pub start: Option<f64>,
    /// Which audio stream to map (`a:{audio}`). An explicit viewer choice wins;
    /// when omitted, the same language policy as `/decision` supplies it.
    pub audio: Option<i64>,
    // Same runtime-caps fields as `/decision`, so the remux copies the audio
    // when the browser can play it (vs. re-encoding to AAC needlessly).
    pub client: Option<String>,
    pub device: Option<String>,
    pub profile: Option<String>,
    pub vcodec: Option<String>,
    pub vmaxheight: Option<String>,
    pub acodec: Option<String>,
    #[serde(default, deserialize_with = "deserialize_audio_channels")]
    pub achannels: Option<u8>,
    pub container: Option<String>,
    pub maxheight: Option<i64>,
    pub hdr: Option<u8>,
    /// `1` when this client decodes Dolby Vision (Safari does; Chrome does
    /// not, at any profile). Absent means no — an old client that never sends
    /// it is exactly one that has not been taught to ask.
    pub dv: Option<u8>,
    pub dvprofile: Option<String>,
    pub dvhls: Option<u8>,
    /// `1` when this client decodes HEVC Main10 and presents it as PQ at
    /// `maxheight` on the display attached right now. Absent or `0` means NOT
    /// PROVEN, so the server tone-maps. Carried here as well as on
    /// `/decision` so a progressive remux's verdict is built from the same
    /// capabilities the decision was.
    pub hdr10t: Option<u8>,
    pub force: Option<String>,
    /// The player's own stream id, so it can ask `/stream/:id/status` how this
    /// remux is doing. Optional: an old client, curl, or an AirPlay target
    /// just gets an untracked stream.
    pub stream: Option<String>,
    /// Manual A/V correction for this playback only (positive delays audio).
    pub audio_offset_ms: Option<i64>,
}

/// The track a progressive remux must carry. This is intentionally the same
/// rule used by `/decision` and HLS sessions: older clients are allowed to omit
/// `audio`, but that must never mean "ffmpeg's first stream" when the UI's
/// server-selected default is a different language.
fn remux_audio_index(
    audio: &[plurx_core::domain::AudioStream],
    audio_override: Option<i64>,
    prefs: &plurx_core::tracks::LangPrefs,
) -> i64 {
    if let Some(index) = audio_override.filter(|index| *index >= 0) {
        return index;
    }
    plurx_core::tracks::select_tracks(audio, &[], prefers_original_audio(audio), prefs)
        .audio_index
        .unwrap_or(0)
        .max(0)
}

/// Make the compatibility verdict inspect the track playback will actually
/// carry. The scan-time default belongs to the container, but the server's
/// language policy (or an explicit viewer choice) may select a different
/// codec. Leaving the old default in place lets a supported E-AC-3 track make
/// an unsupported preferred TrueHD track look copyable, and the failed MP4
/// remux then pushes an otherwise compatible HDR picture into the SDR rescue.
fn set_selected_audio_default(
    audio: &mut [plurx_core::domain::AudioStream],
    selected: Option<i64>,
) {
    let Some(selected) =
        selected.filter(|selected| audio.iter().any(|track| track.index == *selected))
    else {
        return;
    };
    for track in audio {
        track.default = track.index == selected;
    }
}

impl StreamQuery {
    fn caps(&self) -> Caps {
        Caps {
            client: self.client.clone(),
            device: self.device.clone(),
            profile: self.profile.clone(),
            vcodec: self.vcodec.clone(),
            vmaxheight: self.vmaxheight.clone(),
            acodec: self.acodec.clone(),
            achannels: self.achannels,
            container: self.container.clone(),
            maxheight: self.maxheight,
            hdr: self.hdr,
            dv: self.dv,
            dvprofile: self.dvprofile.clone(),
            dvhls: self.dvhls,
            hdr10t: self.hdr10t,
            capver: None,
            hdrtypes: None,
            dvdecoders: None,
            dvraw: None,
            dvstatus: None,
            force: self.force.clone(),
            transport: None,
            audio: None,
            audio_offset_ms: None,
            subtitle: None,
            caps_v2: None,
        }
    }
}

/// GET /api/v1/files/:id/stream.mp4 — fragmented-MP4 remux, optional start.
pub async fn stream_mp4(
    auth: AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    headers: HeaderMap,
    query: Query<StreamQuery>,
) -> Result<Response, ApiError> {
    let (user_id, start_attempts) = (auth.0.id, std::sync::Arc::clone(&state.start_attempts));
    let client_build = crate::playstart::request_client_build(&headers);
    let client = crate::delivery::client_label(&headers);
    let served = serve_stream_mp4(
        auth,
        State(state),
        AxPath(id),
        query,
        (client_build, client),
    )
    .await;
    // A start request the server refused (C-08 M5 row 4).
    if let Err(error) = &served {
        start_attempts.refused(
            user_id,
            id,
            Some("remux"),
            error.code(),
            std::time::Instant::now(),
        );
    }
    served
}

async fn serve_stream_mp4(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Query(q): Query<StreamQuery>,
    (client_build, client): (String, Option<&'static str>),
) -> Result<Response, ApiError> {
    let mut file = load_file(&state, id).await?;
    file.audio_offset_ms = if file.audio_streams.is_empty() {
        0
    } else {
        q.audio_offset_ms.unwrap_or(0).clamp(-15_000, 15_000)
    };
    let prefs = state.transcode.lang_prefs().await;
    let audio = remux_audio_index(&file.audio_streams, q.audio, &prefs);
    set_selected_audio_default(&mut file.audio_streams, Some(audio));
    let caps = q.caps();
    let node = render_caps(&state).await;
    let requested = caps.decide(&file, &node, crate::media_sessions::unix_ms());
    let served = caps.decide(
        &file,
        &render_caps_with_conversion_transport(node, false),
        crate::media_sessions::unix_ms(),
    );
    if served.method == playback::PlaybackMethod::Transcode {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "unsupported_progressive_delivery",
            "this source cannot be made compatible by the progressive copy endpoint; use the planned HLS session",
        ));
    }
    #[cfg(target_os = "linux")]
    let protection = ProtectedOriginalWork::try_acquire(&state)?;
    #[cfg(target_os = "linux")]
    let probe_json = {
        let keeper: std::sync::Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> =
            protection.clone();
        let store = state.store.clone();
        let census_file = file.clone();
        // The caller may abandon its response while the original census
        // is still joining its helpers. The admitted task retains the lane.
        tokio::spawn(async move {
            plurx_core::process::bounded::with_original_work_keeper(
                keeper,
                crate::hevc_census::probe_json_for_copy(store.as_ref(), &census_file),
            )
            .await
        })
        .await
        .map_err(|error| ApiError::Internal(format!("progressive census worker: {error}")))??
    };
    #[cfg(not(target_os = "linux"))]
    let probe_json = crate::hevc_census::probe_json_for_copy(state.store.as_ref(), &file).await?;
    let promote_hevc_parameter_sets =
        plurx_core::transcode::hevc_parameter_set_promotion_required(&file, probe_json.as_deref());
    // A progressive copy has no header proof either, so it keeps every HEVC
    // source's in-band parameter sets, like the rolling copy.
    let retain_hevc_parameter_sets = matches!(file.video_codec.as_deref(), Some("hevc" | "h265"));
    // Copy HEVC gets an `hvc1` tag so Safari's <video> accepts the fMP4 (an
    // `hev1`-tagged MKV copy otherwise plays audio-only / black in Safari).
    let hevc = matches!(file.video_codec.as_deref(), Some("hevc" | "h265"));
    let output_sample_entry = progressive_hevc_output_tag(
        &file,
        served.preserve_dolby_vision,
        promote_hevc_parameter_sets,
    );
    let preserved_dv_muxer_strict =
        file.hdr.as_deref() == Some("dolby_vision") && served.preserve_dolby_vision;
    let strips_dolby_vision =
        file.hdr.as_deref() == Some("dolby_vision") && !served.preserve_dolby_vision;
    tracing::info!(
        user_id = user.id,
        file_id = id,
        requested_preserve_dolby_vision = requested.preserve_dolby_vision,
        requested_convert_dolby_vision = requested.convert_dolby_vision,
        served_preserve_dolby_vision = served.preserve_dolby_vision,
        served_convert_dolby_vision = served.convert_dolby_vision,
        served_dynamic_range = served.delivered_dynamic_range,
        served_dolby_vision_profile = served.delivered_dolby_vision_profile,
        selected_transport = "progressive",
        output_sample_entry = output_sample_entry.unwrap_or("not_hevc"),
        promote_hevc_parameter_sets,
        retain_hevc_parameter_sets,
        preserved_dv_muxer_strict,
        strips_dolby_vision,
        dovi_rpu_filter_available = state.system.dovi_rpu,
        narrowing_reason = if requested.convert_dolby_vision {
            "progressive_has_no_profile_7_conversion_producer"
        } else {
            "none"
        },
        "progressive delivery narrowed requested playback policy"
    );
    crate::playstart::note_request_started(
        &state,
        user.id,
        &user.username,
        id,
        crate::delivery::Method::Remux,
        q.stream.as_deref(),
        client_build,
        client,
    );
    let readrate = readrate_setting(&state).await;
    // A remux copies the video untouched, so the wire and the source read both
    // have to carry the file's own bitrate, sustained, for its whole length.
    // Say up front whether that is even possible on this storage. A source the
    // box cannot read fast enough reaches the viewer as a *stall*, which is
    // indistinguishable at the client from a slow encoder or a slow link — and
    // sends everyone to look at the two halves that are working.
    log_source_headroom(&state, &file, readrate).await;
    // Register before spawning so the player's first status poll — which it
    // makes as soon as the overlay opens, possibly before a frame lands — finds
    // the stream rather than a 404 it would have to distinguish from a
    // finished one.
    //
    // Registration is unconditional now, where it used to happen only for a
    // client that supplied an id. The id still decides whether *status* is
    // reachable — a server-minted one is never guessed, so nothing can ask
    // after it — but the registry is also what the activity page lists, and a
    // remux that skipped it was a viewer nobody could see. The Android client
    // sends no `stream=` on `/stream.mp4` at all.
    let sid = q
        .stream
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| format!("srv-{}", uuid::Uuid::new_v4()));
    // A seek or retry of a stream an administrator stopped re-opens under the
    // same id; it must not quietly resume (`Streams::stop`).
    if !state.streams.admits(&sid, user.id) {
        return Err(playback_stopped_error());
    }
    let tracked = Some(state.streams.register(
        &sid,
        user.id,
        (&user.username, client),
        id,
        file.item_id,
        readrate,
    ));
    let audio_delivery = (caps.achannels.is_some()
        || caps
            .caps_v2
            .as_ref()
            .is_some_and(|caps| !caps.audio_sinks.is_empty()))
    .then_some(&served.delivered_audio);
    if let Some((stream, _)) = tracked.as_ref() {
        stream.describe(progressive_sent_stream(
            &sid,
            &file,
            (
                served.delivered_dynamic_range,
                served.delivered_dolby_vision_profile,
            ),
            audio_delivery,
            served.transcode_audio,
            audio,
        ));
    }
    #[cfg(windows)]
    let source = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .map_err(ApiError::Internal)?;
    #[cfg(windows)]
    let remux_path =
        crate::ffmpeg::windows_source_path(&source.handle).map_err(ApiError::Internal)?;
    #[cfg(not(windows))]
    let remux_path = file.path.clone();
    remux(RemuxSpec {
        source_request: state.transcode.foreground_source_request(
            &file,
            &format!("progressive-{}", file.id),
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
        ),
        audio_delivery,
        path: &remux_path,
        #[cfg(windows)]
        source: &source.handle,
        start: q.start,
        transcode_audio: served.transcode_audio,
        audio_index: audio,
        // Zeroed for a file with no audio track: the correction becomes an
        // `-af` when audio is transcoded, and a filter with no stream to
        // attach to is a hard ffmpeg error where the old optional map was
        // inert.
        audio_offset_ms: file.audio_offset_ms,
        hevc,
        media: &file,
        // The probed capability, like the decision above — not the version
        // line parsed a second time somewhere else.
        have_dovi_bsf: state.system.dovi_rpu,
        preserve_dolby_vision: served.preserve_dolby_vision,
        promote_hevc_parameter_sets,
        retain_hevc_parameter_sets,
        runtime_cache: &state.runtime_cache_dir,
        readrate,
        tracked,
        serving: state.cluster.subscribe_authority(),
        #[cfg(target_os = "linux")]
        protection,
    })
    .await
}

/// Log what this file's storage can deliver against what the file needs.
///
/// Emitted once per remux start rather than sampled during one: the numbers
/// come from the last storage measurement an admin asked for (none until
/// then, and then this says nothing), so repeating them per chunk would add
/// noise without adding a measurement. `warn` only when the margin is genuinely
/// thin, because a line that fires on every healthy 4K start is one people
/// filter out before it ever matters.
async fn log_source_headroom(state: &AppState, file: &MediaFile, readrate: f64) {
    let (Some(bitrate), storage) = (file.bitrate, state.storage.read().await) else {
        return;
    };
    let bitrate = bitrate as f64;
    let Some(mount) = storage.for_path(std::path::Path::new(&file.path)) else {
        return;
    };
    let Some(headroom) = mount.realtime_multiple(bitrate) else {
        return;
    };
    // Under 1x the source cannot be read as fast as it must be played, and no
    // client buffer, encoder setting or pacing value can rescue that. Under
    // the configured readrate it can still play, but it can never build the
    // reserve that absorbs a hiccup — which is the shape of a stream that
    // works until the moment anything else touches the same link.
    if headroom < 1.2 {
        tracing::warn!(
            file = %file.path.display(),
            source_mbps = bitrate / 1e6,
            storage_mbps = mount.read_bps.unwrap_or_default() / 1e6,
            headroom = headroom,
            "remux source is at or beyond what its storage can read — this will stall"
        );
    } else if headroom < readrate {
        tracing::info!(
            file = %file.path.display(),
            source_mbps = bitrate / 1e6,
            storage_mbps = mount.read_bps.unwrap_or_default() / 1e6,
            headroom = headroom,
            readrate = readrate,
            "remux cannot reach the configured pace from this storage — it will run at the storage's rate and build no reserve"
        );
    }
}

/// GET /api/v1/stream/:id/status — how a progressive remux is doing.
///
/// The HLS paths answer this from the transcode session; a progressive stream
/// is not a session (see [`crate::progressive`]), so it answers from its own
/// registry. Same shape of question, same reason for asking.
pub async fn stream_status(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<String>,
) -> Result<Json<crate::progressive::StreamInfo>, ApiError> {
    state
        .streams
        .status(&id, user.id)
        .map(Json)
        .ok_or(ApiError::NotFound("stream"))
}

// --- direct-play range serving ---------------------------------------------

/// Parse byte ranges without conflating absence with invalid/unsatisfiable
/// demand. RFC 9110 permits a response with one requested satisfiable range;
/// validate the complete bounded list before choosing its first usable member.
fn parse_range(headers: &HeaderMap, len: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(value) = headers.get(header::RANGE) else {
        return Ok(None);
    };
    // These raw-file routes do not publish a strong representation validator.
    // An If-Range precondition therefore cannot authorize a partial response.
    if headers.contains_key(header::IF_RANGE) {
        return Ok(None);
    }
    let raw = value.to_str().map_err(|_| ())?;
    let (unit, spec) = raw.split_once('=').ok_or(())?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return Ok(None); // An origin must ignore an unknown range unit.
    }
    if headers.get_all(header::RANGE).iter().count() != 1 {
        return Err(());
    }
    let mut chosen = None;
    let mut empty_suffix = false;
    let mut members = 0;
    for member in spec.split(',').filter(|member| !member.trim().is_empty()) {
        members += 1;
        if members > 16 {
            return Err(());
        }
        let (start, end) = member.trim().split_once('-').ok_or(())?;
        let range = if start.is_empty() {
            let suffix = range_decimal(end)?;
            // A nonzero suffix is satisfiable even for an empty file
            // (RFC 9110 §14.1.2). Ignore Range rather than inventing -1.
            empty_suffix |= suffix > 0 && len == 0;
            (suffix > 0 && len > 0).then(|| (len.saturating_sub(suffix), len - 1))
        } else {
            let first = range_decimal(start)?;
            let last = if end.is_empty() {
                u64::MAX
            } else {
                let last = range_decimal(end)?;
                // Validate original decimal order before saturating to a
                // machine offset: two huge numbers can both become MAX.
                let first_digits = start.trim_start_matches('0');
                let last_digits = end.trim_start_matches('0');
                if (first_digits.len(), first_digits) > (last_digits.len(), last_digits) {
                    return Err(());
                }
                last
            };
            (first < len).then(|| (first, last.min(len - 1)))
        };
        if chosen.is_none() {
            chosen = range;
        }
    }
    if empty_suffix {
        Ok(None)
    } else {
        chosen.map(Some).ok_or(())
    }
}

/// Decimal positions may exceed machine integers. Saturation keeps their
/// ordering against every representable file length without overflow or
/// treating a huge suffix/end as an absent request.
fn range_decimal(value: &str) -> Result<u64, ()> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    Ok(value.bytes().fold(0_u64, |number, digit| {
        number
            .saturating_mul(10)
            .saturating_add(u64::from(digit - b'0'))
    }))
}

/// The byte answer one raw-file request receives. Local direct play and the
/// shared Source direct lane derive it from the same inputs with the same
/// function, so their 200/206/416 and If-Range behaviour cannot drift.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileRangePlan {
    /// The whole representation (also every HEAD and every ignored Range).
    Full,
    /// One satisfiable inclusive byte range.
    Partial { start: u64, end: u64 },
    /// A Range this file cannot satisfy (416).
    Unsatisfiable,
}

/// Plan a raw-file response. HEAD never ranges; an If-Range precondition
/// cannot authorize a partial response because these routes publish no
/// strong validator, so the Range is ignored and the whole file is sent.
pub(crate) fn plan_file_range(headers: &HeaderMap, method: &Method, len: u64) -> FileRangePlan {
    if method != Method::GET {
        return FileRangePlan::Full;
    }
    match parse_range(headers, len) {
        Err(()) => FileRangePlan::Unsatisfiable,
        Ok(Some((start, end))) => FileRangePlan::Partial { start, end },
        Ok(None) => FileRangePlan::Full,
    }
}

/// The exact status and header set a planned raw-file response carries.
/// Shared by Local direct play and the Source direct lane.
pub(crate) fn file_range_head(
    plan: FileRangePlan,
    len: u64,
    ctype: &str,
) -> (StatusCode, Vec<(header::HeaderName, String)>) {
    match plan {
        FileRangePlan::Unsatisfiable => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            vec![
                (header::CONTENT_RANGE, format!("bytes */{len}")),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (header::CONTENT_LENGTH, "0".to_owned()),
            ],
        ),
        FileRangePlan::Partial { start, end } => (
            StatusCode::PARTIAL_CONTENT,
            vec![
                (header::CONTENT_TYPE, ctype.to_owned()),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (header::CONTENT_LENGTH, (end - start + 1).to_string()),
                (header::CONTENT_RANGE, format!("bytes {start}-{end}/{len}")),
            ],
        ),
        FileRangePlan::Full => (
            StatusCode::OK,
            vec![
                (header::CONTENT_TYPE, ctype.to_owned()),
                (header::ACCEPT_RANGES, "bytes".to_owned()),
                (header::CONTENT_LENGTH, len.to_string()),
            ],
        ),
    }
}

/// The media type a raw-file response names for `path`.
pub(crate) fn file_content_type(path: &Path) -> &'static str {
    content_type(path)
}

/// Serve an authenticated local file through its original admitted native
/// owner. The ordinary scanner row supplies the bounded plan; the first
/// admitted open records the actual file identity. The response owns one
/// body guard, and a registered manager task retires that same core owner
/// after this Body and its last charged Bytes aliases are gone.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
struct DirectRangeAuthority {
    user_id: i64,
    file_id: i64,
    grant_id: Option<uuid::Uuid>,
}

pub(crate) async fn serve_authorized_file_range(
    state: &AppState,
    authenticated_user_id: i64,
    file: &MediaFile,
    headers: &HeaderMap,
    method: &Method,
) -> Result<Response, ApiError> {
    serve_bound_file_range(
        state,
        DirectRangeAuthority {
            user_id: authenticated_user_id,
            file_id: file.id,
            grant_id: None,
        },
        file,
        headers,
        method,
        None,
    )
    .await
}

async fn serve_bound_file_range(
    state: &AppState,
    authority: DirectRangeAuthority,
    file: &MediaFile,
    headers: &HeaderMap,
    method: &Method,
    speaker_source: Option<&str>,
) -> Result<Response, ApiError> {
    #[cfg(not(target_os = "linux"))]
    {
        let _ = authority;
        if speaker_source.is_some() {
            return Err(ApiError::Conflict(
                "speaker Atmos source pin unavailable".into(),
            ));
        }
        return serve_original_file_range(state, file, headers, method).await;
    }
    #[cfg(target_os = "linux")]
    {
        use plurx_core::adaptive_resources::runtime::direct_source::DirectSourceBinding;
        let binding = match authority.grant_id {
            Some(verified_grant_id) => DirectSourceBinding::FileGrant {
                verified_grant_id,
                user_id: authority.user_id,
                file_id: authority.file_id,
            },
            None => DirectSourceBinding::Local {
                authenticated_user_id: authority.user_id,
                file_id: authority.file_id,
            },
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
        let opened = state
            .transcode
            .open_local_direct(state, binding, file, deadline)
            .await
            .map_err(|error| match error {
                crate::transcode::local_direct::LocalDirectFailure::LengthMismatch => {
                    ApiError::NotFound("file on disk")
                }
                crate::transcode::local_direct::LocalDirectFailure::NotFound => {
                    ApiError::NotFound("file on disk")
                }
                crate::transcode::local_direct::LocalDirectFailure::Unavailable => {
                    ApiError::ServiceUnavailable("direct source unavailable".into())
                }
            })?;
        let crate::transcode::local_direct::LocalDirectOpen {
            owner,
            guard,
            length,
        } = opened;
        if let Some(expected) = speaker_source {
            let current = owner
                .object_version()
                .map_err(|_| ApiError::Conflict("speaker Atmos source changed".into()))?;
            if super::playback_handoffs::speaker_atmos_source_key(&current) != expected {
                return Err(ApiError::Conflict("speaker Atmos source changed".into()));
            }
        }
        let plan = plan_file_range(headers, method, length);
        let region = match plan {
            FileRangePlan::Partial { start, end } if *method == Method::GET => {
                Some((start, end - start + 1))
            }
            FileRangePlan::Full if *method == Method::GET && length > 0 => Some((0, length)),
            _ => None,
        };
        let body = match region {
            Some((start, range_length)) => {
                let request = state.transcode.foreground_source_request(
                    file,
                    &format!("original-range-{}", file.id),
                    uuid::Uuid::new_v4(),
                    plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
                );
                let transfer = if let Some(request) = request {
                    let version = owner.object_version().map_err(|error| {
                        crate::transcode::local_direct::direct_refused(
                            "object_version",
                            &error.to_string(),
                            crate::transcode::local_direct::LocalDirectFailure::Unavailable,
                        );
                        ApiError::ServiceUnavailable("direct source identity unavailable".into())
                    })?;
                    Some(
                        crate::source_custody::DirectTransfer::start(
                            request,
                            &version,
                            start,
                            range_length,
                        )
                        .await
                        .map_err(ApiError::Internal)?,
                    )
                } else {
                    None
                };
                let read = owner.begin_body().map_err(|error| {
                    crate::transcode::local_direct::direct_refused(
                        "begin_body",
                        &error.to_string(),
                        crate::transcode::local_direct::LocalDirectFailure::Unavailable,
                    );
                    ApiError::ServiceUnavailable("direct source unavailable".into())
                })?;
                local_admitted_body(owner, read, guard, start, range_length, transfer)
            }
            _ => {
                drop((owner, guard));
                Body::empty()
            }
        };
        let (status, fields) = file_range_head(plan, length, content_type(&file.path));
        let mut response = (status, body).into_response();
        for (name, value) in fields {
            response.headers_mut().insert(
                name,
                HeaderValue::from_str(&value).map_err(|e| ApiError::Internal(e.to_string()))?,
            );
        }
        Ok(response)
    }
}

#[cfg(target_os = "linux")]
fn local_admitted_body(
    owner: std::sync::Arc<
        plurx_core::adaptive_resources::runtime::direct_source::DirectSourceOwner,
    >,
    read: plurx_core::adaptive_resources::runtime::direct_source::DirectSourceBody,
    guard: crate::transcode::local_direct::LocalDirectGuard,
    start: u64,
    length: u64,
    transfer: Option<crate::source_custody::DirectTransfer>,
) -> Body {
    let stream = futures_util::stream::try_unfold(
        (owner, read, guard, start, length, transfer),
        |(owner, read, guard, offset, remaining, mut transfer)| async move {
            if remaining == 0 {
                return Ok::<_, std::io::Error>(None);
            }
            let chunk = remaining.min(64 * 1024) as usize;
            let (chunk, activity) = match transfer.as_mut() {
                Some(transfer) => {
                    let (chunk, activity) = transfer.reserve_read(chunk).await?;
                    (chunk, Some(activity))
                }
                None => (chunk, None),
            };
            let permit = std::sync::Arc::clone(&super::shared_source_playback::SOURCE_READ_JOBS)
                .acquire_owned()
                .await
                .map_err(std::io::Error::other)?;
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(25);
            let buffer = owner
                .read_at_with_guard(&read, offset, chunk, permit, deadline, activity)
                .await
                .map_err(std::io::Error::other)?;
            if buffer.is_empty() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "direct source truncated",
                ));
            }
            let actual = buffer.len() as u64;
            let next = offset
                .checked_add(actual)
                .ok_or_else(|| std::io::Error::other("direct offset overflow"))?;
            let bytes = bytes::Bytes::from_owner(buffer);
            guard.note_emitted(actual, deadline);
            Ok(Some((
                bytes,
                (owner, read, guard, next, remaining - actual, transfer),
            )))
        },
    );
    Body::from_stream(stream)
}

#[cfg(not(target_os = "linux"))]
async fn serve_original_file_range(
    state: &AppState,
    file: &MediaFile,
    headers: &HeaderMap,
    method: &Method,
) -> Result<Response, ApiError> {
    let len = file.size.max(0) as u64;
    let plan = plan_file_range(headers, method, len);
    let (start, length) = match plan {
        FileRangePlan::Partial { start, end } if method != Method::HEAD => (start, end - start + 1),
        FileRangePlan::Full if method != Method::HEAD => (0, len),
        _ => return serve_file_range(&file.path, headers, method, Some(len)).await,
    };
    let Some(request) = state.transcode.foreground_source_request(
        file,
        &format!("original-range-{}", file.id),
        uuid::Uuid::new_v4(),
        plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
    ) else {
        return serve_file_range(&file.path, headers, method, Some(len)).await;
    };
    // Opening/stat'ing a capability performs no original byte read. The
    // replicated owner is bound to this exact object before its first read.
    let source = crate::fragment_index_cluster::open_source_playback_fence(file, None)
        .await
        .map_err(|_| ApiError::NotFound("file on disk"))?;
    let body = crate::source_custody::file_body(source, start, length, request)
        .await
        .map_err(ApiError::Internal)?;
    let (status, fields) = file_range_head(plan, len, content_type(&file.path));
    let mut response = (status, body).into_response();
    for (name, value) in fields {
        response.headers_mut().insert(
            name,
            HeaderValue::from_str(&value).map_err(|error| ApiError::Internal(error.to_string()))?,
        );
    }
    Ok(response)
}

/// Range serving for completed derived assets. Original Linux playback uses
/// the admitted source owner above. Other platforms also use this helper
/// for original playback.
pub(crate) async fn serve_file_range(
    path: &Path,
    headers: &HeaderMap,
    method: &Method,
    expected_len: Option<u64>,
) -> Result<Response, ApiError> {
    let mut fh = plurx_core::fs_secure::open_read_nofollow(path)
        .await
        .map_err(|_| ApiError::NotFound("file on disk"))?;
    let len = fh
        .metadata()
        .await
        .map_err(|e| ApiError::Internal(e.to_string()))?
        .len();
    if expected_len.is_some_and(|expected| expected != len) {
        return Err(ApiError::NotFound("file on disk"));
    }
    let ctype = content_type(path);
    let plan = plan_file_range(headers, method, len);
    let body = match plan {
        FileRangePlan::Unsatisfiable => Body::empty(),
        FileRangePlan::Partial { start, end } => {
            fh.seek(std::io::SeekFrom::Start(start))
                .await
                .map_err(|e| ApiError::Internal(e.to_string()))?;
            Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
                fh.take(end - start + 1),
                crate::media_sessions::MEDIA_BODY_READ_BUFFER,
            ))
        }
        FileRangePlan::Full if method == Method::HEAD => Body::empty(),
        FileRangePlan::Full => Body::from_stream(tokio_util::io::ReaderStream::with_capacity(
            fh,
            crate::media_sessions::MEDIA_BODY_READ_BUFFER,
        )),
    };
    let (status, headers) = file_range_head(plan, len, ctype);
    let mut response = (status, body).into_response();
    for (name, value) in headers {
        response.headers_mut().insert(
            name,
            HeaderValue::from_str(&value).map_err(|e| ApiError::Internal(e.to_string()))?,
        );
    }
    Ok(response)
}

// --- remux ------------------------------------------------------------------

/// One progressive remux, fully specified. A struct rather than a parameter
/// list because these are all *about the same stream* and half of them are
/// bare bools and numbers — a call site with seven positional arguments is one
/// transposition away from remuxing at the wrong pace with the wrong track.
struct RemuxSpec<'a> {
    audio_delivery: Option<&'a plurx_core::playback::audio::AudioDelivery>,
    source_request: Option<crate::source_custody::SourceRequest>,
    path: &'a Path,
    #[cfg(windows)]
    source: &'a std::fs::File,
    start: Option<f64>,
    transcode_audio: bool,
    audio_index: i64,
    audio_offset_ms: i64,
    /// Tag the video `hvc1` so Safari accepts HEVC in MP4.
    hevc: bool,
    /// Structured source facts for the shared source-aware sample-entry rule.
    media: &'a MediaFile,
    /// This ffmpeg has `dovi_rpu` (≥ 7.1), so a DV strip can also drop the
    /// DOVI side data and with it the `dvcC` box VideoToolbox chokes on.
    have_dovi_bsf: bool,
    /// Preserve a client-supported Dolby Vision profile instead of stripping
    /// its configuration and RPU metadata to the compatible HDR base.
    preserve_dolby_vision: bool,
    /// The source hvcC has no parameter-set arrays. Progressive MP4 cannot
    /// rewrite the init after muxing, so retain the in-band sets and use the
    /// `hev1`/`dvhe` sample entry that permits them.
    promote_hevc_parameter_sets: bool,
    /// The source redefines its parameter sets in band
    /// (`transcode::hevc_census`); keep them rather than delete them.
    retain_hevc_parameter_sets: bool,
    runtime_cache: &'a Path,
    readrate: f64,
    /// Telemetry handle and its registration, when the client asked to be able
    /// to watch this stream's health.
    tracked: Option<(
        std::sync::Arc<crate::progressive::Stream>,
        crate::progressive::StreamGuard,
    )>,
    /// Process-wide quorum authority. Its monotonic generation makes a loss
    /// observable even when recovery is published before this task runs.
    serving: tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    #[cfg(target_os = "linux")]
    protection: std::sync::Arc<ProtectedOriginalWork>,
}

/// Why a progressive remux ended when an administrator stopped it from
/// Activity (`progressive::Streams::stop`). The owner ends it exactly as it
/// ends a stream whose serving authority is gone: ffmpeg is killed and the
/// body finishes, so the player sees its stream end.
const REMUX_ADMIN_STOP: &str = "stopped by an administrator; progressive remux ended";

/// Cancels the independent child owner when the HTTP body is dropped. The
/// owner, not body polling, holds and reaps ffmpeg; an idle TCP consumer can
/// therefore never prevent quorum-loss teardown from running.
struct RemuxProcessGuard {
    cancel: tokio_util::sync::CancellationToken,
}

impl Drop for RemuxProcessGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// The independent owner of one progressive remux child, and the only place
/// that decides whether a loss of serving authority ends the stream.
///
/// A loss is resolved through [`crate::serving_fence::SessionGrace`], the
/// same bounded grace the rolling-session registry applies: a loss that
/// recovers inside [`crate::serving_fence::SERVING_FENCE_SESSION_GRACE`]
/// (summed over one outage) keeps the child, and the owner adopts the
/// generation that is current after recovery; a loss that outlasts it ends
/// the stream exactly as before, so a node that has truly lost authority
/// stops serving within one grace. Before this, any generation bump killed
/// ffmpeg and ended the response even after authority had returned, so a
/// leader restart (which drops every voter's quorum watermark for a second
/// or two) ended every progressive play on every node, and nothing respawns
/// a progressive remux.
///
/// While authority is lost the response body publishes nothing (see
/// [`remux_may_publish`]); ffmpeg blocks on its pipe meanwhile. `fenced` is
/// how the body learns the owner gave up: it fires only when the grace ran
/// out or the fence closed, never on a natural exit, so a finished child's
/// buffered output still drains. The owner keeps that decision after a
/// natural exit, until the body is dropped, so a body waiting on authority
/// always has someone to end its wait.
#[cfg(test)]
fn spawn_remux_process_owner(
    child: tokio::process::Child,
    child_job: crate::process_control::ChildJob,
    serving: tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    admitted_generation: u64,
    registry_guard: Option<crate::progressive::StreamGuard>,
) -> (
    RemuxProcessGuard,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    spawn_remux_process_owner_with_source(
        child,
        child_job,
        serving,
        admitted_generation,
        registry_guard,
        None,
        #[cfg(target_os = "linux")]
        None,
    )
}

#[cfg(target_os = "linux")]
struct RemuxProtection {
    lane: std::sync::Arc<ProtectedOriginalWork>,
    stderr: tokio::task::JoinHandle<()>,
}

#[cfg(target_os = "linux")]
struct PendingRemuxInput {
    input: Option<crate::source_input::SourceInput>,
    protection: std::sync::Arc<ProtectedOriginalWork>,
}

#[cfg(target_os = "linux")]
impl PendingRemuxInput {
    async fn open(
        request: crate::source_custody::SourceRequest,
        protection: std::sync::Arc<ProtectedOriginalWork>,
    ) -> Result<Self, ApiError> {
        // The request observes this one original native open. Its result also
        // owns actual cleanup if the observer leaves before taking it.
        tokio::spawn(async move {
            let input = plurx_core::process::bounded::with_original_work_keeper(
                protection.clone(),
                crate::source_input::SourceInput::open(request, "progressive-remux"),
            )
            .await
            .map_err(ApiError::Internal)?;
            protection.track_original(true);
            Ok(Self {
                input: Some(input),
                protection,
            })
        })
        .await
        .map_err(|error| ApiError::Internal(format!("progressive source worker: {error}")))?
    }

    fn into_input(mut self) -> crate::source_input::SourceInput {
        self.input
            .take()
            .expect("one prepared original remux source")
    }
}

#[cfg(target_os = "linux")]
impl Drop for PendingRemuxInput {
    fn drop(&mut self) {
        if let Some(input) = self.input.take() {
            let protection = self.protection.clone();
            // If the runtime cannot run the actual cleanup, the armed lane
            // preserves the original uncertainty.
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    match input.close_and_wait().await {
                        Ok(()) => protection.track_original(false),
                        Err(error) => {
                            tracing::warn!(%error, "abandoned remux source is still settling")
                        }
                    }
                });
            }
        }
    }
}

fn spawn_remux_process_owner_with_source(
    mut child: tokio::process::Child,
    child_job: crate::process_control::ChildJob,
    mut serving: tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    admitted_generation: u64,
    registry_guard: Option<crate::progressive::StreamGuard>,
    source_custody: Option<crate::source_input::SourceInput>,
    #[cfg(target_os = "linux")] protection: Option<RemuxProtection>,
) -> (
    RemuxProcessGuard,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let cancel = tokio_util::sync::CancellationToken::new();
    let owner_cancel = cancel.clone();
    let fenced = tokio_util::sync::CancellationToken::new();
    let owner_fenced = fenced.clone();
    // An admin stop of the registered stream ends this process; an
    // unregistered remux has no admin stop, so its token never fires.
    let admin_stop = registry_guard
        .as_ref()
        .map_or_else(tokio_util::sync::CancellationToken::new, |guard| {
            guard.stop().clone()
        });
    #[cfg(target_os = "linux")]
    let process_group = child.id().and_then(|id| i32::try_from(id).ok());
    let task = tokio::spawn(async move {
        let job = child_job;
        let mut source_custody = source_custody;
        // Registration belongs to the process lifetime. It disappears on
        // natural exit, body drop, or serving loss—not merely when Hyper next
        // decides to poll a response body.
        let mut registry_guard = registry_guard;
        let mut grace = crate::serving_fence::SessionGrace::default();
        let mut generation = admitted_generation;
        // After a natural exit the owner still owns the authority decision
        // until the body is dropped: the body may still hold a buffered tail
        // (or, at startup, a response not yet sent), and only this owner can
        // tell it that a loss outlasted the grace.
        let mut exited = false;
        #[cfg(target_os = "linux")]
        let mut original_closed = false;
        // `Some(reason)`: the stream ends because authority is gone.
        let fenced_out: Option<&'static str> = loop {
            let authority = *serving.borrow_and_update();
            if authority.authority_lost_since(generation) {
                // A child that exits during the loss stays unreaped until the
                // loss resolves (at most one grace): the budget wait is not
                // raced against anything but this owner's own end.
                let outcome = tokio::select! {
                    outcome = grace.resolve_loss(&mut serving) => outcome,
                    () = owner_cancel.cancelled() => break None,
                    () = admin_stop.cancelled() => break Some(REMUX_ADMIN_STOP),
                };
                match outcome {
                    crate::serving_fence::LossOutcome::Recovered {
                        outage,
                        budget_spent,
                        ..
                    } => {
                        generation = serving.borrow_and_update().loss_generation;
                        tracing::info!(
                            outage_ms = u64::try_from(outage.as_millis()).unwrap_or(u64::MAX),
                            outage_budget_spent_ms =
                                u64::try_from(budget_spent.as_millis()).unwrap_or(u64::MAX),
                            loss_generation = generation,
                            "serving authority returned within the session grace; progressive remux kept"
                        );
                        continue;
                    }
                    crate::serving_fence::LossOutcome::Expired => {
                        break Some("serving authority not regained within the session grace; progressive remux ended");
                    }
                    crate::serving_fence::LossOutcome::Closed => {
                        break Some("serving fence closed; progressive remux ended");
                    }
                }
            }
            tokio::select! {
                status = child.wait(), if !exited => {
                    let closed = close_remux_source(status, source_custody.take()).await;
                    #[cfg(target_os = "linux")]
                    { original_closed = closed; }
                    #[cfg(not(target_os = "linux"))]
                    let _ = closed;
                    exited = true;
                    drop(registry_guard.take());
                }
                () = owner_cancel.cancelled() => break None,
                () = admin_stop.cancelled() => break Some(REMUX_ADMIN_STOP),
                changed = serving.changed() => {
                    if changed.is_err() {
                        break Some("serving fence closed; progressive remux ended");
                    }
                }
            }
        };
        if let Some(reason) = fenced_out {
            if reason == REMUX_ADMIN_STOP {
                tracing::info!("{reason}");
            } else {
                tracing::warn!(
                    grace_ms = u64::try_from(
                        crate::serving_fence::SERVING_FENCE_SESSION_GRACE.as_millis()
                    )
                    .unwrap_or(u64::MAX),
                    "{reason}"
                );
            }
            owner_fenced.cancel();
        }
        if !exited {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill().await;
            }
            let closed = close_remux_source(child.wait().await, source_custody.take()).await;
            #[cfg(target_os = "linux")]
            {
                original_closed = closed;
            }
            #[cfg(not(target_os = "linux"))]
            let _ = closed;
        }
        #[cfg(target_os = "linux")]
        if let Some(RemuxProtection { lane, stderr }) = protection {
            let stderr_closed = stderr.await.is_ok();
            drop(child);
            drop(job);
            if original_closed && stderr_closed {
                if let Some(group) = process_group {
                    if matches!(
                        plurx_core::process::bounded::source_group_quiescent(group, false).await,
                        Ok(true)
                    ) {
                        lane.track_original(false);
                    }
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        drop(job);
    });
    (RemuxProcessGuard { cancel }, fenced, task)
}

async fn close_remux_source(
    status: std::io::Result<std::process::ExitStatus>,
    source: Option<crate::source_input::SourceInput>,
) -> bool {
    if let Err(error) = status {
        tracing::warn!(%error, "waiting for remux ffmpeg failed");
        if let Some(source) = source {
            source.cleanup_pending();
        }
        return false;
    }
    if let Some(source) = source {
        if let Err(error) = source.close_and_wait().await {
            tracing::warn!(%error, "progressive original input settlement failed");
            return false;
        }
    }
    true
}

/// Whether the progressive body may publish now: serving authority is held,
/// or wait until it is again. `false` once the owner has ended the stream for
/// lost authority (or the fence is gone). The wait is bounded by the owner's
/// grace, which fires `fenced` when it runs out; the body never decides that
/// on its own.
async fn remux_may_publish(
    serving: &mut tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    fenced: &tokio_util::sync::CancellationToken,
) -> bool {
    loop {
        if fenced.is_cancelled() {
            return false;
        }
        if serving.borrow_and_update().ready {
            return true;
        }
        tokio::select! {
            () = fenced.cancelled() => return false,
            changed = serving.changed() => {
                if changed.is_err() {
                    return false;
                }
            }
        }
    }
}

/// The progressive response body: ffmpeg's stdout, published only while
/// serving authority is held. Bytes read during a loss are held until
/// authority returns (the read stops, so ffmpeg blocks on the pipe) and
/// dropped if the owner ends the stream instead. The body carries the owner's
/// cancellation and its own idempotent registry guard, so dropping it ends
/// the owner and deregisters synchronously.
fn remux_body<R>(
    reader: R,
    tracked: Option<std::sync::Arc<crate::progressive::Stream>>,
    process_guard: RemuxProcessGuard,
    registry_guard: Option<crate::progressive::StreamGuard>,
    serving: tokio::sync::watch::Receiver<crate::serving_fence::ServingState>,
    fenced: tokio_util::sync::CancellationToken,
) -> impl futures_util::Stream<Item = Result<bytes::Bytes, std::io::Error>>
where
    R: tokio::io::AsyncRead + Unpin,
{
    let state = (
        reader,
        tracked,
        process_guard,
        registry_guard,
        serving,
        fenced,
    );
    futures_util::stream::unfold(
        state,
        |(mut reader, tracked, process_guard, registry_guard, mut serving, fenced)| async move {
            let mut buf = vec![0u8; 64 * 1024];
            let read = tokio::select! {
                read = reader.read(&mut buf) => read,
                () = fenced.cancelled() => return None,
            };
            match read {
                Ok(0) => None,
                Ok(n) => {
                    if !remux_may_publish(&mut serving, &fenced).await {
                        return None;
                    }
                    buf.truncate(n);
                    // Bytes are counted here — where they actually leave — rather
                    // than at the top of the response. On a paced remux this is the
                    // delivery rate a viewer is really getting, gaps included.
                    if let Some(s) = &tracked {
                        s.delivery.note(n as u64);
                    }
                    Some((
                        Ok::<_, std::io::Error>(bytes::Bytes::from(buf)),
                        (
                            reader,
                            tracked,
                            process_guard,
                            registry_guard,
                            serving,
                            fenced,
                        ),
                    ))
                }
                Err(e) => {
                    tracing::warn!(error = %e, "remux stream read error");
                    None
                }
            }
        },
    )
}

#[cfg(test)]
fn progressive_hevc_copy_args(
    source: &MediaFile,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    promote_hevc_parameter_sets: bool,
) -> Vec<String> {
    progressive_hevc_copy_args_retaining(
        source,
        have_dovi_bsf,
        preserve_dolby_vision,
        promote_hevc_parameter_sets,
        false,
    )
}

fn progressive_hevc_copy_args_retaining(
    source: &MediaFile,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    promote_hevc_parameter_sets: bool,
    retain_hevc_parameter_sets: bool,
) -> Vec<String> {
    let mut args = vec![
        "-tag:v".to_owned(),
        if promote_hevc_parameter_sets {
            if source.hdr.as_deref() == Some("dolby_vision") && preserve_dolby_vision {
                "dvhe"
            } else {
                "hev1"
            }
        } else {
            plurx_core::transcode::hevc_copy_tag_for_source(source, preserve_dolby_vision)
        }
        .to_owned(),
    ];
    if source.hdr.as_deref() == Some("dolby_vision") && preserve_dolby_vision {
        // MOV gates every dvcC/dvvC record behind unofficial strictness. This
        // is required for ordinary hvc1/dvh1 preserved-DV copies as well as
        // the in-band dvhe promotion branch; without it RPUs survive but the
        // decoder configuration box can be silently omitted.
        args.extend(["-strict".to_owned(), "unofficial".to_owned()]);
    }
    if !promote_hevc_parameter_sets {
        args.extend([
            "-bsf:v".to_owned(),
            plurx_core::transcode::hevc_copy_bsf_for_client_retaining(
                source.hdr.as_deref(),
                have_dovi_bsf,
                preserve_dolby_vision,
                retain_hevc_parameter_sets,
            ),
        ]);
    } else if source.hdr.as_deref() == Some("dolby_vision") && !preserve_dolby_vision {
        args.extend([
            "-bsf:v".to_owned(),
            if have_dovi_bsf {
                "dovi_rpu=strip=1,filter_units=remove_types=62-63"
            } else {
                "filter_units=remove_types=62-63"
            }
            .to_owned(),
        ]);
    }
    args
}

/// Consume the stderr stream shared by progressive-remux diagnostics and
/// `-progress`. Keeping the complete reader in one function lets the contract
/// test exercise the same classification, telemetry mutation, and log path as
/// production rather than testing the classifier in isolation.
async fn consume_remux_stderr<R>(
    stderr: R,
    telemetry: Option<(std::sync::Arc<crate::transcode::Progress>, u64)>,
) where
    R: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::{AsyncBufReadExt as _, BufReader};

    let mut lines = BufReader::new(stderr).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if let Some((progress, generation)) = &telemetry {
            if plurx_core::transcode::progress::is_progress_line(&line) {
                crate::transcode::apply_progress_line(progress, *generation, &line);
                continue;
            }
        }
        let line = crate::scratch_put::redact(&line);
        tracing::warn!("remux ffmpeg: {line}");
    }
}

async fn remux(spec: RemuxSpec<'_>) -> Result<Response, ApiError> {
    let RemuxSpec {
        audio_delivery,
        source_request,
        path,
        #[cfg(windows)]
        source,
        start,
        transcode_audio,
        audio_index,
        audio_offset_ms,
        hevc,
        media,
        have_dovi_bsf,
        preserve_dolby_vision,
        promote_hevc_parameter_sets,
        retain_hevc_parameter_sets,
        runtime_cache,
        readrate,
        tracked,
        mut serving,
        #[cfg(target_os = "linux")]
        protection,
    } = spec;
    let admitted_generation = {
        let authority = *serving.borrow_and_update();
        if !authority.ready {
            return Err(ApiError::ServiceUnavailable(
                crate::serving_fence::SERVING_FENCED_MESSAGE.to_owned(),
            ));
        }
        authority.loss_generation
    };
    let pacing = pacing_caps().await;
    let mut args = vec![
        "-hide_banner".to_owned(),
        "-loglevel".to_owned(),
        "error".to_owned(),
    ];
    // Input-side seek (fast) for resume. Copied video starts at the preceding
    // keyframe, so retain the matching audio preroll as well; accurate seek
    // would discard it when audio is being encoded and desynchronise the two.
    if let Some(s) = start.filter(|s| *s > 0.0) {
        args.extend(plurx_core::transcode::copy_input_seek_args(s));
    }
    // Pace this input (see READRATE_DEFAULT). Every input gets the same
    // treatment, as with -ss: the muxer interleaves them, so an unpaced second
    // input would drag the whole pipeline back to flat-out.
    push_pacing(&mut args, pacing, readrate);
    args.push("-i".to_owned());
    args.push(path.to_string_lossy().into_owned());
    // This playback's A/V sync correction (positive = audio later). Copied audio
    // keeps the second `-itsoffset`'d input of the same file — copy moves
    // packets and filters need frames, so there is no other way in — with
    // the same input-seek so resume stays aligned (make_zero below shifts
    // all streams by one shared amount, preserving the correction). Audio
    // that is being transcoded anyway takes the correction as a filter on
    // the one input instead of a second demuxer reading the whole source
    // again (review §3.4).
    let audio_input = if audio_offset_ms != 0 && !transcode_audio {
        if let Some(s) = start.filter(|s| *s > 0.0) {
            args.extend(plurx_core::transcode::copy_input_seek_args(s));
        }
        push_pacing(&mut args, pacing, readrate);
        args.push("-itsoffset".to_owned());
        args.push(format!("{:.3}", audio_offset_ms as f64 / 1000.0));
        args.push("-i".to_owned());
        args.push(path.to_string_lossy().into_owned());
        1
    } else {
        0
    };
    // Match the scanner's first playable video. Uppercase V excludes attached
    // pictures, and the optional map leaves audio-only books without a video track.
    args.extend([
        "-map".to_owned(),
        "0:V:0?".to_owned(),
        "-map".to_owned(),
        format!(
            "{audio_input}:a:{}?",
            audio_delivery
                .and_then(|audio| audio.source_index)
                .unwrap_or(audio_index)
        ),
        "-sn".to_owned(),
    ]);
    args.extend(["-c:v".to_owned(), "copy".to_owned()]);
    // Safari only decodes HEVC in MP4 when the sample entry is tagged `hvc1`;
    // MKV HEVC is commonly `hev1`, which Safari renders black. Harmless for a
    // stream that's already hvc1. Video-stream-scoped so H.264 is untouched.
    // The bitstream filter makes the stream keep hvc1's promise: no in-band
    // parameter sets (and no dead DV metadata) — same hygiene, same reasons,
    // as the segmented copy path (`hevc_copy_bsf`).
    if hevc {
        args.extend(progressive_hevc_copy_args_retaining(
            media,
            have_dovi_bsf,
            preserve_dolby_vision,
            promote_hevc_parameter_sets,
            retain_hevc_parameter_sets,
        ));
    }
    if let Some(audio) = audio_delivery {
        let offset = if audio.transcodes() {
            plurx_core::transcode::audio_offset_filter(audio_offset_ms)
        } else {
            None
        };
        if let Some(af) = plurx_core::transcode::audio_filter_chain(Some(audio), offset) {
            args.extend(["-af".to_owned(), af]);
        }
        plurx_core::transcode::push_audio_delivery_args(&mut args, audio, false);
    } else if transcode_audio {
        if let Some(af) = plurx_core::transcode::audio_offset_filter(audio_offset_ms) {
            args.extend(["-af".to_owned(), af]);
        }
        args.extend(
            progressive_audio_args(true)
                .iter()
                .map(|argument| (*argument).to_owned()),
        );
    } else {
        args.extend(
            progressive_audio_args(false)
                .iter()
                .map(|argument| (*argument).to_owned()),
        );
    }
    // Fragmented MP4 so it streams without a seekable output.
    // `-avoid_negative_ts make_zero` normalizes the first timestamp to zero: a
    // source container that starts at a non-zero (or negative) PTS — very common
    // in MKV remuxes — otherwise yields a first fragment with a non-zero
    // baseMediaDecodeTime that some browsers sit on forever (gray screen, no
    // error). Harmless when the input already starts at zero.
    // `delay_moov` holds the init moov until the first packet, so codecs whose
    // sample entry needs a packet peek — AC-3/E-AC-3 copy especially — don't
    // fail with "cannot write moov atom before AC3 packets". Harmless for
    // AAC/H.264 (verified: ftyp+moov still lead the stream).
    args.extend(
        [
            "-avoid_negative_ts",
            "make_zero",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            "-f",
            "mp4",
            "pipe:1",
        ]
        .map(str::to_owned),
    );

    #[cfg(windows)]
    let descriptors = crate::producer_spawn::Descriptors::default()
        .with_file("media source", source)
        .map_err(ApiError::Internal)?;
    #[cfg(not(windows))]
    let descriptors = crate::producer_spawn::Descriptors::default();
    let mut source_custody = match source_request {
        #[cfg(target_os = "linux")]
        Some(request) => Some(
            PendingRemuxInput::open(request, protection.clone())
                .await?
                .into_input(),
        ),
        #[cfg(not(target_os = "linux"))]
        Some(request) => Some(
            crate::source_input::SourceInput::open(request, "progressive-remux")
                .await
                .map_err(ApiError::Internal)?,
        ),
        None => None,
    };
    #[cfg(target_os = "linux")]
    protection.track_original(true);
    let args = crate::source_input::source_args(
        &args,
        path,
        &[],
        source_custody.as_ref().map(|input| input.url()),
    );
    let program = ffmpeg_bin();
    let spawn = crate::producer_spawn::spawn(
        Path::new(&program),
        &args,
        crate::producer_spawn::SpawnOptions {
            runtime_cache,
            progress: if tracked.is_some() {
                crate::producer_spawn::Progress::Stderr
            } else {
                crate::producer_spawn::Progress::None
            },
            descriptors,
            env: &[],
            work: crate::process_control::ChildWork::realtime("playback remux"),
        },
    );
    let crate::producer_spawn::Spawned {
        child,
        child_job,
        stdout,
        stderr,
    } = match spawn {
        Ok(spawn) => spawn,
        Err(error) => {
            if let Some(source) = source_custody.take() {
                if let Err(cleanup_error) = source.close_and_wait().await {
                    tracing::warn!(%cleanup_error, "failed remux start's source is still settling");
                }
            }
            return Err(ApiError::Internal(error));
        }
    };

    let (tracked_stream, guard) = match tracked {
        Some((s, g)) => (Some(s), Some(g)),
        None => (None, None),
    };

    // Surface remux failures: ffmpeg runs at -loglevel error, so a codec/copy
    // problem (e.g. jellyfin-ffmpeg refusing a stream the old build accepted)
    // otherwise yields an empty pipe and a blank player with nothing logged.
    // When tracked, the same pipe carries `-progress` telemetry; progress lines
    // are keyed `key=value` and everything else is still an error worth logging.
    let telemetry = tracked_stream.as_ref().map(|s| {
        let p = std::sync::Arc::clone(&s.progress);
        // One attempt per stream — a progressive remux never respawns —
        // so a single generation is taken here and quoted for its life.
        let generation = p.begin_attempt();
        (p, generation)
    });
    let stderr = tokio::spawn(consume_remux_stderr(stderr, telemetry));
    #[cfg(not(target_os = "linux"))]
    drop(stderr);

    // The owner takes the child before anything else can wait, so a loss of
    // serving authority during the origin probe is resolved by the same grace
    // as one during playback rather than refusing the start outright.
    let owner_guard = guard.clone();
    let (process_guard, fenced, _process_owner) = spawn_remux_process_owner_with_source(
        child,
        child_job,
        serving.clone(),
        admitted_generation,
        owner_guard,
        source_custody,
        #[cfg(target_os = "linux")]
        Some(RemuxProtection {
            lane: protection.clone(),
            stderr,
        }),
    );

    // Probe after the remux starts opening the source, matching the HLS copy
    // path: the work overlaps instead of adding its full latency to startup.
    // `make_zero` makes the preceding keyframe local time zero, so the
    // requested seek is not an accurate source-time origin for copied video.
    let start_seconds = start.unwrap_or(0.0).max(0.0);
    #[cfg(target_os = "linux")]
    let origin = {
        let keeper: std::sync::Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> =
            protection.clone();
        let cancellation = tokio_util::sync::CancellationToken::new();
        let cancel_on_drop = cancellation.clone().drop_guard();
        let path = path.to_owned();
        let worker = tokio::spawn(async move {
            plurx_core::process::bounded::with_original_work_keeper(
                keeper,
                plurx_core::process::bounded::cancellable(
                    cancellation,
                    crate::transcode::probe_media_origin(&path, start_seconds),
                ),
            )
            .await
        });
        async move {
            let _cancel_on_drop = cancel_on_drop;
            worker.await.unwrap_or(start_seconds)
        }
    };
    #[cfg(not(target_os = "linux"))]
    let origin = crate::transcode::probe_media_origin(path, start_seconds);
    let media_origin_seconds = tokio::select! {
        origin = bounded_progressive_media_origin(
            start_seconds,
            PROGRESSIVE_MEDIA_ORIGIN_PROBE_TIMEOUT,
            origin,
        ) => origin,
        () = fenced.cancelled() => {
            return Err(ApiError::ServiceUnavailable(
                crate::serving_fence::SERVING_FENCED_MESSAGE.to_owned(),
            ));
        }
    };
    // Answer only under authority: a loss still in its grace delays the
    // response; one the owner gave up on refuses it, as before.
    if !remux_may_publish(&mut serving, &fenced).await {
        return Err(ApiError::ServiceUnavailable(
            crate::serving_fence::SERVING_FENCED_MESSAGE.to_owned(),
        ));
    }

    let stream = remux_body(
        tokio::io::BufReader::new(stdout),
        tracked_stream,
        process_guard,
        guard,
        serving,
        fenced,
    );

    let mut response = (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "video/mp4")],
        Body::from_stream(stream),
    )
        .into_response();
    let media_origin_ms = (media_origin_seconds * 1000.0).round() as i64;
    response.headers_mut().insert(
        MEDIA_ORIGIN_MS_HEADER,
        HeaderValue::from_str(&media_origin_ms.to_string())
            .expect("a signed integer is a valid HTTP header value"),
    );
    #[cfg(target_os = "linux")]
    let response = protect_body(response, protection);
    Ok(response)
}

fn progressive_audio_args(transcode_audio: bool) -> &'static [&'static str] {
    if transcode_audio {
        &["-c:a", "aac", "-ac", "2", "-b:a", "256k", "-ar", "48000"]
    } else {
        &["-c:a", "copy"]
    }
}

/// The untyped AAC fallback [`progressive_audio_args`] encodes, as the plan
/// reports it.
const PROGRESSIVE_AAC_CHANNELS: u32 = 2;
const PROGRESSIVE_AAC_BITRATE_BPS: u64 = 256_000;

/// What a progressive remux sends, decided by the same inputs as its ffmpeg
/// arguments in [`remux`]: the video is always copied, and the audio follows
/// the typed delivery when there is one, else the AAC fallback or a copy.
///
/// `video_signalling` is the decision's `delivered_dynamic_range` and
/// `delivered_dolby_vision_profile`: the copy's bitstream filter keeps, strips
/// or converts Dolby Vision on that decision, so the copy reports them.
fn progressive_sent_stream(
    stream_id: &str,
    media: &MediaFile,
    video_signalling: (&str, Option<u8>),
    audio_delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
    transcode_audio: bool,
    audio_index: i64,
) -> plurx_core::playback::sent_stream::SentStream {
    use plurx_core::playback::sent_stream::{
        Packaging, Reading, SentAudio, SentContainer, SentSessionKind, SentStream, SentVideo,
        TrackAction,
    };
    let mut sent = SentStream::new(
        SentSessionKind::Progressive,
        stream_id,
        Packaging::Progressive,
    );
    sent.container = Some(Reading::planned(SentContainer::Fmp4));
    sent.video = media
        .video_codec
        .as_ref()
        .filter(|codec| !codec.is_empty())
        .map(|_| SentVideo::planned_copy(video_signalling.0, video_signalling.1));
    let language_of = |index: i64| {
        media
            .audio_streams
            .iter()
            .find(|stream| stream.index == index)
            .and_then(|stream| stream.language.clone())
    };
    // The remux maps `a:N?`: a stream the file does not have maps nothing,
    // and ffmpeg sends no audio at all.
    let mapped = audio_delivery
        .and_then(|delivery| delivery.source_index)
        .unwrap_or(audio_index);
    sent.audio = if !media
        .audio_streams
        .iter()
        .any(|stream| stream.index == mapped)
    {
        None
    } else if let Some(delivery) = audio_delivery {
        SentAudio::planned_from_delivery(delivery, Some(audio_index), language_of)
    } else {
        let mut audio = if transcode_audio {
            SentAudio {
                codec: Some(Reading::planned("aac".to_owned())),
                channels: Some(Reading::planned(PROGRESSIVE_AAC_CHANNELS)),
                bitrate_bps: Some(Reading::planned(PROGRESSIVE_AAC_BITRATE_BPS)),
                ..SentAudio::action(Reading::planned(TrackAction::Encode))
            }
        } else {
            SentAudio::action(Reading::planned(TrackAction::Copy))
        };
        audio.set_track(Some(audio_index), language_of);
        Some(audio)
    };
    sent
}

/// The candidate `/decision` names for Auto. A transcode takes the shared
/// policy over the Encode rows, and when it gives none (unknown aspect, or no
/// row playable yet) the create's own fallback rule at `fallback_height`: the
/// highest decoder-compatible rung at or below it. The create can still differ
/// where it has inputs the decision does not (the catalog before a Link
/// verdict narrowed it, a cold-bootstrap ceiling, the HEVC preference). A
/// direct method names its first original-route row.
fn decision_quality_candidate_id(
    catalog: &[plurx_core::playback::candidate::QualityCandidate],
    transcode: bool,
    display_aspect: Option<plurx_core::playback::geometry::DisplayAspect>,
    presentation_target: Option<plurx_core::playback::candidate::PresentationTarget>,
    fallback_height: i64,
) -> Option<plurx_core::playback::candidate::CandidateId> {
    use plurx_core::playback::candidate::CandidateRoute;
    if !transcode {
        return catalog
            .iter()
            .find(|candidate| candidate.route != CandidateRoute::Encode)
            .map(|candidate| candidate.id);
    }
    let encoded: Vec<_> = catalog
        .iter()
        .filter(|candidate| candidate.route == CandidateRoute::Encode)
        .cloned()
        .collect();
    display_aspect
        .and_then(|aspect| {
            plurx_core::playback::candidate::select_quality_candidate(
                &encoded,
                aspect,
                presentation_target,
                None,
            )
        })
        .or_else(|| super::hls::auto_encode_fallback(&encoded, None, fallback_height))
        .map(|candidate| candidate.id)
}

#[cfg(test)]
mod tests;
