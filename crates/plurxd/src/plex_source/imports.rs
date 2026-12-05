//! Importing a Plex server as a Shared Libraries import (Plex plan §3.4, §5,
//! §6.1): list the servers an admin's linked account can see, import one,
//! and refresh an import's token and connections.
//!
//! An import of a server that already has a disabled import (deleted by the
//! admin, or disabled because the server's database was rebuilt) revives that
//! row under the server's current epoch, with no viewer assignments, rather
//! than adding a second row (Fable, T3a decisions consult).

use std::collections::BTreeMap;
use std::time::Duration;

use plurx_core::plex_source::{
    observe_sections, plex_import_credential, plex_server_id, EpochWrite, NewPlexImport,
    PlexImportOutcome, PlexImportWrite, PlexOwnerKind, PlexServerEpoch, RefreshedPlexImport,
    RevivedPlexImport,
};
use plurx_core::secrets::{PlexSecret, SharingSecretPurpose};
use plurx_plex::net::{candidates, Candidate};
use plurx_plex::pms::select_connection;
use plurx_plex::{PlexToken, PmsClient, PmsError, Resource, ServerTarget};
use serde::Serialize;

use crate::plex_account::PlexServersError;
use crate::state::{clock_ms, AppState};

#[derive(Debug, thiserror::Error)]
pub(crate) enum PlexImportError {
    #[error("link your Plex account first")]
    NotLinked,
    #[error("Plex refused this account's sign-in; link it again")]
    Rejected,
    #[error("could not reach plex.tv or the Plex server")]
    Unreachable,
    #[error("this Plex account cannot see that server")]
    NotFound,
    #[error("the Plex server offers no connection Cinema may use (HTTPS only)")]
    NoConnection,
    #[error("that Plex server is already imported")]
    AlreadyImported(uuid::Uuid),
    #[error("refresh this import as the account that imported it, or import it again")]
    NotImporter,
    #[error("the Plex server's database was rebuilt; import it again")]
    Rebuilt,
    #[error("the import is no longer live")]
    Conflict,
    #[error("too many shared library imports")]
    Capacity,
    #[error("a cluster member does not yet support Plex sources")]
    Unsupported,
    #[error("Cinema could not save the Plex import")]
    Store,
}

impl From<PlexServersError> for PlexImportError {
    fn from(error: PlexServersError) -> Self {
        match error {
            PlexServersError::Rejected => Self::Rejected,
            PlexServersError::Unreachable => Self::Unreachable,
            PlexServersError::Store => Self::Store,
        }
    }
}

/// A Plex server the admin's account can see, and its import if any.
#[derive(Debug, Serialize)]
pub(crate) struct PlexServerView {
    pub client_identifier: String,
    pub name: String,
    pub owned: bool,
    pub online: bool,
    /// How many HTTPS connections Cinema may try.
    pub connections: usize,
    pub import: Option<PlexServerImport>,
}

#[derive(Debug, Serialize)]
pub(crate) struct PlexServerImport {
    pub id: uuid::Uuid,
    pub state: String,
    /// Disabled because the server's database was rebuilt: importing again
    /// brings it back under the new epoch.
    pub rebuilt: bool,
    /// The import's own token no longer plays (plan §10 "Admin sees
    /// Refresh"): a server rejected it on this node since its last refresh,
    /// or the account that imported it unlinked. Viewers are answered
    /// `sharing_plex_token_rejected` meanwhile.
    pub token_rejected: bool,
    /// Whether the calling administrator imported it: only they can
    /// refresh it; anyone else disconnects it, imports it again and
    /// assigns its libraries again.
    pub importer: bool,
}

fn source_name(name: &str) -> String {
    let clean: String = name.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    let mut out = String::new();
    for c in clean.chars() {
        if out.len() + c.len_utf8() > 128 {
            break;
        }
        out.push(c);
    }
    if out.is_empty() {
        "Plex".into()
    } else {
        out
    }
}

