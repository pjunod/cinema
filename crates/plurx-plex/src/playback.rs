//! Playback against a Plex Media Server (plan §7, T0 F2–F14).
//!
//! Cinema asks Plex for a decision before every playback and plays only what
//! Plex accepted (§7.2). The universal transcoder then serves an HLS master,
//! an index that lists the whole title from zero (F2), and MPEG-TS segments
//! (F3). Direct play reads the part's bytes under the accepted session (F7).
//!
//! Every request of a session carries its session identifier and, when Cinema
//! knows it, the viewer's address in `X-Forwarded-For` (owner decision D2):
//! Plex classifies a viewer as remote from that header (F6) and enforces its
//! entitlement on part bytes too (F7). The token travels only in
//! `X-Plex-Token`. Bodies are bounded, and streamed bodies have a first-byte
//! and an idle deadline.

use std::net::IpAddr;
use std::time::Duration;

use serde::Deserialize;

use crate::pms::{valid_key, PmsClient, PmsError};
use crate::token::PlexToken;

/// Largest master or index playlist read: the bound Cinema's playlist
/// validator applies (a six-hour title's index is under 200 KiB).
pub const MAX_PLAYLIST_BYTES: usize = 1024 * 1024;
/// Largest transcoded segment relayed.
pub const MAX_SEGMENT_BYTES: u64 = 64 * 1024 * 1024;
/// How long Plex may take to start answering a segment it must transcode
/// first (F2 measured 2.4 s for a far segment).
pub const FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a streamed body may stall between chunks.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// Ceiling on one streamed request, whatever the client's default deadline.
const STREAM_CEILING: Duration = Duration::from_secs(3600);
/// The highest `maxVideoBitrate` a Start may send: what a direct ask
/// names, so Plex never compares the file with a bitrate cap below it (F35:
/// 1000000 answers 1000, a cap below the file answers 3001).
pub const MAX_VIDEO_BITRATE_KBPS: u32 = 1_000_000;

/// Largest closed byte range one direct-play read asks Plex for: a viewer's
/// range is read as sequential sub-requests of at most this many bytes
/// (playback §5.3, §5.5; provisional, revisited at T6).
pub const MAX_PART_RANGE_BYTES: u64 = 16 * 1024 * 1024;

/// One Plex playback session as it appears on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWire {
    session: String,
    forwarded_for: Option<IpAddr>,
}

impl SessionWire {
    /// `session` is a lowercase hyphenated UUID Cinema generated; it is used
    /// as Plex's `session` and `X-Plex-Session-Identifier` (plan §3.3).
    pub fn new(session: &str, forwarded_for: Option<IpAddr>) -> Result<Self, PmsError> {
        if !is_session_id(session) {
            return Err(PmsError::Protocol("invalid Plex session identifier".into()));
        }
        Ok(Self {
            session: session.to_owned(),
            forwarded_for,
        })
    }

    pub fn session(&self) -> &str {
        &self.session
    }

    pub fn forwarded_for(&self) -> Option<IpAddr> {
        self.forwarded_for
    }
}

fn is_session_id(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

fn is_token_word(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 16
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// What the client can play directly, declared to Plex as a direct-play
/// profile; without one Plex refuses direct play (F5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPlayProfile {
    pub container: String,
    pub video_codecs: Vec<String>,
    pub audio_codecs: Vec<String>,
}

impl DirectPlayProfile {
    fn valid(&self) -> bool {
        is_token_word(&self.container)
            && !self.video_codecs.is_empty()
            && !self.audio_codecs.is_empty()
            && self.video_codecs.len() <= 8
            && self.audio_codecs.len() <= 8
            && self.video_codecs.iter().all(|c| is_token_word(c))
            && self.audio_codecs.iter().all(|c| is_token_word(c))
    }
}

/// Which subtitle Plex renders. Always stated: without it Plex picks the
/// playing account's own default and sends it as a separate subtitle
/// stream (T3b capture), which Cinema's HLS does not carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtitleChoice {
    None,
    /// Burn this subtitle stream into the video.
    Burn(i64),
}

/// What Cinema proposes for one start (plan §7.2 step 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackParams {
    pub rating_key: String,
    pub media_index: u32,
    pub part_index: u32,
    /// Offer direct play with this profile; `None` asks for HLS only.
    pub direct_play: Option<DirectPlayProfile>,
    /// Allow Plex to copy the video stream into the HLS output.
    pub direct_stream: bool,
    pub max_width: u32,
    pub max_height: u32,
    pub max_video_bitrate_kbps: u32,
    /// The audio stream to play; `None` keeps the part's default.
    pub audio_stream_id: Option<i64>,
    pub subtitles: SubtitleChoice,
}

