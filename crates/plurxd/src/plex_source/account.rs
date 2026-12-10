//! The account a Plex playback or catalogue read uses (T4b and T4c; T4
//! design §2, review amendments 3, 5, 7 and 9; owner decisions D1–D3, asks
//! A-2B136608 and A-0D767D4F).
//!
//! `choose` runs once per Start, after the viewer is admitted and the
//! Start's request is claimed (an exact retry replays without asking
//! plex.tv), and once per pre-session decision. It never runs inside a
//! session: a successor keeps its predecessor's account. The first rule that
//! matches decides:
//!
//! 1. The viewer is the account that imported the server: [`TokenSource::Importer`],
//!    the import's own token. plex.tv is not asked. Without that account's
//!    link the import's token plays for nobody (`sharing_plex_token_rejected`,
//!    rules 1 and 4).
//! 2. The viewer's own link lists the server with a token:
//!    [`TokenSource::Viewer`], that token, on an owned or a shared server. A
//!    plex.tv 401 refuses with `sharing_plex_viewer_relink_required` (no
//!    fallback, A-0D767D4F); an unreachable plex.tv with
//!    `sharing_plex_account_unavailable`.
//! 3. Otherwise (no link, or a link Plex does not list the server for): on
//!    an owned server [`TokenSource::Admin`], the import's token
//!    (A-2B136608), while the importing account is still linked; on a
//!    shared server nobody but the importer may use the import's token (D1),
//!    so `sharing_plex_viewer_link_required`.
//!
//! A viewer's token is then proven on the item itself ([`confirm`]): an item
//! the viewer's share does not show refuses finally
//! (`sharing_plex_viewer_not_permitted`, never the admin's view), and a
//! token the server rejects is fetched again once if it was reused; a fresh
//! one rejected is final (`sharing_plex_viewer_token_rejected`).
//!
//! Catalogue reads ([`catalogue`]) follow the same rules on a shared server:
//! a linked viewer the server is shared with reads with their own server
//! token, so Plex's own share filters decide what they see; anyone else is
//! refused with the same codes, never shown the importer's view (PF-21).
//! Owned servers keep reading with the import's token for every viewer.

use axum::http::StatusCode;
use plurx_plex::{PlexToken, PmsError};

use crate::http::error::ApiError;
use crate::plex_account::{PlexServersError, ServerAccess};
use crate::state::AppState;

use super::reader::PlexReader;

/// Whose token a Plex session plays with (amendment 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TokenSource {
    /// The importing account itself: the import's sealed token.
    Importer,
    /// A viewer's own link: their own server token from plex.tv, never
    /// stored.
    Viewer,
    /// A viewer Plex does not know on an owned server: the import's token.
    Admin,
}

/// The account one Plex session plays as, fixed at its Start.
#[derive(Clone)]
pub(crate) struct PlayingAccount {
    pub(crate) source: TokenSource,
    /// Importer and Viewer: the user whose own link plays. Admin: the
    /// importing administrator.
    pub(crate) user_id: i64,
    /// The playing link's Plex account (`None` under Admin): the row
    /// records it, and renewal requires the link to still be it.
    pub(crate) account_uuid: Option<String>,
    pub(crate) token: PlexToken,
    /// The import whose server plays, and its adjunct's `updated_at_ms`:
    /// which import token a rejection marks for its administrator.
    pub(crate) import_id: uuid::Uuid,
    pub(crate) import_updated_at_ms: i64,
    /// Whether the viewer who started is an administrator: they are told
    /// what to do about a rejected import token, a viewer whom to ask.
    pub(crate) viewer_admin: bool,
}

impl TokenSource {
    /// The prefix of a row's `playing_account`.
    fn prefix(self) -> &'static str {
        match self {
            TokenSource::Importer => "user",
            TokenSource::Viewer => "viewer",
            TokenSource::Admin => "admin",
        }
    }
}

impl PlayingAccount {
    /// The row's `playing_account`: `user:` (Importer), `viewer:` and
    /// `admin:`.
    pub(crate) fn label(&self) -> String {
        format!("{}:{}", self.source.prefix(), self.user_id)
    }

