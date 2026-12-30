//! Single-owner Plex transcode playback (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md
//! §4, T3b-2).
//!
//! A Shared Start for a Plex import runs here instead of Cinema's receiver
//! actor. In order: the viewer address is admitted (D2), the request becomes
//! a Plex proposal, the request is claimed and owned exactly as Cinema's are,
//! the route and the `starting` Plex row commit before Plex is asked
//! anything (so a crash still owes a stop), Plex decides, the transcode is
//! started and its index read once, and the Start answer is published with
//! the row's move to `active`.
//!
//! Each session then has one actor on this node. It renews the route's
//! lease under a freshly proven authority every few seconds (a refusal ends
//! the session), reports the viewer's progress on Plex's timeline (which keeps
//! the transcode alive, F11), and checks once how an owned server classified
//! a forwarded viewer. Ending retires the route, stops Plex and settles the
//! row; `sweep` settles what an owner left behind.
//!
//! A successor (§5.2, `successor`) is launched through the same path as a
//! fresh Start, naming its predecessor; until the client commits it, it
//! reports only paused timelines and is no activity for either idle clock.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use plurx_core::domain::{
    MediaSessionActivation, MediaSessionRequestClaim, MEDIA_SESSION_PUBLICATION_BLOCKED,
};
use plurx_core::playback_principal::PlaybackPrincipal;
use plurx_core::sharing::{Assignment, StoredImport};
use plurx_core::sharing_file_locators::FileLocatorReference;
use plurx_core::sharing_plex_sessions::{
    PlexDelivery, PlexEndSettled, PlexProducerKind, PlexProgress, PlexSessionIntent,
    PlexSessionOwner, PlexSessionRenewal, PlexSessionRow, PlexSessionWrite, PlexSourceRecipe,
};
use plurx_core::sharing_receiver_progress::ReceiverProgressOutcome;
use plurx_core::store::sharing_catalogue::ReceiverCatalogueScope;
use plurx_plex::playback::{
    DecisionOutcome, Delivery, PlaybackParams, SessionWire, SubtitleChoice, TimelineState,
};
use plurx_plex::{PlexToken, PmsClient, PmsError};
use sha2::{Digest, Sha256};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::http::error::ApiError;
use crate::http::hls::{CreateSession, StartResponse};
use crate::http::shared_receiver_playback::successor::{AckReplay, AckReplies};
use crate::playback_control::{ControlRequestV1, EffectiveSelection, VOD_LEASE_TIMEOUT_MS};
use crate::sharing_client::PeerError;
use crate::state::{clock_ms, AppState};

use super::account::{PlayingAccount, TokenSource};
use super::address::{admit, attached_networks, ViewerAddress};
use super::end::{end_once, EndAttempt, LastPosition, Settlement};
use super::hls::{normalise_index, PlexIndex};
use super::reader::{PlayablePart, PlexReader};

/// How often a session renews its lease and reports its timeline.
const RENEW_EVERY: Duration = Duration::from_secs(10);
/// How far each renewal moves the route's lease (the store allows 30 s).
const LEASE_MS: i64 = 30_000;
/// One playback request to Plex: a transcode start answers slower than a
/// catalogue read.
const PLAYBACK_TIMEOUT: Duration = Duration::from_secs(30);
/// How many timelines the owned-server classification check waits for Plex
/// to list the session before giving up on it.
const D2_ATTEMPTS: u32 = 3;
/// A session no request has touched for this long ends as `expired`: the
/// VOD control lease, and Cinema's sliding idle TTL for a VOD session
/// (`vodserve::SESSION_IDLE_TTL`), which a Cinema receiver's Source ends by.
const IDLE_TIMEOUT: Duration = Duration::from_millis(VOD_LEASE_TIMEOUT_MS as u64);
/// How long a Start waits for the session it supersedes to be stopped and
/// settled before it asks for its own slot; an unsettled one still counts.
const SUPERSEDE_WAIT: Duration = Duration::from_secs(10);
/// A viewer position older than this is reported to Plex as paused there:
/// the client stopped reporting, so it is not known to be playing, and a
/// paused timeline still keeps the transcode alive (F14).
pub(crate) const REPORT_STALE: Duration = Duration::from_secs(30);

fn refusal(status: StatusCode, code: &'static str, message: &'static str) -> ApiError {
    ApiError::typed(status, code, message)
}

fn unavailable() -> ApiError {
    refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "sharing_start_unavailable",
        "Shared playback is unavailable",
    )
}

/// Plex refused playback away from its server's home network (2013 on a
/// decision, F4/F6/F15), or a direct play's part bytes (403, F7): the
/// neutral final code, never Plex's 401/403 (A-C7792419).
pub(crate) fn remote_not_allowed() -> ApiError {
    refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        "sharing_plex_remote_not_allowed",
        "This Plex server does not allow playback away from its home network",
    )
}

fn unsupported() -> ApiError {
    refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        "sharing_start_unsupported",
        "This Plex server cannot play this request",
    )
}

pub(crate) fn invalid() -> ApiError {
    refusal(
        StatusCode::BAD_REQUEST,
        "sharing_invalid_request",
        "Invalid shared start request",
    )
}

fn conflict() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_start_conflict",
        "This shared playback request changed",
    )
}

fn capacity() -> ApiError {
    refusal(
        StatusCode::TOO_MANY_REQUESTS,
        "sharing_start_capacity",
        "This Plex server is already playing as much as it may",
    )
}

/// A shared (not owned) server, and a viewer who is not the account that
/// imported it and has no link the server is shared with (D1): answered by
/// the decision, the Start and the catalogue reads alike (T4c). Linking is
/// web-only and native apps show the sentence as sent, so it names where.
pub(crate) fn viewer_link_required() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_viewer_link_required",
        VIEWER_LINK_REQUIRED,
    )
}
pub(crate) const VIEWER_LINK_REQUIRED: &str = "To watch from this Plex server, link a Plex account it is shared with under Settings → Account in the Cinema web app.";

/// Forwarding headers from a peer that is not a trusted proxy (D2).
pub(crate) fn viewer_address_unverified() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_viewer_address_unverified",
        "This server cannot confirm where the viewer is",
    )
}

/// A Plex catalogue read failure, as a Start answers it. The import's own
/// token rejected answers as the Start's own 401 does (the reader already
/// marked it for the administrator); a viewer's token rejected never says
/// the import is dead.
fn reader_failure(error: PeerError, viewer_admin: bool) -> ApiError {
    use crate::sharing_client::{SourceCredential, SourceFailure};
    match error {
        PeerError::Busy { .. } => capacity(),
        PeerError::DirectSourceFailed {
            reason: SourceFailure::CredentialsRejected,
            credential: SourceCredential::Import,
        } => super::account::token_rejected(viewer_admin),
        PeerError::DirectSourceFailed {
            reason: SourceFailure::CredentialsRejected,
            credential: SourceCredential::Viewer,
        } => super::account::viewer_token_rejected(),
        _ => unavailable(),
    }
}

/// A direct ask that will not play directly (playback §5.3, T6 slice C):
/// the client's capabilities do not cover the part, the viewer capped the
/// quality or chose a subtitle or another audio track, a cluster member
/// cannot serve direct play, Plex answered with a transcode (1001, 3000,
/// 3001), or Plex refused a part read with anything but its remote-pass
/// refusal or a 503 (F36). The client decides again, once, with
/// `force=transcode`. Cinema never moves a direct ask to HLS itself.
pub(crate) fn direct_unavailable() -> ApiError {
    const CODE: &str = "sharing_plex_direct_unavailable";
    refusal(
        StatusCode::UNPROCESSABLE_ENTITY,
        CODE,
        crate::http::shared_receiver_ingress::viewer_sentence(CODE),
    )
}

/// What a Start asks Plex for, and what the answer reports back.
struct Proposal {
    params: PlaybackParams,
    rung: crate::transcode::Rung,
    quality_auto: bool,
    audio_track: Option<i64>,
    subtitle_burn: Option<i64>,
    /// Set for a direct play: the exact part its bytes come from.
    direct: Option<DirectPart>,
}

/// The part a direct play serves, as the catalogue lists it (playback
/// §5.3): Plex's decision must name exactly this Media, Part, key and size.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DirectPart {
    pub(crate) media_id: i64,
    pub(crate) part_id: i64,
    pub(crate) part_key: String,
    pub(crate) length: u64,
    pub(crate) mime: &'static str,
    pub(crate) duration_ms: i64,
}

/// Owner decision 2 (T6 design consult): native clients ship their handling
/// of `sharing_plex_direct_unavailable` (re-decide once with
/// `force=transcode`) one release before any direct Start is allowed, so a
/// client of the release before never meets a direct answer it cannot
/// recover from. That is the only reason left: the captures this gate once
/// waited for (T0-D1/D2, D3; F28-F43) are measured and built in. This is the
/// one point that refuses direct Starts, with the Start's typed refusal,
/// after the request is proposed and before anything is claimed or asked of
/// Plex; the release after the native one removes it. Tests drive the
/// direct path below it through the `cfg(test)` seam
/// [`direct_starts_measured_for_test`].
fn direct_start_awaiting_captures() -> Result<(), ApiError> {
    #[cfg(test)]
    if DIRECT_STARTS_MEASURED.with(std::cell::Cell::get) {
        return Ok(());
    }
    Err(unsupported())
}