/// The transcode target Cinema declares: H.264 and AAC in MPEG-TS, the one
/// HLS shape every Cinema client plays (plan §7.3).
const TRANSCODE_TARGET: &str = "add-transcode-target(type=videoProfile&context=streaming&protocol=hls&container=mpegts&videoCodec=h264&audioCodec=aac)";

/// The audio every Plex transcode Start asks for, fixed so a pre-session
/// decision can state it: always encoded (never copied), AAC, at most these
/// channels, sample rate and bit rate. Plex chooses the exact encoding
/// within the limits.
pub const TRANSCODE_AUDIO_CODEC: &str = "aac";
pub const TRANSCODE_AUDIO_CHANNELS: u8 = 2;
pub const TRANSCODE_AUDIO_SAMPLE_RATE: u32 = 48_000;
pub const TRANSCODE_AUDIO_BITRATE_KBPS: u32 = 160;

/// Plex client-profile limitations that hold the encoded audio to the
/// values above.
fn audio_limitations() -> String {
    [
        ("audio.channels", u32::from(TRANSCODE_AUDIO_CHANNELS)),
        ("audio.samplingRate", TRANSCODE_AUDIO_SAMPLE_RATE),
        ("audio.bitrate", TRANSCODE_AUDIO_BITRATE_KBPS),
    ]
    .iter()
    .map(|(name, value)| {
        format!(
            "+add-limitation(scope=videoAudioCodec&scopeName={TRANSCODE_AUDIO_CODEC}&type=upperBound&name={name}&value={value})"
        )
    })
    .collect()
}

impl PlaybackParams {
    fn query(&self, wire: &SessionWire) -> Result<Vec<(&'static str, String)>, PmsError> {
        if !valid_key(&self.rating_key)
            || self.media_index > 64
            || self.part_index > 64
            || !(1..=16384).contains(&self.max_width)
            || !(1..=16384).contains(&self.max_height)
            || !(64..=MAX_VIDEO_BITRATE_KBPS).contains(&self.max_video_bitrate_kbps)
            || self.audio_stream_id.is_some_and(|id| id < 1)
            || matches!(self.subtitles, SubtitleChoice::Burn(id) if id < 1)
        {
            return Err(PmsError::Protocol("invalid playback parameters".into()));
        }
        let mut extra = TRANSCODE_TARGET.to_owned();
        extra.push_str(&audio_limitations());
        if let Some(profile) = &self.direct_play {
            if !profile.valid() {
                return Err(PmsError::Protocol("invalid direct-play profile".into()));
            }
            extra.push_str(&format!(
                "+add-direct-play-profile(type=videoProfile&container={}&videoCodec={}&audioCodec={})",
                profile.container,
                profile.video_codecs.join(","),
                profile.audio_codecs.join(",")
            ));
        }
        let flag = |b: bool| if b { "1" } else { "0" }.to_owned();
        let (subtitles, subtitle_id) = match self.subtitles {
            SubtitleChoice::None => ("none", 0),
            SubtitleChoice::Burn(id) => ("burn", id),
        };
        // `offset` is always 0: every session is anchored at zero and a
        // resume is a segment request (PF-24, F2). `location` is not sent:
        // Plex classifies the viewer from `X-Forwarded-For` (F6).
        Ok([
            ("path", format!("/library/metadata/{}", self.rating_key)),
            ("mediaIndex", self.media_index.to_string()),
            ("partIndex", self.part_index.to_string()),
            ("protocol", "hls".into()),
            ("fastSeek", "1".into()),
            ("directPlay", flag(self.direct_play.is_some())),
            ("directStream", flag(self.direct_stream)),
            // Audio is always encoded to the fixed shape above.
            ("directStreamAudio", "0".into()),
            (
                "videoResolution",
                format!("{}x{}", self.max_width, self.max_height),
            ),
            ("maxVideoBitrate", self.max_video_bitrate_kbps.to_string()),
            ("subtitles", subtitles.into()),
            ("subtitleStreamID", subtitle_id.to_string()),
            ("subtitleSize", "100".into()),
            ("audioBoost", "100".into()),
            ("offset", "0".into()),
            ("session", wire.session.clone()),
            ("X-Plex-Session-Identifier", wire.session.clone()),
            ("X-Plex-Client-Profile-Extra", extra),
        ]
        .into_iter()
        .chain(
            self.audio_stream_id
                .map(|id| ("audioStreamID", id.to_string())),
        )
        .collect())
    }
}

/// How Plex will deliver an accepted start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// The part's own bytes (decision 1000 with direct play).
    DirectPlay,
    /// HLS with the video copied.
    DirectStream,
    /// HLS with the video transcoded.
    Transcode,
}

