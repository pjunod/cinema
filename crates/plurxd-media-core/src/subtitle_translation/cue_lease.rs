//! Cue read leases this node already holds for an account and asset, so a
//! viewer's every cue poll does not write a fresh lease through the
//! replicated store. A held lease is reused only for the manifest revision
//! it snapshots and only while it has the store's own reuse margin left; a
//! new published core (a new revision) or an aging lease acquires again.
//! Reuse skips only the write: the caller still authorizes the account and
//! the asset's source on every read, reads the held lease back from the
//! store (acquiring again if it is gone), and every leased read is checked
//! against the lease's account in the store.
use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard, PoisonError},
};

/// The store reuses a lease with more than this left without extending it;
/// a reused lease must also outlast the read it serves.
const REUSE_MARGIN_MS: i64 = 5_000;
const HELD: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CueLease {
    pub user_id: i64,
    pub asset_id: String,
    pub lease_id: String,
    pub manifest_revision: String,
    pub expires_at_ms: i64,
}

#[derive(Default)]
pub struct CueLeases {
    held: Mutex<VecDeque<CueLease>>,
}

impl CueLeases {
    fn held(&self) -> MutexGuard<'_, VecDeque<CueLease>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The lease this node holds for the account's read of this manifest
    /// revision, while it has the reuse margin left.
    pub fn reusable(
        &self,
        user_id: i64,
        asset_id: &str,
        manifest_revision: &str,
        now_ms: i64,
    ) -> Option<CueLease> {
        self.held()
            .iter()
            .find(|lease| {
                lease.user_id == user_id
                    && lease.asset_id == asset_id
                    && lease.manifest_revision == manifest_revision
                    && lease.expires_at_ms > now_ms.saturating_add(REUSE_MARGIN_MS)
            })
            .cloned()
    }

    /// Hold a freshly acquired lease in place of the account's earlier one
    /// for the asset.
    pub fn remember(&self, lease: CueLease) {
        let mut held = self.held();
        held.retain(|known| !(known.user_id == lease.user_id && known.asset_id == lease.asset_id));
        if held.len() >= HELD {
            held.pop_front();
        }
        held.push_back(lease);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lease_is_reused_only_for_its_account_asset_revision_and_margin() {
        let leases = CueLeases::default();
        let lease = CueLease {
            user_id: 7,
            asset_id: "a".repeat(64),
            lease_id: "lease-one".into(),
            manifest_revision: "3".into(),
            expires_at_ms: 40_000,
        };
        leases.remember(lease.clone());
        let asset = "a".repeat(64);
        assert_eq!(leases.reusable(7, &asset, "3", 10_000), Some(lease.clone()));
        assert_eq!(
            leases.reusable(8, &asset, "3", 10_000),
            None,
            "another account"
        );
        assert_eq!(leases.reusable(7, &"b".repeat(64), "3", 10_000), None);
        assert_eq!(leases.reusable(7, &asset, "4", 10_000), None, "a new core");
        assert_eq!(
            leases.reusable(7, &asset, "3", 35_000),
            None,
            "inside the margin"
        );
        leases.remember(CueLease {
            lease_id: "lease-two".into(),
            manifest_revision: "4".into(),
            ..lease
        });
        assert_eq!(leases.reusable(7, &asset, "3", 10_000), None, "replaced");
        assert_eq!(
            leases
                .reusable(7, &asset, "4", 10_000)
                .map(|held| held.lease_id),
            Some("lease-two".into())
        );
    }
}
