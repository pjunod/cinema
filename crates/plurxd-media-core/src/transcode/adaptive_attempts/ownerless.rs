//! Closing durable attempts that no owner holds and none can ever hold.
//!
//! A Claim commits before its worker registers. If that worker then refuses
//! the Register, restarts, or never hears of it, the row would stay unclosed:
//! it holds the request's trial domains and stops every later planned restart.
//! The worker that the row names closes it, under one of two proofs:
//!
//! * The row names this process. Every owner enters the one registry through
//!   [`AdaptiveAttemptRegistry::reserve`]. Finding no entry and retiring the
//!   attempt id in the same critical section means none can enter later.
//! * The row names an earlier process of this node. Instance ids are minted
//!   per process, so it can never register again. The row still waits for the
//!   proof that no process or charged scratch of that instance survives.
//!
//! Anything else stays held. An unknown Store answer also leaves the row as it
//! is, and the next trigger reads it afresh.

use super::*;
use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
use plurx_core::store::adaptive_resource_attempts::{
    AttemptFence, AttemptInventoryQuery, AttemptRecord, RequestStatus,
};

/// Retired ids live as long as the process, because a Register that has
/// already read its Provisional row can still arrive after the Close. Each one
/// costs a committed Claim that never registered. A full set closes nothing
/// more, which leaves such rows held until the next start.
const MAX_RETIRED_ATTEMPTS: usize = 16_384;

/// Fence and Close each take one round. The rest allow for lost races with the
/// origin's own Fence.
const MAX_ROUNDS: usize = 6;

/// The Store's page limit.
const SWEEP_PAGE: u16 = 128;

/// This worker as durable rows name it.
#[derive(Clone, Copy)]
pub struct AttemptWorker<'a> {
    pub node_id: &'a str,
    pub runtime: &'a NodeResourceRuntime,
}

/// Which of this worker's unclosed rows a sweep considers.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OwnerlessRows {
    /// Only rows of earlier processes. A row of this process may still be
    /// about to register.
    PreviousInstances,
    /// Also this process's rows. For a drained worker, which admits no new
    /// registration anyway.
    All,
}

impl AdaptiveAttemptRegistry {
    /// Make every future registration of this attempt id fail, unless an
    /// original owner already holds it (`Ok(false)`).
    fn retire_unregistered(&self, attempt_id: Uuid) -> Result<bool, &'static str> {
        // `reserve` checks both under the same slots lock.
        let slots = self
            .slots
            .lock()
            .map_err(|_| "adaptive attempt registry is uncertain")?;
        if slots
            .iter()
            .flatten()
            .any(|entry| entry.attempt_id == attempt_id)
        {
            return Ok(false);
        }
        let mut retired = self
            .retired
            .lock()
            .map_err(|_| "retired adaptive attempts are uncertain")?;
        if retired.contains(&attempt_id) {
            return Ok(true);
        }
        if retired.len() >= MAX_RETIRED_ATTEMPTS {
            return Err("retired adaptive attempt bound reached; the row stays held");
        }
        retired.insert(attempt_id);
        Ok(true)
    }
}

/// Whether an attempt in this phase may have no owner. An instance that is
/// gone cannot adopt, so what it prepared or won without adopting qualifies
/// too. An adopted route has its own durable End.
fn may_be_ownerless(status: &RequestStatus, row: &AttemptRecord, live: bool) -> bool {
    match row.phase {
        AttemptPhase::Provisional | AttemptPhase::Cleanup | AttemptPhase::Losing => true,
        AttemptPhase::Prepared | AttemptPhase::Winner => {
            !live && status.disposition != RequestDisposition::Adopted
        }
        AttemptPhase::Closed => false,
    }
}

