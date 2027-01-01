use super::*;
use crate::fragment_index_cluster::HeldSource as _;

impl PreparedVodRunway<'_> {
    /// Request the next missing entry and verify the contiguous private bytes.
    pub async fn prepare(&self, interval_ms: std::ops::Range<i64>) -> bool {
        self.serve
            .prepared_interval_is_ready(self.session_id, &self.owner, self.incarnation, interval_ms)
            .await
    }

    /// The attachment's current playlist layout, for the log of a refusal.
    pub async fn layout_name(&self) -> &'static str {
        use crate::transcode::VodCopyLayout;
        let sessions = self.serve.shared.sessions.lock().await;
        let Some(session) = sessions.get(self.session_id) else {
            return "gone";
        };
        match session.vod_copy_layout {
            None => "none",
            Some(VodCopyLayout::PendingV1) => "pending",
            Some(VodCopyLayout::Muxed) => "muxed",
            Some(VodCopyLayout::PendingEncodedV1) => "pending_encoded",
            Some(VodCopyLayout::EncodedMuxed) => "encoded_muxed",
            Some(VodCopyLayout::EncodedCompanionV1 { .. }) => "encoded_companion",
            Some(VodCopyLayout::EncodedSplitV1 { .. }) => "encoded_split",
            Some(VodCopyLayout::SplitV1 { .. }) => "split",
        }
    }
}

