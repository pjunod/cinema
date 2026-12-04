//! The member witness every Plex import and Plex session write embeds (plan
//! §11). A standalone (SQLite) server has no other member, so it passes none.
#[cfg(feature = "hiqlite-store")]
pub use crate::cluster::membership::PlexSourceMembers;

#[cfg(not(feature = "hiqlite-store"))]
#[derive(Clone)]
pub enum PlexSourceMembers {}
#[cfg(not(feature = "hiqlite-store"))]
impl PlexSourceMembers {
    pub fn write_guard(
        &self,
        _now_ms: i64,
        _members: usize,
        _cutoff: usize,
        _observed: usize,
    ) -> Result<(String, String, i64, i64), crate::error::StoreError> {
        match *self {}
    }
}

use uuid::Uuid;

use crate::error::StoreError;
use crate::secrets::{SealedSecret, Secret};
use crate::sharing::SharingIdentity;

/// Whose Plex server an import reads (Plex plan §4.2, owner decision D1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlexOwnerKind {
    /// The linked account owns the server.
    Owned,
    /// The server is shared with the linked account by its owner.
    Shared,
}
impl PlexOwnerKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Owned => "owned",
            Self::Shared => "shared",
        }
    }
}

/// A Plex library import, built by the admin import handler from a linked
/// account's verified resources. It becomes one `sharing_imports` row (so
/// assignment, catalogue and scope work unchanged) plus its
/// `sharing_plex_imports` adjunct, written in one transaction.
#[derive(Debug, Clone)]
pub struct NewPlexImport {
    pub id: Uuid,
    /// Random identity in the Cinema columns; Plex has no peer server id.
    pub source: SharingIdentity,
    pub source_name: String,
    pub claim_id: Uuid,
    pub remote_grant_id: Uuid,
    /// [`plex_import_credential`] sealed under the import's Credential AAD.
    pub credential: SealedSecret,
    pub client_identifier: String,
    pub library_identity: String,
    pub owner_kind: PlexOwnerKind,
    /// The server's connections, as a JSON array.
    pub connections_json: String,
    /// The linked account's token, sealed for this import.
    pub token: SealedSecret,
    pub linked_user_id: i64,
    pub now_ms: i64,
}
impl NewPlexImport {
    pub(crate) fn valid(&self) -> bool {
        let text = |s: &str, max: usize| !s.is_empty() && s.len() <= max;
        text(&self.client_identifier, 128)
            && text(&self.library_identity, 128)
            && text(&self.source_name, 128)
            && !self.source_name.chars().any(char::is_control)
            && self.connections_json.len() <= 16384
            && serde_json::from_str::<serde_json::Value>(&self.connections_json)
                .is_ok_and(|v| v.is_array())
            && self.now_ms >= 0
            && self.linked_user_id > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlexImportOutcome {
    Created,
    /// This Plex server is already imported, under this import id.
    AlreadyImported(Uuid),
    /// Cinema and Plex imports together are at the import limit.
    Capacity,
    /// A cluster member does not yet support Plex sources.
    Unsupported,
}

/// The cleartext sealed into a Plex import's `credential_envelope`. It keeps
/// the sealed-key censuses total, and its version 2 is one the Cinema
/// credential reader refuses, so no Cinema path can use a Plex import.
pub fn plex_import_credential() -> Secret {
    Secret::from_cleartext(r#"{"version":2,"kind":"plex"}"#.to_owned())
}

pub(crate) fn persist(secret: &SealedSecret) -> Result<String, StoreError> {
    secret
        .to_persist()
        .map(str::to_owned)
        .map_err(|_| crate::sharing::invalid())
}