#[cfg(test)]
thread_local! {
    static DIRECT_STARTS_MEASURED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Lift [`direct_start_awaiting_captures`] for the current test thread
/// (a `#[tokio::test]` runs its tasks on it), as the release after the
/// native clients' will for everyone.
#[cfg(test)]
pub(crate) fn direct_starts_measured_for_test() {
    DIRECT_STARTS_MEASURED.with(|measured| measured.set(true));
}

/// Whether every cluster member serves a Plex direct play
/// (`PLEX_DIRECT_CAPABILITY`). A test
/// thread can stand in a member that lacks it
/// ([`direct_members_unready_for_test`]), as the validation harness does
/// with a process emulating the older binary.
async fn direct_members_ready(state: &AppState) -> bool {
    #[cfg(test)]
    if DIRECT_MEMBERS_UNREADY.with(std::cell::Cell::get) {
        return false;
    }
    state.cluster.permits_plex_direct().await.unwrap_or(false)
}

#[cfg(test)]
thread_local! {
    static DIRECT_MEMBERS_UNREADY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Stand in a cluster member without `plex_direct_v1` for the current
/// test thread.
#[cfg(test)]
pub(crate) fn direct_members_unready_for_test() {
    DIRECT_MEMBERS_UNREADY.with(|unready| unready.set(true));
}

/// What a direct play's byte-path refusal is remembered by: the viewer's
/// player and the part. Its next direct Start for that part answers
/// `direct_unavailable` at once, so the client's Start recovery decides
/// again for a transcode instead of asking Plex for the same refusal.
fn direct_refusal_key(player_key: &str, part_key: &str) -> String {
    format!("{player_key}\0{part_key}")
}

/// Plex's container name and the part file extensions it is written with:
/// a direct play's container comes from the catalogue's `Media.container`,
/// and the part key's extension must agree (amendment 5).
fn container_extension_agrees(container: &str, extension: &str) -> bool {
    match container {
        "mp4" => matches!(extension, "mp4" | "m4v"),
        "mpegts" => matches!(extension, "ts" | "m2ts"),
        other => other == extension,
    }
}

/// The direct-play proposal (playback §5.3, T6 slice C): the file's own
/// container, video codec and default audio codec, offered only when Cinema's
/// engine finds the client's capabilities cover the part
/// ([`super::coverage::covers`]), with the client's own bounds and no bitrate
/// cap below the file (F35). A direct play plays the default audio and no
/// subtitle (subtitles are burned, A-C6661321), at the source's own quality:
/// a capped quality, a subtitle, another audio track or anything coverage
/// cannot judge answers `sharing_plex_direct_unavailable` before Plex is
/// asked, and the client decides again for a transcode.
fn propose_direct(request: &CreateSession, part: &PlayablePart) -> Result<Proposal, ApiError> {
    if request.height.is_some()
        || request.subtitle_burn.is_some_and(|s| s >= 0)
        || request.subtitle.is_some_and(|s| s >= 0)
        || request.native_subtitles == Some(true)
    {
        return Err(direct_unavailable());
    }
    let (default_index, audio_codec) = part.default_audio.clone().ok_or_else(direct_unavailable)?;
    if request.audio.is_some_and(|a| a >= 0 && a != default_index) {
        return Err(direct_unavailable());
    }
    let container = part.container.clone().ok_or_else(direct_unavailable)?;
    let video_codec = part
        .video_codec
        .as_deref()
        .map(str::to_ascii_lowercase)
        .ok_or_else(direct_unavailable)?;
    let extension = part
        .part_key
        .rsplit_once("/file.")
        .map(|(_, ext)| ext)
        .ok_or_else(direct_unavailable)?;
    if !container_extension_agrees(&container, extension) {
        return Err(direct_unavailable());
    }
    let mime = crate::http::stream::file_content_type(std::path::Path::new(&part.part_key));
    if !crate::http::sharing_direct_wire::DIRECT_MIMES.contains(&mime) {
        return Err(direct_unavailable());
    }
    let caps = request.caps.as_ref().ok_or_else(direct_unavailable)?;
    let bounds = super::coverage::covers(caps, part).ok_or_else(direct_unavailable)?;
    let length = part
        .size
        .and_then(|size| u64::try_from(size).ok())
        .filter(|size| *size > 0)
        .ok_or_else(direct_unavailable)?;
    let duration_ms = part.duration_ms.ok_or_else(direct_unavailable)?;
    let rung = crate::transcode::ladder(None)
        .pop()
        .ok_or_else(unsupported)?;
    Ok(Proposal {
        params: PlaybackParams {
            rating_key: part.rating_key.clone(),
            media_index: part.media_index,
            part_index: part.part_index,
            direct_play: Some(plurx_plex::playback::DirectPlayProfile {
                container,
                video_codecs: vec![video_codec],
                audio_codecs: vec![audio_codec],
            }),
            direct_stream: false,
            // The client's own display and decoder bounds, never inflated,
            // and no bitrate cap below the file: Plex compares the file with
            // both (F35: 3000 for a width, 3001 for bandwidth).
            max_width: bounds.max_width,
            max_height: bounds.max_height,
            max_video_bitrate_kbps: plurx_plex::playback::MAX_VIDEO_BITRATE_KBPS,
            audio_stream_id: None,
            subtitles: SubtitleChoice::None,
        },
        rung,
        quality_auto: false,
        audio_track: Some(default_index),
        subtitle_burn: None,
        direct: Some(DirectPart {
            media_id: part.media_id,
            part_id: part.part_id,
            part_key: part.part_key.clone(),
            length,
            mime,
            duration_ms,
        }),
    })
}

/// Map a `CreateSession` onto a Plex proposal (playback §4). Every session
/// starts at zero and the client seeks, so `start` is not sent.
fn propose(request: &CreateSession, part: &PlayablePart) -> Result<Proposal, ApiError> {
    if request.presentation.as_deref()
        == Some(crate::http::sharing_direct_wire::DIRECT_PRESENTATION)
    {
        return propose_direct(request, part);
    }
    // Plex burns every subtitle this slice plays (A-D71FE0BC), and the
    // Start answer cannot tell a client that asked for a native track that
    // it was burned instead: refused rather than silently dropped.
    if request.native_subtitles == Some(true) && request.subtitle.is_some_and(|s| s >= 0) {
        return Err(refusal(
            StatusCode::UNPROCESSABLE_ENTITY,
            "sharing_plex_subtitle_unsupported",
            "Subtitles from this Plex server can only be burned in",
        ));
    }
    let wanted = request.height.or(part.source_height).unwrap_or(1080);
    let rung = crate::transcode::ladder(Some(wanted))
        .into_iter()
        .next()
        .or_else(|| crate::transcode::ladder(None).pop())
        .ok_or_else(unsupported)?;
    let max_height = u32::try_from(rung.height).map_err(|_| unsupported())?;
    // 16:9 at the rung's height, rounded to an even width.
    let max_width = (max_height * 16 + 9) / 18 * 2;
    let audio_track = request.audio.filter(|a| *a >= 0);
    let audio_stream_id = audio_track
        .map(|index| part.audio.get(&index).copied().ok_or_else(invalid))
        .transpose()?;
    let subtitle_burn = request
        .subtitle_burn
        .or(request.subtitle)
        .filter(|s| *s >= 0);
    let subtitles = match subtitle_burn {
        Some(index) => SubtitleChoice::Burn(*part.subtitles.get(&index).ok_or_else(invalid)?),
        None => SubtitleChoice::None,
    };
    let h264 = part
        .video_codec
        .as_deref()
        .is_some_and(|codec| codec.eq_ignore_ascii_case("h264"));
    let unscaled = part
        .source_height
        .is_some_and(|height| height <= rung.height);
    Ok(Proposal {
        params: PlaybackParams {
            rating_key: part.rating_key.clone(),
            media_index: part.media_index,
            part_index: part.part_index,
            direct_play: None,
            direct_stream: h264 && unscaled,
            max_width,
            max_height,
            max_video_bitrate_kbps: rung
                .total_kbps
                .saturating_sub(plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT)
                .max(64),
            audio_stream_id,
            subtitles,
        },
        rung,
        quality_auto: request.quality_auto.unwrap_or(request.height.is_none()),
        audio_track,
        subtitle_burn,
        direct: None,
    })
}

/// The store playback identity of one Start, as Cinema's
/// `receiver_playback_id`: unique per Start, so a fresh Start from the same
/// player never collides with the live session's playback pointer, and
/// identical on an exact retry, which claims under it again and replays.
fn plex_playback_id(user_id: i64, playback_id: &str, request_id: &str) -> String {
    let digest = Sha256::new()
        .chain_update(b"plurx.plex.playback-id.v2\0")
        .chain_update(user_id.to_be_bytes())
        .chain_update((playback_id.len() as u64).to_be_bytes())
        .chain_update(playback_id.as_bytes())
        .chain_update(request_id.as_bytes())
        .finalize();
    format!("plex-{}", hex::encode(&digest[..16]))
}

/// The viewer's player, recorded on the Plex row: a fresh Start with the
/// same key supersedes the player's live session.
fn plex_player_key(user_id: i64, playback_id: &str) -> String {
    let digest = Sha256::new()
        .chain_update(b"plurx.plex.player-key.v1\0")
        .chain_update(user_id.to_be_bytes())
        .chain_update(playback_id.as_bytes())
        .finalize();
    hex::encode(digest)
}

/// One viewer's Shared Start for a Plex import, as the receiver ingress
/// verified and parsed it.
pub(crate) struct StartInput {
    pub(crate) user_id: i64,
    pub(crate) login_hash: String,
    pub(crate) import: StoredImport,
    pub(crate) scope: ReceiverCatalogueScope,
    pub(crate) reference: FileLocatorReference,
    pub(crate) request: serde_json::Value,
    pub(crate) request_id: String,
    pub(crate) playback_id: String,
    pub(crate) headers: HeaderMap,
    pub(crate) peer: Option<SocketAddr>,
    /// Whether the viewer is an administrator: chooses the sentence of a
    /// rejected import token (A-29363311).
    pub(crate) viewer_admin: bool,
}

fn json_answer(body: String) -> Response {
    (
        StatusCode::OK,
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::CONTENT_TYPE, "application/json"),
        ],
        body,
    )
        .into_response()
}

/// The Shared Start for a Plex import (playback §4 "Start answer").
pub(crate) async fn start(state: &AppState, input: StartInput) -> Result<Response, ApiError> {
    let reader = PlexReader::open(
        &state.sharing.plex,
        &state.sharing.key,
        state,
        &input.import,
    )
    .await
    .map_err(|error| reader_failure(error, input.viewer_admin))?;
    let viewer = admit(
        &input.headers,
        input.peer,
        &state.trusted_proxies,
        crate::http::client_ip(&input.headers, input.peer, &state.trusted_proxies),
        reader.target(),
        &attached_networks(),
    )
    .map_err(|_| viewer_address_unverified())?;
    let (answer, _) = launch(
        state,
        Launch {
            user_id: input.user_id,
            login_hash: input.login_hash,
            import: input.import,
            scope: input.scope,
            reference: input.reference,
            request: input.request,
            request_id: input.request_id,
            playback_id: input.playback_id,
            viewer,
            viewer_admin: input.viewer_admin,
            reader,
            kind: Kind::Fresh,
        },
    )
    .await?;
    Ok(json_answer(answer))
}

/// What a Start is: a viewer's own, which supersedes its player's older
/// sessions, or a prepared successor, which supersedes nothing until the
/// client commits to it (playback §5.2).
pub(super) enum Kind {
    Fresh,
    Successor {
        predecessor: Arc<PlexSession>,
        slot: Uuid,
        deadline: Instant,
        /// The ask it is staged for: its own digest (playback §5.2).
        digest: String,
    },
}

/// One Start, once the viewer is admitted, through the internal path every
/// Plex Start takes.
pub(super) struct Launch<'a> {
    pub(super) user_id: i64,
    pub(super) login_hash: String,
    pub(super) import: StoredImport,
    pub(super) scope: ReceiverCatalogueScope,
    pub(super) reference: FileLocatorReference,
    pub(super) request: serde_json::Value,
    pub(super) request_id: String,
    pub(super) playback_id: String,
    pub(super) viewer: ViewerAddress,
    pub(super) viewer_admin: bool,
    pub(super) reader: PlexReader<'a>,
    pub(super) kind: Kind,
}