impl crate::transcode::TranscodeManager {
    /// Close the row of a Register that this worker has just refused.
    /// `Ok(false)` means the row is not this rule's to close.
    pub async fn close_refused_registration(
        &self,
        worker: AttemptWorker<'_>,
        claim: &AttemptClaim,
    ) -> Result<bool, String> {
        self.close_ownerless(
            worker,
            &claim.binding,
            &claim.key,
            Some((claim.worker_instance_id, claim.serving_generation)),
            None,
        )
        .await
    }

    /// Settle an origin's Cancel for an attempt that has no owner here, using
    /// its own Fence so that the origin's later replay is recognised.
    pub async fn close_cancelled_ownerless(
        &self,
        worker: AttemptWorker<'_>,
        fence: &AttemptFence,
    ) -> Result<bool, String> {
        self.close_ownerless(worker, &fence.binding, &fence.key, None, Some(fence))
            .await
    }

    /// Close every selected ownerless row that names this node. One row's
    /// failure does not stop the others. Returns how many closed, or the
    /// first failure.
    pub async fn close_ownerless_rows(
        &self,
        worker: AttemptWorker<'_>,
        rows: OwnerlessRows,
    ) -> Result<usize, String> {
        let live = worker.runtime.owner().owner_id;
        let mut after_attempt_id = None;
        let mut closed = 0;
        let mut failure = None;
        loop {
            let page = self
                .store
                .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                    worker_node_id: worker.node_id.to_owned(),
                    after_attempt_id,
                    limit: SWEEP_PAGE,
                })
                .await
                .map_err(|error| format!("reading unclosed adaptive attempts: {error}"))?;
            for entry in &page.entries {
                let row = &entry.attempt;
                if rows == OwnerlessRows::PreviousInstances && row.worker_instance_id == live {
                    continue;
                }
                let named = Some((row.worker_instance_id, row.serving_generation));
                match self
                    .close_ownerless(worker, &entry.binding, &row.key, named, None)
                    .await
                {
                    Ok(true) => closed += 1,
                    Ok(false) => {}
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            match page.next_cursor {
                Some(next) => after_attempt_id = Some(next),
                None => return failure.map_or(Ok(closed), Err),
            }
        }
    }

