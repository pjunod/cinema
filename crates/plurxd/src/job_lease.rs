//! Production lease lifecycle for cluster-wide background jobs.
//!
//! This module deliberately depends only on `plurx-core` plus Tokio. The
//! separate-process cluster harness compiles this exact source so takeover
//! tests cannot pass against a test-only heartbeat implementation.

use std::time::Duration;

use plurx_core::cluster::coordination::{ClusterJobAuthority, Lease, LeaseClaim, StoreCoordinator};
use plurx_core::error::StoreError;
use plurx_core::store::{PublicationFence, PublicationStore, Store};

/// The job authority for a process that has no Raft membership handle.
///
/// The maintenance commands attach to a running voter as a remote client, so
/// they cannot read committed membership and must fall back on this data
/// directory's durable admission record. That record can only be trusted to
/// *refuse*: it says what this host was admitted as, which is enough to keep
/// `plurxd refresh-metadata` on a learner from taking the cluster-wide artwork
/// lease away from the voters, and is never used to grant anything a live
/// check would deny.
#[allow(dead_code)] // Shared by the cluster harness, which uses different Cargo features.
pub(crate) struct AdmittedRoleJobAuthority(plurx_core::cluster::membership_types::ClusterRole);

impl AdmittedRoleJobAuthority {
    #[allow(dead_code)] // Only the clustered maintenance command constructs this authority.
    pub(crate) fn new(role: plurx_core::cluster::membership_types::ClusterRole) -> Self {
        Self(role)
    }
}

#[plurx_core::cluster::coordination::cluster_job_async_trait]
impl ClusterJobAuthority for AdmittedRoleJobAuthority {
    async fn may_run_cluster_jobs(&self) -> bool {
        !self.0.is_learner()
    }
}

pub(crate) const JOB_LEASE_TTL: Duration = plurx_core::cluster::timing::jobs::JOB_LEASE_TTL;
pub(crate) const JOB_LEASE_HEARTBEAT: Duration =
    plurx_core::cluster::timing::jobs::JOB_LEASE_HEARTBEAT;
const RELEASE_ATTEMPTS: usize = plurx_core::cluster::timing::jobs::RELEASE_ATTEMPTS;
const RELEASE_RETRY_DELAY: Duration = plurx_core::cluster::timing::jobs::RELEASE_RETRY_DELAY;

pub(crate) struct ActiveJobLease {
    coordinator: StoreCoordinator,
    fence: PublicationFence,
    cancel: tokio_util::sync::CancellationToken,
    lost: tokio_util::sync::CancellationToken,
    heartbeat: Option<tokio::task::JoinHandle<Result<(), StoreError>>>,
}