/// Plex's answer to a decision request (plan §7.2 step 3).
#[derive(Debug, Clone, PartialEq)]
pub enum DecisionOutcome {
    /// `generalDecisionCode` 1000 or 1001 with a playable media choice.
    Accepted(Box<Decision>),
    /// 2013: the server's owner has no Plex Pass and the viewer has no Remote
    /// Watch Pass (F4, F6, F15). Final for this start: never retried with
    /// other parameters.
    RemoteNotAllowed,
    /// A direct-play ask Plex will not play directly (`directPlayDecisionCode`
    /// 3000 "cannot direct play", a bound such as the width, or 3001 "not
    /// enough bandwidth", F35): the client decides again for a transcode.
    /// Plex's own code, for the log.
    DirectUnavailable { code: i64 },
    /// Any other refusal, with Plex's own code and text for the log.
    Refused { code: i64, text: String },
}

/// An accepted decision: what Plex chose to serve.
#[derive(Debug, Clone, PartialEq)]
pub struct Decision {
    pub general_code: i64,
    pub delivery: Delivery,
    /// The Media and Part Plex chose, as its decision names them: a direct
    /// play must be exactly the part Cinema asked for (another version of
    /// the item is refused), with exactly the catalogue's key and size.
    pub media_id: Option<i64>,
    pub part_id: Option<i64>,
    pub part_key: Option<String>,
    pub part_size: Option<i64>,
    pub duration_ms: Option<i64>,
    pub container: Option<String>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub width: Option<i64>,
    pub height: Option<i64>,
    pub bitrate_kbps: Option<i64>,
    pub streams: Vec<DecisionStream>,
}

/// One stream of the chosen part and what Plex does with it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionStream {
    #[serde(deserialize_with = "crate::playback::lenient_id")]
    pub id: i64,
    pub stream_type: i64,
    #[serde(default)]
    pub codec: Option<String>,
    #[serde(default)]
    pub decision: Option<String>,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default)]
    pub selected: Option<bool>,
    #[serde(default)]
    pub language_code: Option<String>,
}

/// An optional id, written either way.
fn lenient_opt_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<i64>, D::Error> {
    lenient_id(d).map(Some)
}