/// The internal Plex Start: propose, claim and own the request, activate
/// the route and the `starting` row, register the session, and publish its
/// answer once Plex has started the transcode. Returns the published answer
/// and the session, whose actor is running; an exact retry replays the
/// answer and starts nothing.
pub(super) async fn launch(
    state: &AppState,
    launch: Launch<'_>,
) -> Result<(String, Option<Arc<PlexSession>>), ApiError> {
    let Launch {
        user_id,
        login_hash,
        import,
        scope,
        reference,
        request,
        request_id,
        playback_id: player_playback,
        viewer,
        viewer_admin,
        reader,
        kind,
    } = launch;
    let typed: CreateSession = serde_json::from_value(request.clone()).map_err(|_| invalid())?;
    // The one gate (owner decision 2), ahead of every other direct answer:
    // until the native release, a direct ask answers only this.
    if typed.presentation.as_deref() == Some(crate::http::sharing_direct_wire::DIRECT_PRESENTATION)
    {
        direct_start_awaiting_captures()?;
    }
    let part = reader
        .playable_part(
            state,
            &reference.item,
            &reference.file_id,
            &reference.revision,
        )
        .await
        .map_err(|error| reader_failure(error, viewer_admin))?;
    let proposal = propose(&typed, &part)?;
    // A direct play's answer names the viewer's own file alias.
    let file_base = match &proposal.direct {
        Some(_) => {
            // A mixed-version cluster plays nothing directly until every
            // member can serve, forward and end a direct play.
            if !direct_members_ready(state).await {
                return Err(direct_unavailable());
            }
            // Plex already refused this player this part's bytes (a part
            // 503 or a 403 other than the remote pass): its Start recovery
            // lands here and is answered for a transcode (§5.3 rule 3).
            if state
                .sharing
                .plex_sessions
                .direct_refused(&direct_refusal_key(
                    &plex_player_key(user_id, &player_playback),
                    &part.part_key,
                ))
            {
                return Err(direct_unavailable());
            }
            crate::http::shared_artwork::receiver_key(state)
                .await
                .ok()
                .flatten()
                .and_then(|key| key.issue(&reference).ok())
                .map(|locator| locator.file_base())
                .ok_or_else(unavailable)?
        }
        None => String::new(),
    };
    let plex_session = Uuid::new_v4();
    let intent = PlexSessionIntent {
        scope,
        user_id,
        login_hash: login_hash.clone(),
        recipe: PlexSourceRecipe {
            kind: PlexProducerKind::PlexSource,
            version: 1,
            reference: reference.item.clone(),
            lifecycle_generation: reference.lifecycle_generation,
            file_id: reference.file_id.clone(),
            file_revision: reference.revision.clone(),
            plex_session,
            parent_login_hash: login_hash,
            request_json: request.to_string(),
        },
    };
    let members = PlexReader::plex_members(state)
        .await
        .map_err(|_| unavailable())?;
    let authority = state
        .store
        .prepare_plex_session_authority(intent.clone())
        .await
        .map_err(|_| unavailable())?
        .ok_or_else(unavailable)?;
    let principal = PlaybackPrincipal::LocalUser { user_id };
    let playback_id = plex_playback_id(user_id, &player_playback, &request_id);
    let player_key = plex_player_key(user_id, &player_playback);
    let player_key_for_session = player_key.clone();
    let fingerprint = intent.recipe.request_fingerprint().map_err(|_| invalid())?;
    let incarnation = plex_session.to_string();
    let now = clock_ms();
    match state
        .store
        .claim_media_session_request(
            &principal,
            &request_id,
            &fingerprint,
            &playback_id,
            &incarnation,
            now,
            now + LEASE_MS,
        )
        .await
        .map_err(|_| unavailable())?
    {
        MediaSessionRequestClaim::Acquired { incarnation_id } if incarnation_id == incarnation => {}
        // An exact retry of a Start already answered: the authority was
        // proven again above, and the published answer is replayed. A
        // successor's request id is fresh, so it never replays.
        MediaSessionRequestClaim::Resolved(route) if matches!(kind, Kind::Fresh) => {
            let plex = serde_json::from_str::<serde_json::Value>(&route.recipe_json)
                .ok()
                .is_some_and(|recipe| {
                    recipe.get("kind").and_then(|k| k.as_str()) == Some("plex_source")
                });
            if !plex || route.response_json == "{}" {
                return Err(conflict());
            }
            return Ok((route.response_json, None));
        }
        MediaSessionRequestClaim::Resolved(_)
        | MediaSessionRequestClaim::InFlight { .. }
        | MediaSessionRequestClaim::Conflict
        | MediaSessionRequestClaim::Overloaded => return Err(conflict()),
        MediaSessionRequestClaim::Acquired { .. } => return Err(unavailable()),
    }
    let fail_claim = || async {
        if let Err(error) = state
            .store
            .fail_media_session_request(&principal, &request_id, &incarnation, clock_ms())
            .await
        {
            tracing::warn!(target: "plurx::sharing", %plex_session, %error,
                "could not release a Plex start claim; it expires on its own");
        }
    };
    if !state
        .store
        .assign_media_session_request_owner(
            &principal,
            &request_id,
            &incarnation,
            &state.node_id,
            clock_ms(),
        )
        .await
        .map_err(|_| unavailable())?
    {
        return Err(unavailable());
    }
    // A fresh Start from the same player replaces the session it is
    // playing: that one is stopped first, so the import's budget counts
    // only what is still unsettled. A successor supersedes nothing: its
    // predecessor plays on until the client commits.
    if matches!(kind, Kind::Fresh) {
        supersede(state, user_id, &player_key, plex_session).await;
    }
    // The account it plays as (T4b): chosen here, after the claim, so an
    // exact retry above replayed without asking plex.tv. A successor keeps
    // its predecessor's account (D3), and never asks. The account's own
    // Plex view count now is the baseline End decides by (T6 consult A),
    // from a read the Start makes anyway: the Viewer's proof, the
    // Importer's part. A successor takes its predecessor's at the commit.
    let (account, baseline) = match &kind {
        Kind::Fresh => {
            match super::account::confirm(state, &reader, user_id, viewer_admin, &part.rating_key)
                .await
            {
                Ok((account, viewer_count)) => {
                    let baseline = match account.source {
                        TokenSource::Viewer => viewer_count,
                        TokenSource::Importer => Some(part.view_count),
                        TokenSource::Admin => None,
                    };
                    (account, baseline)
                }
                Err(error) => {
                    fail_claim().await;
                    return Err(error);
                }
            }
        }
        Kind::Successor { predecessor, .. } => (predecessor.account.clone(), None),
    };
    // Choosing the account may have waited on plex.tv (up to its timeout,
    // longer behind another request's fetch for the same user), whatever
    // account it chose, and a supersession waits on the predecessor's End:
    // every fresh Start proves its authority again before it activates (the
    // store refuses an observation older than 5 s). A successor asked
    // nothing and superseded nothing.
    let (members, authority) = if matches!(kind, Kind::Fresh) {
        let proven = async {
            let members = PlexReader::plex_members(state).await.ok()?;
            let authority = state
                .store
                .prepare_plex_session_authority(intent.clone())
                .await
                .ok()??;
            Some((members, authority))
        };
        match proven.await {
            Some(proven) => proven,
            None => {
                fail_claim().await;
                return Err(unavailable());
            }
        }
    } else {
        (members, authority)
    };
    let record = reader.record();
    let owned_server = record.owner_kind == plurx_core::plex_source::PlexOwnerKind::Owned;
    let linked_user_id = record.linked_user_id;
    let now = clock_ms();
    let activation = MediaSessionActivation {
        incarnation_id: incarnation.clone(),
        session_id: Uuid::new_v4().to_string(),
        principal: principal.clone(),
        playback_id,
        recovery_epoch: Uuid::new_v4().to_string(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some(request_id.clone()),
        request_fingerprint: fingerprint,
        owner_node_id: state.node_id.clone(),
        recipe_json: serde_json::to_string(&intent.recipe).map_err(|_| invalid())?,
        response_json: "{}".into(),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + LEASE_MS,
        expected_desired_revision: None,
    };
    let row = PlexSessionRow {
        playing_account: account.label(),
        playing_user_id: account.playing_user_id(),
        playing_account_uuid: account.account_uuid.clone(),
        connection: reader.target().base_url.clone(),
        rating_key: part.rating_key.clone(),
        part_key: part.part_key.clone(),
        proposal: if proposal.direct.is_some() {
            PlexDelivery::Direct
        } else {
            PlexDelivery::Transcode
        },
        viewer_address: Some(viewer.recorded().to_string()),
        player_key,
        predecessor: match &kind {
            Kind::Fresh => None,
            Kind::Successor { predecessor, .. } => Some(predecessor.incarnation),
        },
    };
    let route = match state
        .store
        .activate_plex_media_session(&authority, &activation, &row, members.as_ref())
        .await
    {
        Ok(Some(outcome)) => outcome.route,
        // The import's transcode budget, or an authority that moved.
        Ok(None) => {
            fail_claim().await;
            return Err(capacity());
        }
        Err(_) => {
            fail_claim().await;
            return Err(unavailable());
        }
    };
    let session_id = Uuid::parse_str(&route.session_id).map_err(|_| unavailable())?;
    let wire = SessionWire::new(&incarnation, viewer.forwarded()).map_err(|_| unavailable())?;
    let client = Arc::new(
        reader
            .playback_client(PLAYBACK_TIMEOUT)
            .map_err(|error| reader_failure(error, viewer_admin))?,
    );
    let prepared = match &kind {
        Kind::Fresh => None,
        Kind::Successor {
            predecessor,
            deadline,
            ..
        } => Some(Prepared {
            predecessor: Arc::downgrade(predecessor),
            deadline: *deadline,
            committed: false,
        }),
    };
    let session = Arc::new(PlexSession {
        session_id,
        incarnation: plex_session,
        owner_node_id: state.node_id.clone(),
        owner_epoch: route.owner_epoch,
        import_id: import.summary.id,
        linked_user_id,
        owned_server,
        intent,
        viewer,
        client,
        token: account.token.clone(),
        // D2 reads the owner's `/status/sessions`: the import's token is the
        // owner's on an owned server, whichever account plays (F18).
        owner_token: owned_server.then(|| reader.token().clone()),
        account,
        wire,
        rating_key: part.rating_key.clone(),
        file_base,
        direct: proposal.direct.clone(),
        player_key: player_key_for_session,
        live: Mutex::new(Live {
            lease_expires_at_ms: route.lease_expires_at_ms,
            refused: false,
            ending: None,
            highest_segment: None,
            delivered_bytes: 0,
            reported: None,
            control: None,
            last_activity: Instant::now(),
            open_bodies: 0,
            prepared,
            watched: false,
            baseline,
            handed_over: false,
            bytes_moved_at: None,
            recorded_end: None,
            timeline_sent: false,
        }),
        handoff: Mutex::new(match &kind {
            Kind::Fresh => successor::Handoff::default(),
            Kind::Successor { digest, .. } => successor::Handoff::staged_for(digest.clone()),
        }),
        served: std::sync::OnceLock::new(),
        ending: CancellationToken::new(),
        phase: watch::channel(EndPhase::Live).0,
    });
    // Registered before Plex is asked, so a superseding Start finds a
    // session still starting here and ends it through its own End, and the
    // sweep leaves it to this node. Until the answer is published it serves
    // nothing (`served` is unset); a failed start removes it as it ends.
    state.sharing.plex_sessions.insert(Arc::clone(&session));
    // A successor whose ask was withdrawn while it started is not published
    // and Plex is never asked for it: it ends through the ordinary End.
    if let Kind::Successor {
        predecessor, slot, ..
    } = &kind
    {
        if !predecessor.attach_successor(*slot, &session) {
            session.abandon(state);
            return Err(unavailable());
        }
    }
    let answer = session.begin(state, &proposal, members.as_ref()).await?;
    tokio::spawn(run(state.clone(), Arc::clone(&session)));
    Ok((answer, Some(session)))
}

/// Where a session's ending stands; DELETE answers once access has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum EndPhase {
    Live,
    /// The route is ended: no request is served any more.
    Retired,
    /// Plex was told, or gave up on, and the row is settled.
    Settled,
}

/// What the media layer serves, fixed once Start is answered.
pub(crate) struct Served {
    pub(crate) duration_ms: i64,
    /// The answer as stored, and what Plex chose: a progress beat is
    /// written only under this exact published session.
    pub(crate) response_json: String,
    pub(crate) delivery: PlexDelivery,
    pub(crate) media: ServedMedia,
}

/// A transcode's HLS, or a direct play's part bytes.
pub(crate) enum ServedMedia {
    Hls(Box<HlsServed>),
    Direct(DirectPart),
}

/// A transcode's cached playlists and what its Start answered.
pub(crate) struct HlsServed {
    pub(crate) index: PlexIndex,
    pub(crate) master: String,
    pub(crate) height: i64,
    pub(crate) effective: EffectiveSelection,
    /// The published Start answer: what an offer of this session as a
    /// successor names (session, playlist, control bootstrap).
    pub(crate) start: StartResponse,
}

impl Served {
    pub(crate) fn hls(&self) -> Option<&HlsServed> {
        match &self.media {
            ServedMedia::Hls(hls) => Some(&**hls),
            ServedMedia::Direct(_) => None,
        }
    }

    pub(crate) fn direct(&self) -> Option<&DirectPart> {
        match &self.media {
            ServedMedia::Direct(part) => Some(part),
            ServedMedia::Hls(_) => None,
        }
    }
}

/// Where the viewer is (playback §6 "T4a"): an accepted control exchange
/// or an applied beat, or, until the first of those, the start of the first
/// segment it fetched.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reported {
    pub(crate) position_ms: i64,
    /// Playback rate 0 or a `hold` demand.
    pub(crate) paused: bool,
    pub(crate) at: Instant,
    /// Seeded from the first segment fetch, not reported by the viewer.
    pub(crate) seeded: bool,
}

struct Live {
    lease_expires_at_ms: i64,
    /// A renewal was refused: the authority is gone.
    refused: bool,
    /// Why the session is ending, once it is.
    ending: Option<&'static str>,
    highest_segment: Option<u32>,
    delivered_bytes: i64,
    /// The viewer's own last report, seeded at the first segment fetch;
    /// the timeline, the status and End's stopped timeline carry it.
    /// `None` until a segment was fetched: then Plex hears no position.
    reported: Option<Reported>,
    /// The control fence: the client instance and its highest sequence.
    control: Option<(String, u64)>,
    /// When a request last reached this session, and how many response
    /// bodies are still open: the idle clock.
    last_activity: Instant,
    open_bodies: u32,
    /// Set on a prepared successor (playback §5.2).
    prepared: Option<Prepared>,
    /// Whether the last applied beat said watched: End then scrobbles the
    /// viewer's own account (T4d, amendment 10). A commit moves it to the
    /// successor, so the playback's last End is the one that scrobbles.
    watched: bool,
    /// The playing account's own Plex view count when the playback started
    /// (absent = 0; `None` unknown): End scrobbles only if Plex has not
    /// counted the view itself since (T6 consult A). A commit copies it to
    /// the successor with the watched state.
    baseline: Option<i64>,
    /// Set at the commit of a successor: this session's watched state is
    /// the successor's now, and a late beat here no longer sets it.
    handed_over: bool,
    /// When a direct play last moved bytes to the viewer.
    bytes_moved_at: Option<Instant>,
    /// Why a direct play ended, when its later requests answer a reason
    /// rather than a bare 404 (amendment 10).
    recorded_end: Option<super::direct::DirectEnd>,
    /// Plex took a timeline of this session (T6 slice C): the owned-server
    /// check counts its attempts only from then.
    timeline_sent: bool,
}

/// A session started as a prepared successor. Until the client commits it
/// is not what the viewer watches: it reports only paused timelines at its
/// predecessor's position, is no activity, and is withdrawn at `deadline`.
struct Prepared {
    predecessor: std::sync::Weak<PlexSession>,
    deadline: Instant,
    committed: bool,
}

/// One Plex playback on this node, keyed by its bearer session id.
pub(crate) struct PlexSession {
    pub(crate) session_id: Uuid,
    /// Plex's `session` and the route's incarnation.
    pub(crate) incarnation: Uuid,
    owner_node_id: String,
    pub(crate) owner_epoch: i64,
    import_id: Uuid,
    linked_user_id: i64,
    owned_server: bool,
    intent: PlexSessionIntent,
    pub(crate) viewer: ViewerAddress,
    pub(crate) client: Arc<PmsClient>,
    /// The playing account's token: every call of the session's own
    /// transcode (decision, start, index, segments, timeline, stop).
    pub(crate) token: PlexToken,
    /// The owner's token on an owned server, for the D2 check only.
    owner_token: Option<PlexToken>,
    /// The account the session plays as (T4b); a successor keeps it.
    pub(crate) account: PlayingAccount,
    pub(crate) wire: SessionWire,
    rating_key: String,
    /// The viewer's own file alias (`{file_base}`), on a direct play only:
    /// its Start answer's byte URL, and what a byte request's locator must
    /// name exactly.
    file_base: String,
    /// The part a direct play serves, as proposed; `None` on a transcode.
    direct: Option<DirectPart>,
    /// The viewer's player (the row's player key): a byte-path refusal is
    /// remembered by it and the part.
    player_key: String,
    live: Mutex<Live>,
    /// The make-before-break bookkeeping of the session the viewer watches.
    handoff: Mutex<successor::Handoff>,
    served: std::sync::OnceLock<Served>,
    ending: CancellationToken,
    phase: watch::Sender<EndPhase>,
}