    /// A row's `playing_account` read back: its source and user, `None`
    /// for anything [`PlayingAccount::label`] never writes.
    pub(crate) fn parse_label(label: &str) -> Option<(TokenSource, i64)> {
        let (prefix, text) = label.split_once(':')?;
        let source = [
            TokenSource::Importer,
            TokenSource::Viewer,
            TokenSource::Admin,
        ]
        .into_iter()
        .find(|source| source.prefix() == prefix)?;
        let user: i64 = text.parse().ok()?;
        // Exactly what `label` writes: no sign, no leading zeros.
        (user.to_string() == text).then_some((source, user))
    }

    /// The row's `playing_user_id`: whose own link plays.
    pub(crate) fn playing_user_id(&self) -> Option<i64> {
        (self.source != TokenSource::Admin).then_some(self.user_id)
    }

    /// Plays under `user_id`'s own link (an unlink ends it).
    pub(crate) fn own_of(&self, user_id: i64) -> bool {
        self.source != TokenSource::Admin && self.user_id == user_id
    }

    /// The server rejected this token (a PMS 401): a viewer's token is
    /// forgotten, so the next Start asks plex.tv again; the import's is
    /// marked for its administrator, until a refresh replaces it.
    pub(crate) fn rejected(&self, state: &AppState) {
        if self.source == TokenSource::Viewer {
            state.plex_accounts.evict(self.user_id);
        } else {
            state
                .sharing
                .plex
                .mark_token_rejected(self.import_id, self.import_updated_at_ms);
        }
    }

    /// The server accepted this token (Plex answered a Start's decision):
    /// the import's own token is no longer marked rejected on this node.
    pub(crate) fn accepted(&self, state: &AppState) {
        if self.source != TokenSource::Viewer {
            state.sharing.plex.clear_token_rejected(self.import_id);
        }
    }

    /// How a Start answers the server rejecting this token (a PMS 401). A
    /// viewer's is final and asks nothing of the administrator; the
    /// import's asks for a Refresh.
    pub(crate) fn rejected_answer(&self) -> ApiError {
        match self.source {
            TokenSource::Viewer => viewer_token_rejected(),
            TokenSource::Importer | TokenSource::Admin => token_rejected(self.viewer_admin),
        }
    }
}

fn refusal(status: StatusCode, code: &'static str, message: &'static str) -> ApiError {
    ApiError::typed(status, code, message)
}

/// plex.tv refused the viewer's own link (A-0D767D4F).
pub(crate) fn relink_required() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_viewer_relink_required",
        "Plex no longer accepts your linked Plex account. Link it again under Settings → Account in the Cinema web app.",
    )
}

/// The viewer's own Plex account cannot play this title from this server:
/// their share does not show it, or no longer lists the server.
pub(crate) fn not_permitted() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_viewer_not_permitted",
        "Your Plex account cannot play this title from this server",
    )
}

/// The server rejected the viewer's own token just fetched from plex.tv,
/// which still lists the server.
pub(crate) fn viewer_token_rejected() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_viewer_token_rejected",
        "This Plex server refused your Plex account",
    )
}

/// The import's own token cannot play: the server rejected it, or the
/// account that imported the server unlinked. The importing administrator
/// refreshes the import; any other administrator disconnects it under
/// Settings → Sharing, imports it again and assigns its libraries again (a
/// live import cannot be imported over; the revived import has no viewer
/// assignments).
/// The sentence is chosen for the viewer (A-29363311): an administrator is
/// told what to do, anyone else whom to ask. Native apps show it as sent.
pub(crate) fn token_rejected(viewer_admin: bool) -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_token_rejected",
        if viewer_admin {
            TOKEN_REJECTED_ADMIN
        } else {
            TOKEN_REJECTED_VIEWER
        },
    )
}
pub(crate) const TOKEN_REJECTED_VIEWER: &str = "This Plex server no longer accepts Cinema's sign-in. An administrator needs to refresh the Plex import.";
pub(crate) const TOKEN_REJECTED_ADMIN: &str = "This Plex server no longer accepts Cinema's sign-in. The administrator who imported it can refresh it under Settings → Account → Your Plex servers in the Cinema web app; anyone else disconnects it under Settings → Sharing, imports it again and assigns its libraries again.";

/// plex.tv could not be asked which servers the viewer's link reaches.
pub(crate) fn account_unavailable() -> ApiError {
    refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "sharing_plex_account_unavailable",
        "Plex could not confirm your linked account right now",
    )
}

fn start_unavailable() -> ApiError {
    refusal(
        StatusCode::SERVICE_UNAVAILABLE,
        "sharing_start_unavailable",
        "Shared playback is unavailable",
    )
}