async fn linked_servers(state: &AppState, admin: i64) -> Result<Vec<Resource>, PlexImportError> {
    Ok(state
        .plex_accounts
        .servers(admin)
        .await?
        .ok_or(PlexImportError::NotLinked)?
        .into_iter()
        .filter(Resource::is_server)
        .collect())
}

async fn members(
    state: &AppState,
) -> Result<Option<plurx_core::plex_source::PlexSourceMembers>, PlexImportError> {
    if !state.cluster.sharing().is_clustered() {
        return Ok(None);
    }
    state
        .cluster
        .plex_members()
        .observe()
        .await
        .map_err(|_| PlexImportError::Unsupported)?
        .ok_or(PlexImportError::Unsupported)
        .map(Some)
}

/// What an import or refresh learns from the server itself.
struct Observed {
    resource: Resource,
    token: PlexToken,
    candidates: Vec<Candidate>,
    target: ServerTarget,
    /// The server's epoch after folding its current sections in.
    epoch: PlexServerEpoch,
    /// The epoch moved: a recorded section changed UUID.
    rotated: bool,
}

/// Find `client_identifier` among the admin's servers, reach it, read its
/// sections and fold them into the server's epoch record.
async fn observe(
    state: &AppState,
    admin: i64,
    client_identifier: &str,
) -> Result<Observed, PlexImportError> {
    let resource = linked_servers(state, admin)
        .await?
        .into_iter()
        .find(|r| r.client_identifier == client_identifier)
        .ok_or(PlexImportError::NotFound)?;
    let token = resource
        .access_token
        .clone()
        .ok_or(PlexImportError::NotFound)?;
    let candidates = candidates(&resource);
    if candidates.is_empty() {
        return Err(PlexImportError::NoConnection);
    }
    let info = state
        .sharing
        .plex
        .client_info(state)
        .await
        .map_err(|_| PlexImportError::Store)?;
    let target = select_connection(
        &info,
        candidates.iter().map(ServerTarget::from).collect(),
        client_identifier,
    )
    .await
    .map_err(|_| PlexImportError::Unreachable)?;
    let client = PmsClient::new(&info, &target, Duration::from_secs(8))
        .map_err(|_| PlexImportError::Unreachable)?;
    let sections = client.sections(&token).await.map_err(|error| match error {
        PmsError::Unauthorized | PmsError::Forbidden => PlexImportError::Rejected,
        _ => PlexImportError::Unreachable,
    })?;
    let observed: BTreeMap<String, String> = sections
        .iter()
        .filter_map(|s| Some((s.key.clone(), s.uuid.clone()?)))
        .collect();
    let members = members(state).await?;
    // Two nodes may fold the same server at once; the loser folds again.
    for _ in 0..3 {
        let previous = state
            .store
            .plex_server_epoch(client_identifier)
            .await
            .map_err(|_| PlexImportError::Store)?;
        let observation = observe_sections(previous.as_ref(), &observed);
        if !observation.changed {
            return Ok(Observed {
                resource,
                token,
                candidates,
                target,
                epoch: observation.next,
                rotated: false,
            });
        }
        match state
            .store
            .record_plex_server_epoch(
                client_identifier,
                previous.as_ref(),
                &observation.next,
                clock_ms(),
                members.as_ref(),
            )
            .await
            .map_err(|_| PlexImportError::Store)?
        {
            EpochWrite::Written => {
                return Ok(Observed {
                    resource,
                    token,
                    candidates,
                    target,
                    epoch: observation.next,
                    rotated: observation.rotated,
                })
            }
            EpochWrite::Conflict => continue,
            EpochWrite::Unsupported => return Err(PlexImportError::Unsupported),
        }
    }
    Err(PlexImportError::Store)
}

