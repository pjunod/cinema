//! Closing durable attempts that no owner holds and none can ever hold.
//!
//! A Claim commits before its worker registers. If that worker then refuses
//! the Register, restarts, or never hears of it, the row would stay unclosed:
//! it holds the request's trial domains and stops every later planned restart.
//! The worker that the row names closes it, under one of two proofs:
//!
//! * The row names this process. A registration announces itself, reads the
//!   row as Provisional and then enters the registry. While a row is being
//!   closed, the registry holds no owner for it, every registration announced
//!   before is revoked, and every new one is refused. One that starts after
//!   the Close reads the Closed row and is refused by that. So nothing has to
//!   be remembered about an attempt once its Close has returned.
//! * The row names an earlier process of this node. Instance ids are minted
//!   per process, so it can never register again. The row still waits for the
//!   proof that no process or charged scratch of that instance survives. If
//!   that process had adopted the attempt, the row also waits for the durable
//!   End of its exact route. Nothing here ends a route: its owner, the origin
//!   or lease maintenance on any node does.
//!
//! Anything else stays held. An unknown Store answer also leaves the row as it
//! is, and the next trigger reads it afresh.

use super::*;
use plurx_core::adaptive_resources::runtime::NodeResourceRuntime;
use plurx_core::error::StoreError;
use plurx_core::store::adaptive_resource_attempts::{
    assertion_failed, AttemptFence, AttemptInventoryQuery, AttemptRecord, RequestStatus,
};
use std::sync::atomic::{AtomicBool, Ordering};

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

/// What a sweep found among the rows it considered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OwnerlessSweep {
    pub closed: usize,
    /// Still unclosed: owned, unproven, or adopted with a route not yet ended.
    pub held: usize,
}

/// What is between a Store read and its consequence for one attempt. Every
/// entry belongs to a guard on a running request's stack.
#[derive(Default)]
pub(super) struct InFlight {
    registering: Vec<(Uuid, Arc<AtomicBool>)>,
    closing: Vec<Uuid>,
}

/// A registration, from before it reads its durable row until it has entered
/// the registry or given up.
pub(super) struct Registration<'a> {
    registry: &'a AdaptiveAttemptRegistry,
    attempt_id: Uuid,
    revoked: Arc<AtomicBool>,
}

impl Registration<'_> {
    pub(super) fn attempt_id(&self) -> Uuid {
        self.attempt_id
    }

    /// Call with `slots` locked, so that no ownerless Close can begin between
    /// this check and the new entry.
    pub(super) fn admit(&self) -> Result<(), &'static str> {
        if self.revoked.load(Ordering::Acquire) {
            return Err("adaptive attempt was closed before it registered");
        }
        Ok(())
    }
}

impl Drop for Registration<'_> {
    fn drop(&mut self) {
        self.registry
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .registering
            .retain(|(_, revoked)| !Arc::ptr_eq(revoked, &self.revoked));
    }
}

/// Keeps an attempt without an owner while its row is fenced and closed.
///
/// If the Close gives up, dropping this is still safe. A Close is sent only
/// for a row already read as fenced, which no Register accepts. A Fence with
/// an unknown outcome may yet meet a new owner, which settles it as it settles
/// any Fence that an origin commits.
struct OwnerlessClose<'a> {
    registry: &'a AdaptiveAttemptRegistry,
    attempt_id: Uuid,
}

impl Drop for OwnerlessClose<'_> {
    fn drop(&mut self) {
        let mut in_flight = self
            .registry
            .in_flight
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(index) = in_flight
            .closing
            .iter()
            .position(|closing| *closing == self.attempt_id)
        {
            in_flight.closing.swap_remove(index);
        }
    }
}

impl AdaptiveAttemptRegistry {
    /// Announce a registration before it reads its durable row.
    pub(super) fn begin_registration(
        &self,
        attempt_id: Uuid,
    ) -> Result<Registration<'_>, &'static str> {
        let mut in_flight = self
            .in_flight
            .lock()
            .map_err(|_| "adaptive registrations are uncertain")?;
        if in_flight.closing.contains(&attempt_id) {
            return Err("adaptive attempt is being closed without an owner");
        }
        let revoked = Arc::new(AtomicBool::new(false));
        in_flight
            .registering
            .push((attempt_id, Arc::clone(&revoked)));
        Ok(Registration {
            registry: self,
            attempt_id,
            revoked,
        })
    }