/// The account `user` plays the reader's import as (rules 1–4 above). The
/// item itself is proven separately ([`confirm`]).
pub(crate) async fn choose(
    state: &AppState,
    reader: &PlexReader<'_>,
    user: i64,
    viewer_admin: bool,
) -> Result<(PlayingAccount, bool), ApiError> {
    choose_as(state, reader, user, viewer_admin, false).await
}

/// The account `user` would play the reader's import as, for a read that
/// must leave nothing behind (T4d's resume fallback, amendment 10): the
/// same rules, but a plex.tv refusal is neither recorded on the link nor
/// kept ([`crate::plex_account::PlexAccountManager::server_access_quietly`]).
/// `None` for any refusal.
pub(crate) async fn chosen_quietly(
    state: &AppState,
    reader: &PlexReader<'_>,
    user: i64,
) -> Option<PlayingAccount> {
    choose_as(state, reader, user, false, true)
        .await
        .ok()
        .map(|(account, _)| account)
}

async fn choose_as(
    state: &AppState,
    reader: &PlexReader<'_>,
    user: i64,
    viewer_admin: bool,
    quiet: bool,
) -> Result<(PlayingAccount, bool), ApiError> {
    let record = reader.record();
    let import_id = record.import_id;
    let import_updated_at_ms = record.updated_at_ms;
    // The import's token plays only while its importing account is still
    // linked: after that account unlinks, nobody starts under it (the
    // administrator refreshes or re-imports). A store error is transient.
    let importer_link = || async {
        state
            .store
            .get_plex_account(record.linked_user_id)
            .await
            .map_err(|_| start_unavailable())?
            .ok_or_else(|| token_rejected(viewer_admin))
    };
    if user == record.linked_user_id {
        // The importing account's own link names the account.
        let link = importer_link().await?;
        return Ok((
            PlayingAccount {
                source: TokenSource::Importer,
                user_id: user,
                account_uuid: Some(link.account_uuid),
                token: reader.token().clone(),
                import_id,
                import_updated_at_ms,
                viewer_admin,
            },
            false,
        ));
    }
    let owned = record.owner_kind == plurx_core::plex_source::PlexOwnerKind::Owned;
    let access = if quiet {
        state
            .plex_accounts
            .server_access_quietly(user, &record.client_identifier)
            .await
    } else {
        state
            .plex_accounts
            .server_access(user, &record.client_identifier)
            .await
    };
    match access {
        Ok((
            ServerAccess::Listed {
                account_uuid,
                token,
            },
            fresh,
        )) => Ok((
            PlayingAccount {
                source: TokenSource::Viewer,
                user_id: user,
                account_uuid: Some(account_uuid),
                token,
                import_id,
                import_updated_at_ms,
                viewer_admin,
            },
            fresh,
        )),
        // On a shared server the import's token is the importing account's
        // own share: nobody else plays with it (D1).
        Ok((ServerAccess::NotLinked | ServerAccess::NotListed, _)) if !owned => {
            Err(super::playback::viewer_link_required())
        }
        // A viewer Plex does not know plays under the administrator's
        // account on an owned server (A-2B136608), while it is linked.
        Ok((ServerAccess::NotLinked | ServerAccess::NotListed, _)) => {
            importer_link().await?;
            Ok((
                PlayingAccount {
                    source: TokenSource::Admin,
                    user_id: record.linked_user_id,
                    account_uuid: None,
                    token: reader.token().clone(),
                    import_id,
                    import_updated_at_ms,
                    viewer_admin,
                },
                false,
            ))
        }
        Err(PlexServersError::Rejected) => Err(relink_required()),
        Err(PlexServersError::Unreachable | PlexServersError::Store) => Err(account_unavailable()),
    }
}

/// Choose the account and, for a viewer's own, prove it on the item
/// (`rating_key`) the Start plays: what Plex's own share filters decide.
/// A reused token the server rejects is fetched again once; a fresh one
/// rejected, an item the share hides, or a server plex.tv stopped listing
/// refuses finally, never falling back to the administrator's account.
/// Under a Viewer, also that account's own view count of the item from the
/// same read (absent = 0; T6 consult A), `None` under the others.
pub(crate) async fn confirm(
    state: &AppState,
    reader: &PlexReader<'_>,
    user: i64,
    viewer_admin: bool,
    rating_key: &str,
) -> Result<(PlayingAccount, Option<i64>), ApiError> {
    let chosen = choose(state, reader, user, viewer_admin).await?;
    prove(state, reader, user, viewer_admin, chosen, rating_key).await
}