impl PlexSession {
    fn owner(&self) -> PlexSessionOwner {
        PlexSessionOwner {
            incarnation_id: self.incarnation,
            owner_node_id: self.owner_node_id.clone(),
            owner_epoch: self.owner_epoch,
            now_ms: clock_ms(),
        }
    }

    pub(crate) fn user_id(&self) -> i64 {
        self.intent.user_id
    }

    pub(crate) fn intent(&self) -> &PlexSessionIntent {
        &self.intent
    }

    pub(crate) fn served(&self) -> Option<&Served> {
        self.served.get()
    }

    /// A published transcode's HLS; `None` for a direct play.
    pub(crate) fn hls(&self) -> Option<&HlsServed> {
        self.served()?.hls()
    }

    /// Whether this session plays the part's bytes directly (T3b-3a).
    pub(crate) fn is_direct(&self) -> bool {
        self.direct.is_some()
    }

    /// Plex decides, the transcode starts, its index is read once, and the
    /// Start answer is published. Any failure after the route exists ends
    /// the session through the ordinary End, so Plex is never left owing.
    async fn begin(
        self: &Arc<Self>,
        state: &AppState,
        proposal: &Proposal,
        members: Option<&plurx_core::plex_source::PlexSourceMembers>,
    ) -> Result<String, ApiError> {
        // Asked to end before Plex was asked anything: Plex owes nothing.
        if self.ending.is_cancelled() {
            self.abandon(state);
            return Err(unavailable());
        }
        let decision = match self
            .client
            .decision(&self.token, &self.wire, &proposal.params)
            .await
        {
            Ok(DecisionOutcome::Accepted(decision)) => {
                super::metrics::decided(super::metrics::Decision::Accepted);
                self.account.accepted(state);
                decision
            }
            Ok(refused) => {
                super::metrics::decided(match &refused {
                    DecisionOutcome::RemoteNotAllowed => super::metrics::Decision::RemoteNotAllowed,
                    _ => super::metrics::Decision::Refused,
                });
                let direct_ask = proposal.direct.is_some();
                let error = match &refused {
                    DecisionOutcome::RemoteNotAllowed => {
                        tracing::info!(target: "plurx::sharing", incarnation = %self.incarnation,
                            reason = "plex_remote_not_allowed", "Plex refused remote playback");
                        remote_not_allowed()
                    }
                    DecisionOutcome::DirectUnavailable { code } => {
                        tracing::info!(target: "plurx::sharing", incarnation = %self.incarnation,
                            plex_code = code, reason = "plex_direct_unavailable",
                            "Plex will not play a direct ask directly");
                        direct_unavailable()
                    }
                    DecisionOutcome::Refused { code, text } => {
                        tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                            plex_code = code, plex_text = %text, "Plex refused the playback decision");
                        unsupported()
                    }
                    DecisionOutcome::Accepted(_) => unavailable(),
                };
                self.refused_start(state, members, direct_ask).await;
                return Err(error);
            }
            Err(error) => {
                super::metrics::decided(super::metrics::Decision::Error);
                let answer = self.start_failure(state, "decision", &error);
                self.abandon(state);
                return Err(answer);
            }
        };
        let prepared = match &proposal.direct {
            Some(part) => self.begin_direct(part, &decision),
            None => self.begin_transcode(state, proposal, &decision).await,
        };
        let (answer, served) = match prepared {
            Ok(prepared) => prepared,
            Err(error) => {
                self.abandon(state);
                return Err(error);
            }
        };
        // A session asked to end while it started (superseded) is not
        // published: it ends through the ordinary End.
        if self.ending.is_cancelled() {
            self.abandon(state);
            return Err(unavailable());
        }
        // The decision and the transcode start can outlast an authority
        // observation: publication proves it again.
        let published = match state
            .store
            .prepare_plex_session_authority(self.intent.clone())
            .await
        {
            Ok(Some(authority)) => state
                .store
                .activate_plex_session(&authority, &self.owner(), served.delivery, &answer, members)
                .await
                .ok(),
            _ => None,
        };
        if published != Some(PlexSessionWrite::Written) {
            self.abandon(state);
            return Err(unavailable());
        }
        // Set once, here, before the session is registered.
        let _ = self.served.set(served);
        // A direct play's first timeline, at 0 and before the answer: Plex
        // lists a direct session only once a timeline arrived (F37), so the
        // owned-server check can find it before any meaningful byte moves.
        // A timeline at 0 records nothing (F34, F39).
        // Plex refusing the account here (T4b) is the Start's own answer:
        // the viewer-token refusal, never a 200 for a session that ends. Any
        // other failure is retried by the owned-server check's ticks.
        if self.is_direct() {
            if let Err(error) = self.start_timeline().await {
                if matches!(error, PmsError::Unauthorized | PmsError::Forbidden) {
                    let answer = self.start_failure(state, "timeline", &error);
                    self.abandon(state);
                    return Err(answer);
                }
            }
        }
        Ok(answer)
    }

    /// A direct play's first timeline (`playing` at 0, harmless per F34
    /// and F39), sent until Plex takes one: Plex lists the session only
    /// from then (F37).
    async fn start_timeline(&self) -> Result<(), PmsError> {
        let Some(served) = self.served() else {
            return Ok(());
        };
        let sent = self
            .client
            .timeline(
                &self.token,
                &self.wire,
                &self.rating_key,
                TimelineState::Playing,
                0,
                served.duration_ms,
            )
            .await;
        match &sent {
            Ok(()) => self.timeline_sent(),
            Err(error) => {
                tracing::debug!(target: "plurx::sharing", incarnation = %self.incarnation, %error,
                    "Plex direct start timeline failed");
            }
        }
        sent
    }

    /// Remember that Plex refused this player this part's bytes (§5.3
    /// rule 3): its next direct Start answers `direct_unavailable`.
    pub(crate) fn refuse_direct_part(&self, state: &AppState) {
        if let Some(part) = &self.direct {
            state
                .sharing
                .plex_sessions
                .refuse_direct(direct_refusal_key(&self.player_key, &part.part_key));
        }
    }

    /// Plex took a timeline of this session: it lists the session from now
    /// on (F37), and the owned-server check counts its attempts from here.
    fn timeline_sent(&self) {
        self.live.lock().expect("plex session").timeline_sent = true;
    }

    fn has_sent_timeline(&self) -> bool {
        self.live.lock().expect("plex session").timeline_sent
    }

    /// A transcode Plex accepted: the transcode starts, its index is read
    /// once, and the HLS Start answer is built. `Err` abandons the session.
    async fn begin_transcode(
        &self,
        state: &AppState,
        proposal: &Proposal,
        decision: &plurx_plex::playback::Decision,
    ) -> Result<(String, Served), ApiError> {
        if decision.delivery == Delivery::DirectPlay {
            return Err(unsupported());
        }
        let index = async {
            self.client
                .start_master(&self.token, &self.wire, &proposal.params)
                .await
                .map_err(|e| self.start_failure(state, "start", &e))?;
            let raw = self
                .client
                .session_index(&self.token, &self.wire)
                .await
                .map_err(|e| self.start_failure(state, "index", &e))?;
            normalise_index(&raw).map_err(|error| {
                tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                    %error, "Plex playback start failed");
                unsupported()
            })
        }
        .await?;
        let height = decision
            .height
            .filter(|h| (1..=16_384).contains(h))
            .unwrap_or(proposal.rung.height);
        let rung = crate::transcode::Rung {
            height,
            total_kbps: proposal.rung.total_kbps,
            peak_kbps: proposal.rung.peak_kbps,
        };
        let master = super::hls::master(
            u64::from(rung.peak_kbps) * 1000,
            decision.width,
            decision.height,
        )
        .map_err(|_| unsupported())?;
        let (answer, start) = self.answer(&index, height, rung).ok_or_else(unavailable)?;
        let served = Served {
            duration_ms: index.duration_ms(),
            response_json: answer.clone(),
            delivery: PlexDelivery::Transcode,
            media: ServedMedia::Hls(Box::new(HlsServed {
                index,
                master,
                height,
                effective: EffectiveSelection {
                    candidate_id: None,
                    quality_auto: proposal.quality_auto,
                    height,
                    audio_track: proposal.audio_track,
                    audio_alternates: false,
                    // Every selected subtitle is burned (A-D71FE0BC).
                    subtitle_burn: proposal.subtitle_burn,
                    audio_offset_ms: 0,
                    codec: "server_selected".into(),
                    dynamic_range: None,
                },
                start,
            })),
        };
        Ok((answer, served))
    }

    /// A direct play Plex decided (playback §5.3): only `directplay` of
    /// exactly the Media, Part, key and size asked for. A direct ask Plex
    /// answers with a transcode (1001) is refused with its own code, and
    /// the client decides again; another version of the item, or another
    /// key or size, is refused. Nothing is started at Plex for a direct
    /// play; the answer is Cinema's direct wire, unchanged.
    fn begin_direct(
        &self,
        part: &DirectPart,
        decision: &plurx_plex::playback::Decision,
    ) -> Result<(String, Served), ApiError> {
        if decision.delivery != Delivery::DirectPlay {
            tracing::info!(target: "plurx::sharing", incarnation = %self.incarnation,
                plex_code = decision.general_code, reason = "plex_direct_unavailable",
                "Plex answered a direct ask with a transcode");
            return Err(direct_unavailable());
        }
        let exact = decision.media_id == Some(part.media_id)
            && decision.part_id == Some(part.part_id)
            && decision.part_key.as_deref() == Some(part.part_key.as_str())
            && decision.part_size.and_then(|size| u64::try_from(size).ok()) == Some(part.length);
        if !exact {
            tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                reason = "plex_direct_part_mismatch",
                "Plex decided another part than the one asked for");
            return Err(unsupported());
        }
        let answer = self.direct_answer(part).ok_or_else(unavailable)?;
        Ok((
            answer.clone(),
            Served {
                duration_ms: part.duration_ms,
                response_json: answer,
                delivery: PlexDelivery::Direct,
                media: ServedMedia::Direct(part.clone()),
            },
        ))
    }

    /// The direct Start answer: Cinema's `SharedDirectStart`, built through
    /// the same checks as a Source's, on the viewer's own file alias with
    /// this session's bearer id. Canonical JSON, as the store requires.
    fn direct_answer(&self, part: &DirectPart) -> Option<String> {
        let direct = crate::http::sharing_direct_wire::SourceDirectStart {
            session_id: self.session_id.to_string(),
            control_epoch: self.owner_epoch,
            length: part.length,
            mime: part.mime.to_owned(),
        };
        let answer = crate::http::sharing_direct_wire::SharedDirectStart::new(
            &self.file_base,
            self.session_id,
            &direct,
        )
        .ok()?;
        let value = serde_json::to_value(&answer).ok()?;
        serde_json::to_string(&value).ok()
    }

    /// The Start answer, through the same projection checks as Cinema's
    /// shared Start: a synthetic source session stands in for the Source.
    fn answer(
        &self,
        index: &PlexIndex,
        height: i64,
        rung: crate::transcode::Rung,
    ) -> Option<(String, StartResponse)> {
        let source = Uuid::new_v4();
        let control = crate::playback_control::ControlBootstrap::new(
            &source.to_string(),
            &Uuid::new_v4().to_string(),
            self.owner_epoch,
            VOD_LEASE_TIMEOUT_MS,
        )?;
        let response = StartResponse {
            processed_upgrade: None,
            delivered_audio: None,
            quality_catalog_status: None,
            display_aware_auto_protocol: None,
            quality_candidate_id: None,
            quality_candidates: None,
            measured_candidate_outputs: None,
            enhancement: None,
            hdr10plus: None,
            effective_processing: None,
            session_id: source.to_string(),
            playlist_url: format!("/api/v1/hls/{source}/master.m3u8"),
            duration_ms: Some(index.duration_ms()),
            start_seconds: 0.0,
            media_origin_ms: Some(0),
            height,
            encoder: "plex".into(),
            vod: true,
            startup_seek_ready_ms: None,
            ladder: vec![rung],
            prior_kbps: None,
            delivered_dynamic_range: None,
            delivered_hdr10plus: None,
            delivered_dolby_vision_profile: None,
            control: Some(control),
            plan_notes: Vec::new(),
        };
        let projected = crate::http::sharing_playback_wire::project_shared_start_with_receiver(
            response,
            source,
            self.session_id,
            self.incarnation,
            self.owner_epoch,
            false,
        )
        .ok()?;
        // The stored answer is canonical JSON, as the store requires.
        let value = serde_json::to_value(&projected).ok()?;
        Some((serde_json::to_string(&value).ok()?, projected))
    }

    /// A PMS failure during Start. Tokens never reach logs; the incarnation
    /// is the session's log identity, never the viewer's bearer session.
    /// Only a 401 is a rejected token (T4b): it forgets a viewer's token and
    /// answers the account's own code; a 403 refuses access, not the sign-in.
    /// Under a viewer's own account a 403 is their share refusing the title,
    /// final like an item the share hides (`sharing_plex_viewer_not_permitted`).
    fn start_failure(&self, state: &AppState, stage: &'static str, error: &PmsError) -> ApiError {
        tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation, stage,
            %error, "Plex playback start failed");
        match error {
            PmsError::Unauthorized => {
                self.account.rejected(state);
                self.account.rejected_answer()
            }
            PmsError::Forbidden if self.account.source == TokenSource::Viewer => {
                super::account::not_permitted()
            }
            PmsError::Status(429 | 503) => capacity(),
            PmsError::Protocol(_) => unsupported(),
            _ => unavailable(),
        }
    }

    /// Plex refused the playing token mid-session (T4b): a 401 rejected it,
    /// a 403 refused this session access. Either ends the session
    /// (`revoked`); only a 401 forgets a viewer's token. Later requests
    /// answer as an ended route, never 401/403 (A-C7792419); the client
    /// reopens, and its fresh decision answers the typed code.
    pub(crate) fn access_refused(&self, state: &AppState, error: &PmsError) -> bool {
        if !matches!(error, PmsError::Unauthorized | PmsError::Forbidden) {
            return false;
        }
        tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation, %error,
            reason = "plex_access_refused", "Plex refused the session's account; ending it");
        if matches!(error, PmsError::Unauthorized) {
            self.account.rejected(state);
        }
        self.request_end("revoked");
        true
    }

    /// A refused decision: Plex holds no transcode. The route ends, Plex is
    /// told anyway (a direct ask has nothing to stop, F32), and the row is
    /// settled `absent`.
    async fn refused_start(
        &self,
        state: &AppState,
        members: Option<&plurx_core::plex_source::PlexSourceMembers>,
        direct_ask: bool,
    ) {
        let reason = self.start_failure_reason();
        self.request_end(reason);
        self.retire(state, reason).await;
        if !direct_ask {
            let _ = self.client.stop(&self.token, &self.wire).await;
        }
        settle(state, self.incarnation, Settlement::Absent, members).await;
        // Gone from the registry before it reads as settled.
        state.sharing.plex_sessions.remove(self.session_id);
        self.phase.send_replace(EndPhase::Settled);
    }

    /// A Start that cannot be answered after Plex may have begun: the
    /// ordinary End, in the background.
    fn abandon(self: &Arc<Self>, state: &AppState) {
        self.request_end(self.start_failure_reason());
        let state = state.clone();
        let session = Arc::clone(self);
        tokio::spawn(async move { session.finish(&state).await });
    }

    /// Why a Start that could not be answered ends: a successor is
    /// `replaced` (its predecessor plays on), anything else `deleted`.
    fn start_failure_reason(&self) -> &'static str {
        if self.live.lock().expect("plex session").prepared.is_some() {
            "replaced"
        } else {
            "deleted"
        }
    }

    /// Ask this session to end. The first reason is kept.
    pub(crate) fn request_end(&self, reason: &'static str) {
        let mut live = self.live.lock().expect("plex session");
        if live.ending.is_none() {
            live.ending = Some(reason);
        }
        drop(live);
        self.ending.cancel();
    }

    /// Whether requests are still served: not ending, never refused a
    /// renewal, and inside the lease the last successful renewal set.
    pub(crate) fn serving(&self, now_ms: i64) -> bool {
        let live = self.live.lock().expect("plex session");
        live.ending.is_none() && !live.refused && live.lease_expires_at_ms > now_ms
    }

    pub(crate) fn lease_expires_at_ms(&self) -> i64 {
        self.live.lock().expect("plex session").lease_expires_at_ms
    }

    /// Wait until the session's access has ended, at most `limit`.
    pub(crate) async fn retired(&self, limit: Duration) -> bool {
        let mut phase = self.phase.subscribe();
        tokio::time::timeout(limit, phase.wait_for(|p| *p >= EndPhase::Retired))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// A request reached this session: its idle clock starts again. An
    /// uncommitted successor is no activity (playback §5.2 "Idle end").
    pub(crate) fn touch(&self) {
        self.live
            .lock()
            .expect("plex session")
            .active(Instant::now());
    }

    /// Plex refused a direct play's part bytes (its remote-pass 403, F31;
    /// any other 403 or a 503, F36): the session ends, and its later
    /// requests answer that reason. The first reason is kept.
    pub(crate) fn end_direct(&self, reason: super::direct::DirectEnd) {
        tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
            reason = reason.as_str(), "Plex refused the part's bytes; ending the session");
        self.live
            .lock()
            .expect("plex session")
            .recorded_end
            .get_or_insert(reason);
        self.request_end("revoked");
    }

    /// The reason a direct play's later requests answer, if one was
    /// recorded when it ended.
    pub(crate) fn recorded_end(&self) -> Option<super::direct::DirectEnd> {
        self.live.lock().expect("plex session").recorded_end
    }

    /// A response body opens if fewer than `max` are open already.
    pub(crate) fn try_open_body(self: &Arc<Self>, max: u32) -> Option<OpenBody> {
        let mut live = self.live.lock().expect("plex session");
        if live.open_bodies >= max {
            return None;
        }
        live.open_bodies += 1;
        live.active(Instant::now());
        Some(OpenBody(Arc::clone(self)))
    }

    /// A response body opens; the session is not idle until it closes.
    pub(crate) fn open_body(self: &Arc<Self>) -> OpenBody {
        let mut live = self.live.lock().expect("plex session");
        live.open_bodies = live.open_bodies.saturating_add(1);
        live.active(Instant::now());
        OpenBody(Arc::clone(self))
    }

    /// When a request last reached this session.
    pub(crate) fn last_activity(&self) -> Instant {
        self.live.lock().expect("plex session").last_activity
    }

    /// Whether the session has been idle past [`IDLE_TIMEOUT`] at `now`:
    /// no open body, and no request for longer than the timeout (strictly,
    /// as Cinema's VOD reap).
    pub(crate) fn idle_at(&self, now: Instant) -> bool {
        let live = self.live.lock().expect("plex session");
        live.open_bodies == 0 && now.saturating_duration_since(live.last_activity) > IDLE_TIMEOUT
    }

    /// Where the control lease ends from `now_ms`: the idle deadline, as
    /// Cinema's VOD control answers it.
    pub(crate) fn idle_deadline_ms(&self, now_ms: i64) -> i64 {
        let elapsed = self.last_activity().elapsed();
        let remaining = IDLE_TIMEOUT.saturating_sub(elapsed);
        now_ms.saturating_add(i64::try_from(remaining.as_millis()).unwrap_or(i64::MAX))
    }

    /// One actor tick at `now`: an uncommitted successor past its deadline
    /// is withdrawn (`replaced`), an idle session ends `expired`, otherwise
    /// the lease is renewed. `Err` names why the session ends; its end has
    /// already been requested.
    pub(crate) async fn tick(&self, state: &AppState, now: Instant) -> Result<(), &'static str> {
        let result = if self.prepared_expired(now) {
            tracing::info!(target: "plurx::sharing", incarnation = %self.incarnation,
                reason = "replaced", "uncommitted Plex successor past its deadline; withdrawing it");
            Err("replaced")
        } else if self.idle_at(now) {
            tracing::info!(target: "plurx::sharing", incarnation = %self.incarnation,
                reason = "expired", "Plex session idle; ending it");
            Err("expired")
        } else {
            self.renew(state).await
        };
        if let Err(reason) = result {
            self.request_end(reason);
        }
        result
    }

    /// Wait until the session is settled, at most `limit`.
    async fn settled_within(&self, limit: Duration) -> bool {
        let mut phase = self.phase.subscribe();
        tokio::time::timeout(limit, phase.wait_for(|p| *p >= EndPhase::Settled))
            .await
            .is_ok_and(|r| r.is_ok())
    }

    /// A segment this session served: progress for the status. The first
    /// one fetched seeds the viewer's position at that segment's start, so
    /// a client that reports late (Apple sends control only on a change,
    /// and its first beat about 10 s in) is never reported ahead of where
    /// it started, and goes `paused` after [`REPORT_STALE`] without a
    /// report.
    pub(crate) fn served_segment(&self, number: u32, bytes: i64) {
        let start = self
            .hls()
            .and_then(|hls| hls.index.segment_start_ms(number));
        let now = Instant::now();
        let mut live = self.live.lock().expect("plex session");
        live.active(now);
        if live.reported.is_none() {
            if let Some(start) = start {
                live.reported = Some(Reported {
                    position_ms: start,
                    paused: false,
                    at: now,
                    seeded: true,
                });
            }
        }
        live.highest_segment = Some(live.highest_segment.map_or(number, |h| h.max(number)));
        live.delivered_bytes = live.delivered_bytes.saturating_add(bytes);
    }

    /// How far the viewer has fetched, estimated from the segments served:
    /// the status's `fetched_end_ms` and control's `fetched_through_ms`.
    pub(crate) fn fetched_ms(&self) -> i64 {
        let (Some(served), Some(hls)) = (self.served(), self.hls()) else {
            return 0;
        };
        let highest = self.live.lock().expect("plex session").highest_segment;
        let segments = i64::from(hls.index.segments().max(1));
        highest.map_or(0, |n| {
            (i64::from(n) * served.duration_ms / segments).min(served.duration_ms)
        })
    }

    /// The viewer reported `position_ms` at `now`. `paused` is `None` for
    /// a beat, which says nothing about the rate: the last control's stays.
    pub(crate) fn report_position(&self, position_ms: i64, paused: Option<bool>, now: Instant) {
        let mut live = self.live.lock().expect("plex session");
        let paused = paused.unwrap_or_else(|| live.reported.is_some_and(|r| r.paused));
        live.reported = Some(Reported {
            position_ms: position_ms.max(0),
            paused,
            at: now,
            seeded: false,
        });
    }

    /// What this session tells Plex at `now`: the last reported (or
    /// seeded) position, paused when the viewer paused or nothing was
    /// reported for more than [`REPORT_STALE`]. `None` before any segment
    /// was fetched: Plex is told no position rather than a made-up one
    /// (a paused 0 could reset its `viewOffset`).
    pub(crate) fn own_position(&self, now: Instant) -> Option<(TimelineState, i64)> {
        let duration = self.served().map_or(i64::MAX, |served| served.duration_ms);
        if self.is_direct() {
            return self.direct_position(now, duration);
        }
        let r = self.live.lock().expect("plex session").reported?;
        Some((
            if r.paused || now.saturating_duration_since(r.at) > REPORT_STALE {
                TimelineState::Paused
            } else {
                TimelineState::Playing
            },
            r.position_ms.min(duration),
        ))
    }

    /// A direct play's timeline (playback §5.3, amendment 4): nothing until
    /// the viewer's own position arrived in a beat (T4a), so Plex is never
    /// told a made-up position (the Start's own timeline at 0 aside, which
    /// records nothing, F39). Then `playing` while bytes moved in the last
    /// [`REPORT_STALE`], otherwise `paused`, at the beat's position. Plex
    /// records it as it records a transcode's (F38: a resume point from
    /// mid-title, one view past its threshold, once per Plex session), and
    /// End reads Plex's own count before it marks (T4d).
    fn direct_position(&self, now: Instant, duration: i64) -> Option<(TimelineState, i64)> {
        let live = self.live.lock().expect("plex session");
        let reported = live.reported.filter(|r| !r.seeded)?;
        let moving = live
            .bytes_moved_at
            .is_some_and(|moved| now.saturating_duration_since(moved) <= REPORT_STALE);
        let state = if moving {
            TimelineState::Playing
        } else {
            TimelineState::Paused
        };
        Some((state, reported.position_ms.clamp(0, duration.max(0))))
    }

    /// Bytes a direct play moved to the viewer: activity, the status's
    /// delivered bytes, and the direct timeline's state.
    pub(crate) fn moved_bytes(&self, bytes: usize) {
        let now = Instant::now();
        let mut live = self.live.lock().expect("plex session");
        live.active(now);
        live.bytes_moved_at = Some(now);
        live.delivered_bytes = live
            .delivered_bytes
            .saturating_add(i64::try_from(bytes).unwrap_or(i64::MAX));
    }

    /// What Plex hears from this session at `now`. An uncommitted successor
    /// is not what the viewer watches: it is paused where its predecessor
    /// is, and silent once the predecessor is gone or has no position.
    pub(crate) fn plex_position(&self, now: Instant) -> Option<(TimelineState, i64)> {
        match self.uncommitted_predecessor() {
            Some(predecessor) => {
                let (_, position) = predecessor?.own_position(now)?;
                Some((TimelineState::Paused, position))
            }
            None => self.own_position(now),
        }
    }

    pub(crate) fn delivered_bytes(&self) -> i64 {
        self.live.lock().expect("plex session").delivered_bytes
    }

    /// The control fence: a sequence below the one this client instance
    /// already sent is stale.
    pub(crate) fn fence(&self, client_instance_id: &str, sequence: u64) -> bool {
        let mut live = self.live.lock().expect("plex session");
        if let Some((instance, last)) = &live.control {
            if instance == client_instance_id && sequence < *last {
                return false;
            }
        }
        live.control = Some((client_instance_id.to_owned(), sequence));
        true
    }

    /// One renewal (playback §3 "Renew"): the import and its link are read
    /// again, the authority is proven again, and the lease moves only under
    /// it. `Err` names why the session must end.
    pub(crate) async fn renew(&self, state: &AppState) -> Result<(), &'static str> {
        let refused = |live: &Mutex<Live>| {
            live.lock().expect("plex session").refused = true;
            Err("revoked")
        };
        // The sealed token is re-resolved: an import that is gone, or whose
        // linking account unlinked, no longer plays.
        let linked = match state.store.plex_import(self.import_id).await {
            Ok(Some(record)) => {
                state
                    .sharing
                    .key
                    .open_plex(
                        plurx_core::secrets::PlexSecret::ServerToken {
                            import: self.import_id,
                            client_identifier: &record.client_identifier,
                        },
                        &record.token,
                    )
                    .is_ok()
                    && matches!(
                        state.store.get_plex_account(self.linked_user_id).await,
                        Ok(Some(_))
                    )
            }
            Ok(None) => false,
            Err(_) => return self.transient(),
        };
        if !linked {
            return refused(&self.live);
        }
        let authority = match state
            .store
            .prepare_plex_session_authority(self.intent.clone())
            .await
        {
            Ok(Some(authority)) => authority,
            Ok(None) => return refused(&self.live),
            Err(_) => return self.transient(),
        };
        let members = match PlexReader::plex_members(state).await {
            Ok(members) => members,
            Err(_) => return self.transient(),
        };
        let owner = self.owner();
        let lease = owner.now_ms + LEASE_MS;
        match state
            .store
            .renew_plex_session(
                &authority,
                &PlexSessionRenewal {
                    owner,
                    lease_expires_at_ms: lease,
                },
                members.as_ref(),
            )
            .await
        {
            Ok(PlexSessionWrite::Written) => {
                let mut live = self.live.lock().expect("plex session");
                live.lease_expires_at_ms = live.lease_expires_at_ms.max(lease);
                Ok(())
            }
            Ok(PlexSessionWrite::Refused) => refused(&self.live),
            Ok(PlexSessionWrite::Unsupported) | Err(_) => self.transient(),
        }
    }

    /// A progress beat (plan §8, playback §6 "T4a"), under exactly the
    /// conditions Cinema's receiver applies: the beat's login, user, import
    /// and item are the session's, it names this session, the Start is
    /// published, the session is still serving and is what the viewer
    /// watches (not an uncommitted successor). The write goes through
    /// Cinema's ordered writer under the Plex authority, proven afresh.
    /// `Err` answers `503 sharing_progress_session_binding_unavailable`; a
    /// stale or conflicting beat carries the current sequence. A beat is
    /// no idle activity, as in Cinema.
    pub(crate) async fn record_progress(
        &self,
        state: &AppState,
        user_id: i64,
        login_hash: &str,
        import: Uuid,
        item: &plurx_core::sharing::SourceId,
        beat: &crate::http::shared_receiver_playback::ReceiverProgressBeat,
    ) -> Result<(ReceiverProgressOutcome, Option<i64>), ()> {
        let reference = &self.intent.recipe.reference;
        if self.intent.user_id != user_id
            || self.intent.login_hash != login_hash
            || reference.import_id != import
            || &reference.item_id != item
            || self.awaiting_commit()
            || self.session_id.to_string() != beat.session_id
        {
            return Err(());
        }
        let Some(served) = self.served() else {
            return Err(());
        };
        if !self.serving(clock_ms()) {
            return Err(());
        }
        let authority = state
            .store
            .prepare_plex_session_authority(self.intent.clone())
            .await
            .map_err(|_| ())?
            .ok_or(())?;
        let members = PlexReader::plex_members(state).await.map_err(|_| ())?;
        let outcome = state
            .store
            .save_plex_progress(
                &authority,
                &PlexProgress {
                    owner: self.owner(),
                    session_id: self.session_id,
                    delivery: served.delivery,
                    response_json: served.response_json.clone(),
                    rating_key: self.rating_key.clone(),
                    sequence: beat.sequence,
                    position_ms: beat.position_ms,
                    duration_ms: beat.duration_ms,
                    watched: beat.watched,
                },
                members.as_ref(),
            )
            .await
            .map_err(|_| ())?;
        let current = match outcome {
            ReceiverProgressOutcome::Applied | ReceiverProgressOutcome::Replay => {
                self.report_position(beat.position_ms, None, Instant::now());
                let mut live = self.live.lock().expect("plex session");
                if !live.handed_over {
                    live.watched = beat.watched;
                }
                None
            }
            ReceiverProgressOutcome::Stale | ReceiverProgressOutcome::Conflict => state
                .store
                .remote_watch(import, reference.library_id.clone(), item.clone(), user_id)
                .await
                .map_err(|_| ())?
                .map(|watch| watch.sequence),
            ReceiverProgressOutcome::Refused => None,
        };
        Ok((outcome, current))
    }

    /// A renewal that could not be decided: the session goes on until its
    /// lease runs out.
    fn transient(&self) -> Result<(), &'static str> {
        if self.lease_expires_at_ms() <= clock_ms() {
            Err("revoked")
        } else {
            Ok(())
        }
    }

    /// The viewer's progress on Plex's timeline, which keeps the transcode
    /// alive (F11). A failed report changes nothing, unless Plex refused the
    /// account (T4b), which ends the session.
    async fn report(&self, state: &AppState) {
        if let Err(error) = self.report_at(Instant::now()).await {
            self.access_refused(state, &error);
        }
    }

    /// The timeline report as of `now` (playback §6 "T4a").
    pub(crate) async fn report_at(&self, now: Instant) -> Result<(), PmsError> {
        let Some(served) = self.served() else {
            return Ok(());
        };
        // No position known (nothing fetched yet, or an uncommitted
        // successor whose predecessor is gone): nothing is reported.
        let Some((state, position)) = self.plex_position(now) else {
            return Ok(());
        };
        if let Err(error) = self
            .client
            .timeline(
                &self.token,
                &self.wire,
                &self.rating_key,
                state,
                position,
                served.duration_ms,
            )
            .await
        {
            tracing::debug!(target: "plurx::sharing", incarnation = %self.incarnation, %error,
                "Plex timeline report failed");
            return Err(error);
        }
        self.timeline_sent();
        Ok(())
    }

    /// D2 on an owned server: a forwarded viewer that Plex classified `lan`
    /// would be playing as local. `None` while Plex has not listed it yet (or
    /// its list could not be read). A direct play is found by `Session.id`;
    /// Plex says `wan` for it even for a LAN player (F29), so only a `lan`
    /// answer acts: the check is negative only.
    async fn classified_local(&self) -> Option<bool> {
        let location = self
            .client
            .session_location(self.owner_token.as_ref()?, &self.wire)
            .await
            .ok()??;
        Some(location.location.as_deref() == Some("lan"))
    }

    /// End: retire the route, stop Plex with backoff until it settles, and
    /// settle the row (playback §4 "End and sweep").
    async fn finish(&self, state: &AppState) {
        let reason = self
            .live
            .lock()
            .expect("plex session")
            .ending
            .unwrap_or("deleted");
        tracing::info!(target: "plurx::sharing", incarnation = %self.incarnation, reason,
            "Plex session ending");
        // A successor the client never committed to ends with it.
        self.withdraw_successor();
        self.retire(state, route_reason(reason)).await;
        // The stopped timeline leaves Plex's viewOffset where the viewer
        // last was.
        let position = self.served().and_then(|served| {
            Some(LastPosition {
                rating_key: self.rating_key.clone(),
                time_ms: self.plex_position(Instant::now())?.1,
                duration_ms: served.duration_ms,
            })
        });
        let lease = self.lease_expires_at_ms();
        // A direct play has no transcode (F32): its End is the stopped
        // timeline alone, at 0 when the viewer never reported a position.
        let direct_position = self.served().map(|served| LastPosition {
            rating_key: self.rating_key.clone(),
            time_ms: position.as_ref().map_or(0, |p| p.time_ms),
            duration_ms: served.duration_ms,
        });
        let mut attempt = 0;
        let settlement = loop {
            let ended = match (&self.direct, &direct_position) {
                (Some(_), Some(direct_position)) => {
                    super::end::end_direct_once(
                        &self.client,
                        &self.token,
                        &self.wire,
                        direct_position,
                        attempt,
                        clock_ms(),
                        lease,
                    )
                    .await
                }
                // A direct Start that was never published asked Plex for
                // nothing but its decision.
                (Some(_), None) => EndAttempt::Settled(Settlement::Absent),
                (None, _) => {
                    end_once(
                        &self.client,
                        &self.token,
                        &self.wire,
                        position.as_ref(),
                        attempt,
                        clock_ms(),
                        lease,
                    )
                    .await
                }
            };
            match ended {
                EndAttempt::Settled(settlement) => break settlement,
                EndAttempt::Retry(after) => {
                    attempt = attempt.saturating_add(1);
                    tokio::time::sleep(after).await;
                }
            }
        };
        let members = PlexReader::plex_members(state).await.ok().flatten();
        settle(state, self.incarnation, settlement, members.as_ref()).await;
        // After the stop and the stopped timeline, and after the row is
        // settled: a failed scrobble changes nothing about the End. Only an
        // End the viewer drove (their release, or a playback that replaced
        // this one) whose stop Plex settled; never an idle expiry, a
        // revocation (an unlink, a deleted user, a refused token) or a
        // withdrawn successor. A direct play marks through the same path
        // (T6 slice C): End reads Plex's own count first, so a view Plex
        // counted itself (F38) is never counted again.
        if matches!(settlement, Settlement::Stopped | Settlement::Absent)
            && matches!(reason, "deleted" | "superseded")
        {
            self.scrobble_if_watched(state).await;
        }
        // Gone from the registry before it reads as settled.
        state.sharing.plex_sessions.remove(self.session_id);
        self.phase.send_replace(EndPhase::Settled);
    }

    /// The playback's scrobble (T4d, amendment 10): only under the
    /// viewer's own account, only when the last applied beat was watched
    /// (a committed successor holds its predecessor's) and Cinema's watch
    /// still says so (the watched route may have cleared it since). Then
    /// one read of the account's own view count decides against the
    /// Start's baseline (T6 consult A, [`super::scrobble::decide`]): a view
    /// Plex counted itself, past its own 90 %, is not counted again, and a
    /// Cinema threshold below Plex's is. Playback never unscrobbles.
    /// Bounded and best effort: a failure is logged and counted.
    async fn scrobble_if_watched(&self, state: &AppState) {
        let (watched, baseline) = {
            let live = self.live.lock().expect("plex session");
            (live.watched, live.baseline)
        };
        if !super::scrobble::own(&self.account) || !watched {
            return;
        }
        let reference = &self.intent.recipe.reference;
        match state
            .store
            .remote_watch(
                reference.import_id,
                reference.library_id.clone(),
                reference.item_id.clone(),
                self.intent.user_id,
            )
            .await
        {
            Ok(Some(watch)) if watch.watched => {}
            Ok(_) => return,
            Err(error) => {
                tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation, %error,
                    "Plex scrobble at End: Cinema's watch could not be read");
                super::metrics::marked(
                    super::metrics::MarkTrigger::Playback,
                    super::scrobble::Mark::Scrobble,
                    super::metrics::MarkOutcome::Failed,
                );
                return;
            }
        }
        if let Err(error) = super::scrobble::reconcile(
            &self.client,
            &self.token,
            &self.rating_key,
            super::scrobble::Want::Ended { baseline },
        )
        .await
        {
            tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation, %error,
                "Plex scrobble at End failed");
        }
    }

    /// End the route so nothing more is served. Retried briefly; a route
    /// another owner now holds is not this session's to end.
    async fn retire(&self, state: &AppState, reason: &'static str) {
        for attempt in 0..5u32 {
            let members = PlexReader::plex_members(state).await.ok().flatten();
            let written = state
                .store
                .retire_plex_session(&self.owner(), reason, members.as_ref())
                .await;
            match written {
                Ok(PlexSessionWrite::Written) => break,
                Ok(PlexSessionWrite::Refused) => {
                    tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                        reason, "Plex route retire refused: no longer this owner's");
                    break;
                }
                Ok(PlexSessionWrite::Unsupported) | Err(_) => {
                    let wait = super::end::backoff(attempt);
                    tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                        reason, attempt, error = ?written.err(), ?wait,
                        "Plex route retire failed; retrying");
                    tokio::time::sleep(wait).await;
                }
            }
        }
        self.phase.send_if_modified(|phase| {
            let moved = *phase < EndPhase::Retired;
            if moved {
                *phase = EndPhase::Retired;
            }
            moved
        });
    }
}