/// Plex writes ids as numbers in some answers and strings in decisions.
pub(crate) fn lenient_id<'de, D: serde::Deserializer<'de>>(d: D) -> Result<i64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Id {
        N(i64),
        S(String),
    }
    match Id::deserialize(d)? {
        Id::N(n) => Ok(n),
        Id::S(s) => s.parse().map_err(serde::de::Error::custom),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecisionContainer {
    #[serde(default)]
    size: i64,
    #[serde(default)]
    general_decision_code: Option<i64>,
    #[serde(default)]
    general_decision_text: Option<String>,
    #[serde(default)]
    transcode_decision_code: Option<i64>,
    #[serde(default)]
    direct_play_decision_code: Option<i64>,
    #[serde(default, rename = "Metadata")]
    metadata: Vec<DecisionMetadata>,
}

#[derive(Deserialize)]
struct DecisionMetadata {
    #[serde(default, rename = "Media")]
    media: Vec<DecisionMedia>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DecisionMedia {
    #[serde(default, deserialize_with = "lenient_opt_id")]
    id: Option<i64>,
    #[serde(default)]
    selected: Option<bool>,
    #[serde(default)]
    duration: Option<i64>,
    #[serde(default)]
    container: Option<String>,
    #[serde(default)]
    video_codec: Option<String>,
    #[serde(default)]
    audio_codec: Option<String>,
    #[serde(default)]
    width: Option<i64>,
    #[serde(default)]
    height: Option<i64>,
    #[serde(default)]
    bitrate: Option<i64>,
    #[serde(default, rename = "Part")]
    parts: Vec<DecisionPart>,
}

#[derive(Deserialize)]
struct DecisionPart {
    #[serde(default, deserialize_with = "lenient_opt_id")]
    id: Option<i64>,
    #[serde(default)]
    key: Option<String>,
    #[serde(default)]
    size: Option<i64>,
    #[serde(default)]
    decision: Option<String>,
    #[serde(default, rename = "Stream")]
    streams: Vec<DecisionStream>,
}

fn classify(c: DecisionContainer, params: &PlaybackParams) -> Result<DecisionOutcome, PmsError> {
    let asked_direct_play = params.direct_play.is_some();
    let code = c.general_decision_code.unwrap_or(0);
    if code == 2013 {
        return Ok(DecisionOutcome::RemoteNotAllowed);
    }
    // Any other general refusal is Plex's answer to the whole ask, direct
    // or not, and is classified first.
    if !matches!(code, 1000 | 1001) || c.size < 1 {
        return Ok(DecisionOutcome::Refused {
            code,
            text: c.general_decision_text.unwrap_or_default(),
        });
    }
    // A direct ask Plex declined to play directly (3000, 3001; F35) is that,
    // whatever else it would convert: Cinema never turns a direct ask into
    // a transcode itself.
    if let Some(direct) = c
        .direct_play_decision_code
        .filter(|d| asked_direct_play && (3000..4000).contains(d))
    {
        return Ok(DecisionOutcome::DirectUnavailable { code: direct });
    }
    let media = c
        .metadata
        .into_iter()
        .flat_map(|m| m.media)
        .find(|m| m.selected != Some(false))
        .ok_or_else(|| PmsError::Protocol("accepted decision without media".into()))?;
    let part = media
        .parts
        .into_iter()
        .next()
        .ok_or_else(|| PmsError::Protocol("accepted decision without a part".into()))?;
    let video = part
        .streams
        .iter()
        .find(|s| s.stream_type == 1)
        .and_then(|s| s.decision.as_deref());
    let delivery = match part.decision.as_deref() {
        Some("directplay") if asked_direct_play => Delivery::DirectPlay,
        Some("directplay") => {
            return Err(PmsError::Protocol(
                "Plex chose direct play that was not offered".into(),
            ))
        }
        Some("transcode" | "copy") if video == Some("copy") => Delivery::DirectStream,
        Some("transcode" | "copy") => Delivery::Transcode,
        other => {
            return Err(PmsError::Protocol(format!(
                "unknown part decision {other:?}"
            )))
        }
    };
    // An HLS start needs the transcoder's own yes, not only the general one.
    if delivery != Delivery::DirectPlay && c.transcode_decision_code != Some(1001) {
        return Ok(DecisionOutcome::Refused {
            code: c.transcode_decision_code.unwrap_or(0),
            text: c.general_decision_text.unwrap_or_default(),
        });
    }
    // The subtitle Cinema asked for is burned, and no other subtitle rides
    // as a separate stream Cinema's HLS cannot carry.
    let subtitle_ok =
        part.streams
            .iter()
            .filter(|s| s.stream_type == 3)
            .all(|s| match params.subtitles {
                SubtitleChoice::Burn(id) if s.id == id => s.decision.as_deref() == Some("burn"),
                _ => s.location.as_deref() != Some("segments-subs"),
            });
    let burned_present = match params.subtitles {
        SubtitleChoice::Burn(id) => part
            .streams
            .iter()
            .any(|s| s.id == id && s.stream_type == 3),
        SubtitleChoice::None => true,
    };
    if delivery != Delivery::DirectPlay && !(subtitle_ok && burned_present) {
        return Err(PmsError::Protocol(
            "Plex did not render the requested subtitle".into(),
        ));
    }
    Ok(DecisionOutcome::Accepted(Box::new(Decision {
        general_code: code,
        delivery,
        media_id: media.id,
        part_id: part.id,
        part_key: part.key,
        part_size: part.size,
        duration_ms: media.duration,
        container: media.container,
        video_codec: media.video_codec,
        audio_codec: media.audio_codec,
        width: media.width,
        height: media.height,
        bitrate_kbps: media.bitrate,
        streams: part.streams,
    })))
}

/// One transcode Plex is running, from `/transcode/sessions`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscodeSession {
    pub key: String,
    #[serde(default)]
    pub progress: Option<f64>,
    #[serde(default)]
    pub speed: Option<f64>,
    #[serde(default)]
    pub complete: Option<bool>,
    #[serde(default)]
    pub error: Option<bool>,
    #[serde(default)]
    pub duration: Option<i64>,
    /// Seconds of output available so far.
    #[serde(default)]
    pub max_offset_available: Option<f64>,
}

#[derive(Deserialize)]
struct SessionsContainer {
    #[serde(default, rename = "TranscodeSession")]
    sessions: Vec<TranscodeSession>,
}

/// How Plex classified one playing session, from the owner's
/// `/status/sessions` (listed once the session has reported a timeline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLocation {
    /// `lan` or `wan`.
    pub location: Option<String>,
    pub local: Option<bool>,
}

#[derive(Deserialize)]
struct StatusContainer {
    #[serde(default, rename = "Metadata")]
    metadata: Vec<StatusMetadata>,
}

#[derive(Deserialize)]
struct StatusMetadata {
    #[serde(default, rename = "Session")]
    session: Option<StatusSession>,
    #[serde(default, rename = "Player")]
    player: Option<StatusPlayer>,
    #[serde(default, rename = "TranscodeSession")]
    transcode: Option<StatusTranscode>,
}