/// The second half of [`confirm`], for a caller that chose the account
/// first (the decision chooses before it reads the item with the import's
/// token, so its refusals never depend on what the import sees).
pub(crate) async fn prove(
    state: &AppState,
    reader: &PlexReader<'_>,
    user: i64,
    viewer_admin: bool,
    (mut account, mut fresh): (PlayingAccount, bool),
    rating_key: &str,
) -> Result<(PlayingAccount, Option<i64>), ApiError> {
    if account.source != TokenSource::Viewer {
        return Ok((account, None));
    }
    loop {
        match reader.item_visible(&account.token, rating_key).await {
            Ok(Some(view_count)) => return Ok((account, Some(view_count))),
            Ok(None) => return Err(not_permitted()),
            Err(PmsError::Unauthorized) => {
                account.rejected(state);
                if fresh {
                    return Err(viewer_token_rejected());
                }
                // plex.tv no longer listing the server refuses within this
                // Start, never moving to the administrator's account: on a
                // shared server `choose` itself asks for a link.
                let (again, _) = choose(state, reader, user, viewer_admin).await?;
                if again.source != TokenSource::Viewer {
                    return Err(not_permitted());
                }
                // Read after the eviction (here, or by a request that
                // refetched meanwhile): a rejection now is final.
                account = again;
                fresh = true;
            }
            Err(error) => {
                tracing::warn!(target: "plurx::sharing", import = %reader.record().import_id,
                    %error, "Plex item read under a viewer's account failed");
                return Err(match error {
                    // The Plex server itself answered busy (this check is
                    // not charged to the viewer budget).
                    PmsError::Status(429 | 503) => refusal(
                        StatusCode::TOO_MANY_REQUESTS,
                        "sharing_start_capacity",
                        "This Plex server is busy. Try again shortly",
                    ),
                    _ => start_unavailable(),
                });
            }
        }
    }
}

/// Why a viewer's own Plex account cannot read a shared server's
/// catalogue. Carried by [`crate::sharing_client::PeerError::ViewerAccount`]
/// and answered with the decision's and Start's codes: all 409 but plex.tv
/// being unreachable, never 401/403 (A-C7792419).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ViewerAccountRefusal {
    /// No link, or a link whose resources do not list the server.
    LinkRequired,
    /// plex.tv rejected the viewer's link (review-t5 decision 3).
    RelinkRequired,
    /// The server rejected the viewer's server token just fetched from
    /// plex.tv, which still lists the server (amendment 5).
    TokenRejected,
    /// plex.tv could not be asked.
    Unavailable,
}

impl ViewerAccountRefusal {
    pub(crate) fn answer(self) -> ApiError {
        match self {
            ViewerAccountRefusal::LinkRequired => super::playback::viewer_link_required(),
            ViewerAccountRefusal::RelinkRequired => relink_required(),
            ViewerAccountRefusal::TokenRejected => viewer_token_rejected(),
            ViewerAccountRefusal::Unavailable => account_unavailable(),
        }
    }

    /// The closed word a log line names it by.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            ViewerAccountRefusal::LinkRequired => "viewer_link_required",
            ViewerAccountRefusal::RelinkRequired => "viewer_relink_required",
            ViewerAccountRefusal::TokenRejected => "viewer_token_rejected",
            ViewerAccountRefusal::Unavailable => "viewer_account_unavailable",
        }
    }
}

/// The token a catalogue read uses for one viewer (T4c, amendment 9).
pub(crate) enum CatalogueAccount {
    /// The import's own token: an owned server for every viewer, and a
    /// shared server for the account that imported it.
    Import,
    /// A shared server read by a linked viewer it is shared with, with
    /// their own server token. `fresh` says plex.tv was asked for it now.
    Viewer {
        account_uuid: String,
        token: PlexToken,
        fresh: bool,
    },
}