/// The route's terminal reason for a session's end reason. A route records
/// no `expired`: an idle end retires the route as the client's release
/// (`deleted`), the client having gone; the session logs `expired`.
fn route_reason(reason: &'static str) -> &'static str {
    match reason {
        "expired" => "deleted",
        other => other,
    }
}

/// An open response body of a session; dropping it closes the body and
/// touches the idle clock.
pub(crate) struct OpenBody(Arc<PlexSession>);

impl Drop for OpenBody {
    fn drop(&mut self) {
        let mut live = self.0.live.lock().expect("plex session");
        live.open_bodies = live.open_bodies.saturating_sub(1);
        live.active(Instant::now());
    }
}

impl Live {
    /// Activity at `now` moves the idle clock, except on an uncommitted
    /// successor, which is not what the viewer watches.
    fn active(&mut self, now: Instant) {
        if !self.prepared.as_ref().is_some_and(|p| !p.committed) {
            self.last_activity = now;
        }
    }
}

/// Supersession (playback §4): a Start from a player that is still playing
/// on this user's account stops that session before it asks for its own
/// slot. A session this node owns ends through its own actor as
/// `superseded`; one another node owns, or a lapsed owner's, has its route
/// retired by exact owner and Plex told here, as the sweep would. The wait
/// is bounded: a session whose stop failed stays `ending`, still counts
/// against the import's budget, and a full import then answers 429.
/// Whether any session was superseded.
async fn supersede(state: &AppState, user_id: i64, player_key: &str, starting: Uuid) -> bool {
    let rows = match state.store.player_plex_sessions(user_id, player_key).await {
        Ok(rows) => rows,
        Err(error) => {
            tracing::warn!(target: "plurx::sharing", %error,
                "could not read the player's Plex sessions; nothing superseded");
            return false;
        }
    };
    let mut superseded = false;
    // One wait for all of them, however many there are.
    let deadline = Instant::now() + SUPERSEDE_WAIT;
    for row in rows
        .into_iter()
        .filter(|row| row.incarnation_id != starting)
    {
        superseded = true;
        if let Some(session) = state
            .sharing
            .plex_sessions
            .by_incarnation(row.incarnation_id)
        {
            session.request_end("superseded");
            if !session
                .settled_within(deadline.saturating_duration_since(Instant::now()))
                .await
            {
                tracing::warn!(target: "plurx::sharing", incarnation = %row.incarnation_id,
                    "superseded Plex session not settled yet");
            }
        } else {
            super::sweep::end_now(state, &row, "superseded").await;
        }
    }
    superseded
}

/// Settle a row, retried briefly; the sweep settles what this cannot.
pub(crate) async fn settle(
    state: &AppState,
    incarnation: Uuid,
    settlement: Settlement,
    members: Option<&plurx_core::plex_source::PlexSourceMembers>,
) {
    for attempt in 0..3u32 {
        match state
            .store
            .settle_plex_session(
                incarnation,
                PlexEndSettled::from(settlement),
                clock_ms(),
                members,
            )
            .await
        {
            Ok(PlexSessionWrite::Written) => {
                tracing::info!(target: "plurx::sharing", %incarnation,
                    settled = settlement.as_str(), "Plex session ended");
                return;
            }
            Ok(PlexSessionWrite::Refused) => return,
            Ok(PlexSessionWrite::Unsupported) | Err(_) => {
                tokio::time::sleep(super::end::backoff(attempt)).await;
            }
        }
    }
}

/// The session's actor: renew and report until it ends, then End. A direct
/// play's first owned-server check runs at once: its Start already sent
/// the timeline that lists it (F37).
async fn run(state: AppState, session: Arc<PlexSession>) {
    let check_d2 = session.owned_server && session.viewer.forwarded().is_some();
    let mut d2_attempts = 0;
    let ended_at_start =
        check_d2 && session.is_direct() && session.d2_check(&state, &mut d2_attempts).await;
    if !ended_at_start {
        loop {
            tokio::select! {
                () = session.ending.cancelled() => break,
                () = tokio::time::sleep(RENEW_EVERY) => {}
            }
            if session.tick(&state, Instant::now()).await.is_err() {
                break;
            }
            session.report(&state).await;
            if check_d2 && session.d2_check(&state, &mut d2_attempts).await {
                break;
            }
        }
    }
    session.finish(&state).await;
}

impl PlexSession {
    /// One owned-server classification check (D2). A transcode's attempts
    /// count only once Plex took a timeline of it (before that it lists
    /// nothing, F37). A direct play's count from its Start: each check
    /// first sends its `playing` timeline at 0 again until Plex takes one,
    /// so a Start timeline that failed never leaves bytes flowing
    /// unchecked. `true` when the session must end: Plex classified the
    /// forwarded viewer `lan`, refused the account, or (direct) never took
    /// a timeline or never listed it after [`D2_ATTEMPTS`] checks, listing
    /// read errors included (fail closed, amendment 8). A `wan` answer
    /// ends the checks.
    pub(crate) async fn d2_check(&self, state: &AppState, attempts: &mut u32) -> bool {
        if *attempts >= D2_ATTEMPTS {
            return false;
        }
        if self.is_direct() {
            if !self.has_sent_timeline() {
                if let Err(error) = self.start_timeline().await {
                    if self.access_refused(state, &error) {
                        return true;
                    }
                }
            }
        } else if !self.has_sent_timeline() {
            return false;
        }
        *attempts += 1;
        let listed = if self.has_sent_timeline() {
            self.classified_local().await
        } else {
            None
        };
        match listed {
            Some(true) => {
                tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                    reason = "plex_forwarded_viewer_classified_lan",
                    "Plex classified a forwarded viewer as local; stopping the session");
                self.request_end("revoked");
                true
            }
            Some(false) => {
                *attempts = D2_ATTEMPTS;
                false
            }
            None if self.is_direct() && *attempts == D2_ATTEMPTS => {
                tracing::warn!(target: "plurx::sharing", incarnation = %self.incarnation,
                    reason = "plex_direct_session_unlisted",
                    "Plex never listed a forwarded viewer's direct play; stopping the session");
                self.request_end("revoked");
                true
            }
            None => false,
        }
    }
}