    /// Keep this attempt without an owner until the guard is dropped, or
    /// `None` if an original owner already holds it.
    fn begin_ownerless_close(
        &self,
        attempt_id: Uuid,
    ) -> Result<Option<OwnerlessClose<'_>>, &'static str> {
        let slots = self
            .slots
            .lock()
            .map_err(|_| "adaptive attempt registry is uncertain")?;
        if slots
            .iter()
            .flatten()
            .any(|entry| entry.attempt_id == attempt_id)
        {
            return Ok(None);
        }
        let mut in_flight = self
            .in_flight
            .lock()
            .map_err(|_| "adaptive registrations are uncertain")?;
        for (registering, revoked) in &in_flight.registering {
            if *registering == attempt_id {
                revoked.store(true, Ordering::Release);
            }
        }
        in_flight.closing.push(attempt_id);
        Ok(Some(OwnerlessClose {
            registry: self,
            attempt_id,
        }))
    }
}

/// Whether the closing loop may read the row again and go on. A failed
/// assertion is as definite as a refusal: another operation came first and
/// this one changed nothing. After any other error the outcome is unknown.
fn definite(answer: Result<AttemptMutation, StoreError>) -> Result<(), String> {
    match answer {
        Ok(_) => Ok(()),
        Err(error) if assertion_failed(&error) => Ok(()),
        Err(error) => Err(format!("closing an ownerless adaptive attempt: {error}")),
    }
}