/// Which token `user` reads the import `record` with. Plex's own share
/// filters then decide what a viewer sees on a shared server; nobody but
/// its importer ever reads a shared server with the import's token (D1,
/// PF-21).
pub(crate) async fn catalogue(
    state: &AppState,
    record: &plurx_core::plex_source::PlexImportRecord,
    user: i64,
) -> Result<CatalogueAccount, ViewerAccountRefusal> {
    if record.owner_kind == plurx_core::plex_source::PlexOwnerKind::Owned
        || user == record.linked_user_id
    {
        return Ok(CatalogueAccount::Import);
    }
    match state
        .plex_accounts
        .server_access(user, &record.client_identifier)
        .await
    {
        Ok((
            ServerAccess::Listed {
                account_uuid,
                token,
            },
            fresh,
        )) => Ok(CatalogueAccount::Viewer {
            account_uuid,
            token,
            fresh,
        }),
        Ok((ServerAccess::NotLinked | ServerAccess::NotListed, _)) => {
            Err(ViewerAccountRefusal::LinkRequired)
        }
        Err(PlexServersError::Rejected) => Err(ViewerAccountRefusal::RelinkRequired),
        Err(PlexServersError::Unreachable | PlexServersError::Store) => {
            Err(ViewerAccountRefusal::Unavailable)
        }
    }
}

/// What a viewer's library list shows of one Plex import (T4c, PF-21).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LibraryAccess {
    /// Every assigned library, as listed today: an owned server, the
    /// importer, or an answer this list could not get (browsing then
    /// answers why).
    Assigned,
    /// Only the assigned libraries whose sections the viewer's own token
    /// lists on a shared server.
    Only(std::collections::BTreeSet<String>),
    /// A shared server and no link it is shared with: the rows carry the
    /// `account_link_required` availability, and nothing is read.
    LinkRequired,
}

/// How long one import's check may run in all, in the background past the
/// list's own deadline, so its answer still fills the caches for the next.
const LIBRARY_ACCESS_BUDGET: std::time::Duration = std::time::Duration::from_secs(8);
/// How long a library list waits, in all, on plex.tv and its shared Plex
/// servers: rows of an import not answered by then list as assigned
/// (`unverified`), and browsing answers why.
const LIBRARY_LIST_DEADLINE: std::time::Duration = std::time::Duration::from_secs(3);

/// [`library_access`] for each of `imports`, run at once under one
/// [`LIBRARY_LIST_DEADLINE`]. A check still running then is left to finish
/// in the background, filling the viewer's account and section caches, so
/// the next list answers from them.
pub(crate) async fn library_accesses(
    state: &AppState,
    imports: Vec<plurx_core::sharing::StoredImport>,
    user: i64,
) -> Vec<LibraryAccess> {
    let checks = imports.into_iter().map(|import| {
        let state = state.clone();
        async move { library_access(&state, &import, user).await }
    });
    settle_by(
        tokio::time::Instant::now() + LIBRARY_LIST_DEADLINE,
        checks,
        || LibraryAccess::Assigned,
    )
    .await
}

/// Run every check at once and answer each by `deadline`, `late()` for one
/// still running; those keep running, detached.
async fn settle_by<T, Check>(
    deadline: tokio::time::Instant,
    checks: impl IntoIterator<Item = Check>,
    late: impl Fn() -> T,
) -> Vec<T>
where
    T: Send + 'static,
    Check: std::future::Future<Output = T> + Send + 'static,
{
    let mut running = Vec::new();
    for check in checks {
        running.push(tokio::spawn(check));
    }
    let mut answers = Vec::with_capacity(running.len());
    for check in running {
        answers.push(match tokio::time::timeout_at(deadline, check).await {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) | Err(_) => late(),
        });
    }
    answers
}