/// The Plex sessions this node owns, keyed by their bearer session id.
#[derive(Default)]
pub(crate) struct PlexSessions {
    sessions: Mutex<HashMap<Uuid, Arc<PlexSession>>>,
    /// Acknowledgement answers of sessions that left the registry, so a
    /// commit whose answer was lost still replays after it retired the
    /// session it was sent to. Bounded, oldest first out.
    settled_replies: Mutex<std::collections::VecDeque<(Uuid, AckReplies)>>,
    /// The recorded reasons of direct plays that left the registry, so
    /// their later byte requests answer that reason (amendment 10).
    /// Bounded, oldest first out.
    ended_reasons: Mutex<std::collections::VecDeque<(Uuid, super::direct::DirectEnd)>>,
    /// Players and parts whose bytes Plex refused for direct play, until
    /// when (§5.3 rule 3). Bounded, oldest first out.
    direct_refusals: Mutex<std::collections::VecDeque<(String, Instant)>>,
}

/// How many ended sessions' acknowledgement answers are kept.
const SETTLED_REPLIES: usize = 64;
/// How many byte-path direct refusals are remembered, and for how long:
/// a lease plus Plex's idle reap (F33), past any Start recovery.
const DIRECT_REFUSALS: usize = 256;
const DIRECT_REFUSAL_TTL: Duration =
    Duration::from_millis((LEASE_MS + super::end::DIRECT_REAP_MS) as u64);