#[derive(Deserialize)]
struct StatusSession {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    location: Option<String>,
}

#[derive(Deserialize)]
struct StatusPlayer {
    #[serde(default)]
    local: Option<bool>,
}

#[derive(Deserialize)]
struct StatusTranscode {
    #[serde(default)]
    key: Option<String>,
}

/// Playback state reported on Plex's timeline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimelineState {
    Playing,
    Paused,
    Stopped,
}

impl TimelineState {
    fn word(self) -> &'static str {
        match self {
            Self::Playing => "playing",
            Self::Paused => "paused",
            Self::Stopped => "stopped",
        }
    }
}

/// How a stop request ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopOutcome {
    /// Plex stopped the transcode (2xx).
    Stopped,
    /// Plex no longer has it (404, F9).
    Absent,
}

/// The largest part-read refusal body read to tell its kind (F31's is 91
/// bytes).
const MAX_REFUSAL_BYTES: u64 = 4096;

/// The words of Plex's own refusal of part bytes to a remote viewer without
/// a pass (F31, F40): `text/plain` "Downloading requires a Remote Watch Pass
/// or Plex Pass. …".
const REMOTE_WATCH_PASS: &str = "Remote Watch Pass";

/// Whether a part read's 403 body is Plex's remote-pass refusal.
pub fn is_remote_watch_pass_refusal(body: &[u8]) -> bool {
    std::str::from_utf8(body).is_ok_and(|text| text.contains(REMOTE_WATCH_PASS))
}

/// A part read's 403, by its body: Plex's remote-pass refusal is
/// [`PmsError::Forbidden`] (a final remote refusal); any other 403 is
/// `Status(403)`, which refuses this direct play but says nothing about the
/// viewer's entitlement. A body that cannot be read, or runs past
/// [`MAX_REFUSAL_BYTES`], is the latter; no more than that is ever read.
async fn part_refusal(body: &mut PlexBody) -> PmsError {
    body.limit = MAX_REFUSAL_BYTES;
    let mut read = Vec::new();
    while let Ok(Some(chunk)) = body.next_chunk().await {
        read.extend_from_slice(&chunk);
        if read.len() as u64 >= MAX_REFUSAL_BYTES {
            break;
        }
    }
    if is_remote_watch_pass_refusal(&read) {
        PmsError::Forbidden
    } else {
        PmsError::Status(403)
    }
}

/// A part path as Plex writes it: `/library/parts/{id}/{stamp}/file.{ext}`.
pub fn valid_part_key(key: &str) -> bool {
    let Some(rest) = key.strip_prefix("/library/parts/") else {
        return false;
    };
    let mut it = rest.split('/');
    let (Some(id), Some(stamp), Some(file), None) = (it.next(), it.next(), it.next(), it.next())
    else {
        return false;
    };
    let Some(ext) = file.strip_prefix("file.") else {
        return false;
    };
    valid_key(id) && valid_key(stamp) && is_token_word(ext)
}

/// A streamed body from Plex, bounded in size and stall time.
pub struct PlexBody {
    res: reqwest::Response,
    limit: u64,
    read: u64,
    /// The body must carry exactly `limit` bytes: ending short is a
    /// protocol failure, not an end.
    exact: bool,
}

impl std::fmt::Debug for PlexBody {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PlexBody")
            .field("status", &self.res.status().as_u16())
            .field("read", &self.read)
            .finish()
    }
}

impl PlexBody {
    pub fn status(&self) -> u16 {
        self.res.status().as_u16()
    }

    /// A response header Cinema relays (content type, length, range).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.res.headers().get(name).and_then(|v| v.to_str().ok())
    }

    /// The next chunk, or `None` at the end. Fails if the body passes its
    /// limit or stalls for [`IDLE_TIMEOUT`].
    pub async fn next_chunk(&mut self) -> Result<Option<bytes::Bytes>, PmsError> {
        let chunk = tokio::time::timeout(IDLE_TIMEOUT, self.res.chunk())
            .await
            .map_err(|_| PmsError::Transport("the Plex server stalled".into()))?
            .map_err(|e| PmsError::Transport(e.without_url().to_string()))?;
        match &chunk {
            Some(c) => {
                self.read += c.len() as u64;
                if self.read > self.limit {
                    return Err(PmsError::Protocol("response too large".into()));
                }
            }
            None if self.exact && self.read != self.limit => {
                return Err(PmsError::Protocol("response ended short".into()));
            }
            None => {}
        }
        Ok(chunk)
    }
}

