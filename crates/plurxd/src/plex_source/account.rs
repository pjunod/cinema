//! The account a Plex playback plays as (T4b; T4 design §2, review
//! amendments 3, 5 and 7; owner decisions D1–D3, asks A-2B136608 and
//! A-0D767D4F).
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
//! 2. A shared server plays for nobody else until T4c
//!    (`sharing_plex_viewer_link_required`).
//! 3. The viewer's own link lists the owned server with a token:
//!    [`TokenSource::Viewer`], that token. A plex.tv 401 refuses with
//!    `sharing_plex_viewer_relink_required` (no fallback, A-0D767D4F); an
//!    unreachable plex.tv with `sharing_plex_account_unavailable`.
//! 4. Otherwise (no link, or a link Plex does not list the server for):
//!    [`TokenSource::Admin`], the import's token (A-2B136608), while the
//!    importing account is still linked.
//!
//! A viewer's token is then proven on the item itself ([`confirm`]): an item
//! the viewer's share does not show refuses finally
//! (`sharing_plex_viewer_not_permitted`, never the admin's view), and a
//! token the server rejects is fetched again once if it was reused; a fresh
//! one rejected is final (`sharing_plex_viewer_token_rejected`).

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
    /// forgotten, so the next Start asks plex.tv again.
    pub(crate) fn rejected(&self, state: &AppState) {
        if self.source == TokenSource::Viewer {
            state.plex_accounts.evict(self.user_id);
        }
    }

    /// How a Start answers the server rejecting this token (a PMS 401). A
    /// viewer's is final and asks nothing of the administrator; the
    /// import's asks for a Refresh.
    pub(crate) fn rejected_answer(&self) -> ApiError {
        match self.source {
            TokenSource::Viewer => viewer_token_rejected(),
            TokenSource::Importer | TokenSource::Admin => token_rejected(),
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
        "Plex no longer accepts your linked account; link it again",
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
/// account that imported the server unlinked. An administrator refreshes
/// the import. The copy reads right for the administrator too.
pub(crate) fn token_rejected() -> ApiError {
    refusal(
        StatusCode::CONFLICT,
        "sharing_plex_token_rejected",
        "Cinema's sign-in to this Plex server is no longer valid; an administrator needs to refresh the Plex import",
    )
}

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
) -> Result<(PlayingAccount, bool), ApiError> {
    let record = reader.record();
    // The import's token plays only while its importing account is still
    // linked: after that account unlinks, nobody starts under it (the
    // administrator refreshes or re-imports). A store error is transient.
    let importer_link = || async {
        state
            .store
            .get_plex_account(record.linked_user_id)
            .await
            .map_err(|_| start_unavailable())?
            .ok_or_else(token_rejected)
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
            },
            false,
        ));
    }
    if record.owner_kind != plurx_core::plex_source::PlexOwnerKind::Owned {
        // Shared servers for linked viewers are T4c.
        return Err(super::playback::viewer_link_required());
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
        )) => Ok((
            PlayingAccount {
                source: TokenSource::Viewer,
                user_id: user,
                account_uuid: Some(account_uuid),
                token,
            },
            fresh,
        )),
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
pub(crate) async fn confirm(
    state: &AppState,
    reader: &PlexReader<'_>,
    user: i64,
    rating_key: &str,
) -> Result<PlayingAccount, ApiError> {
    let (mut account, mut fresh) = choose(state, reader, user).await?;
    if account.source != TokenSource::Viewer {
        return Ok(account);
    }
    loop {
        match reader.item_visible(&account.token, rating_key).await {
            Ok(true) => return Ok(account),
            Ok(false) => return Err(not_permitted()),
            Err(PmsError::Unauthorized) => {
                account.rejected(state);
                if fresh {
                    return Err(viewer_token_rejected());
                }
                let (again, _) = choose(state, reader, user).await?;
                if again.source != TokenSource::Viewer {
                    // plex.tv no longer lists the server: refused within
                    // this Start, never moved to the administrator's account.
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
                    PmsError::Status(429 | 503) => refusal(
                        StatusCode::TOO_MANY_REQUESTS,
                        "sharing_start_capacity",
                        "This Plex server is already playing as much as it may",
                    ),
                    _ => start_unavailable(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account(source: TokenSource) -> PlayingAccount {
        PlayingAccount {
            source,
            user_id: 7,
            account_uuid: (source != TokenSource::Admin).then(|| "acct".into()),
            token: PlexToken::new("token").expect("token"),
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
        }
    }
}