/// Recorded ends of direct plays this node owned, kept so an ended
/// route answers its reason (amendment 10); the oldest is forgotten first.
const ENDED_REASONS: usize = 256;

impl PlexSessions {
    /// Whose token plays each session this node holds (the sessions gauge).
    pub(crate) fn by_account(&self) -> Vec<super::account::TokenSource> {
        self.sessions
            .lock()
            .expect("plex sessions")
            .values()
            .map(|session| session.account.source)
            .collect()
    }

    fn insert(&self, session: Arc<PlexSession>) {
        self.sessions
            .lock()
            .expect("plex sessions")
            .insert(session.session_id, session);
    }

    fn remove(&self, session_id: Uuid) {
        // The registry stays locked until the answers are moved, so an
        // exact replay always finds them in one place or the other.
        let mut sessions = self.sessions.lock().expect("plex sessions");
        let Some(session) = sessions.remove(&session_id) else {
            return;
        };
        if let Some(reason) = session.recorded_end() {
            let mut ended = self.ended_reasons.lock().expect("plex ended reasons");
            if ended.len() >= ENDED_REASONS {
                ended.pop_front();
            }
            ended.push_back((session_id, reason));
        }
        let replies = session.take_replies();
        if replies.is_empty() {
            return;
        }
        let mut settled = self.settled_replies.lock().expect("plex settled replies");
        if settled.len() == SETTLED_REPLIES {
            settled.pop_front();
        }
        settled.push_back((session_id, replies));
    }

    /// Remember a byte-path direct refusal under `key` (§5.3 rule 3).
    fn refuse_direct(&self, key: String) {
        let now = Instant::now();
        let mut refused = self.direct_refusals.lock().expect("plex direct refusals");
        refused.retain(|(known, until)| *until > now && *known != key);
        if refused.len() >= DIRECT_REFUSALS {
            refused.pop_front();
        }
        refused.push_back((key, now + DIRECT_REFUSAL_TTL));
    }

    /// Whether Plex refused `key`'s bytes for direct play recently.
    fn direct_refused(&self, key: &str) -> bool {
        let now = Instant::now();
        self.direct_refusals
            .lock()
            .expect("plex direct refusals")
            .iter()
            .any(|(known, until)| known == key && *until > now)
    }

    /// The reason a direct play that ended here recorded, live or gone.
    pub(crate) fn recorded_end(&self, session_id: Uuid) -> Option<super::direct::DirectEnd> {
        if let Some(session) = self.get(session_id) {
            return session.recorded_end();
        }
        self.ended_reasons
            .lock()
            .expect("plex ended reasons")
            .iter()
            .find(|(id, _)| *id == session_id)
            .map(|(_, reason)| *reason)
    }

    /// Whether an ended session left acknowledgement answers here.
    pub(crate) fn has_settled_replies(&self, session_id: Uuid) -> bool {
        self.settled_replies
            .lock()
            .expect("plex settled replies")
            .iter()
            .any(|(id, _)| *id == session_id)
    }

    /// The exact earlier answer an ended session gave this acknowledgement.
    pub(crate) fn settled_replay(
        &self,
        session_id: Uuid,
        request: &ControlRequestV1,
    ) -> Option<AckReplay> {
        self.settled_replies
            .lock()
            .expect("plex settled replies")
            .iter()
            .filter(|(id, _)| *id == session_id)
            .find_map(|(_, replies)| replies.replay(request))
    }

    /// The live session whose route incarnation is `incarnation`.
    fn by_incarnation(&self, incarnation: Uuid) -> Option<Arc<PlexSession>> {
        self.sessions
            .lock()
            .expect("plex sessions")
            .values()
            .find(|s| s.incarnation == incarnation)
            .cloned()
    }

    pub(crate) fn get(&self, session_id: Uuid) -> Option<Arc<PlexSession>> {
        self.sessions
            .lock()
            .expect("plex sessions")
            .get(&session_id)
            .cloned()
    }

    /// Whether a live actor on this node owns `incarnation`.
    pub(crate) fn owns(&self, incarnation: Uuid) -> bool {
        self.sessions
            .lock()
            .expect("plex sessions")
            .values()
            .any(|s| s.incarnation == incarnation)
    }

    fn end_where(
        &self,
        reason: &'static str,
        which: impl Fn(&PlexSession) -> bool,
    ) -> Vec<Arc<PlexSession>> {
        let ending: Vec<_> = self
            .sessions
            .lock()
            .expect("plex sessions")
            .values()
            .filter(|s| which(s))
            .cloned()
            .collect();
        for session in &ending {
            session.request_end(reason);
        }
        ending
    }