/// Whether an attempt in this phase may have no owner. An instance that is
/// gone can neither adopt nor settle what it adopted, so its products qualify
/// too.
fn may_be_ownerless(status: &RequestStatus, row: &AttemptRecord, live: bool) -> bool {
    match row.phase {
        AttemptPhase::Provisional | AttemptPhase::Cleanup | AttemptPhase::Losing => true,
        AttemptPhase::Prepared => !live && status.disposition != RequestDisposition::Adopted,
        AttemptPhase::Winner => !live,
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
    /// failure does not stop the others. Returns what closed and what stays
    /// held, or the first failure.
    pub async fn close_ownerless_rows(
        &self,
        worker: AttemptWorker<'_>,
        rows: OwnerlessRows,
    ) -> Result<OwnerlessSweep, String> {
        let live = worker.runtime.owner().owner_id;
        let mut after_attempt_id = None;
        let mut sweep = OwnerlessSweep::default();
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
                    Ok(true) => sweep.closed += 1,
                    Ok(false) => sweep.held += 1,
                    Err(error) => {
                        failure.get_or_insert(error);
                    }
                }
            }
            match page.next_cursor {
                Some(next) => after_attempt_id = Some(next),
                None => return failure.map_or(Ok(sweep), Err),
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
        let mut proven = false;
        let mut _closing = None;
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
            // left a Closed row, which the next Store answer reports. That
            // holds only because the read is linearizable (`attempt_read` uses
            // `query_consistent_map`). A lagging replica could show the row as
            // it was before that owner registered.
            if !proven {
                if live {
                    _closing = self
                        .adaptive_attempts
                        .begin_ownerless_close(key.attempt_id)?;
                    proven = _closing.is_some();
                } else {
                    proven = worker
                        .runtime
                        .previous_instance_settled(row.worker_instance_id);
                }
                if !proven {
                    return Ok(false);
                }
            }
            // Winner was admitted above only for an instance that is gone.
            let adopted = row.phase == AttemptPhase::Winner
                && status.disposition == RequestDisposition::Adopted;
            let mut ended_at_ms = 0;
            if adopted {
                let route = self
                    .store
                    .media_session_route_by_incarnation(&key.route_incarnation_id.to_string())
                    .await
                    .map_err(|error| format!("reading an adopted attempt's route: {error}"))?;
                // `ended` is final, and the Close asserts it again. The route
                // outlives retention while an attempt names it, so an absent
                // one is an unknown state and holds the row.
                match route {
                    Some(route) if route.state == "ended" => ended_at_ms = route.updated_at_ms,
                    _ => return Ok(false),
                }
            }
            let context = MutationContext {
                operation_id: Uuid::new_v4(),
                expected_request_sequence: status.sequence,
                expected_attempt_sequence: row.sequence,
                // Another node's clock may have written the row or its route.
                now_ms: crate::media_sessions::unix_ms()
                    .max(row.updated_at_ms)
                    .max(ended_at_ms),
            };
            let answer = if adopted {
                self.store
                    .close_adopted_adaptive_attempt(&AdoptedAttemptClose {
                        context,
                        binding: binding.clone(),
                        key: key.clone(),
                        worker: row
                            .worker
                            .clone()
                            .ok_or("adopted adaptive attempt names no worker")?,
                        adoption_operation_id: row.last_operation_id,
                    })
                    .await
            } else if matches!(row.phase, AttemptPhase::Cleanup | AttemptPhase::Losing) {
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
            let refused = matches!(answer, Ok(AttemptMutation::Refused(_)));
            definite(answer)?;
            let read = self.ownerless_status(binding).await?;
            if adopted && refused && read == status {
                // No other operation won. The ended route does not meet the
                // Close's other conditions yet, for example its job lease.
                tracing::warn!(
                    target: "plurxd::transcode",
                    attempt_id = %key.attempt_id,
                    route = %key.route_incarnation_id,
                    "an adopted attempt stays held although its route has ended"
                );
                return Ok(false);
            }
            status = read;
        }
        Err("ownerless adaptive attempt did not settle; the row stays held".into())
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
    async fn a_register_that_races_the_close_loses_its_reservation() {
        let (registry, _root) = registry().await;
        let worker = Uuid::new_v4();
        let reserve = |registration: &Registration<'_>| {
            registry.reserve_registered(registration, Uuid::new_v4(), worker, 7, None, None)
        };
        let begin = |attempt| registry.begin_registration(attempt);

        let closed = Uuid::new_v4();
        let early = begin(closed).expect("announced before its Store read");
        let closing = registry
            .begin_ownerless_close(closed)
            .expect("registry")
            .expect("no owner");
        assert!(begin(closed).is_err(), "none starts during the Close");
        drop(closing);
        assert!(
            reserve(&early).is_err(),
            "its Store read may predate the Close"
        );
        drop(early);
        assert!(
            begin(closed).is_ok(),
            "from here on the Closed row itself refuses it"
        );

        let owned = Uuid::new_v4();
        let entry = reserve(&begin(owned).expect("announced")).expect("registered first");
        assert!(
            registry
                .begin_ownerless_close(owned)
                .expect("registry")
                .is_none(),
            "an original owner keeps its row"
        );
        drop(entry);

        for _ in 0..32 {
            let attempt = Uuid::new_v4();
            let start = std::sync::Barrier::new(2);
            let (registered, closing) = std::thread::scope(|scope| {
                let register = scope.spawn(|| {
                    start.wait();
                    begin(attempt).and_then(|registration| reserve(&registration).map(drop))
                });
                start.wait();
                let closing = registry.begin_ownerless_close(attempt).expect("registry");
                (register.join().expect("register"), closing)
            });
            assert_ne!(registered.is_ok(), closing.is_some());
            assert_eq!(registry.get(attempt).is_some(), registered.is_ok());
        }
    }

    /// Every refused Register and every Close leaves the registry as it was,
    /// so no number of them can stop the Close of a later row.
    #[tokio::test]
    async fn refused_registers_and_closes_leave_nothing_behind() {
        let (registry, _root) = registry().await;
        for _ in 0..20_000 {
            let attempt = Uuid::new_v4();
            let registration = registry.begin_registration(attempt).expect("announced");
            let replay = registry.begin_registration(attempt).expect("announced");
            let closings = [(); 2].map(|()| {
                registry
                    .begin_ownerless_close(attempt)
                    .expect("registry")
                    .expect("no owner")
            });
            drop((registration, closings, replay));
        }
        let in_flight = registry.in_flight.lock().expect("registrations");
        assert!(in_flight.registering.is_empty());
        assert!(in_flight.closing.is_empty());
    }

    /// The message is SQLite's own, as the replicated contract test
    /// `three_voter_fence_that_loses_inside_its_transaction_is_a_definite_refusal`
    /// receives it.
    #[test]
    fn a_lost_race_is_read_again_but_an_unknown_outcome_is_held() {
        assert!(definite(Err(StoreError::Database(
            "CHECK constraint failed: passed=1".into()
        )))
        .is_ok());
        assert!(definite(Ok(AttemptMutation::Refused(AttemptRefusal::StaleBinding))).is_ok());
        assert!(definite(Err(StoreError::Database(
            "replicated store operation timed out".into()
        )))
        .is_err());
    }
}