/// Which of `user`'s assigned libraries of `import` their own Plex account
/// can see. Never the importer's view: a viewer of a shared server is
/// intersected with what their own token lists (cached 60 s).
pub(crate) async fn library_access(
    state: &AppState,
    import: &plurx_core::sharing::StoredImport,
    user: i64,
) -> LibraryAccess {
    let access = async {
        let record = state.store.plex_import(import.summary.id).await.ok()??;
        match catalogue(state, &record, user).await {
            Ok(CatalogueAccount::Import) => Some(LibraryAccess::Assigned),
            Err(ViewerAccountRefusal::LinkRequired) => Some(LibraryAccess::LinkRequired),
            Err(_) => None,
            Ok(CatalogueAccount::Viewer {
                account_uuid,
                token,
                ..
            }) => {
                let reader =
                    PlexReader::open(&state.sharing.plex, &state.sharing.key, state, import)
                        .await
                        .ok()?
                        .with_viewer_token(token);
                reader
                    .viewer_section_keys(state, user, &account_uuid)
                    .await
                    .ok()
                    .map(LibraryAccess::Only)
            }
        }
    };
    tokio::time::timeout(LIBRARY_ACCESS_BUDGET, access)
        .await
        .ok()
        .flatten()
        .unwrap_or(LibraryAccess::Assigned)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One slow check does not hold the others past the deadline, and it
    /// still finishes in the background.
    #[tokio::test(start_paused = true)]
    async fn a_slow_check_answers_late_and_finishes_in_the_background() {
        let finished = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let slow = {
            let finished = std::sync::Arc::clone(&finished);
            async move {
                tokio::time::sleep(LIBRARY_ACCESS_BUDGET - std::time::Duration::from_secs(1)).await;
                finished.store(true, std::sync::atomic::Ordering::SeqCst);
                1
            }
        };
        let started = tokio::time::Instant::now();
        let answers = settle_by(
            started + LIBRARY_LIST_DEADLINE,
            [
                Box::pin(slow) as std::pin::Pin<Box<dyn std::future::Future<Output = i32> + Send>>,
                Box::pin(async { 2 }),
                Box::pin(async {
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                    3
                }),
            ],
            || 0,
        )
        .await;
        assert_eq!(answers, [0, 2, 3]);
        assert_eq!(started.elapsed(), LIBRARY_LIST_DEADLINE);
        assert!(!finished.load(std::sync::atomic::Ordering::SeqCst));
        tokio::time::sleep(LIBRARY_ACCESS_BUDGET).await;
        assert!(finished.load(std::sync::atomic::Ordering::SeqCst));
    }

    fn account(source: TokenSource) -> PlayingAccount {
        PlayingAccount {
            source,
            user_id: 7,
            account_uuid: (source != TokenSource::Admin).then(|| "acct".into()),
            token: PlexToken::new("token").expect("token"),
            import_id: uuid::Uuid::nil(),
            import_updated_at_ms: 1,
            viewer_admin: false,
        }
    }

    #[test]
    fn each_token_source_names_its_row_and_its_refusal() {
        let importer = account(TokenSource::Importer);
        let viewer = account(TokenSource::Viewer);
        let admin = account(TokenSource::Admin);
        assert_eq!(
            [importer.label(), viewer.label(), admin.label()],
            ["user:7", "viewer:7", "admin:7"]
        );
        for account in [&importer, &viewer, &admin] {
            assert_eq!(
                PlayingAccount::parse_label(&account.label()),
                Some((account.source, 7))
            );
        }
        for odd in [
            "viewer",
            "viewer:",
            "viewer:x",
            "viewer:07",
            "owner:7",
            "viewer:+7",
        ] {
            assert_eq!(PlayingAccount::parse_label(odd), None, "{odd}");
        }
        assert_eq!(
            [
                importer.playing_user_id(),
                viewer.playing_user_id(),
                admin.playing_user_id()
            ],
            [Some(7), Some(7), None]
        );
        // An unlink ends what plays under the user's own link only.
        assert!(importer.own_of(7) && viewer.own_of(7));
        assert!(!admin.own_of(7) && !viewer.own_of(8));
        let code = |error: ApiError| {
            let response = axum::response::IntoResponse::into_response(error);
            (
                response.status(),
                response
                    .extensions()
                    .get::<crate::http::error::ApiErrorCode>()
                    .map(|c| c.0),
            )
        };
        // Never 401/403 on the shared wire (A-C7792419).
        assert_eq!(
            code(viewer.rejected_answer()),
            (
                StatusCode::CONFLICT,
                Some("sharing_plex_viewer_token_rejected")
            )
        );
        for account in [importer, admin] {
            assert_eq!(
                code(account.rejected_answer()),
                (StatusCode::CONFLICT, Some("sharing_plex_token_rejected"))
            );
            // The administrator is told what to do; anyone else whom to ask.
            let text = |account: &PlayingAccount| account.rejected_answer().refusal_text();
            assert_eq!(text(&account), TOKEN_REJECTED_VIEWER);
            let admin_viewer = PlayingAccount {
                viewer_admin: true,
                ..account.clone()
            };
            assert_eq!(text(&admin_viewer), TOKEN_REJECTED_ADMIN);
        }
    }
}