impl PmsClient {
    fn session_request(
        &self,
        path: &str,
        token: &PlexToken,
        wire: &SessionWire,
    ) -> reqwest::RequestBuilder {
        self.session_request_method(reqwest::Method::GET, path, token, wire)
    }

    fn session_request_method(
        &self,
        method: reqwest::Method,
        path: &str,
        token: &PlexToken,
        wire: &SessionWire,
    ) -> reqwest::RequestBuilder {
        let req = self.request_method(method, path, Some(token));
        match wire.forwarded_for {
            Some(addr) => req.header("X-Forwarded-For", addr.to_string()),
            None => req,
        }
    }

    async fn stream(
        req: reqwest::RequestBuilder,
        limit: u64,
        accept: &[u16],
    ) -> Result<PlexBody, PmsError> {
        let res = crate::metrics::send(req.timeout(STREAM_CEILING), Some(FIRST_BYTE_TIMEOUT))
            .await
            .map_err(PmsError::from)?;
        let status = res.status().as_u16();
        if !accept.contains(&status) {
            return Err(match status {
                401 => PmsError::Unauthorized,
                403 => PmsError::Forbidden,
                404 => PmsError::NotFound,
                s => PmsError::Status(s),
            });
        }
        if res.content_length().is_some_and(|n| n > limit) {
            return Err(PmsError::Protocol("response too large".into()));
        }
        Ok(PlexBody {
            res,
            limit,
            read: 0,
            exact: false,
        })
    }

    async fn text(req: reqwest::RequestBuilder) -> Result<String, PmsError> {
        let (body, _) = Self::body(req, MAX_PLAYLIST_BYTES).await?;
        String::from_utf8(body).map_err(|_| PmsError::Protocol("playlist is not UTF-8".into()))
    }

    /// Ask Plex what it will serve for this start (plan §7.2). Every start
    /// asks, direct play included.
    pub async fn decision(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
        params: &PlaybackParams,
    ) -> Result<DecisionOutcome, PmsError> {
        let req = self
            .session_request("/video/:/transcode/universal/decision", token, wire)
            .query(&params.query(wire)?);
        classify(Self::json(req).await?, params)
    }

    /// Start the accepted transcode and read its master playlist. The master
    /// must name this session's index and nothing else (F3).
    pub async fn start_master(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
        params: &PlaybackParams,
    ) -> Result<String, PmsError> {
        let req = self
            .session_request("/video/:/transcode/universal/start.m3u8", token, wire)
            .query(&params.query(wire)?)
            .header("Accept", "application/vnd.apple.mpegurl");
        let master = Self::text(req).await?;
        let expected = format!("session/{}/base/index.m3u8", wire.session);
        let uris: Vec<&str> = master
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect();
        if !master.starts_with("#EXTM3U") || uris != [expected.as_str()] {
            return Err(PmsError::Protocol("unexpected transcode master".into()));
        }
        Ok(master)
    }

    /// The session's index playlist, listing the whole title from zero (F2).
    pub async fn session_index(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
    ) -> Result<String, PmsError> {
        let path = format!(
            "/video/:/transcode/universal/session/{}/base/index.m3u8",
            wire.session
        );
        Self::text(
            self.session_request(&path, token, wire)
                .header("Accept", "application/vnd.apple.mpegurl"),
        )
        .await
    }

    /// One transcoded MPEG-TS segment (`NNNNN.ts`), produced on demand (F2).
    pub async fn segment(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
        number: u32,
    ) -> Result<PlexBody, PmsError> {
        let path = format!(
            "/video/:/transcode/universal/session/{}/base/{number:05}.ts",
            wire.session
        );
        Self::stream(
            self.session_request(&path, token, wire)
                .header("Accept", "video/mp2t"),
            MAX_SEGMENT_BYTES,
            &[200],
        )
        .await
    }

    /// The part's own bytes under an accepted direct-play session. `range`
    /// is relayed as the client sent it; 200, 206 and 416 are answers, and a
    /// 403 is Plex's entitlement refusal for a remote viewer (F7).
    pub async fn part(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
        part_key: &str,
        range: Option<&str>,
        head: bool,
    ) -> Result<PlexBody, PmsError> {
        if !valid_part_key(part_key) {
            return Err(PmsError::Protocol("invalid part key".into()));
        }
        if range.is_some_and(|r| r.len() > 128 || !r.starts_with("bytes=")) {
            return Err(PmsError::Protocol("invalid range".into()));
        }
        let method = if head {
            reqwest::Method::HEAD
        } else {
            reqwest::Method::GET
        };
        let mut req = self
            .session_request_method(method, part_key, token, wire)
            .query(&[("X-Plex-Session-Identifier", wire.session.as_str())])
            .header("Accept", "*/*");
        if let Some(r) = range {
            req = req.header("Range", r);
        }
        Self::stream(req, u64::MAX, &[200, 206, 416]).await
    }

