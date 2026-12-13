//! Playback-start E1c: the route cache over the node's applied view
//! (`docs/streaming/PLAYBACK-START-E1-BUILD.md` §4.4, §8).
//!
//! The cache is driven through [`ReplicaRoutes`], a double of the applied
//! view whose replica image, Authority answers, table revision, proof, image
//! generation, layout and per-fact floors a test moves by hand, so each case
//! states exactly what this node has applied and what a quorum read would
//! say. The double answers without blocking, so the cases run on a paused
//! clock and assert exact counts; only the fence case reads the SQLite store
//! behind the coordinator, on the wall clock.
use super::*;
use plurx_core::store::ViewFallback;
use std::sync::atomic::{AtomicBool, AtomicU32};

/// A replica of `media_sessions` as the route cache sees it.
pub struct ReplicaRoutes {
    /// What a quorum read answers.
    authority: StdMutex<HashMap<String, MediaSessionRoute>>,
    /// What this node has applied.
    rows: StdMutex<HashMap<String, MediaSessionRoute>>,
    revision: AtomicU64,
    proof: AtomicBool,
    /// The image is being replaced (an odd generation).
    replacing: AtomicBool,
    /// The principal session layout is installed (the view can answer).
    answers: AtomicBool,
    /// Facts numbered at or below this are applied here.
    applied_facts: AtomicU64,
    next_fact: AtomicU64,
    /// The highest fact `hold_floor` closed the table for.
    held: AtomicU64,
    /// The next this-many quorum reads fail.
    fail_quorum: AtomicU32,
    /// While set, a quorum read waits here until the semaphore is closed.
    quorum_gate: StdMutex<Option<Arc<tokio::sync::Semaphore>>>,
    pub view_reads: AtomicU64,
    /// `route()` answered from Authority.
    pub(super) authority_reads: AtomicU64,
    /// `quorum_route()` reads.
    pub(super) quorum_reads: AtomicU64,
    pub(super) reloads: AtomicU64,
    /// Every trait call, for the fence guard.
    pub calls: AtomicU64,
}

impl ReplicaRoutes {
    pub fn new(proof: bool) -> Arc<Self> {
        Arc::new(Self {
            authority: StdMutex::new(HashMap::new()),
            rows: StdMutex::new(HashMap::new()),
            revision: AtomicU64::new(1),
            proof: AtomicBool::new(proof),
            replacing: AtomicBool::new(false),
            answers: AtomicBool::new(true),
            applied_facts: AtomicU64::new(0),
            next_fact: AtomicU64::new(0),
            held: AtomicU64::new(0),
            fail_quorum: AtomicU32::new(0),
            quorum_gate: StdMutex::new(None),
            view_reads: AtomicU64::new(0),
            authority_reads: AtomicU64::new(0),
            quorum_reads: AtomicU64::new(0),
            reloads: AtomicU64::new(0),
            calls: AtomicU64::new(0),
        })
    }

    /// Apply one entry that writes `route` here: the slot moves.
    pub fn apply(&self, route: MediaSessionRoute) {
        self.rows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(route.session_id.clone(), route);
        self.revision.fetch_add(1, Ordering::AcqRel);
    }

    /// Commit `route` cluster-wide: what a quorum read now answers.
    #[cfg(test)]
    pub(super) fn commit(&self, route: MediaSessionRoute) {
        self.authority
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(route.session_id.clone(), route);
    }

    /// A confirmation after every fact noted so far is applied here.
    #[cfg(test)]
    pub(super) fn catch_up(&self) {
        self.applied_facts
            .store(self.next_fact.load(Ordering::Acquire), Ordering::Release);
    }

    #[cfg(test)]
    pub(super) fn set_proof(&self, proof: bool) {
        self.proof.store(proof, Ordering::Release);
    }

    #[cfg(test)]
    fn set_replacing(&self, replacing: bool) {
        self.replacing.store(replacing, Ordering::Release);
    }

    #[cfg(test)]
    fn set_answers(&self, answers: bool) {
        self.answers.store(answers, Ordering::Release);
    }