    async fn close_ownerless(
        &self,
        worker: AttemptWorker<'_>,
        binding: &RequestBinding,
        key: &AttemptKey,
        named: Option<(Uuid, u64)>,
        offered: Option<&AttemptFence>,
    ) -> Result<bool, String> {
        if key.worker_node_id != worker.node_id {
            return Ok(false);
        }
        let mut status = self.ownerless_status(binding).await?;
        let mut offered = offered;
        let mut unowned = false;
        for _ in 0..MAX_ROUNDS {
            let row = status
                .attempts
                .iter()
                .find(|row| row.key == *key)
                .ok_or("ownerless adaptive attempt is not in its request")?;
            if row.phase == AttemptPhase::Closed {
                return Ok(true);
            }
            if named.is_some_and(|named| named != (row.worker_instance_id, row.serving_generation))
            {
                return Ok(false);
            }
            let live = row.worker_instance_id == worker.runtime.owner().owner_id;
            if !may_be_ownerless(&status, row, live) {
                return Ok(false);
            }
            // The phase was read first: an owner that has come and gone since
            // left a Closed row, which the next Store answer reports.
            if !unowned {
                unowned = if live {
                    self.adaptive_attempts.retire_unregistered(key.attempt_id)?
                } else {
                    worker
                        .runtime
                        .previous_instance_settled(row.worker_instance_id)
                };
                if !unowned {
                    return Ok(false);
                }
            }
            let context = MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: status.sequence,
                expected_attempt_sequence: row.sequence,
                // Another node's clock may have written the row.
                now_ms: crate::media_sessions::unix_ms().max(row.updated_at_ms),
            };
            let answer = if matches!(row.phase, AttemptPhase::Cleanup | AttemptPhase::Losing) {
                self.store
                    .close_adaptive_attempt(&AttemptClose {
                        context,
                        binding: binding.clone(),
                        key: key.clone(),
                        worker_instance_id: row.worker_instance_id,
                        serving_generation: row.serving_generation,
                        cleanup_operation_id: row.last_operation_id,
                    })
                    .await
            } else if let Some(fence) = offered.take() {
                self.store.fence_adaptive_attempt(fence).await
            } else {
                self.store
                    .fence_adaptive_attempt(&AttemptFence {
                        context,
                        binding: binding.clone(),
                        key: key.clone(),
                        cancel_request: false,
                    })
                    .await
            };
            // Read again after every answer. A refusal means that another
            // operation won, and only the durable phase says which.
            answer.map_err(|error| format!("closing an ownerless adaptive attempt: {error}"))?;
            status = self.ownerless_status(binding).await?;
        }
        Err("ownerless adaptive attempt kept changing; the row stays held".into())
    }

    async fn ownerless_status(&self, binding: &RequestBinding) -> Result<RequestStatus, String> {
        let status = self
            .store
            .adaptive_request_status(&binding.key, &binding.principal)
            .await
            .map_err(|error| format!("reading an ownerless adaptive attempt: {error}"))?
            .ok_or("ownerless adaptive attempt has no durable request")?;
        status
            .validate()
            .map_err(|error| format!("invalid ownerless adaptive attempt: {error}"))?;
        if status.binding != *binding {
            return Err("ownerless adaptive attempt names another request".into());
        }
        Ok(status)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn registry() -> (
        AdaptiveAttemptRegistry,
        (
            tempfile::TempDir,
            Arc<NodeResourceRuntime>,
            AttemptRootLifecycle,
        ),
    ) {
        let (dir, runtime, root, client) = attempt_root::bookkeeping_fixture().await;
        let registry = AdaptiveAttemptRegistry::default();
        *registry.client.lock().expect("fixture publication") = Some(client);
        (registry, (dir, runtime, root))
    }

    /// A Register has read its Provisional row and is about to enter the
    /// registry while the row is closed. Exactly one of them wins.
    #[tokio::test]
    async fn a_register_that_races_the_close_loses_to_the_retired_id() {
        let (registry, _root) = registry().await;
        let worker = Uuid::new_v4();
        let reserve = |attempt| registry.reserve(attempt, Uuid::new_v4(), worker, 7, None, None);
        let closed = Uuid::new_v4();
        assert!(registry.retire_unregistered(closed).expect("no owner"));
        assert!(reserve(closed).is_err(), "a late Register finds no slot");
        assert!(registry.retire_unregistered(closed).expect("retry"));

        let owned = Uuid::new_v4();
        let entry = reserve(owned).expect("registered first");
        assert!(
            !registry.retire_unregistered(owned).expect("registry"),
            "an original owner keeps its row"
        );
        drop(entry);

        for _ in 0..32 {
            let attempt = Uuid::new_v4();
            let start = std::sync::Barrier::new(2);
            let (registered, retired) = std::thread::scope(|scope| {
                let register = scope.spawn(|| {
                    start.wait();
                    reserve(attempt).is_ok()
                });
                start.wait();
                let retired = registry.retire_unregistered(attempt).expect("registry");
                (register.join().expect("register"), retired)
            });
            assert_ne!(registered, retired);
            assert_eq!(registry.get(attempt).is_some(), registered);
        }
    }

    #[tokio::test]
    async fn a_full_retired_set_closes_no_further_row() {
        let (registry, _root) = registry().await;
        let first = Uuid::new_v4();
        assert!(registry.retire_unregistered(first).expect("no owner"));
        while registry.retired.lock().expect("retired").len() < MAX_RETIRED_ATTEMPTS {
            registry
                .retire_unregistered(Uuid::new_v4())
                .expect("within the bound");
        }
        assert!(registry.retire_unregistered(Uuid::new_v4()).is_err());
        assert!(
            registry.retire_unregistered(first).expect("known"),
            "an id already retired can still finish its Close"
        );
    }
}
