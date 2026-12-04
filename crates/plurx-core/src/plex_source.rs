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

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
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
            && connections_valid(&self.connections_json)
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

/// The stable Source identity of a Plex server (plan §6.1): the same for
/// every import of the server, whichever account imports it, so viewer
/// history (keyed by server, epoch and item) survives a re-import.
pub fn plex_server_id(client_identifier: &str) -> Uuid {
    use sha2::{Digest, Sha256};
    let digest = Sha256::new()
        .chain_update(b"plurx.plex.server-id.v1\0")
        .chain_update(client_identifier.as_bytes())
        .finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    uuid::Builder::from_custom_bytes(bytes).into_uuid()
}

/// A disabled Plex import made live again (plan §6.1, T3a): an import the
/// admin deleted, or one disabled because its server's database was rebuilt.
/// The row keeps its id and Source identity; the epoch, grant, token and
/// connections are new, and no viewer assignment comes back.
#[derive(Debug, Clone)]
pub struct RevivedPlexImport {
    pub id: Uuid,
    pub client_identifier: String,
    pub catalogue_epoch: Uuid,
    pub source_name: String,
    pub remote_grant_id: Uuid,
    pub library_identity: String,
    pub owner_kind: PlexOwnerKind,
    pub connections_json: String,
    /// The importing account's server token, sealed for this import.
    pub token: SealedSecret,
    pub linked_user_id: i64,
    pub now_ms: i64,
}

/// New transport for a live Plex import (the admin's *Refresh*).
#[derive(Debug, Clone)]
pub struct RefreshedPlexImport {
    pub id: Uuid,
    pub owner_kind: PlexOwnerKind,
    pub connections_json: String,
    pub token: SealedSecret,
    pub now_ms: i64,
}

fn connections_valid(json: &str) -> bool {
    json.len() <= 16384
        && serde_json::from_str::<serde_json::Value>(json).is_ok_and(|v| v.is_array())
}
impl RevivedPlexImport {
    pub(crate) fn valid(&self) -> bool {
        let text = |s: &str, max: usize| !s.is_empty() && s.len() <= max;
        text(&self.client_identifier, 128)
            && text(&self.library_identity, 128)
            && text(&self.source_name, 128)
            && !self.source_name.chars().any(char::is_control)
            && !self.catalogue_epoch.is_nil()
            && !self.remote_grant_id.is_nil()
            && connections_valid(&self.connections_json)
            && self.now_ms >= 0
            && self.linked_user_id > 0
    }
}
impl RefreshedPlexImport {
    pub(crate) fn valid(&self) -> bool {
        connections_valid(&self.connections_json) && self.now_ms >= 0
    }
}

/// The outcome of reviving or refreshing a Plex import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlexImportWrite {
    Written,
    /// The import is not in the state the write needs (revive: disabled;
    /// refresh: active), or another import holds that server and epoch.
    Conflict,
    /// Cinema and Plex imports together are at the active-import limit.
    Capacity,
    /// A cluster member does not yet support Plex sources.
    Unsupported,
}

/// A stored Plex import's transport: its `sharing_plex_imports` adjunct.
#[derive(Debug, Clone)]
pub struct PlexImportRecord {
    pub import_id: Uuid,
    pub client_identifier: String,
    pub library_identity: String,
    pub owner_kind: PlexOwnerKind,
    pub connections_json: String,
    pub token: SealedSecret,
    pub linked_user_id: i64,
    pub updated_at_ms: i64,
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

/// A Plex server's durable catalogue epoch (plan §6.1, T0 F10): one per
/// server, whichever account imports it, with the section UUIDs seen so far
/// (`section key → uuid`). It outlives any import of the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlexServerEpoch {
    pub epoch: Uuid,
    pub sections: BTreeMap<String, String>,
}