    /// One closed byte range `start..=end` of a part `length` bytes long,
    /// under an accepted direct-play session (playback §5.3). Plex must
    /// answer exactly 206 with `Content-Range: bytes {start}-{end}/{length}`
    /// and exactly that many bytes, at most [`MAX_PART_RANGE_BYTES`]; any
    /// other answer is an error here and nothing of it is relayed. A 403
    /// whose body is the remote-pass refusal (F31) is
    /// [`PmsError::Forbidden`]; any other 403 is `Status(403)`; a 503 (a
    /// session Plex decided to transcode, F36) is `Status(503)`. A redirect
    /// is never followed (`Status(3xx)`).
    pub async fn part_range(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
        part_key: &str,
        start: u64,
        end: u64,
        length: u64,
    ) -> Result<PlexBody, PmsError> {
        if !valid_part_key(part_key)
            || start > end
            || end >= length
            || end - start >= MAX_PART_RANGE_BYTES
        {
            return Err(PmsError::Protocol("invalid part range".into()));
        }
        let req = self
            .session_request(part_key, token, wire)
            .query(&[("X-Plex-Session-Identifier", wire.session.as_str())])
            .header("Accept", "*/*")
            .header("Range", format!("bytes={start}-{end}"));
        let wanted = end - start + 1;
        // A 403's short body says which refusal it is (F31): it is read,
        // bounded, before anything else.
        let mut body = Self::stream(req, wanted.max(MAX_REFUSAL_BYTES), &[206, 403]).await?;
        if body.status() == 403 {
            return Err(part_refusal(&mut body).await);
        }
        body.limit = wanted;
        let range = format!("bytes {start}-{end}/{length}");
        if body.header("content-range") != Some(range.as_str())
            || body
                .header("content-length")
                .is_some_and(|n| n != wanted.to_string())
            || body.header("content-encoding").is_some()
        {
            return Err(PmsError::Protocol("unexpected part range answer".into()));
        }
        body.exact = true;
        Ok(body)
    }

    /// Stop the session's transcode. 2xx and 404 both settle it (F9). A
    /// direct play has nothing to stop (F32: 404) and is never sent one.
    pub async fn stop(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
    ) -> Result<StopOutcome, PmsError> {
        let req = self
            .session_request("/video/:/transcode/universal/stop", token, wire)
            .query(&[("session", wire.session.as_str())]);
        match Self::body(req, 64 * 1024).await {
            Ok(_) => Ok(StopOutcome::Stopped),
            Err(PmsError::NotFound) => Ok(StopOutcome::Absent),
            Err(e) => Err(e),
        }
    }

    /// Report the session on Plex's timeline. Reports keep a transcode alive
    /// (F11, F14) and move the playing account's own history (F8).
    pub async fn timeline(
        &self,
        token: &PlexToken,
        wire: &SessionWire,
        rating_key: &str,
        state: TimelineState,
        time_ms: i64,
        duration_ms: i64,
    ) -> Result<(), PmsError> {
        if !valid_key(rating_key) || time_ms < 0 || duration_ms < 0 {
            return Err(PmsError::Protocol("invalid timeline report".into()));
        }
        let req = self.session_request("/:/timeline", token, wire).query(&[
            ("ratingKey", rating_key.to_owned()),
            ("key", format!("/library/metadata/{rating_key}")),
            ("state", state.word().to_owned()),
            ("time", time_ms.to_string()),
            ("duration", duration_ms.to_string()),
            ("X-Plex-Session-Identifier", wire.session.clone()),
        ]);
        Self::body(req, 64 * 1024).await.map(|_| ())
    }

    /// How Plex classified `wire`'s session, if it lists it. Only the
    /// server owner's token may read this (a shared account gets 403).
    pub async fn session_location(
        &self,
        owner_token: &PlexToken,
        wire: &SessionWire,
    ) -> Result<Option<SessionLocation>, PmsError> {
        let c: StatusContainer =
            Self::json(self.request("/status/sessions", Some(owner_token))).await?;
        let key = format!("/transcode/sessions/{}", wire.session);
        // A transcode is listed by its transcode key; a direct play has none
        // and is listed by `Session.id`, our session identifier, once its
        // first timeline arrived (F29, F37).
        Ok(c.metadata
            .into_iter()
            .find(|m| {
                m.transcode.as_ref().and_then(|t| t.key.as_deref()) == Some(key.as_str())
                    || m.session.as_ref().and_then(|s| s.id.as_deref()) == Some(wire.session())
            })
            .map(|m| SessionLocation {
                location: m.session.and_then(|s| s.location),
                local: m.player.and_then(|p| p.local),
            }))
    }