impl ActiveJobLease {
    pub(crate) fn start_with_policy(
        coordinator: StoreCoordinator,
        lease: Lease,
        ttl: Duration,
        heartbeat_every: Duration,
    ) -> Result<Self, StoreError> {
        if heartbeat_every.is_zero() || heartbeat_every >= ttl {
            return Err(StoreError::Task(format!(
                "cluster job heartbeat {heartbeat_every:?} must be positive and shorter than TTL {ttl:?}"
            )));
        }
        let fence = PublicationFence::new(lease);
        let heartbeat_fence = fence.clone();
        let heartbeat_coordinator = coordinator.clone();
        let cancel = tokio_util::sync::CancellationToken::new();
        let heartbeat_cancel = cancel.clone();
        let lost = tokio_util::sync::CancellationToken::new();
        let heartbeat_lost = lost.clone();
        let heartbeat = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(heartbeat_every);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = heartbeat_cancel.cancelled() => break,
                    _ = ticker.tick() => {}
                }
                let Some(current) = heartbeat_fence.snapshot().await else {
                    break;
                };
                let renewal = heartbeat_fence.renew(&heartbeat_coordinator, ttl);
                tokio::pin!(renewal);
                let expiry = tokio::time::sleep(lease_time_remaining(current.expires_at_unix_ms));
                tokio::pin!(expiry);
                let renewed = tokio::select! {
                    _ = heartbeat_cancel.cancelled() => {
                        // Graceful release must join an already-dispatched
                        // renewal before it samples and retires the final
                        // token; dropping the future can detach a Raft write.
                        renewal.await?;
                        break;
                    }
                    _ = &mut expiry => {
                        // Revocation and loss notification are synchronous,
                        // but the already-dispatched renewal must still be
                        // drained. TimedClient bounds that request; awaiting
                        // it prevents a late Raft write after release returns.
                        heartbeat_fence.revoke();
                        heartbeat_lost.cancel();
                        renewal.await?;
                        let _ = heartbeat_fence.invalidate(&current).await;
                        tracing::warn!(
                            resource = current.resource,
                            fence = current.fence,
                            "cluster job renewal exceeded its lease deadline and self-fenced"
                        );
                        break;
                    }
                    result = &mut renewal => result,
                };
                match renewed {
                    Ok(true) => {}
                    Ok(false) => {
                        heartbeat_lost.cancel();
                        tracing::warn!(
                            resource = current.resource,
                            fence = current.fence,
                            "cluster job lost its lease and self-fenced"
                        );
                        break;
                    }
                    Err(error) => {
                        heartbeat_lost.cancel();
                        tracing::warn!(
                            resource = current.resource,
                            fence = current.fence,
                            error = %error,
                            "cluster job lease renewal failed and self-fenced"
                        );
                        return Err(error);
                    }
                }
            }
            Ok::<(), StoreError>(())
        });
        Ok(Self {
            coordinator,
            fence,
            cancel,
            lost,
            heartbeat: Some(heartbeat),
        })
    }

    pub(crate) fn publisher<'a>(&self, store: &'a dyn Store) -> PublicationStore<'a> {
        PublicationStore::fenced(store, self.fence.clone())
    }

    /// Stop catalogue publication synchronously, then let the caller join its
    /// scan and media children before releasing either durable owner.
    pub(crate) fn revoke(&self) {
        self.fence.revoke();
    }

    pub(crate) fn loss_token(&self) -> tokio_util::sync::CancellationToken {
        self.lost.clone()
    }

    pub(crate) async fn release(mut self) -> Result<(), StoreError> {
        self.fence.revoke();
        self.cancel.cancel();
        let mut cleanup_errors = Vec::new();
        if let Some(heartbeat) = self.heartbeat.take() {
            match heartbeat.await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    tracing::warn!(error = %error, "cluster job renewal cleanup was ambiguous");
                    cleanup_errors.push(error.to_string());
                }
                Err(error) => {
                    tracing::warn!(error = %error, "cluster job heartbeat task failed during release");
                    cleanup_errors.push(error.to_string());
                }
            }
        }
        let token = self.fence.snapshot().await;
        if let Some(token) = token {
            let mut attempt = 1;
            let released = loop {
                match self.coordinator.release(&token).await {
                    Ok(value) => break Ok(value),
                    Err(error) if attempt < RELEASE_ATTEMPTS => {
                        tracing::warn!(
                            resource = token.resource,
                            fence = token.fence,
                            attempt,
                            error = %error,
                            "cluster job lease release was transient; retrying"
                        );
                        tokio::time::sleep(RELEASE_RETRY_DELAY).await;
                        attempt += 1;
                    }
                    Err(error) => break Err(error),
                }
            };
            if let Err(error) = released {
                tracing::warn!(
                    resource = token.resource,
                    fence = token.fence,
                    error = %error,
                    "cluster job lease release failed; TTL will recover it"
                );
                cleanup_errors.push(error.to_string());
            }
        }
        if cleanup_errors.is_empty() {
            Ok(())
        } else {
            Err(StoreError::Task(format!(
                "cluster job cleanup was ambiguous: {}",
                cleanup_errors.join("; ")
            )))
        }
    }
}

fn lease_time_remaining(expires_at_unix_ms: i64) -> Duration {
    let now_unix_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(i64::MAX);
    Duration::from_millis(expires_at_unix_ms.saturating_sub(now_unix_ms).max(0) as u64)
}

impl Drop for ActiveJobLease {
    fn drop(&mut self) {
        self.fence.revoke();
        self.cancel.cancel();
        self.lost.cancel();
        if let Some(heartbeat) = self.heartbeat.take() {
            heartbeat.abort();
        }
    }
}