    #[cfg(test)]
    fn hold_quorum(&self) -> Arc<tokio::sync::Semaphore> {
        let gate = Arc::new(tokio::sync::Semaphore::new(0));
        *self
            .quorum_gate
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&gate));
        gate
    }

    fn closed(&self) -> Option<ViewFallback> {
        if self.replacing.load(Ordering::Acquire) {
            return Some(ViewFallback::ImageReplacing);
        }
        if !self.proof.load(Ordering::Acquire) {
            return Some(ViewFallback::NoProof);
        }
        if !self.answers.load(Ordering::Acquire) {
            return Some(ViewFallback::LegacyLayout);
        }
        (self.held.load(Ordering::Acquire) > self.applied_facts.load(Ordering::Acquire))
            .then_some(ViewFallback::Floor)
    }

    fn authority_row(&self, session_id: &str) -> Option<MediaSessionRoute> {
        self.authority
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
    }

    #[cfg(test)]
    fn total(&self, counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Acquire)
    }

    /// Every read this double answered from Authority.
    #[cfg(test)]
    fn quorum_total(&self) -> u64 {
        self.total(&self.authority_reads) + self.total(&self.quorum_reads)
    }

    fn same_image_uncounted(&self, stamp: RouteStamp) -> bool {
        matches!(stamp, RouteStamp::Test(revision) if revision == self.revision.load(Ordering::Acquire))
    }
}

impl RouteView for ReplicaRoutes {
    fn route<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<RouteViewAnswer, StoreError>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async move {
            if self.closed().is_some() {
                self.authority_reads.fetch_add(1, Ordering::AcqRel);
                return Ok(RouteViewAnswer {
                    route: self.authority_row(session_id),
                    stamp: None,
                    source: ViewSource::Authority,
                });
            }
            self.view_reads.fetch_add(1, Ordering::AcqRel);
            let stamp = RouteStamp::Test(self.revision.load(Ordering::Acquire));
            let route = self
                .rows
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(session_id)
                .cloned();
            Ok(RouteViewAnswer {
                route,
                stamp: Some(stamp),
                source: ViewSource::View,
            })
        })
    }

    fn check(&self, stamp: RouteStamp) -> StampCheck {
        self.calls.fetch_add(1, Ordering::AcqRel);
        if let Some(reason) = self.closed() {
            return StampCheck::Closed(reason);
        }
        if self.same_image_uncounted(stamp) {
            StampCheck::Current
        } else {
            StampCheck::Stale
        }
    }

    fn same_image(&self, stamp: RouteStamp) -> bool {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.same_image_uncounted(stamp)
    }

    fn observe(&self) -> RouteFact {
        self.calls.fetch_add(1, Ordering::AcqRel);
        RouteFact::Test(self.next_fact.fetch_add(1, Ordering::AcqRel) + 1)
    }

    fn floor_met(&self, fact: RouteFact) -> bool {
        self.calls.fetch_add(1, Ordering::AcqRel);
        match fact {
            RouteFact::Test(fact) => {
                self.proof.load(Ordering::Acquire)
                    && !self.replacing.load(Ordering::Acquire)
                    && fact <= self.applied_facts.load(Ordering::Acquire)
            }
            RouteFact::Applied(_) => false,
        }
    }

    fn hold_floor(&self, fact: RouteFact) {
        self.calls.fetch_add(1, Ordering::AcqRel);
        if let RouteFact::Test(fact) = fact {
            self.held.fetch_max(fact, Ordering::AcqRel);
        }
    }

    fn note_reload(&self) {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.reloads.fetch_add(1, Ordering::AcqRel);
    }

    fn answers_routes(&self) -> bool {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.answers.load(Ordering::Acquire)
    }

    fn quorum_route<'a>(
        &'a self,
        session_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<MediaSessionRoute>, StoreError>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Box::pin(async move {
            self.quorum_reads.fetch_add(1, Ordering::AcqRel);
            let gate = self
                .quorum_gate
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clone();
            if let Some(gate) = gate {
                let _ = gate.acquire().await;
            }
            if self
                .fail_quorum
                .try_update(Ordering::AcqRel, Ordering::Acquire, |left| {
                    left.checked_sub(1)
                })
                .is_ok()
            {
                return Err(StoreError::Database("injected quorum failure".to_owned()));
            }
            Ok(self.authority_row(session_id))
        })
    }
}

#[cfg(test)]
include!("route_view_tests.rs");