/// The admin's Plex servers, each with its import (live or disabled).
pub(crate) async fn servers(
    state: &AppState,
    admin: i64,
) -> Result<Vec<PlexServerView>, PlexImportError> {
    let resources = linked_servers(state, admin).await?;
    let records = state
        .store
        .plex_imports()
        .await
        .map_err(|_| PlexImportError::Store)?;
    let mut views = Vec::with_capacity(resources.len());
    for resource in resources {
        let import = match records
            .iter()
            .find(|r| r.client_identifier == resource.client_identifier)
        {
            None => None,
            Some(record) => {
                let summary = state
                    .store
                    .sharing_import(record.import_id)
                    .await
                    .map_err(|_| PlexImportError::Store)?
                    .map(|i| i.summary);
                match summary {
                    None => None,
                    Some(summary) => {
                        let current = state
                            .store
                            .plex_server_epoch(&record.client_identifier)
                            .await
                            .map_err(|_| PlexImportError::Store)?;
                        let active = summary.state == "active";
                        let token_rejected = active
                            && (state
                                .sharing
                                .plex
                                .token_rejected(record.import_id, record.updated_at_ms)
                                || state
                                    .store
                                    .get_plex_account(record.linked_user_id)
                                    .await
                                    .map_err(|_| PlexImportError::Store)?
                                    .is_none());
                        Some(PlexServerImport {
                            id: summary.id,
                            rebuilt: summary.state == "disabled"
                                && current.is_some_and(|c| c.epoch != summary.catalogue_epoch),
                            state: summary.state,
                            token_rejected,
                            importer: record.linked_user_id == admin,
                        })
                    }
                }
            }
        };
        views.push(PlexServerView {
            connections: candidates(&resource).len(),
            client_identifier: resource.client_identifier,
            name: source_name(&resource.name),
            owned: resource.owned,
            online: resource.presence,
            import,
        });
    }
    Ok(views)
}

fn owner_kind(resource: &Resource) -> PlexOwnerKind {
    if resource.owned {
        PlexOwnerKind::Owned
    } else {
        PlexOwnerKind::Shared
    }
}

fn seal_token(
    state: &AppState,
    import: uuid::Uuid,
    client_identifier: &str,
    token: &PlexToken,
) -> Result<plurx_core::secrets::SealedSecret, PlexImportError> {
    state
        .sharing
        .key
        .seal_plex(
            PlexSecret::ServerToken {
                import,
                client_identifier,
            },
            token.expose(),
        )
        .map_err(|_| PlexImportError::Store)
}

