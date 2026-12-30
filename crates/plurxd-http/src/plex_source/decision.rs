//! The pre-session decision for a Plex file
//! (docs/features/PLEX-SOURCE-CONNECTOR-PLAYBACK.md §4 "Decision").
//!
//! Every client asks `{file_base}/decision` before a Shared Start. For a
//! Plex import it is answered here from local facts and one catalogue read
//! of the Plex server, never a transcoder: it describes the Plex transcode
//! the Start would ask for. Refusals certain from local facts answer with
//! the Start's own code, so a client learns them before it starts; the
//! Start's own Plex decision stays authoritative.

use std::net::SocketAddr;

use axum::http::HeaderMap;
use plurx_core::sharing::StoredImport;
use plurx_core::sharing_file_locators::FileLocatorReference;

use crate::http::error::ApiError;
use crate::http::shared_playback::SourceDecisionRequest;
use crate::http::sharing_decision_decode::PlexTranscodeFacts;
use crate::sharing_client::PeerError;
use crate::state::AppState;

use super::address::{admit, attached_networks};
use super::playback::{invalid, viewer_address_unverified};
use super::reader::PlexReader;

/// Why a Plex decision is not answered.
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The import, its server or its budget: answered as any upstream
    /// decision failure is.
    Peer(PeerError),
    /// A refusal the Start would answer, with the Start's own code.
    Typed(ApiError),
}

/// The viewer's decision request and where it came from.
pub(crate) struct DecisionInput<'a> {
    pub(crate) request: &'a SourceDecisionRequest,
    pub(crate) headers: &'a HeaderMap,
    pub(crate) peer: Option<SocketAddr>,
    /// Whether the viewer is an administrator (A-29363311).
    pub(crate) viewer_admin: bool,
}

impl DecisionInput<'_> {
    /// A catalogue read failure, as the Start would answer it: a rejected
    /// import token is the Start's own `sharing_plex_token_rejected`, so a
    /// dead import is never reported as an unreachable server; a viewer's
    /// own token rejected is theirs. Anything else is an upstream failure.
    fn peer(&self, error: PeerError) -> Refusal {
        use crate::sharing_client::{SourceCredential, SourceFailure};
        match error {
            PeerError::DirectSourceFailed {
                reason: SourceFailure::CredentialsRejected,
                credential: SourceCredential::Import,
            } => Refusal::Typed(super::account::token_rejected(self.viewer_admin)),
            PeerError::DirectSourceFailed {
                reason: SourceFailure::CredentialsRejected,
                credential: SourceCredential::Viewer,
            } => Refusal::Typed(super::account::viewer_token_rejected()),
            other => Refusal::Peer(other),
        }
    }
}

/// The facts of one Plex decision, after the import's local checks.
pub(crate) async fn facts(
    state: &AppState,
    import: &StoredImport,
    user: i64,
    reference: &FileLocatorReference,
    input: &DecisionInput<'_>,
) -> Result<PlexTranscodeFacts, Refusal> {
    let request = input.request;
    // A Plex file always plays as Plex's transcode, so `transcode` changes
    // nothing. Clients ask `original` whenever the viewer's saved quality is
    // Original: until direct play from Plex (T3b-3) it is answered with the
    // same transcode, and its Start, carrying no height, plays at the
    // source's height (Plex copies H.264 video).
    let original_requested = match request.force.as_deref() {
        None | Some("auto" | "transcode") => false,
        Some("original") => true,
        Some(_) => return Err(Refusal::Typed(invalid())),
    };
    let reader = PlexReader::open(&state.sharing.plex, &state.sharing.key, state, import)
        .await
        .map_err(|error| input.peer(error))?;
    admit(
        input.headers,
        input.peer,
        &state.trusted_proxies,
        crate::http::client_ip(input.headers, input.peer, &state.trusted_proxies),
        reader.target(),
        &attached_networks(),
    )
    .map_err(|_| Refusal::Typed(viewer_address_unverified()))?;
    // The account the Start would play as (T4b), chosen before the item is
    // read with the import's token: a viewer who must link (again) is told
    // so whatever the import itself sees.
    let chosen = super::account::choose(state, &reader, user, input.viewer_admin)
        .await
        .map_err(Refusal::Typed)?;
    let (part, file) = reader
        .playable_file(
            state,
            &reference.item,
            &reference.file_id,
            &reference.revision,
        )
        .await
        .map_err(|error| input.peer(error))?;
    // Proven on the item with the Start's own refusals: an item their
    // share hides, a token the server rejects. Advisory like the rest: the
    // Start chooses again.
    super::account::prove(
        state,
        &reader,
        user,
        input.viewer_admin,
        chosen,
        &part.rating_key,
    )
    .await
    .map_err(Refusal::Typed)?;
    let file_id = reference
        .file_id
        .as_str()
        .parse::<i64>()
        .map_err(|_| Refusal::Peer(PeerError::InvalidResponse))?;
    // A track the Start could not map is refused as the Start refuses it.
    let requested_audio = request.audio.filter(|a| *a >= 0);
    if requested_audio.is_some_and(|a| !part.audio.contains_key(&a)) {
        return Err(Refusal::Typed(invalid()));
    }
    let subtitle_index = request.subtitle.filter(|s| *s >= 0);
    if subtitle_index.is_some_and(|s| !part.subtitles.contains_key(&s)) {
        return Err(Refusal::Typed(invalid()));
    }
    // Without a choice, Plex plays the part's default audio.
    let audio_index = requested_audio.or_else(|| {
        file.audio_streams
            .iter()
            .find(|track| track.default)
            .or(file.audio_streams.first())
            .map(|track| track.index)
    });
    Ok(PlexTranscodeFacts {
        file_id,
        ladder: crate::transcode::ladder(part.source_height),
        file,
        requested_audio,
        audio_index,
        subtitle_index,
        original_requested,
    })
}