    /// End the sessions `which` names and wait until each has settled (its
    /// stop sent with its own token), at most `limit` in all.
    async fn end_and_wait(&self, which: impl Fn(&PlexSession) -> bool, limit: Duration) -> bool {
        let deadline = Instant::now() + limit;
        let mut settled = true;
        for session in self.end_where("revoked", which) {
            let left = deadline.saturating_duration_since(Instant::now());
            if !session.settled_within(left).await {
                tracing::warn!(target: "plurx::sharing", incarnation = %session.incarnation,
                    "Plex session not settled before its account was signed out");
                settled = false;
            }
        }
        settled
    }

    /// Unlink (T4b, amendment 4): playback under the user's own link (as
    /// the importer or as a viewer), and every playback of the imports
    /// their link made, ends and is waited for before the account is signed
    /// out. The user's playback under another administrator's account
    /// plays on. Other nodes' sessions end at their next renewal, which the
    /// link's removal refuses.
    pub(crate) async fn end_for_unlink(&self, user_id: i64, limit: Duration) -> bool {
        self.end_and_wait(
            |s| s.account.own_of(user_id) || s.linked_user_id == user_id,
            limit,
        )
        .await
    }

    /// User delete: every playback of the user, and of the imports their
    /// link made.
    pub(crate) async fn end_for_deleted_user(&self, user_id: i64, limit: Duration) -> bool {
        self.end_and_wait(
            |s| s.user_id() == user_id || s.linked_user_id == user_id,
            limit,
        )
        .await
    }

    /// Import disable.
    pub(crate) fn end_for_import(&self, import_id: Uuid) {
        let _ = self.end_where("revoked", |s| s.import_id == import_id);
    }

    /// How long an unlink or a user delete waits for the sessions it ends
    /// to settle before the account is signed out (amendment 4).
    pub(crate) const END_WAIT: Duration = Duration::from_secs(10);

    /// An assignment change: every playback of `import_id` whose viewer is
    /// no longer assigned its library.
    pub(crate) fn end_unassigned(&self, import_id: Uuid, assignments: &[Assignment]) {
        let _ = self.end_where("revoked", |s| {
            s.import_id == import_id
                && !assignments.iter().any(|a| {
                    a.user_id == s.user_id() && a.library_id == s.intent.recipe.reference.library_id
                })
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part() -> PlayablePart {
        PlayablePart {
            rating_key: "1".into(),
            media_index: 0,
            part_index: 0,
            part_key: "/library/parts/1/1796338873/file.mkv".into(),
            source_height: Some(2160),
            source_width: Some(3840),
            video_codec: Some("hevc".into()),
            audio: [(1, 2)].into(),
            subtitles: [(2, 9)].into(),
            media_id: 1,
            part_id: 1,
            container: Some("mkv".into()),
            size: Some(140_944_212),
            duration_ms: Some(5_000),
            video_profile: Some("main 10".into()),
            sdr: true,
            default_audio: Some((1, "eac3".into())),
            default_audio_channels: Some(6),
            default_audio_layout: None,
            default_audio_profile: None,
            default_audio_sample_rate: None,
            bitrate_kbps: Some(40_000),
            view_count: 0,
        }
    }

    /// Capabilities that cover `part()` exactly.
    fn covering() -> plurx_core::playback::DeviceCaps {
        plurx_core::playback::DeviceCaps {
            v: 2,
            containers: vec!["mkv".into()],
            audio: vec!["eac3".into()],
            video: vec![plurx_core::playback::VideoCaps {
                codec: "hevc".into(),
                profiles: vec!["main10".into()],
                max_height: Some(2160),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    fn direct_request() -> CreateSession {
        CreateSession {
            presentation: Some("direct".into()),
            caps: Some(covering()),
            ..Default::default()
        }
    }

    #[test]
    fn a_direct_play_is_proposed_only_for_a_file_the_caps_cover() {
        let p = propose(&direct_request(), &part()).expect("covered");
        let direct = p.direct.as_ref().expect("a direct proposal");
        assert_eq!((direct.media_id, direct.part_id), (1, 1));
        assert_eq!(direct.length, 140_944_212);
        assert_eq!(direct.mime, "video/x-matroska");
        let profile = p.params.direct_play.as_ref().expect("direct play profile");
        assert_eq!(profile.container, "mkv");
        assert_eq!(profile.video_codecs, ["hevc"]);
        assert_eq!(profile.audio_codecs, ["eac3"]);
        // A direct ask names the client's own bounds (here its 2160 for
        // HEVC Main 10, and the file's width, which it bounds nowhere) and
        // the highest bitrate bound, never a small transcode's.
        assert_eq!((p.params.max_width, p.params.max_height), (3840, 2160));
        assert_eq!(
            p.params.max_video_bitrate_kbps,
            plurx_plex::playback::MAX_VIDEO_BITRATE_KBPS
        );
        assert!(!p.params.direct_stream);
        assert_eq!(p.audio_track, Some(1));
        assert_eq!(p.params.subtitles, SubtitleChoice::None);
        // The default audio track may be named; it is what plays.
        let mut request = direct_request();
        request.audio = Some(1);
        assert!(propose(&request, &part()).is_ok());

        let refused = |request: &CreateSession, part: &PlayablePart| {
            propose(request, part).err().and_then(|e| e.code())
        };
        // Every refusal of a direct ask is one the client recovers from by
        // deciding again for a transcode.
        let unsupported = Some("sharing_plex_direct_unavailable");
        // Not covered: each axis on its own.
        let mut caps = covering();
        caps.containers = vec!["mp4".into()];
        let mut request = direct_request();
        request.caps = Some(caps);
        assert_eq!(refused(&request, &part()), unsupported);
        let mut caps = covering();
        caps.audio = vec!["aac".into()];
        request.caps = Some(caps);
        assert_eq!(refused(&request, &part()), unsupported);
        let mut caps = covering();
        caps.video[0].codec = "h264".into();
        request.caps = Some(caps);
        assert_eq!(refused(&request, &part()), unsupported);
        let mut caps = covering();
        caps.video[0].max_height = Some(1080);
        request.caps = Some(caps);
        assert_eq!(refused(&request, &part()), unsupported);
        // The narrowest ceiling for the codec, not the tallest.
        let mut caps = covering();
        caps.video[0].profiles = vec!["main".into()];
        caps.video.push(plurx_core::playback::VideoCaps {
            codec: "hevc".into(),
            profiles: vec!["rext".into()],
            max_height: Some(1080),
            ..Default::default()
        });
        let mut unprofiled = part();
        unprofiled.video_profile = None;
        request.caps = Some(caps);
        assert_eq!(refused(&request, &unprofiled), unsupported);
        request.caps = None;
        assert_eq!(refused(&request, &part()), unsupported);
        // HDR is never direct-played: how it presents is not measured.
        let mut hdr = part();
        hdr.sdr = false;
        assert_eq!(refused(&direct_request(), &hdr), unsupported);
        // A container the extension disagrees with.
        let mut mismatched = part();
        mismatched.container = Some("mp4".into());
        assert_eq!(refused(&direct_request(), &mismatched), unsupported);
        // A file Local would serve with its own MIME is served with it,
        // its unknown-extension fallback included (Cinema's `DIRECT_MIMES`).
        let mut asf = part();
        asf.container = Some("asf".into());
        asf.part_key = "/library/parts/1/1796338873/file.asf".into();
        let mut request = direct_request();
        request.caps.as_mut().expect("caps").containers = vec!["asf".into()];
        let p = propose(&request, &asf).expect("Local serves it");
        assert_eq!(p.direct.expect("direct").mime, "application/octet-stream");
        // Unknown frame.
        let mut widthless = part();
        widthless.source_width = None;
        assert_eq!(refused(&direct_request(), &widthless), unsupported);
        // Unknown size.
        let mut sizeless = part();
        sizeless.size = None;
        assert_eq!(refused(&direct_request(), &sizeless), unsupported);
        // A bitrate ceiling below the file (F35's 3001) is not covered.
        let mut caps = covering();
        caps.video[0].max_bitrate_bps = Some(20_000_000);
        let mut request = direct_request();
        request.caps = Some(caps);
        assert_eq!(refused(&request, &part()), unsupported);
        // A viewer-capped quality never asks direct.
        let mut request = direct_request();
        request.height = Some(1080);
        assert_eq!(refused(&request, &part()), unsupported);
        // Anything but the default audio, and any subtitle at all
        // (subtitles are burned, A-C6661321).
        let mut request = direct_request();
        request.audio = Some(3);
        assert_eq!(refused(&request, &part()), unsupported);
        for choose in [
            |r: &mut CreateSession| r.subtitle = Some(2),
            |r: &mut CreateSession| r.subtitle_burn = Some(2),
            |r: &mut CreateSession| r.native_subtitles = Some(true),
        ] {
            let mut request = direct_request();
            choose(&mut request);
            assert_eq!(refused(&request, &part()), unsupported);
        }
    }

    #[test]
    fn containers_and_extensions_agree_only_as_local_names_them() {
        for (container, extension) in [
            ("mkv", "mkv"),
            ("mp4", "mp4"),
            ("mp4", "m4v"),
            ("mpegts", "ts"),
        ] {
            assert!(
                container_extension_agrees(container, extension),
                "{container}/{extension}"
            );
        }
        for (container, extension) in [("mkv", "mp4"), ("mp4", "mkv"), ("mov", "mp4")] {
            assert!(
                !container_extension_agrees(container, extension),
                "{container}/{extension}"
            );
        }
    }

    #[test]
    fn every_direct_start_is_refused_until_the_native_release() {
        // Owner decision 2: the one gate, refused outside the test seam.
        assert_eq!(
            direct_start_awaiting_captures()
                .err()
                .and_then(|e| e.code()),
            Some("sharing_start_unsupported")
        );
        direct_starts_measured_for_test();
        assert!(direct_start_awaiting_captures().is_ok());
    }

    #[test]
    fn a_start_request_becomes_a_plex_proposal() {
        let mut request = CreateSession {
            height: Some(720),
            audio: Some(1),
            ..Default::default()
        };
        let p = propose(&request, &part()).expect("proposal");
        assert_eq!((p.params.max_width, p.params.max_height), (1280, 720));
        assert_eq!(p.params.max_video_bitrate_kbps, 4_000);
        assert_eq!(p.params.audio_stream_id, Some(2));
        assert_eq!(p.params.subtitles, SubtitleChoice::None);
        assert!(!p.params.direct_stream, "HEVC is transcoded");
        assert!(!p.quality_auto);

        // Any selected subtitle is burned, from either field.
        request.subtitle_burn = Some(2);
        assert_eq!(
            propose(&request, &part()).expect("burn").params.subtitles,
            SubtitleChoice::Burn(9)
        );
        request.subtitle_burn = None;
        request.subtitle = Some(2);
        assert_eq!(
            propose(&request, &part())
                .expect("subtitle")
                .params
                .subtitles,
            SubtitleChoice::Burn(9)
        );
        // A native track cannot be reported as burned: refused, not dropped.
        request.native_subtitles = Some(true);
        assert!(propose(&request, &part()).is_err());
        request.native_subtitles = None;

        // Unknown tracks are refused.
        request.audio = Some(7);
        assert!(propose(&request, &part()).is_err());
        request.audio = None;
        request.subtitle = Some(7);
        assert!(propose(&request, &part()).is_err());
        request.subtitle = None;

        // H.264 at or below the rung copies its video.
        let mut h264 = part();
        h264.video_codec = Some("h264".into());
        h264.source_height = Some(480);
        request.height = None;
        let p = propose(&request, &h264).expect("source height");
        assert_eq!((p.params.max_width, p.params.max_height), (854, 480));
        assert!(p.params.direct_stream);
        assert!(p.quality_auto);

        // Direct play without capabilities is refused (no coverage proof).
        request.presentation = Some("direct".into());
        assert!(propose(&request, &part()).is_err());
    }

    #[test]
    fn plex_playback_ids_are_per_start_and_player_keys_per_player() {
        let a = plex_playback_id(7, "player-1", "request-1");
        // An exact retry claims under the same playback.
        assert_eq!(a, plex_playback_id(7, "player-1", "request-1"));
        // A fresh Start from the same player is a playback of its own.
        assert_ne!(a, plex_playback_id(7, "player-1", "request-2"));
        assert_ne!(a, plex_playback_id(8, "player-1", "request-1"));
        assert_ne!(
            plex_playback_id(7, "player-1", "0"),
            plex_playback_id(7, "player-10", "")
        );
        assert!(a.starts_with("plex-") && a.len() <= 128);

        let key = plex_player_key(7, "player-1");
        assert_eq!(key, plex_player_key(7, "player-1"));
        assert_ne!(key, plex_player_key(7, "player-2"));
        assert_ne!(key, plex_player_key(8, "player-1"));
        assert!(key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn an_idle_end_retires_the_route_as_a_release() {
        assert_eq!(route_reason("expired"), "deleted");
        for reason in ["deleted", "superseded", "revoked"] {
            assert_eq!(route_reason(reason), reason);
            assert!(plurx_core::domain::valid_media_session_terminal_reason(
                reason
            ));
        }
    }
}

pub(crate) mod successor;

#[cfg(test)]
mod flow_tests;