    /// The transcodes Plex is running for this token.
    pub async fn transcode_sessions(
        &self,
        token: &PlexToken,
    ) -> Result<Vec<TranscodeSession>, PmsError> {
        let c: SessionsContainer =
            Self::json(self.request("/transcode/sessions", Some(token))).await?;
        Ok(c.sessions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_ids_and_part_keys_are_checked() {
        assert!(SessionWire::new("c6bc3054-d703-40f8-be87-04ad3a5d6f79", None).is_ok());
        assert!(SessionWire::new("C6BC3054-D703-40F8-BE87-04AD3A5D6F79", None).is_err());
        assert!(SessionWire::new("../../x", None).is_err());
        assert!(valid_part_key("/library/parts/2/1796338723/file.mkv"));
        for bad in [
            "/library/parts/2/1796338723/file.mkv/../x",
            "/library/parts/2/x/file.mkv",
            "/library/parts/2/1/other.mkv",
            "/library/parts/2/1/file.MKV",
            "https://elsewhere/library/parts/2/1/file.mkv",
        ] {
            assert!(!valid_part_key(bad), "{bad}");
        }
    }

    #[tokio::test]
    async fn an_exact_body_that_ends_short_is_an_error_not_an_end() {
        let body = |exact| PlexBody {
            res: reqwest::Response::from(axum::http::Response::new("short")),
            limit: 10,
            read: 0,
            exact,
        };
        let mut exact = body(true);
        assert_eq!(
            exact.next_chunk().await.expect("chunk").as_deref(),
            Some(&b"short"[..])
        );
        assert!(matches!(
            exact.next_chunk().await,
            Err(PmsError::Protocol(_))
        ));
        let mut open = body(false);
        assert!(open.next_chunk().await.expect("chunk").is_some());
        assert!(open.next_chunk().await.expect("end").is_none());
    }

    #[test]
    fn only_the_remote_pass_body_is_a_remote_refusal() {
        // F31's body, as captured (d3d-read-public).
        assert!(is_remote_watch_pass_refusal(
            b"Downloading requires a Remote Watch Pass or Plex Pass. Visit plex.tv/plans to purchase one."
        ));
        assert!(!is_remote_watch_pass_refusal(b""));
        assert!(!is_remote_watch_pass_refusal(b"<html>403 Forbidden</html>"));
        assert!(!is_remote_watch_pass_refusal(&[0xff, 0xfe]));
    }

    #[test]
    fn parameters_are_validated_and_anchor_at_zero() {
        let wire =
            SessionWire::new("c6bc3054-d703-40f8-be87-04ad3a5d6f79", None).expect("session wire");
        let mut p = PlaybackParams {
            rating_key: "2".into(),
            media_index: 0,
            part_index: 0,
            direct_play: None,
            direct_stream: false,
            max_width: 1280,
            max_height: 720,
            max_video_bitrate_kbps: 3000,
            audio_stream_id: None,
            subtitles: SubtitleChoice::None,
        };
        let q = p.query(&wire).expect("query");
        assert!(q.contains(&("subtitles", "none".into())));
        assert!(q.contains(&("offset", "0".into())));
        assert!(q.contains(&("directPlay", "0".into())));
        assert!(!q.iter().any(|(k, _)| *k == "location"));
        // The audio a decision states is the audio asked for: always
        // encoded, AAC, held to the fixed limits.
        assert!(q.contains(&("directStreamAudio", "0".into())));
        let extra = &q
            .iter()
            .find(|(k, _)| *k == "X-Plex-Client-Profile-Extra")
            .expect("profile")
            .1;
        assert!(extra.contains("audioCodec=aac"));
        for limit in [
            "name=audio.channels&value=2)",
            "name=audio.samplingRate&value=48000)",
            "name=audio.bitrate&value=160)",
        ] {
            assert!(
                extra.contains(&format!(
                    "add-limitation(scope=videoAudioCodec&scopeName=aac&type=upperBound&{limit}"
                )),
                "{extra}"
            );
        }
        p.direct_play = Some(DirectPlayProfile {
            container: "mkv".into(),
            video_codecs: vec!["h264".into()],
            audio_codecs: vec!["aac&x=1".into()],
        });
        assert!(p.query(&wire).is_err());
        p.direct_play = None;
        p.rating_key = "2/../3".into();
        assert!(p.query(&wire).is_err());
    }
}