impl VodServe {
    /// A cache offer never creates a rendition or starts a producer. Only an
    /// already resolved exact recipe with a complete durable manifest can
    /// answer; cold/unverified disk directories remain unknown until adoption.
    #[cfg(test)]
    pub(crate) async fn complete_candidate_cache(
        &self,
        file_id: i64,
        recipe_digest: [u8; 32],
        plan_digest: &str,
    ) -> bool {
        self.complete_candidate_cache_bound(file_id, recipe_digest, plan_digest, None, None, false)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn complete_candidate_cache_bound(
        &self,
        file_id: i64,
        recipe_digest: [u8; 32],
        plan_digest: &str,
        pipeline: Option<&plurx_core::transcode::PipelineDigest>,
        source_object_version: Option<&str>,
        allow_legacy: bool,
    ) -> bool {
        let rendition = self
            .shared
            .renditions
            .lock()
            .await
            .values()
            .find(|rendition| {
                rendition.recipe.file.id == file_id
                    && is_legacy_candidate_cache_source(rendition)
                    && !rendition.closed.load(Relaxed)
                    && rendition.failure().is_none()
                    && rendition.recipe.encoding.as_ref().is_some_and(|encoding| {
                        encoding.shared_audio.is_none()
                            && encoding.plan.plan_digest() == plan_digest
                            && source_object_version
                                .is_none_or(|version| encoding.source_object_version == version)
                            && pipeline.is_none_or(|pipeline| {
                                encoding.ffmpeg_build == pipeline.ffmpeg_build
                            })
                            && (encoding.candidate_recipe == Some(recipe_digest)
                                || (allow_legacy
                                    && pipeline.is_some()
                                    && source_object_version.is_some()
                                    && encoding.candidate_recipe.is_none()
                                    && !encoding.options.normalized_geometry))
                    })
            })
            .cloned();
        let Some(rendition) = rendition else {
            return false;
        };
        let verify = async {
            let Some(encoding) = rendition.recipe.encoding.as_ref() else {
                return false;
            };
            if !rendition.source.as_ref().held_unchanged().await
                || !encoding
                    .engine
                    .is_current_with_executable(&encoding.executable)
                    .await
            {
                return false;
            }
            let sizes = {
                let manifest = rendition.manifest.lock().await;
                if !manifest.is_admitted() || manifest.is_empty() || manifest.next_gap(0).is_some()
                {
                    return false;
                }
                (0..manifest.len() as u32)
                    .map(|index| manifest.state(index).map_or(0, |state| state.bytes()))
                    .collect::<Vec<_>>()
            };
            let expected_init = rendition
                .identity
                .lock()
                .await
                .identity
                .as_ref()
                .map(|identity| identity.served_init.clone());
            let Some(expected_init) = expected_init else {
                return false;
            };
            let Ok(init_meta) = tokio::fs::metadata(rendition.dir.path().join(INIT_NAME)).await
            else {
                return false;
            };
            if !init_meta.is_file()
                || init_meta.len() == 0
                || init_meta.len() > HEAD_REGENERATION_MAX_BYTES as u64
            {
                return false;
            }
            let Ok(init) = tokio::fs::read(rendition.dir.path().join(INIT_NAME)).await else {
                return false;
            };
            if hex::encode(Sha256::digest(&init)) != expected_init {
                return false;
            }
            // Compare with the materialization record, not mere nonzero size:
            // a truncated restore cannot inherit a complete-cache claim.
            for (index, size) in sizes.iter().enumerate() {
                let path = rendition.dir.path().join(segment_name(index as u64));
                let Ok(metadata) = tokio::fs::metadata(path).await else {
                    return false;
                };
                if *size == 0 || !metadata.is_file() || metadata.len() != *size {
                    return false;
                }
            }
            !rendition.closed.load(Relaxed)
                && rendition.failure().is_none()
                && rendition.source.as_ref().held_unchanged().await
                && rendition.manifest.lock().await.is_admitted()
        };
        // A slow or unavailable volume is not a reason to delay playback or
        // call unverified bytes complete. This read never repairs/deletes them.
        tokio::time::timeout(Duration::from_millis(500), verify)
            .await
            .unwrap_or(false)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn_terminal_cleanup(
        &self,
        session_id: String,
        cleanup: Arc<TerminalCleanup>,
        rendition: Arc<Rendition>,
        file_id: i64,
        height: i64,
        kind: SessionKind,
        cause: Terminal,
        terminal_commit: Option<Box<crate::playback_control::TerminalCommitReceipt>>,
        #[cfg(target_os = "linux")] finite_cleanup_slot: Option<
            Arc<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientSlot>,
        >,
    ) {
        let shared = Arc::clone(&self.shared);
        tokio::spawn(async move {
            #[cfg(target_os = "linux")]
            let _finite_cleanup_slot = finite_cleanup_slot;
            let _completion = TerminalCleanupGuard(Arc::clone(&cleanup));
            shared.hooks.get().before_terminal_detach().await;
            let (children, root_admission) = {
                let mut sessions = shared.sessions.lock().await;
                sessions
                    .get_mut(&session_id)
                    .filter(|session| {
                        session.tombstone.is_some()
                            && session
                                .terminal_cleanup
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &cleanup))
                            && session
                                .rendition
                                .as_ref()
                                .is_some_and(|current| Arc::ptr_eq(current, &rendition))
                    })
                    .map(|session| {
                        session.processed_reuse_seed = None;
                        (
                            std::mem::take(&mut session.children),
                            session.root_admission.take(),
                        )
                    })
                    .unwrap_or_default()
            };
            // End drains every child before releasing the parent caption
            // window. The detached cleanup owns their capacity and reader ids
            // even when the original HTTP waiter has already disappeared.
            for child in children {
                child.detach(&shared.pool).await;
            }
            rendition.detach_reader(&shared.pool, &session_id).await;
            drop(root_admission);
            rendition.kick();
            let serve = VodServe::callback_handle(shared);
            // This enum is the owner's final decision. Generic lifecycle
            // telemetry has no viewer identity and cannot attribute it.
            crate::telemetry::diagnostics(Arc::clone(&serve.shared.store))
                .producer_ended(&session_id, cause.durable_reason());
            serve.emit_lifecycle(
                &session_id,
                file_id,
                height,
                kind,
                "session_end",
                Some(terminal_reason(cause)),
            );
            tracing::info!(
                target: "plurxd::vodserve",
                session = %session_log_id(&session_id),
                rendition = %rendition.key,
                "vod session ended for good: {cause:?}"
            );
            if let Some(terminal_commit) = terminal_commit {
                terminal_commit.retry();
                let _ = terminal_commit.wait().await;
            }
            // This task owns the exact cleanup identity. Compact before its
            // guard publishes completion so every waiter observing finished
            // cleanup also observes that the registry no longer retains the
            // rendition/media/process graph. A resurrected replacement has a
            // different cleanup pointer and is left untouched.
            let mut sessions = serve.shared.sessions.lock().await;
            let mut adopted_reader = None;
            if let Some(session) = sessions.get_mut(&session_id) {
                let exact_cleanup = session
                    .terminal_cleanup
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &cleanup));
                let exact_rendition = session
                    .rendition
                    .as_ref()
                    .is_some_and(|current| Arc::ptr_eq(current, &rendition));
                if session.tombstone.is_some() && exact_cleanup && exact_rendition {
                    session.rendition = None;
                    session.retained_output = None;
                    session.encoded_projection = None;
                    adopted_reader = session.adopted_reader.take();
                }
            }
            drop(sessions);
            // A retained carrier borrows its S from the retained registry;
            // unregister it with its last session so that S stays evictable.
            #[cfg(target_os = "linux")]
            let carrier = rendition.dir.borrows_retained_output();
            #[cfg(not(target_os = "linux"))]
            let carrier = false;
            #[cfg(target_os = "linux")]
            let stopped_finite = (cause == Terminal::AdminStop
                && rendition.dir.finite_producer().is_some())
            .then(|| (rendition.key.clone(), Arc::downgrade(&rendition)));
            if rendition.ephemeral_processing || carrier {
                serve
                    .shared
                    .purge_if_dormant(&rendition.key, Duration::ZERO)
                    .await;
            }
            // `TerminalCleanupGuard` publishes completion on drop. Release
            // the task's own heavyweight captures before requesting physical
            // retirement or letting a waiter observe cleanup completion.
            drop(rendition);
            #[cfg(target_os = "linux")]
            drop(_finite_cleanup_slot);
            if let Some(reader) = adopted_reader {
                reader.finish_detach();
            }
            // Cleanup is finished before the stopped role closes: the close
            // releases this session's terminal record (and its finite client
            // slots) only once its cleanup is finished, and drains only once
            // that record is gone. Awaiting the close under the guard would
            // hold the role's claim until the drain deadline.
            drop(_completion);
            #[cfg(target_os = "linux")]
            if let Some((key, original)) = stopped_finite {
                serve.shared.retire_stopped_finite(&key, original).await;
            }
            drop(serve);
        });
    }

    /// End one session for good with a cause; `true` if it was ours.
    /// Idempotent for authoritative causes. `Replaced` is also the fail-closed
    /// provisional cause used when lease reconciliation cannot yet read the
    /// durable winner; a later non-Replaced Store cause may refine only that
    /// placeholder, never another concrete first writer.
    pub(super) async fn begin_end(
        &self,
        session_id: &str,
        cause: Terminal,
    ) -> Option<Arc<TerminalCleanup>> {
        self.begin_end_inner(session_id, cause, None).await
    }

    async fn begin_end_inner(
        &self,
        session_id: &str,
        cause: Terminal,
        expected: Option<&ResponseOwner>,
    ) -> Option<Arc<TerminalCleanup>> {
        let (lifecycle, incarnation) = {
            let sessions = self.shared.sessions.lock().await;
            let session = sessions.get(session_id)?;
            if expected.is_some_and(|owner| {
                !Arc::ptr_eq(&owner.lifecycle, &session.lifecycle)
                    || !Arc::ptr_eq(&owner.incarnation, &session.incarnation)
            }) {
                return None;
            }
            (
                Arc::clone(&session.lifecycle),
                Arc::clone(&session.incarnation),
            )
        };
        let _lifecycle = lifecycle.lock().await;
        let (cleanup, work) = {
            let mut sessions = self.shared.sessions.lock().await;
            let session = sessions.get_mut(session_id)?;
            if !Arc::ptr_eq(&session.lifecycle, &lifecycle)
                || !Arc::ptr_eq(&session.incarnation, &incarnation)
            {
                return None;
            }
            let terminal_cause = match session.tombstone {
                Some(Terminal::Replaced) if cause != Terminal::Replaced => {
                    tracing::info!(
                        target: "plurxd::vodserve",
                        session = %session_log_id(session_id),
                        durable_cause = cause.durable_reason(),
                        "refined provisional VOD terminal cause from durable route"
                    );
                    session.tombstone = Some(cause);
                    cause
                }
                Some(existing) => existing,
                None => {
                    session.tombstone = Some(cause);
                    cause
                }
            };
            if let Some(grant) = session.passive_grant.take() {
                grant.release();
            }
            // Idempotent, and correct on the refinement branch too: the slot
            // was already aborted when the provisional tombstone was written.
            session.abort_staged_preparation();
            if let Some(cleanup) = session.terminal_cleanup.as_ref() {
                (Arc::clone(cleanup), None)
            } else {
                let cleanup = Arc::new(TerminalCleanup::new());
                session.terminal_cleanup = Some(Arc::clone(&cleanup));
                match session.rendition.as_ref().map(Arc::clone) {
                    Some(rendition) => {
                        let work = (
                            session_id.to_owned(),
                            rendition,
                            session.file.id,
                            session.target_height,
                            session.kind,
                            terminal_cause,
                        );
                        (cleanup, Some(work))
                    }
                    // A session whose rendition is already gone has nothing to
                    // detach, so this cleanup owns no work and has to say so
                    // here. Leaving it standing unfinished is far worse than
                    // the ending it is refusing: `maintain` waits on every
                    // unfinished cleanup belonging to a tombstoned session
                    // with nothing bounding the wait, so one of these stops
                    // the idle reap, the dormant purge, the tombstone eviction
                    // and every driver kick — node-wide, for good.
                    //
                    // Today the compaction that clears `rendition` writes the
                    // tombstone first under the same pointer identity, so this
                    // arm is unreachable and the assertion states that rather
                    // than trusting it. The completion is what a later change
                    // to that ordering lands on instead of a wedged node.
                    None => {
                        debug_assert!(
                            session.tombstone.is_some(),
                            "a VOD session lost its rendition without a tombstone"
                        );
                        cleanup.complete();
                        (cleanup, None)
                    }
                }
            }
        };
        if let Some((session_id, rendition, file_id, height, kind, cause)) = work {
            self.spawn_terminal_cleanup(
                session_id,
                Arc::clone(&cleanup),
                rendition,
                file_id,
                height,
                kind,
                cause,
                None,
                #[cfg(target_os = "linux")]
                None,
            );
        }
        Some(cleanup)
    }

    /// Failure cleanup for an exact unpublished attachment; a replacement is untouched.
    pub(crate) async fn end_for_owner(&self, session_id: &str, owner: &ResponseOwner) {
        if let Some(cleanup) = self
            .begin_end_inner(session_id, Terminal::Replaced, Some(owner))
            .await
        {
            cleanup.wait().await;
        }
    }

    /// Start terminal detach only for this exact original processed root.
    /// The shared terminal task or an already detached owner still owns proof.
    #[cfg(target_os = "linux")]
    pub(crate) async fn begin_processed_end(
        &self,
        session_id: &str,
        original: &super::OriginalProcessedRoot,
    ) {
        let owner = self
            .shared
            .sessions
            .lock()
            .await
            .get(session_id)
            .filter(|session| {
                session
                    .rendition
                    .as_ref()
                    .is_some_and(|rendition| original.owns_rendition(rendition))
            })
            .map(Session::response_owner);
        if let Some(owner) = owner {
            let _ = self
                .begin_end_inner(session_id, Terminal::Replaced, Some(&owner))
                .await;
        }
    }

    /// Hold the session map, so maintenance waits until the guard drops.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn test_hold_sessions(&self) -> impl Drop + '_ {
        self.shared.sessions.lock().await
    }

    /// Read-only assertion after the existing exact-owner cleanup await. Never
    /// starts cleanup itself, so an orphan cannot be repaired by the fixture.
    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn test_assert_prepared_owner_detached(
        &self,
        session_id: &str,
        owner: &ResponseOwner,
    ) {
        let sessions = self.shared.sessions.lock().await;
        if sessions
            .get(session_id)
            .is_some_and(|session| !Arc::ptr_eq(&session.incarnation, &owner.incarnation))
        {
            // Common replacement atomically swaps the same reader id; that
            // new reader belongs to the replacement, not to the retired owner.
            return;
        }
        if let Some(session) = sessions
            .get(session_id)
            .filter(|session| Arc::ptr_eq(&session.incarnation, &owner.incarnation))
        {
            assert!(session.tombstone.is_some());
            assert!(session
                .terminal_cleanup
                .as_ref()
                .expect("cleanup receipt")
                .is_finished());
            assert!(session.rendition.is_none());
            assert!(session.children.is_empty());
            assert!(session.root_admission.is_none());
            assert!(session.processed_reuse_seed.is_none());
        }
        drop(sessions);
        if let Some(rendition) = owner.rendition.as_ref() {
            assert!(!rendition.readers.lock().await.contains_key(session_id));
            assert!(!self
                .shared
                .pool
                .demands(&rendition.key)
                .iter()
                .any(|demand| demand.session == session_id));
        }
    }

    pub async fn end(&self, session_id: &str, cause: Terminal) -> bool {
        let Some(cleanup) = self.begin_end(session_id, cause).await else {
            return false;
        };
        cleanup.wait().await;
        true
    }

    /// Install the exact terminal tombstone and transfer reader/event/commit
    /// cleanup to its detached owner without waiting for physical settlement.
    /// Public release uses this before submitting the durable Store End, so a
    /// slow reader detach cannot keep the replicated route active.
    pub(crate) async fn begin_end_detached(&self, session_id: &str, cause: Terminal) -> bool {
        self.begin_end(session_id, cause).await.is_some()
    }

    /// Supersession sweep: end every session with this viewer's
    /// `playback_id` except `keep` (cause [`Terminal::Superseded`]). Called
    /// by the manager on create — for a VOD create AND a legacy one, because
    /// a viewer switching presentations is still one player replacing its own
    /// stream. Scoped by the same user string the legacy sweep uses, so a
    /// colliding `playback_id` from another account ends nothing.
    #[cfg(test)]
    pub(super) async fn supersede(
        &self,
        supersession_user: &str,
        playback_id: &str,
        keep: &str,
    ) -> usize {
        self.supersede_before(supersession_user, playback_id, keep, None)
            .await
            .expect("an unbounded VOD supersession cannot reach a deadline")
    }

    /// Transfer every matching predecessor to terminal cleanup ownership
    /// before returning. Every exact victim lifecycle is acquired within the
    /// deadline before the first tombstone, so timeout/cancellation is a whole
    /// no-op and the final registry mutation plus cleanup handoff is atomic.
    pub async fn supersede_before(
        &self,
        supersession_user: &str,
        playback_id: &str,
        keep: &str,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<usize, VodSupersedeError> {
        let collect = async {
            let sessions = self.shared.sessions.lock().await;
            sessions
                .iter()
                .filter(|(id, session)| {
                    session.playback_id == playback_id
                        && session.supersession_user == supersession_user
                        && id.as_str() != keep
                        && session.tombstone.is_none()
                })
                .map(|(id, session)| {
                    (
                        id.clone(),
                        Arc::clone(&session.lifecycle),
                        Arc::clone(&session.incarnation),
                    )
                })
                .collect::<Vec<_>>()
        };
        let mut victims = match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, collect)
                .await
                .map_err(|_| VodSupersedeError::Deadline)?,
            None => collect.await,
        };
        victims.sort_by(|left, right| left.0.cmp(&right.0));
        // Own every exact victim lifecycle before the first mutation. A
        // deadline/cancellation can therefore only happen while the whole
        // operation is still a no-op; after all locks are held, tombstoning,
        // cleanup ownership and registry publication are synchronous.
        let mut lifecycle_guards = Vec::with_capacity(victims.len());
        for (_, lifecycle, _) in &victims {
            let lock = Arc::clone(lifecycle).lock_owned();
            let guard = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, lock)
                    .await
                    .map_err(|_| VodSupersedeError::Deadline)?,
                None => lock.await,
            };
            lifecycle_guards.push(guard);
        }
        let sessions_lock = self.shared.sessions.lock();
        let mut sessions = match deadline {
            Some(deadline) => tokio::time::timeout_at(deadline, sessions_lock)
                .await
                .map_err(|_| VodSupersedeError::Deadline)?,
            None => sessions_lock.await,
        };
        if deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
            return Err(VodSupersedeError::Deadline);
        }
        let mut work = Vec::new();
        let mut ended = 0;
        for (id, lifecycle, incarnation) in victims {
            let Some(session) = sessions.get_mut(&id) else {
                continue;
            };
            if !Arc::ptr_eq(&session.lifecycle, &lifecycle)
                || !Arc::ptr_eq(&session.incarnation, &incarnation)
                || session.tombstone.is_some()
            {
                continue;
            }
            session.tombstone = Some(Terminal::Superseded);
            ended += 1;
            if let Some(grant) = session.passive_grant.take() {
                grant.release();
            }
            session.abort_staged_preparation();
            let cleanup = Arc::new(TerminalCleanup::new());
            session.terminal_cleanup = Some(Arc::clone(&cleanup));
            let Some(rendition) = session.rendition.as_ref().map(Arc::clone) else {
                // Same hazard as `begin_end`'s: this victim now carries a
                // tombstone and a cleanup, and skipping to the next one would
                // leave that cleanup unfinished forever, which is the one
                // thing `maintain` waits on without a bound. Nothing to
                // detach means finished, not abandoned.
                cleanup.complete();
                continue;
            };
            work.push((
                id,
                cleanup,
                rendition,
                session.file.id,
                session.target_height,
                session.kind,
            ));
        }
        drop(sessions);
        for (id, cleanup, rendition, file_id, height, kind) in work {
            self.spawn_terminal_cleanup(
                id,
                cleanup,
                rendition,
                file_id,
                height,
                kind,
                Terminal::Superseded,
                None,
                #[cfg(target_os = "linux")]
                None,
            );
        }
        drop(lifecycle_guards);
        Ok(ended)
    }

    /// Record that the durable row now names this ask, if this engine owns
    /// the session. `false` means it does not, and the caller should ask the
    /// other one.
    pub(crate) async fn record_desired_persisted(&self, session_id: &str, digest: &str) -> bool {
        let mut sessions = self.shared.sessions.lock().await;
        let Some(session) = sessions.get_mut(session_id) else {
            return false;
        };
        #[cfg(target_os = "linux")]
        if session
            .rendition
            .as_ref()
            .and_then(|rendition| rendition.finite_client_lease.as_ref())
            .is_some()
            && session.reserve_finite_control_growth(digest.len()).is_err()
        {
            return false;
        }
        session
            .control
            .lock()
            .expect("control lock")
            .record_desired_persisted(digest);
        true
    }

    /// Leave this ask to a later exchange; whether this engine owns the session.
    pub(crate) async fn defer_preparation_ask(&self, session_id: &str, digest: &str) -> bool {
        let sessions = self.shared.sessions.lock().await;
        let Some(session) = sessions.get(session_id) else {
            return false;
        };
        session
            .control
            .lock()
            .expect("control lock")
            .defer_preparation_ask(digest);
        true
    }

    /// Signalled when a collected finite close waits for application owners
    /// and when it retires.
    #[cfg(target_os = "linux")]
    pub(crate) fn finite_close_progress_signal(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.shared.finite_close_progress)
    }

    /// Blocked-GET admission counters for the operator surfaces.
    pub(crate) fn blocked_get_metrics_handle(&self) -> Arc<crate::waitpool::BlockedGetMetrics> {
        self.shared.pool.metrics_handle()
    }

    /// Record the peer whose remote START created this session. Set once:
    /// a later call (a replayed START) changes nothing. False when no such
    /// session is registered here.
    pub(crate) async fn mark_placed_by(&self, session_id: &str, node_id: &str) -> bool {
        match self.shared.sessions.lock().await.get(session_id) {
            Some(session) => {
                let _ = session.placed_by.set(node_id.to_owned());
                true
            }
            None => false,
        }
    }

    /// Whether this session id is (or ever was) a VOD session here.
    pub async fn owns(&self, session_id: &str) -> bool {
        self.shared.sessions.lock().await.contains_key(session_id)
    }

    /// Every registered session id, tombstoned included — "still addressed
    /// here" is the fact the caller needs, not "still playing".
    pub async fn session_ids(&self) -> Vec<String> {
        self.shared.sessions.lock().await.keys().cloned().collect()
    }

    /// Session ids still live (tombstoned excluded) — what the durable lease
    /// loop may renew.
    pub async fn live_session_ids(&self) -> Vec<String> {
        self.shared
            .sessions
            .lock()
            .await
            .iter()
            .filter(|(_, session)| session.renewable())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// What a lease renewal reports for one live session: the film-time end,
    /// in ms, of the last segment it was served (0 before the first). `None`
    /// for unknown/tombstoned.
    ///
    /// A family session (split copy, continuous media) serves its primary
    /// picture through a private child reader on that same rendition. Reading
    /// only the session id would report 0 for the whole session, and a lost
    /// owner would then send the viewer back to the start of the film. The
    /// public reader still answers when a client fetched the primary through
    /// the session's own segment route and the child has served nothing.
    pub async fn frontier_ms(&self, session_id: &str) -> Option<i64> {
        let (rendition, child_reader) = {
            let sessions = self.shared.sessions.lock().await;
            let session = sessions.get(session_id)?;
            if session.tombstone.is_some() {
                return None;
            }
            if let Some(grant) = session.passive_grant.as_ref() {
                return grant.frontier();
            }
            let rendition = session.live_rendition().map(Arc::clone)?;
            let child_reader = session
                .children
                .iter()
                .find(|child| Arc::ptr_eq(&child.rendition, &rendition))
                .map(|child| child.reader_id.clone());
            (rendition, child_reader)
        };
        let last_served = {
            let readers = rendition.readers.lock().await;
            let served = |id: &str| readers.get(id).and_then(|reader| reader.last_served);
            child_reader
                .as_deref()
                .and_then(served)
                .or_else(|| served(session_id))
        };
        Some(match last_served {
            None => 0,
            Some(index) => rendition
                .plan
                .entry(index)
                .map(|entry| ticks_to_ms(entry.end_ticks(), rendition.timescale))
                .unwrap_or(0),
        })
    }

    async fn set_runway_frontier(rendition: &Rendition, session_id: &str, frontier: Option<u32>) {
        let mut readers = rendition.readers.lock().await;
        if let Some(reader) = readers
            .get_mut(session_id)
            .filter(|reader| reader.preparation_frontier != frontier)
        {
            reader.preparation_frontier = frontier;
            rendition.kick();
        }
    }

    /// Drive the private readers at the first hole in the requested film interval.
    /// Only locally readable contiguous bytes prove readiness, for every
    /// producer the successor's playlists draw on.
    pub(crate) async fn prepared_interval_is_ready(
        &self,
        session_id: &str,
        owner: &ResponseOwner,
        incarnation: &str,
        interval_ms: std::ops::Range<i64>,
    ) -> bool {
        if interval_ms.start < 0 || interval_ms.is_empty() || owner.retained_output.is_some() {
            return false;
        }
        let Some(rendition) = owner.rendition.as_ref() else {
            return false;
        };
        let Some(_attachment) = self
            .lock_preparation_owner(session_id, owner, incarnation)
            .await
        else {
            return false;
        };
        let (delivery, soundtrack) = {
            let sessions = self.shared.sessions.lock().await;
            let Some(session) = sessions.get(session_id).filter(|session| {
                session
                    .live_rendition()
                    .is_some_and(|current| Arc::ptr_eq(current, rendition))
            }) else {
                return false;
            };
            // The layout is read from the attachment, not from the snapshot:
            // it settles after the session is first registered.
            // Its children answer "pending" until the projection is published.
            let published = session.encoded_projection.is_some();
            let soundtrack = match session.vod_copy_layout.as_ref() {
                // Both tracks are projected from this producer's own segments.
                Some(crate::transcode::VodCopyLayout::EncodedSplitV1 { .. }) if published => None,
                // The soundtrack has its own producer and its own segments.
                Some(crate::transcode::VodCopyLayout::EncodedCompanionV1 {
                    soundtrack, ..
                }) if published => {
                    let Some(child) = session
                        .children
                        .iter()
                        .find(|child| child.rendition.key == soundtrack.rendition_id)
                    else {
                        return false;
                    };
                    Some((Arc::clone(&child.rendition), child.reader_id.clone()))
                }
                _ if session.response_owner().is_scalar_playlist() => None,
                // Unsettled, or a layout whose children this cannot prove.
                _ => return false,
            };
            (Arc::clone(&session.delivery), soundtrack)
        };
        self.prepared_producers_cover(
            rendition,
            session_id,
            soundtrack.as_ref(),
            &delivery,
            &interval_ms,
        )
        .await
    }

    /// Every producer must cover the interval. Each is asked even when an
    /// earlier one is short, so they all work at once.
    pub(super) async fn prepared_producers_cover(
        &self,
        rendition: &Arc<Rendition>,
        reader_id: &str,
        soundtrack: Option<&(Arc<Rendition>, String)>,
        delivery: &Arc<crate::meter::Meter>,
        interval_ms: &std::ops::Range<i64>,
    ) -> bool {
        let mut ready = self
            .prepared_rendition_covers(rendition, reader_id, delivery, interval_ms)
            .await;
        if let Some((soundtrack, reader_id)) = soundtrack {
            ready &= self
                .prepared_rendition_covers(soundtrack, reader_id, delivery, interval_ms)
                .await;
        }
        ready
    }

    /// Whether one producer has readable contiguous media over the interval.
    /// Otherwise its private reader is left at the first hole.
    async fn prepared_rendition_covers(
        &self,
        rendition: &Arc<Rendition>,
        reader_id: &str,
        delivery: &Arc<crate::meter::Meter>,
        interval_ms: &std::ops::Range<i64>,
    ) -> bool {
        let first = media_entry_containing_ms(&rendition.plan, interval_ms.start);
        let to_tick_product = |ms: i64| (ms as u128) * u128::from(rendition.plan.timescale);
        let mut covered_through = to_tick_product(interval_ms.start);
        let required_end = to_tick_product(interval_ms.end);
        #[cfg(unix)]
        let finite_init = match rendition.dir.finite_output() {
            Some(output) => {
                let len = output
                    .file_len(plurx_core::adaptive_resources::runtime::finite_vod::FiniteFile::Init)
                    .await;
                Some(
                    len.is_ok_and(|len| len.is_some_and(|len| len > 0))
                        && rendition.identity.lock().await.identity.is_some(),
                )
            }
            None => None,
        };
        #[cfg(not(unix))]
        let finite_init: Option<bool> = None;
        let init_ready = match finite_init {
            Some(ready) => ready,
            None => match tokio::fs::File::open(rendition.dir.path().join(INIT_NAME)).await {
                Ok(file) => file
                    .metadata()
                    .await
                    .is_ok_and(|meta| meta.is_file() && meta.len() > 0),
                Err(_) => false,
            },
        };
        for index in first..rendition.plan.len() as u32 {
            let Some(entry) = rendition.plan.entry(index) else {
                return false;
            };
            let start = u128::from(entry.start_ticks) * 1_000;
            let end = u128::from(entry.end_ticks()) * 1_000;
            if start > covered_through || end <= covered_through {
                return false;
            }
            if !self
                .open_materialized(rendition, index, delivery)
                .await
                .is_ok_and(|segment| segment.is_some_and(|segment| segment.len > 0))
            {
                Self::set_runway_frontier(rendition, reader_id, Some(index)).await;
                return false;
            }
            covered_through = end;
            if covered_through >= required_end {
                Self::set_runway_frontier(rendition, reader_id, None).await;
                return init_ready;
            }
        }
        // The film ends inside the interval, and all of it to the end is here.
        // An interval that starts past the end matched no entry above.
        Self::set_runway_frontier(rendition, reader_id, None).await;
        init_ready && !rendition.plan.entries.is_empty()
    }

    /// VOD-native health for the web diagnostics. Like the live session
    /// status read, this does not touch the session TTL: looking at a panel is
    /// not an authorized media GET and must not keep an abandoned handle alive.
    pub async fn status(&self, session_id: &str) -> Option<VodSessionInfo> {
        self.status_publication(session_id)
            .await
            .and_then(|publication| publication.result.ok())
    }

    /// Status plus the exact VOD incarnation that produced it. HTTP performs
    /// final serving/release admission against this owner, so a reap and
    /// resurrection using the same public id cannot publish stale telemetry.
    pub(crate) async fn status_publication(
        &self,
        session_id: &str,
    ) -> Option<VodPublication<VodSessionInfo>> {
        let (
            rendition,
            audio_rendition,
            companion_of,
            target_height,
            owner,
            delivery,
            control_snapshot,
            audio_resource_service,
        ) = {
            let sessions = self.shared.sessions.lock().await;
            let session = sessions.get(session_id)?;
            if session.tombstone.is_some() {
                return None;
            }
            let rendition = session.live_rendition().map(Arc::clone)?;
            // A split presentation's soundtrack is the one its master marks
            // default; otherwise the primary carries its own, unless it is a
            // split's shared video.
            let audio_rendition = stream_format::default_soundtrack(
                session.children.iter().map(|child| &child.rendition),
                session.requested_audio_index,
            )
            .map(Arc::clone)
            .or_else(|| (!rendition.recipe.audio_excluded).then(|| Arc::clone(&rendition)));
            let companion_of = matches!(
                session.vod_copy_layout,
                Some(crate::transcode::VodCopyLayout::EncodedCompanionV1 { .. })
            )
            .then(|| {
                crate::transcode::session_description::selected_copy_audio(
                    &rendition.recipe.file,
                    session.requested_audio_index,
                )
                .map(|stream| stream.index)
            })
            .flatten();
            (
                rendition,
                audio_rendition,
                companion_of,
                session.target_height,
                session.response_owner(),
                Arc::clone(&session.delivery),
                session.last_control_snapshot.clone(),
                session.children.iter().find_map(|child| {
                    let rendition = &child.rendition;
                    let encoding = rendition.recipe.encoding.as_ref()?;
                    encoding.shared_audio.as_ref()?;
                    encoding
                        .resource_service_observation()
                        .filter(|observation| {
                            !rendition.closed.load(Acquire)
                                && observation.generation == rendition.gen_epoch.load(Acquire)
                        })
                }),
            )
        };
        let init_present = rendition.dir.has_init().await;
        let last_served = rendition
            .readers
            .lock()
            .await
            .get(session_id)
            .and_then(|reader| reader.last_served);
        let (
            materialized_segments,
            planned_segments,
            materialized_bytes,
            planned_bytes,
            admitted,
            published_end_ms,
            ready_ahead_end_ms,
            server_ready_state,
            server_ready_anchor_ms,
            server_ready_end_ms,
            server_ready_seconds,
            server_next_ready_start_ms,
            server_next_ready_end_ms,
        ) = {
            let manifest = rendition.manifest.lock().await;
            let end_of_contiguous_run = |start: u32| {
                (start..manifest.len() as u32)
                    .take_while(|index| {
                        manifest
                            .state(*index)
                            .is_some_and(SegState::is_materialized)
                    })
                    .last()
                    .and_then(|index| rendition.plan.entry(index))
                    .map(|entry| ticks_to_ms(entry.end_ticks(), rendition.timescale))
            };
            // A far-seek may materialize one segment after a large hole. The
            // highest numbered file is not a publish frontier and must not be
            // reported as hours of runway; only contiguous bytes count.
            let published = end_of_contiguous_run(0);
            let ready_ahead = end_of_contiguous_run(last_served.unwrap_or(0));
            let ready_anchor = control_snapshot
                .as_ref()
                .map(crate::playback_control::PlaybackDemandSnapshot::buffer_anchor_ms);
            let anchor_index = ready_anchor.and_then(|anchor| {
                let index = entry_containing(&rendition.plan, anchor as f64 / 1_000.0);
                let entry = rendition.plan.entry(index)?;
                let start_ms = ticks_to_ms(entry.start_ticks, rendition.timescale);
                let end_ms = ticks_to_ms(entry.end_ticks(), rendition.timescale);
                (start_ms <= anchor && anchor < end_ms).then_some(index)
            });
            let anchored_end = anchor_index
                .filter(|index| {
                    init_present
                        && manifest
                            .state(*index)
                            .is_some_and(SegState::is_materialized)
                })
                .and_then(end_of_contiguous_run);
            let ready_state = if ready_anchor.is_none() {
                "unavailable"
            } else if anchored_end.is_some() {
                "ready"
            } else {
                "missing"
            };
            let later_floor = anchored_end.or(ready_anchor);
            let next_index = init_present
                .then(|| {
                    (0..manifest.len() as u32).find(|index| {
                        let Some(entry) = rendition.plan.entry(*index) else {
                            return false;
                        };
                        let start_ms = ticks_to_ms(entry.start_ticks, rendition.timescale);
                        manifest
                            .state(*index)
                            .is_some_and(SegState::is_materialized)
                            && later_floor.is_some_and(|floor| start_ms > floor)
                    })
                })
                .flatten();
            let next_interval = next_index.and_then(|index| {
                let start = rendition.plan.entry(index)?;
                Some((
                    ticks_to_ms(start.start_ticks, rendition.timescale),
                    end_of_contiguous_run(index)?,
                ))
            });
            (
                manifest.materialized_count(),
                manifest.len(),
                manifest.materialized_bytes(),
                manifest.planned_bytes(),
                manifest.is_admitted(),
                published,
                ready_ahead,
                ready_state,
                ready_anchor,
                anchored_end
                    .or_else(|| (ready_state == "missing").then_some(ready_anchor).flatten()),
                anchored_end
                    .zip(ready_anchor)
                    .map(|(end, anchor)| end.saturating_sub(anchor) as f64 / 1_000.0)
                    .or_else(|| (ready_state == "missing").then_some(0.0)),
                next_interval.map(|(start, _)| start),
                next_interval.map(|(_, end)| end),
            )
        };
        let wait = self.shared.pool.session_snapshot(session_id);
        let failed = rendition.failure();
        let belief = rendition.producer_belief().await;
        let complete = planned_segments > 0 && materialized_segments == planned_segments;
        let (producer_state, producer_hold, suspended) = if failed.is_some() {
            ("failed", None, false)
        } else if complete {
            ("complete", None, false)
        } else {
            match belief {
                Producer::Running { .. } => ("running", None, false),
                Producer::Stopped { reason, .. } => (
                    "held",
                    Some(match reason {
                        crate::prodsched::Hold::Ahead { .. } => "ahead",
                        crate::prodsched::Hold::WorkingSetFull { .. } => "working_set",
                        crate::prodsched::Hold::NoRoom { .. } => "no_room",
                    }),
                    true,
                ),
                // A capacity hold outlives the producer it terminated, so a
                // rendition that wants to produce and cannot still says why.
                Producer::Absent { .. } => {
                    match *rendition.capacity_hold.lock().expect("capacity hold") {
                        Some(crate::prodsched::Hold::NoRoom { .. }) => {
                            ("waiting", Some("no_room"), false)
                        }
                        Some(crate::prodsched::Hold::WorkingSetFull { .. }) => {
                            ("waiting", Some("working_set"), false)
                        }
                        _ => ("waiting", None, false),
                    }
                }
            }
        };
        let fetched_end_ms = last_served
            .and_then(|index| rendition.plan.entry(index))
            .map(|entry| ticks_to_ms(entry.end_ticks(), rendition.timescale))
            .unwrap_or(0);
        let control_demand = control_snapshot
            .as_ref()
            .map(|snapshot| match snapshot.demand {
                crate::playback_control::PlaybackDemand::Active => "active",
                crate::playback_control::PlaybackDemand::Hold => "hold",
                crate::playback_control::PlaybackDemand::End => "end",
            });
        let render_state = control_snapshot
            .as_ref()
            .map(|snapshot| match snapshot.render_state {
                crate::playback_control::RenderState::Starting => "starting",
                crate::playback_control::RenderState::Rendering => "rendering",
                crate::playback_control::RenderState::Waiting => "waiting",
                crate::playback_control::RenderState::Stalled => "stalled",
                crate::playback_control::RenderState::Seeking => "seeking",
                crate::playback_control::RenderState::Ended => "ended",
                crate::playback_control::RenderState::Failed => "failed",
            });
        let active_production = rendition
            .recipe
            .encoding
            .as_ref()
            .and_then(|encoding| encoding.active_production_evidence());
        let tone_map_peak = stream_format::tone_map_peak(&rendition);
        Some(VodPublication {
            result: Ok(VodSessionInfo {
                resource_service: rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .and_then(|encoding| encoding.resource_service_observation()),
                audio_resource_service,
                dolby_vision_refit: rendition.recipe.refit_report(),
                dv_refit_digest: rendition.recipe.video.dolby_vision_refit().map(hex::encode),
                dv_refit_identity_reason: (rendition.recipe.video.converts_dolby_vision()
                    && rendition.recipe.video.dolby_vision_refit().is_none())
                .then(|| "No F+ curve table is pinned to this rendition".to_owned()),
                stream_format: stream_format::for_rendition(&rendition),
                sent_stream: Some(stream_format::sent_stream(
                    session_id,
                    &rendition,
                    audio_rendition.as_deref(),
                    companion_of,
                )),
                active_encode_milli_realtime: active_production.map(|proof| proof.milli_realtime),
                active_encode_age_ms: active_production.map(|proof| {
                    u32::try_from(proof.observed_at.elapsed().as_millis()).unwrap_or(u32::MAX)
                }),
                active_encode_active_ms: active_production.map(|proof| proof.active_ms),
                active_encode_segments: active_production.map(|proof| proof.completed_segments),
                active_encode_candidate_id: active_production.and_then(|_| {
                    rendition
                        .recipe
                        .encoding
                        .as_ref()
                        .and_then(|encoding| encoding.candidate_recipe)
                        .map(plurx_core::playback::candidate::CandidateId::for_recipe_digest)
                }),
                id: session_id.to_owned(),
                file_id: rendition.recipe.file.id,
                target_height,
                encoder: "vod",
                tone_map_peak_nits: tone_map_peak.map(|(nits, _)| nits),
                tone_map_peak_source: tone_map_peak.map(|(_, source)| source),
                tone_mapped: stream_format::tone_mapped(&rendition),
                playlist_shape: "vod",
                producer_state,
                producer_hold,
                producer_failed: failed.as_ref().map(|f| f.cause.clone()),
                producer_decision: failed.as_ref().map(|f| f.decision.status()),
                control_demand,
                reported_position_ms: control_snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.position_ms),
                client_runway_ms: control_snapshot
                    .as_ref()
                    .map(crate::playback_control::PlaybackDemandSnapshot::runway_ms),
                render_state,
                server_ready_state,
                server_ready_anchor_ms,
                server_ready_end_ms,
                server_ready_seconds,
                server_next_ready_start_ms,
                server_next_ready_end_ms,
                published_end_ms,
                ready_ahead_end_ms,
                fetched_end_ms,
                fetched_segment: last_served.map(i64::from),
                ahead_seconds: ready_ahead_end_ms.map(|end| (end - fetched_end_ms).max(0) / 1000),
                materialized_segments,
                planned_segments,
                materialized_bytes,
                planned_bytes,
                working_set_bytes: self.shared.working_set.load(Relaxed),
                working_set_budget_bytes: rendition.working_set_budget,
                completed_cache_bytes: self.shared.completed_cache.load(Relaxed),
                admitted,
                // Bytes per second becomes bits per second here, the same
                // conversion and the same units the rolling view publishes.
                delivered_bytes: delivery.total_bytes(),
                delivered_bps: delivery.recent_bps().map(|bytes| bytes * 8),
                delivered_idle_ms: delivery.idle_for_ms(),
                http_wait_count: wait.count,
                http_wait_oldest_ms: wait.oldest_ms,
                http_wait_segment: wait.oldest_segment.map(i64::from),
                status_generated_unix_ms: crate::media_sessions::unix_ms(),
                suspended,
                final_: complete,
            }),
            owner,
        })
    }
}

/// Only a legacy rendition's directory is read here, with plain file reads. A
/// finite rendition's output is native-owned and read only under its finite
/// custody; its completed output is offered as a complete cache through the
/// retained registry's measured proof (`measured_candidate_cost`), never by
/// reading its directory.
fn is_legacy_candidate_cache_source(rendition: &Rendition) -> bool {
    #[cfg(unix)]
    {
        !rendition.dir.is_finite()
    }
    #[cfg(not(unix))]
    {
        let _ = rendition;
        true
    }
}