/// Acquire one cluster-wide singleton job, if this node is allowed to run it.
///
/// The eligibility question comes first, and it is asked *now* rather than
/// remembered from startup. A learner holds the same shared cluster credential
/// as every voter, so nothing inside the lease itself would stop it winning
/// one — and a learner that won `provider:artwork` would not merely duplicate
/// work, it would take the lease away from the voters that should own it.
///
/// Every *cluster-wide* singleton job passes through here: `provider:artwork`,
/// `provider:genres`, `scan:library:{id}`, `repair:probe`,
/// `candidate:pretranscode`, and any future resource of that kind.
///
/// One lease deliberately does not, and saying "the only gate" without naming
/// it made a false claim easy to keep believing.
/// `shared-cache-gc:{storage_id}` is taken directly on the store by
/// `shared_cache::gc_once_inner`, because it is not a cluster-wide singleton:
/// it is a *per-shared-volume* singleton, owned by whichever node has that
/// volume mounted. The work it does — quarantining and deleting a retired
/// generation on shared storage — is the same work whoever runs it, is fenced
/// against a concurrent successor, and has to keep happening on a node with no
/// vote, because a learner that mounts the volume is exactly as responsible
/// for it as a voter is. Gating it on membership would leave the volume
/// uncollected whenever no voter had it mounted.
///
/// Anything that is genuinely cluster-wide belongs here. Adding a second
/// direct `acquire_lease` for one that is fails the enumeration in
/// `state::tests`.
pub(crate) async fn acquire_cluster_job(
    coordinator: &StoreCoordinator,
    authority: &dyn ClusterJobAuthority,
    resource: String,
) -> Result<Option<ActiveJobLease>, StoreError> {
    acquire_cluster_job_with_policy(
        coordinator,
        authority,
        resource,
        JOB_LEASE_TTL,
        JOB_LEASE_HEARTBEAT,
    )
    .await
}

/// [`acquire_cluster_job`] with an explicit TTL and heartbeat. The same
/// gate, the same lease; only the timing is the caller's. The watched-outbox
/// drain passes the production values and its failover test shorter ones.
pub(crate) async fn acquire_cluster_job_with_policy(
    coordinator: &StoreCoordinator,
    authority: &dyn ClusterJobAuthority,
    resource: String,
    ttl: Duration,
    heartbeat: Duration,
) -> Result<Option<ActiveJobLease>, StoreError> {
    Ok(
        match claim_cluster_job(coordinator, authority, resource, ttl, heartbeat).await? {
            ClusterJobClaim::Acquired(lease) => Some(lease),
            ClusterJobClaim::NotEligible | ClusterJobClaim::Held { .. } => None,
        },
    )
}

/// Why a cluster-wide singleton job did or did not start here. Callers that
/// answer a person (an admin button, say) need the reason; a background pass
/// that simply skips can use [`acquire_cluster_job`].
pub(crate) enum ClusterJobClaim {
    Acquired(ActiveJobLease),
    /// This node may not take cluster-wide leases (it is not a committed
    /// voter), whether or not any other node is running the job.
    NotEligible,
    /// Another node holds the lease now.
    Held {
        owner_node_id: String,
    },
}

/// [`acquire_cluster_job`], reporting why a lease was not taken.
pub(crate) async fn claim_cluster_job(
    coordinator: &StoreCoordinator,
    authority: &dyn ClusterJobAuthority,
    resource: String,
    ttl: Duration,
    heartbeat: Duration,
) -> Result<ClusterJobClaim, StoreError> {
    if !authority.may_run_cluster_jobs().await {
        tracing::debug!(
            resource,
            "declining a cluster job: this node is not a committed voter"
        );
        return Ok(ClusterJobClaim::NotEligible);
    }
    match coordinator.acquire(&resource, ttl).await? {
        LeaseClaim::Acquired(lease) => {
            ActiveJobLease::start_with_policy(coordinator.clone(), lease, ttl, heartbeat)
                .map(ClusterJobClaim::Acquired)
        }
        LeaseClaim::Held {
            owner_node_id,
            fence,
            expires_at_unix_ms,
        } => {
            tracing::debug!(
                resource,
                owner = owner_node_id,
                fence,
                expires_at_unix_ms,
                "cluster job lease is held; skipping local duplicate"
            );
            Ok(ClusterJobClaim::Held { owner_node_id })
        }
    }
}

#[cfg(test)]
mod tests {
    use plurx_core::cluster::membership_types::ClusterRole;

    use super::*;

    /// The maintenance CLI's fallback authority answers from the durable
    /// admission record, and it has to answer *no* for a learner.
    ///
    /// `plurxd refresh-metadata` attaches to a running voter as a remote
    /// client and cannot read committed membership, so this record is the only
    /// thing standing between a learner and the cluster-wide artwork lease.
    /// Deleting the negation left every test green.
    #[tokio::test]
    async fn a_host_admitted_as_a_learner_is_refused_cluster_wide_work() {
        assert!(
            !AdmittedRoleJobAuthority::new(ClusterRole::Learner)
                .may_run_cluster_jobs()
                .await,
            "a host admitted as a learner must not take the cluster's singleton leases"
        );
        assert!(
            AdmittedRoleJobAuthority::new(ClusterRole::Voter)
                .may_run_cluster_jobs()
                .await,
            "and a voter's maintenance commands must keep working"
        );
    }
}