/// Import `client_identifier` as the admin's account sees it. Returns the
/// import id (a revived row keeps its id).
pub(crate) async fn import(
    state: &AppState,
    admin: i64,
    client_identifier: &str,
) -> Result<uuid::Uuid, PlexImportError> {
    let observed = observe(state, admin, client_identifier).await?;
    let connections_json =
        serde_json::to_string(&observed.candidates).map_err(|_| PlexImportError::Store)?;
    let now = clock_ms();
    let members = members(state).await?;
    let existing = state
        .store
        .plex_imports()
        .await
        .map_err(|_| PlexImportError::Store)?
        .into_iter()
        .find(|r| r.client_identifier == client_identifier);
    if let Some(record) = existing {
        let id = record.import_id;
        let revived = RevivedPlexImport {
            id,
            client_identifier: client_identifier.to_owned(),
            catalogue_epoch: observed.epoch.epoch,
            source_name: source_name(&observed.resource.name),
            remote_grant_id: uuid::Uuid::new_v4(),
            library_identity: observed.epoch.epoch.to_string(),
            owner_kind: owner_kind(&observed.resource),
            connections_json,
            token: seal_token(state, id, client_identifier, &observed.token)?,
            linked_user_id: admin,
            now_ms: now,
        };
        return match state
            .store
            .revive_plex_import(revived, members.as_ref())
            .await
            .map_err(|_| PlexImportError::Store)?
        {
            PlexImportWrite::Written => {
                state.sharing.plex.forget_selection(id);
                Ok(id)
            }
            PlexImportWrite::Conflict => Err(PlexImportError::AlreadyImported(id)),
            PlexImportWrite::Capacity => Err(PlexImportError::Capacity),
            PlexImportWrite::Unsupported => Err(PlexImportError::Unsupported),
        };
    }
    let local = state
        .store
        .sharing_identity(now)
        .await
        .map_err(|_| PlexImportError::Store)?;
    let id = uuid::Uuid::new_v4();
    let credential = state
        .sharing
        .key
        .seal_sharing(
            SharingSecretPurpose::Credential,
            local.server_id,
            id,
            plex_import_credential().expose(),
        )
        .map_err(|_| PlexImportError::Store)?;
    let created = state
        .store
        .create_plex_import(
            NewPlexImport {
                id,
                source: plurx_core::sharing::SharingIdentity {
                    server_id: plex_server_id(client_identifier),
                    catalogue_epoch: observed.epoch.epoch,
                    created_at_ms: 0,
                },
                source_name: source_name(&observed.resource.name),
                claim_id: uuid::Uuid::new_v4(),
                remote_grant_id: uuid::Uuid::new_v4(),
                credential,
                client_identifier: client_identifier.to_owned(),
                library_identity: observed.epoch.epoch.to_string(),
                owner_kind: owner_kind(&observed.resource),
                connections_json,
                token: seal_token(state, id, client_identifier, &observed.token)?,
                linked_user_id: admin,
                now_ms: now,
            },
            members.as_ref(),
        )
        .await
        .map_err(|_| PlexImportError::Store)?;
    match created {
        PlexImportOutcome::Created => {
            state.sharing.plex.pin_selection(id, observed.target, now);
            Ok(id)
        }
        PlexImportOutcome::AlreadyImported(existing) => {
            Err(PlexImportError::AlreadyImported(existing))
        }
        PlexImportOutcome::Capacity => Err(PlexImportError::Capacity),
        PlexImportOutcome::Unsupported => Err(PlexImportError::Unsupported),
    }
}

/// Replace a live import's token, connections and ownership from the
/// importing account's current view of the server.
pub(crate) async fn refresh(
    state: &AppState,
    admin: i64,
    import_id: uuid::Uuid,
) -> Result<(), PlexImportError> {
    let record = state
        .store
        .plex_import(import_id)
        .await
        .map_err(|_| PlexImportError::Store)?
        .ok_or(PlexImportError::Conflict)?;
    if record.linked_user_id != admin {
        return Err(PlexImportError::NotImporter);
    }
    let summary = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(|_| PlexImportError::Store)?
        .ok_or(PlexImportError::Conflict)?
        .summary;
    if summary.state != "active" {
        return Err(PlexImportError::Conflict);
    }
    let observed = observe(state, admin, &record.client_identifier).await?;
    if observed.rotated || observed.epoch.epoch != summary.catalogue_epoch {
        // The same rule a catalogue read applies (PF-23).
        if let Err(error) = state
            .store
            .disable_share_import(import_id, clock_ms())
            .await
        {
            tracing::warn!(target: "plurx::sharing", import = %import_id, %error,
                "could not disable the rotated Plex import");
        }
        return Err(PlexImportError::Rebuilt);
    }
    let members = members(state).await?;
    let written = state
        .store
        .refresh_plex_import(
            RefreshedPlexImport {
                id: import_id,
                owner_kind: owner_kind(&observed.resource),
                connections_json: serde_json::to_string(&observed.candidates)
                    .map_err(|_| PlexImportError::Store)?,
                token: seal_token(state, import_id, &record.client_identifier, &observed.token)?,
                now_ms: clock_ms(),
            },
            members.as_ref(),
        )
        .await
        .map_err(|_| PlexImportError::Store)?;
    match written {
        PlexImportWrite::Written => {
            state.sharing.plex.forget_selection(import_id);
            Ok(())
        }
        PlexImportWrite::Conflict => Err(PlexImportError::Conflict),
        PlexImportWrite::Capacity => Err(PlexImportError::Capacity),
        PlexImportWrite::Unsupported => Err(PlexImportError::Unsupported),
    }
}