/// What a fresh look at a server's sections means for its epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpochObservation {
    pub next: PlexServerEpoch,
    /// A recorded section key now carries a different UUID: the server's
    /// database was rebuilt and its rating keys renumbered (PF-23).
    pub rotated: bool,
    /// The record must be written (new server, new section, or rotation).
    pub changed: bool,
}

/// At most this many sections are recorded for one server.
pub const MAX_RECORDED_SECTIONS: usize = 512;

/// Fold `observed` sections into `previous`. Sections only ever join an
/// epoch; a section that disappears stays recorded, so it cannot come back
/// later under a different UUID without rotating.
pub fn observe_sections(
    previous: Option<&PlexServerEpoch>,
    observed: &BTreeMap<String, String>,
) -> EpochObservation {
    let fresh = || PlexServerEpoch {
        epoch: Uuid::new_v4(),
        sections: observed
            .iter()
            .take(MAX_RECORDED_SECTIONS)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    };
    let Some(previous) = previous else {
        return EpochObservation {
            next: fresh(),
            rotated: false,
            changed: true,
        };
    };
    if observed
        .iter()
        .any(|(key, uuid)| previous.sections.get(key).is_some_and(|seen| seen != uuid))
    {
        return EpochObservation {
            next: fresh(),
            rotated: true,
            changed: true,
        };
    }
    let mut next = previous.clone();
    for (key, uuid) in observed {
        if next.sections.len() >= MAX_RECORDED_SECTIONS {
            break;
        }
        next.sections
            .entry(key.clone())
            .or_insert_with(|| uuid.clone());
    }
    let changed = next != *previous;
    EpochObservation {
        next,
        rotated: false,
        changed,
    }
}

impl PlexServerEpoch {
    pub fn valid(&self) -> bool {
        self.sections.len() <= MAX_RECORDED_SECTIONS
            && self.sections.iter().all(|(k, v)| {
                (1..=128).contains(&k.len())
                    && (1..=128).contains(&v.len())
                    && !k.chars().chain(v.chars()).any(char::is_control)
            })
    }
}

/// The outcome of a compare-and-set write of a server epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EpochWrite {
    Written,
    /// Another writer changed the record first; read and observe again.
    Conflict,
    /// A cluster member cannot see Plex tables yet (`plex_source_v1`).
    Unsupported,
}

#[cfg(test)]
mod server_id_tests {
    #[test]
    fn a_plex_server_keeps_one_source_identity() {
        let a = super::plex_server_id("0123456789abcdef");
        assert_eq!(a, super::plex_server_id("0123456789abcdef"));
        assert_ne!(a, super::plex_server_id("0123456789abcdeg"));
        assert!(!a.is_nil());
    }
}

#[cfg(test)]
mod epoch_tests {
    use super::*;

    fn sections(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn a_server_keeps_its_epoch_until_a_section_changes_uuid() {
        let first = observe_sections(None, &sections(&[("1", "a")]));
        assert!(first.changed && !first.rotated);
        let same = observe_sections(Some(&first.next), &sections(&[("1", "a")]));
        assert!(!same.changed && !same.rotated);
        assert_eq!(same.next.epoch, first.next.epoch);

        // Another account sees one more section: it joins the epoch.
        let grown = observe_sections(Some(&first.next), &sections(&[("1", "a"), ("2", "b")]));
        assert!(grown.changed && !grown.rotated);
        assert_eq!(grown.next.epoch, first.next.epoch);
        // An account that sees fewer sections changes nothing.
        let fewer = observe_sections(Some(&grown.next), &sections(&[("2", "b")]));
        assert!(!fewer.changed);

        // A rebuilt database reuses key 1 for another section: new epoch.
        let rebuilt = observe_sections(Some(&grown.next), &sections(&[("1", "z")]));
        assert!(rebuilt.changed && rebuilt.rotated);
        assert_ne!(rebuilt.next.epoch, first.next.epoch);
        assert_eq!(rebuilt.next.sections, sections(&[("1", "z")]));
    }
}
