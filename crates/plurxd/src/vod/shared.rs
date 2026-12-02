use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AttachmentPurpose {
    Playback,
    SelectedDetail,
}

/// How many refused titles the local index pass is asked to put first.
/// More than one pass's worth on purpose, and small, because a viewer whose
/// start was refused asks again on the next start.
const LOCAL_INDEX_DEMAND_CAP: usize = 64;

impl Shared {
    /// Why a start has no local fragment index for `identity`, as the code
    /// and words of its VOD refusal.
    ///
    /// The recorded outcome decides, so the refusal says what the indexer
    /// found rather than "pending" for a title it will never index:
    /// terminal is `vod_index_unavailable` with the stored reason; a wait
    /// says when the next attempt is due; due, or never tried, asks the
    /// local pass to examine the file next (`demand_local_index`).
    pub(super) async fn local_index_refusal(
        &self,
        file_id: i64,
        identity: &plurx_core::segplan::SourceIdentity,
        untried: String,
    ) -> (&'static str, String) {
        use plurx_core::segplan::IndexOutcomeState;
        let now = crate::state::clock_ms();
        let outcome = match self.store.fragment_index_outcome(file_id, identity).await {
            Ok(outcome) => outcome,
            Err(error) => {
                tracing::debug!(target: "plurxd::vodserve", file_id, %error, "reading the local index outcome");
                None
            }
        };
        let Some(outcome) = outcome else {
            self.demand_local_index(file_id);
            return ("vod_index_pending", untried);
        };
        let found = crate::http::index_refusal_summary(std::slice::from_ref(&outcome), now)
            .map_or_else(|| outcome.reason.clone(), |(_, detail)| detail);
        // The indexer's own words (`found`) can carry source paths and
        // ffmpeg's stderr. A pending refusal's message reaches the client, so
        // it names the failure code; the terminal one is replaced with a
        // generic message at the HTTP edge and logged there in full.
        let failure = outcome.typed_code.map_or_else(
            || outcome.refusal.code().to_owned(),
            |code| code.as_str().to_owned(),
        );
        match outcome.state(now) {
            IndexOutcomeState::Terminal => (
                "vod_index_unavailable",
                format!("this node cannot index this title: {found}"),
            ),
            IndexOutcomeState::WaitUntil(at) => {
                self.demand_local_index(file_id);
                (
                    "vod_index_pending",
                    format!(
                        "the last index attempt failed ({failure}); the next is due in {} s",
                        (at.saturating_sub(now).max(0) + 999) / 1_000
                    ),
                )
            }
            IndexOutcomeState::Due => {
                self.demand_local_index(file_id);
                (
                    "vod_index_pending",
                    format!(
                        "{untried}; the last index attempt failed ({failure}) and is due again"
                    ),
                )
            }
        }
    }

    /// A start for `file_id` was refused for want of a local fragment index:
    /// ask the node-local pass to examine it before its backlog.
    pub(super) fn demand_local_index(&self, file_id: i64) {
        let mut demand = self
            .local_index_demand
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        demand.retain(|demanded| *demanded != file_id);
        demand.push_front(file_id);
        demand.truncate(LOCAL_INDEX_DEMAND_CAP);
    }

    pub(super) async fn reconcile_obsolete_encoded_generations(&self) -> usize {
        // This lock belongs only to the cleanup loop. Holding it across the
        // exact Store delete and filesystem removal makes cancellation safe:
        // the front candidate remains queued unless both steps finish.
        let mut pending = self.obsolete_encoded_generations.lock().await;
        let available = ENCODED_RECONCILE_BATCH.saturating_sub(pending.len());
        if available > 0 {
            let excluded = pending
                .iter()
                .map(|candidate| candidate.key.clone())
                .collect::<HashSet<_>>();
            let scanner = Arc::clone(&self.encoded_generation_scanner);
            let process = crate::ffmpeg::encoded_process_identity().to_owned();
            match tokio::task::spawn_blocking(move || {
                scanner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .discover(&process, ENCODED_RECONCILE_BATCH, available, &excluded)
            })
            .await
            {
                Ok(discovered) => pending.extend(discovered),
                Err(error) => tracing::warn!(
                    target: "plurxd::vodserve",
                    %error, "encoded VOD generation discovery failed"
                ),
            }
        }

        let mut removed = 0;
        let attempts = pending.len().min(ENCODED_RECONCILE_BATCH);
        for _ in 0..attempts {
            let Some(candidate) = pending.front().cloned() else {
                break;
            };
            let Ok(_dependency_guard) = self.rendition_build_gate(&candidate.key).try_lock_owned()
            else {
                if let Some(candidate) = pending.pop_front() {
                    pending.push_back(candidate);
                }
                continue;
            };
            match super::preparation_storage::has_private_marker(&candidate.path).await {
                Ok(false) => {}
                Ok(true) => {
                    pending.pop_front();
                    continue;
                }
                Err(error) => {
                    tracing::warn!(target: "plurxd::vodserve",  %error, "encoded cache ownership unreadable; cleanup deferred");
                    break;
                }
            }
            match self.store.quality_reserved_intervals(&candidate.key).await {
                Ok(intervals) if intervals.is_empty() => {}
                Ok(_) => {
                    if let Some(candidate) = pending.pop_front() {
                        pending.push_back(candidate);
                    }
                    continue;
                }
                Err(error) => {
                    tracing::warn!(target: "plurxd::vodserve", rendition = %candidate.key,
                        %error, "retaining obsolete media with unknown continuous dependencies");
                    break;
                }
            }
            if let Err(error) = self.store.forget_rendition_plan(&candidate.key).await {
                tracing::warn!(
                    target: "plurxd::vodserve",
                    rendition = %candidate.key,
                    %error,
                    "cannot forget an obsolete encoded rendition plan"
                );
                // Store availability is shared by the batch. Keep every
                // directory, and retry from this exact candidate next tick.
                break;
            }
            let path = candidate.path.clone();
            let removal = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(path)).await;
            let gone = match removal {
                Ok(Ok(())) => true,
                Ok(Err(error)) if error.kind() == io::ErrorKind::NotFound => true,
                Ok(Err(error)) => {
                    tracing::warn!(
                        target: "plurxd::vodserve",
                        path = %candidate.path.display(),
                        %error,
                        "cannot remove an obsolete encoded VOD generation"
                    );
                    false
                }
                Err(error) => {
                    tracing::warn!(
                        target: "plurxd::vodserve",
                        %error, "encoded VOD generation removal failed"
                    );
                    false
                }
            };
            if gone {
                pending.pop_front();
                removed += 1;
            } else if let Some(candidate) = pending.pop_front() {
                // One unreadable directory cannot pin every later obsolete
                // generation. Its already-deleted plan makes a retry cheap.
                pending.push_back(candidate);
            }
        }
        if removed > 0 {
            tracing::info!(
                target: "plurxd::vodserve",
                removed, "reconciled obsolete encoded VOD generations"
            );
        }
        removed
    }

    pub(super) async fn terminal_route_durably_non_live(&self, session_id: &str) -> bool {
        if let Some(durably_non_live) = self.hooks.get().terminal_route_outcome(session_id) {
            return durably_non_live;
        }
        tokio::time::timeout(
            TERMINAL_ROUTE_CONFIRM_TIMEOUT,
            crate::media_sessions::read_media_session_route(
                &*self.store,
                crate::media_sessions::RouteReadSite::Verdict,
                session_id,
            ),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .is_some_and(|route| route.as_ref().is_none_or(|route| route.state != "active"))
    }

    pub(super) fn session_lifecycle(&self, session_id: &str) -> Arc<Mutex<()>> {
        let mut lifecycles = self
            .session_lifecycles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(lifecycle) = lifecycles.get(session_id).and_then(Weak::upgrade) {
            return lifecycle;
        }
        let lifecycle = Arc::new(Mutex::new(()));
        lifecycles.insert(session_id.to_owned(), Arc::downgrade(&lifecycle));
        lifecycle
    }

    pub(super) fn prune_session_lifecycles(&self) {
        self.session_lifecycles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, lifecycle| lifecycle.strong_count() > 0);
    }

    pub(super) fn rendition_build_gate(&self, key: &str) -> Arc<Mutex<()>> {
        let mut builds = self
            .rendition_builds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(build) = builds.get(key).and_then(Weak::upgrade) {
            return build;
        }
        let build = Arc::new(Mutex::new(()));
        builds.insert(key.to_owned(), Arc::downgrade(&build));
        build
    }

    pub(super) fn prune_rendition_builds(&self) {
        self.rendition_builds
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, build| build.strong_count() > 0);
    }

    /// Arm ruling A3's producer deadline once per demanded plan entry. The
    /// timestamp survives shorter HTTP block deadlines and their 503 retries.
    pub(super) fn arm_materialize_watchdog(
        self: &Arc<Self>,
        rendition: &Arc<Rendition>,
        index: u32,
    ) -> MaterializeDemand {
        let mut clocks = rendition.demand_since.lock().expect("demand lock");
        self.arm_materialize_watchdog_locked(rendition, index, &mut clocks)
    }

    pub(super) fn arm_materialize_watchdog_locked(
        self: &Arc<Self>,
        rendition: &Arc<Rendition>,
        index: u32,
        demands: &mut HashMap<u32, MaterializeClock>,
    ) -> MaterializeDemand {
        let started = Instant::now();
        if let Some(clock) = demands.get_mut(&index) {
            clock.owners += 1;
            clock.retry_pending = false;
            return MaterializeDemand {
                rendition: Arc::clone(rendition),
                index,
                started: clock.started,
            };
        }
        demands.insert(
            index,
            MaterializeClock {
                started,
                owners: 1,
                retry_pending: false,
                watchdog: None,
                verdict: None,
            },
        );
        let owner = MaterializeDemand {
            rendition: Arc::clone(rendition),
            index,
            started,
        };
        let shared = Arc::clone(self);
        let rendition = Arc::clone(rendition);
        let watchdog = tokio::spawn(async move {
            tokio::time::sleep_until(tokio::time::Instant::from_std(
                started + rendition.materialize_budget,
            ))
            .await;
            if rendition.closed.load(Relaxed) || rendition.failure().is_some() {
                rendition.clear_demand(index);
                return;
            }
            let expired = if index == INIT_DEMAND_INDEX {
                if rendition.dir.has_init().await {
                    rendition.clear_demand(index);
                    false
                } else {
                    rendition
                        .demand_since
                        .lock()
                        .expect("demand lock")
                        .get(&index)
                        .is_some_and(|clock| clock.started == started)
                }
            } else {
                // The sink takes these locks in the same order and clears the
                // demand before releasing the manifest, closing the
                // deadline/materialization race.
                let manifest = rendition.manifest.lock().await;
                if manifest.state(index).is_some_and(SegState::is_materialized) {
                    rendition.clear_demand(index);
                    false
                } else {
                    rendition
                        .demand_since
                        .lock()
                        .expect("demand lock")
                        .get(&index)
                        .is_some_and(|clock| clock.started == started)
                }
            };
            if !expired || rendition.failure().is_some() {
                return;
            }
            // Name the phase the deadline caught rather than calling every
            // expiry a producer failure: a rendition parked on a refused
            // encoder permit never had a producer to fail.
            let verdict = rendition.materialize_verdict(index, rendition.slot.belief().await);
            tracing::warn!(
                target: "plurxd::vodserve",
                rendition = %rendition.key,
                entry = index,
                verdict = ?verdict,
                "materialize deadline expired"
            );
            {
                let mut clocks = rendition.demand_since.lock().expect("demand lock");
                let Some(clock) = clocks
                    .get_mut(&index)
                    .filter(|clock| clock.started == started)
                else {
                    return;
                };
                clock.verdict = Some(verdict.clone());
            }
            if index != INIT_DEMAND_INDEX {
                // A slow, cancelled, or superseded segment request cannot
                // prove that this shared producer is unhealthy. Settle only
                // currently admitted waiters for this entry; if all callers
                // disappeared, this is a no-op. Real child failures still
                // use record_failure to answer the whole rendition.
                // Keep the episode fence through the synchronous wake. A
                // cancelled old watchdog must not wake a newly registered
                // request for this same index after it acquired a new clock.
                let clocks = rendition.demand_since.lock().expect("demand lock");
                if !clocks
                    .get(&index)
                    .is_some_and(|clock| clock.started == started)
                {
                    return;
                }
                shared
                    .pool
                    .expire_entry(&rendition.key, index, verdict.wait_outcome());
                drop(clocks);
                rendition.kick();
            } else {
                // Init waiters inspect their own captured clock after this wake.
                rendition.init_notify.notify_waiters();
            }
            // Preserve expiry long enough for a normal Retry-After cycle to
            // receive its typed failure, then forget an abandoned HTTP retry.
            // An old task never removes a newer episode for this same entry.
            tokio::time::sleep(MATERIALIZE_EXPIRY_RETAINED).await;
            let mut demands = rendition.demand_since.lock().expect("demand lock");
            if demands
                .get(&index)
                .is_some_and(|clock| clock.started == started && clock.owners == 0)
            {
                demands.remove(&index);
            }
        });
        if let Some(clock) = demands
            .get_mut(&index)
            .filter(|clock| clock.started == started)
        {
            clock.watchdog = Some(watchdog.abort_handle());
        } else {
            watchdog.abort();
        }
        owner
    }

    /// Find or build the rendition for `key`, spawning its driver. `None`
    /// means the plan came out empty and the caller returns a typed refusal.
    #[cfg(test)]
    pub(super) async fn attach_rendition(
        self: &Arc<Shared>,
        key: &str,
        identity: &SourceIdentity,
        index: Option<FragmentIndex>,
        recipe: Recipe,
        duration_ms: i64,
        settings: &VodSettings,
    ) -> Result<Option<RenditionAttachment>, String> {
        self.attach_rendition_with_storage(
            key,
            identity,
            index,
            recipe,
            duration_ms,
            settings,
            None,
            None,
            AttachmentPurpose::Playback,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn attach_rendition_with_storage(
        self: &Arc<Shared>,
        key: &str,
        identity: &SourceIdentity,
        index: Option<FragmentIndex>,
        recipe: Recipe,
        duration_ms: i64,
        settings: &VodSettings,
        private_storage: Option<Arc<super::copy_preparation::PreparationAllowance>>,
        canonical_processing_key: Option<(&str, Option<Arc<tokio::sync::OwnedSemaphorePermit>>)>,
        purpose: AttachmentPurpose,
    ) -> Result<Option<RenditionAttachment>, String> {
        if let Some(storage) = private_storage.as_ref() {
            storage.bind(key)?;
        }
        let gate = self.rendition_build_gate(key);
        let build_guard = match purpose {
            AttachmentPurpose::Playback => gate.lock_owned().await,
            AttachmentPurpose::SelectedDetail => gate
                .try_lock_owned()
                .map_err(|_| "selected copy rendition already has a build owner".to_owned())?,
        };
        // Once exact-key admission succeeds, transfer the entire slow
        // Store/filesystem/head/build transaction to a detached owner before
        // the caller reaches another cancellation point. The successful
        // result returns the same guard for the final reader/session attach;
        // a cancelled caller merely drops the receiver, so the owner still
        // confirms child reap and then drops the unused attachment guard.
        let shared = Arc::clone(self);
        let key = key.to_owned();
        let identity = identity.clone();
        let settings = settings.clone();
        let canonical_processing_key =
            canonical_processing_key.map(|(key, allowance)| (key.to_owned(), allowance));
        let result_rx = spawn_cancellation_independent(async move {
            shared
                .attach_rendition_owned(
                    key,
                    identity,
                    index,
                    recipe,
                    duration_ms,
                    settings,
                    build_guard,
                    private_storage,
                    canonical_processing_key,
                    purpose,
                )
                .await
        });
        result_rx
            .await
            .unwrap_or_else(|_| Err("the rendition build owner exited unexpectedly".to_owned()))
    }

    #[allow(clippy::too_many_arguments)]
    async fn attach_rendition_owned(
        self: &Arc<Shared>,
        key: String,
        identity: SourceIdentity,
        index: Option<FragmentIndex>,
        recipe: Recipe,
        duration_ms: i64,
        settings: VodSettings,
        build_guard: tokio::sync::OwnedMutexGuard<()>,
        private_storage: Option<Arc<super::copy_preparation::PreparationAllowance>>,
        canonical_processing_key: Option<(String, Option<Arc<tokio::sync::OwnedSemaphorePermit>>)>,
        purpose: AttachmentPurpose,
    ) -> Result<Option<RenditionAttachment>, String> {
        let key = key.as_str();
        let source_telemetry = recipe.source_telemetry;
        if source_telemetry {
            let existing = {
                self.renditions
                    .lock()
                    .await
                    .get(key)
                    .filter(|rendition| {
                        rendition.failure().is_none() && !rendition.closed.load(Relaxed)
                    })
                    .cloned()
            };
            if let Some(existing) = existing {
                existing.source_owners.declare_source_telemetry().await?;
            }
        }

        // Single-flight only this key. No Store, filesystem, process, manifest,
        // or reader await below owns the node-wide registry mutex.
        let existing = {
            let renditions = self.renditions.lock().await;
            match renditions.get(key).map(Arc::clone) {
                Some(existing)
                    if existing.failure().is_none() && !existing.closed.load(Relaxed) =>
                {
                    return Ok(Some(RenditionAttachment {
                        rendition: existing,
                        _build_guard: build_guard,
                    }));
                }
                Some(existing) => {
                    if existing.ephemeral_processing {
                        return Err(
                            "processed incarnation requires physical storage cleanup".into()
                        );
                    }
                    if let Some(storage) = existing.private_storage.as_ref() {
                        storage.release();
                        return Err("private incarnation requires storage cleanup".into());
                    }
                    if purpose == AttachmentPurpose::SelectedDetail {
                        return Err("selected copy rendition requires foreground recovery".into());
                    }
                    // A failed (or closed) handle cannot answer new readers.
                    // Publish closed first, but leave the exact handle in the
                    // map until its accounting facts have been collected. If
                    // this request is cancelled during that await, the next
                    // key owner can resume the same removal transaction.
                    existing.closed.store(true, Relaxed);
                    existing.gen_epoch.fetch_add(1, Relaxed);
                    existing.kick();
                    self.pool.close(key);
                    Some(existing)
                }
                None => None,
            }
        };
        if let Some(stale) = existing {
            let (claimed, admitted) = {
                let manifest = stale.manifest.lock().await;
                (manifest.materialized_bytes(), manifest.is_admitted())
            };
            let removed = {
                let mut renditions = self.renditions.lock().await;
                let exact_stale = renditions
                    .get(key)
                    .is_some_and(|current| Arc::ptr_eq(current, &stale));
                if exact_stale {
                    renditions.remove(key)
                } else {
                    None
                }
            };
            if removed.is_some() {
                if admitted {
                    sub_saturating(&self.completed_cache, claimed);
                } else {
                    if stale.private_storage.is_some() {
                        return Err("private incarnation requires storage cleanup".into());
                    }
                    sub_saturating(&self.working_set, claimed);
                }
                tracing::info!(
                    target: "plurxd::vodserve",
                    rendition = %key, "replacing a failed rendition on create"
                );
            }
        }

        let phase_started = Instant::now();
        let plan = self
            .stored_plan(
                canonical_processing_key
                    .as_ref()
                    .map_or(key, |(canonical, _)| canonical.as_str()),
                &identity,
                &index,
                &recipe,
                duration_ms,
            )
            .await?;
        tracing::debug!(target: "plurxd::vodserve", rendition = %key,
            phase = "stored_plan", elapsed_ms = phase_started.elapsed().as_millis(),
            "rendition attachment phase completed");
        if plan.is_empty() {
            return Ok(None);
        }
        let phase_started = Instant::now();
        let rendition = self
            .build_rendition_with_storage(
                key,
                index,
                recipe,
                plan,
                &settings,
                private_storage.clone(),
                canonical_processing_key.is_some(),
                canonical_processing_key
                    .as_ref()
                    .and_then(|(_, allowance)| allowance.clone()),
                purpose,
            )
            .await?;
        tracing::debug!(target: "plurxd::vodserve", rendition = %key,
            phase = "build_rendition", elapsed_ms = phase_started.elapsed().as_millis(),
            "rendition attachment phase completed");
        let adopted_bytes = rendition.manifest.lock().await.materialized_bytes();
        let (rendition, installed) = {
            let mut renditions = self.renditions.lock().await;
            if let Some(winner) = renditions
                .get(key)
                .filter(|winner| winner.failure().is_none() && !winner.closed.load(Relaxed))
                .map(Arc::clone)
            {
                (winner, false)
            } else {
                renditions.insert(key.to_string(), Arc::clone(&rendition));
                (rendition, true)
            }
        };
        if source_telemetry {
            rendition.source_owners.declare_source_telemetry().await?;
        }
        if installed {
            if rendition.ephemeral_processing {
                let shared = Arc::clone(self);
                let key = key.to_owned();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_secs(10)).await;
                    shared.purge_if_dormant(&key, Duration::ZERO).await;
                });
            }
            if let Some(storage) = private_storage.as_ref() {
                storage.installed(&rendition);
            }
            if adopted_bytes > 0 && private_storage.is_none() {
                self.working_set.fetch_add(adopted_bytes, Relaxed);
            }
            let _driver = spawn_driver(Arc::clone(self), Arc::clone(&rendition));
            if adopted_bytes > 0 && private_storage.is_none() {
                self.preparation_storage.adopt(self, &rendition).await;
            }
            self.hooks.get().after_rendition_installed().await;
        }
        // From this point cancellation leaves a registered, correctly
        // accounted dormant rendition. Admission may be retried by its driver
        // or maintenance; it can no longer leak counters or an untracked
        // directory if resurrection's request deadline wins.
        {
            let mut manifest = rendition.manifest.lock().await;
            if !manifest.is_empty() && manifest.next_gap(0).is_none() {
                self.try_admit(&rendition, &mut manifest).await;
            }
        }
        Ok(Some(RenditionAttachment {
            rendition,
            _build_guard: build_guard,
        }))
    }

    /// Plan acquisition (put-if-absent): the first plan written under a key
    /// is THE plan — on a lost race the stored one wins and is what every
    /// node serves.
    async fn stored_plan(
        &self,
        key: &str,
        identity: &SourceIdentity,
        index: &Option<FragmentIndex>,
        recipe: &Recipe,
        duration_ms: i64,
    ) -> Result<SegmentPlan, String> {
        if let Some(plan) = self
            .store
            .rendition_plan(key, identity)
            .await
            .map_err(|error| format!("reading the rendition plan: {error}"))?
        {
            return Ok(plan);
        }
        let plan = if let Some(encoding) = &recipe.encoding {
            encoding.media_plan(duration_ms)
        } else {
            let index = index.as_ref().expect("copy recipe has a fragment index");
            let policy = shipped_policy(index.timescale);
            let tracks = track_durations(index, recipe, duration_ms);
            plurx_core::segplan::plan_copy(index, &policy, &tracks)
        };
        if plan.is_empty() {
            // Never stored: an empty plan under the key would poison it.
            return Ok(plan);
        }
        let stored = self
            .store
            .put_rendition_plan(key, recipe.file.id, &plan, identity)
            .await
            .map_err(|error| format!("storing the rendition plan: {error}"))?;
        if stored {
            return Ok(plan);
        }
        // Lost the put-if-absent race: re-get and serve the stored plan.
        match self
            .store
            .rendition_plan(key, identity)
            .await
            .map_err(|error| format!("re-reading the rendition plan: {error}"))?
        {
            Some(theirs) => Ok(theirs),
            None => {
                tracing::warn!(
                    target: "plurxd::vodserve",
                    rendition = %key,
                    "lost the plan race but the stored plan is gone; serving ours"
                );
                Ok(plan)
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn build_rendition(
        self: &Arc<Shared>,
        key: &str,
        index: Option<FragmentIndex>,
        recipe: Recipe,
        plan: SegmentPlan,
        settings: &VodSettings,
    ) -> Result<Arc<Rendition>, String> {
        self.build_rendition_with_storage(
            key,
            index,
            recipe,
            plan,
            settings,
            None,
            false,
            None,
            AttachmentPurpose::Playback,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn build_rendition_with_storage(
        self: &Arc<Shared>,
        key: &str,
        index: Option<FragmentIndex>,
        recipe: Recipe,
        plan: SegmentPlan,
        settings: &VodSettings,
        private_storage: Option<Arc<super::copy_preparation::PreparationAllowance>>,
        ephemeral_processing: bool,
        processed_instance_allowance: Option<Arc<tokio::sync::OwnedSemaphorePermit>>,
        purpose: AttachmentPurpose,
    ) -> Result<Arc<Rendition>, String> {
        let source = if key.starts_with("source-") {
            crate::fragment_index_cluster::open_source_playback_fence(
                &recipe.file,
                recipe.source_object_version.as_deref(),
            )
            .await?
        } else {
            crate::fragment_index_cluster::open_source_fence(
                &recipe.file,
                recipe.source_object_version.as_deref(),
            )
            .await?
        };
        let dir = RenditionDir::new(self.base.join(key));
        let mut existed = tokio::fs::metadata(dir.path()).await.is_ok();
        if let Some(storage) = private_storage.as_ref() {
            if existed {
                return Err("private namespace already exists; cleanup required".into());
            }
            storage.create_marker(&dir).await?;
        } else if super::preparation_storage::has_private_marker(dir.path())
            .await
            .map_err(|error| format!("checking private cache ownership: {error}"))?
        {
            return Err(
                "private preparation scratch cannot be adopted as ordinary playback".into(),
            );
        }
        let protected = !self
            .store
            .quality_reserved_intervals(key)
            .await
            .map_err(|error| format!("reading continuous media dependencies: {error}"))?
            .is_empty();
        if protected && !existed {
            return Err("a reserved rendition has lost its immutable directory; attachment repair is required".into());
        }

        let encoded_process = recipe
            .encoding
            .as_ref()
            .map(|encoding| encoding.engine.process_identity().to_owned());
        if existed {
            if let Some(process) = encoded_process.as_deref() {
                match tokio::fs::read_to_string(dir.path().join(ENCODED_PROCESS_NAME)).await {
                    Ok(owner) if owner.trim() == process => {}
                    Ok(_) => {
                        if protected {
                            return Err("a reserved rendition belongs to an earlier encoder process; attachment repair is required".into());
                        }
                        tokio::fs::remove_dir_all(dir.path())
                            .await
                            .map_err(|error| {
                                format!("removing an obsolete encoded rendition directory: {error}")
                            })?;
                        existed = false;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        if protected {
                            return Err("a reserved rendition has no encoder process marker; attachment repair is required".into());
                        }
                        // An encoded directory without its generation marker
                        // is unverifiable. Never adopt it under a new marker.
                        tokio::fs::remove_dir_all(dir.path())
                            .await
                            .map_err(|error| {
                                format!("removing an unmarked encoded rendition directory: {error}")
                            })?;
                        existed = false;
                    }
                    Err(error) => {
                        return Err(format!(
                            "reading the encoded rendition process marker: {error}"
                        ));
                    }
                }
            }
        }
        dir.create()
            .await
            .map_err(|error| format!("creating the rendition directory: {error}"))?;
        if !existed {
            if let Some(process) = encoded_process.as_deref() {
                if let Err(error) = publish_encoded_process_marker(dir.path(), process).await {
                    let _ = tokio::fs::remove_dir_all(dir.path()).await;
                    return Err(format!(
                        "publishing the encoded rendition process marker: {error}"
                    ));
                }
            }
        }

        let mut manifest = Manifest::new(plan.clone());
        let mut identity_state = IdentityState::default();
        if existed {
            // Resurrection/adoption: make the manifest agree with the disk.
            let report = dir
                .reconcile(&mut manifest, now_ms())
                .await
                .map_err(|error| format!("reconciling the rendition directory: {error}"))?;
            if !report.adopted.is_empty() || !report.forgotten.is_empty() {
                tracing::info!(
                    target: "plurxd::vodserve",
                    rendition = %key,
                    adopted = report.adopted.len(),
                    forgotten = report.forgotten.len(),
                    "reconciled an adopted rendition directory"
                );
            }
            match load_identity(&dir.path().join(IDENTITY_NAME)).await {
                Some(identity) => {
                    if !report.init_present && manifest.materialized_count() > 0 {
                        if purpose == AttachmentPurpose::SelectedDetail {
                            return Err("cached init requires foreground head recovery".into());
                        }
                        if key.starts_with("source-") {
                            return Err(crate::transcode::vod_refusal_error(
                                "vod_source_head_pending",
                                "Source cached-head recovery needs owned admitted activation",
                            ));
                        }
                        // Handoff §5's missing-init arm, and it cannot wait
                        // for the next ordinary generation: a fully adopted
                        // manifest has no gap, so the scheduler answers Idle
                        // forever, no generation ever spawns to re-write the
                        // init, and every init GET pends to deadline for the
                        // session's life. Run a HEAD regeneration now — spawn
                        // the generation child, read only to its muxer init,
                        // verify against the stored digests.
                        match regenerate_init_head(
                            &recipe,
                            &source,
                            &identity,
                            &self.head_regeneration_slots,
                            &self.runtime_cache,
                        )
                        .await
                        {
                            Ok(served) => {
                                // Match keeps every surviving segment.
                                dir.write_init(&served.bytes).await.map_err(|error| {
                                    format!("re-writing the regenerated init: {error}")
                                })?;
                                tracing::info!(
                                    target: "plurxd::vodserve",
                                    rendition = %key,
                                    "head regeneration re-derived a missing init.mp4; \
                                     every adopted segment kept"
                                );
                                identity_state = IdentityState {
                                    identity: Some(identity),
                                    from_disk: true,
                                };
                            }
                            Err(HeadRegenerationError::Busy) => {
                                return Err(crate::transcode::vod_refusal_error(
                                    "vod_head_regeneration_busy",
                                    "missing-init recovery is at its node-wide process limit",
                                ));
                            }
                            Err(HeadRegenerationError::Oversize) => {
                                return Err(crate::transcode::vod_refusal_error(
                                    "vod_head_regeneration_oversize",
                                    "the regenerated muxer head exceeded its strict byte limit",
                                ));
                            }
                            Err(HeadRegenerationError::Failed(why)) => {
                                // Mismatch (or an unverifiable head): purge to
                                // planned-only and establish fresh — before
                                // the counters below, so nothing is adopted.
                                if protected {
                                    return Err(format!(
                                        "a reserved rendition's init cannot be verified: {why}"
                                    ));
                                }
                                let freed = dir.purge(&mut manifest).await;
                                if let Some(error) = freed.error {
                                    tracing::warn!(
                                        target: "plurxd::vodserve",
                                        rendition = %key,
                                        "purging after a failed head regeneration: {error}"
                                    );
                                }
                                let _ =
                                    tokio::fs::remove_file(dir.path().join(IDENTITY_NAME)).await;
                                tracing::info!(
                                    target: "plurxd::vodserve",
                                    rendition = %key,
                                    "head regeneration could not verify the adopted \
                                     rendition; purged to planned-only: {why}"
                                );
                            }
                        }
                    } else {
                        // Init present (or nothing adopted): the stored
                        // digests let the FIRST ordinary generation verify
                        // (vodgen refuses InitDrift before any write) and
                        // re-write the init if it is the missing piece.
                        identity_state = IdentityState {
                            identity: Some(identity),
                            from_disk: true,
                        };
                    }
                }
                None => {
                    // No identity means nothing on disk is verifiable: purge
                    // to planned-only and establish fresh.
                    if protected {
                        return Err("a reserved rendition has no immutable init identity; attachment repair is required".into());
                    }
                    if manifest.materialized_count() > 0 || dir.has_init().await {
                        let freed = dir.purge(&mut manifest).await;
                        if let Some(error) = freed.error {
                            tracing::warn!(
                                target: "plurxd::vodserve",
                                rendition = %key,
                                "purging an unverifiable rendition: {error}"
                            );
                        }
                        tracing::info!(
                            target: "plurxd::vodserve",
                            rendition = %key,
                            "purged an adopted rendition with no stored identity"
                        );
                    }
                }
            }
        }

        let timescale = plan.timescale.max(1);
        let seconds_per_segment = if plan.is_empty() {
            1.0
        } else {
            plan.duration_ticks() as f64 / f64::from(timescale) / plan.len() as f64
        };
        let plan_len = plan.len();
        let rendition = Arc::new(Rendition {
            ephemeral_processing,
            _processed_instance_allowance: processed_instance_allowance,
            key: key.to_string(),
            dir,
            recipe,
            source: Some(source),
            playlist: plan.playlist().into_bytes(),
            plan,
            timescale,
            seconds_per_segment,
            index,
            policy: shipped_policy(timescale),
            working_set_budget: settings.working_set_bytes,
            // A private full-output obligation is admitted against its own
            // retained-output budget. Ordinary completed-cache admission stays
            // independently closed when its configured budget is zero.
            completed_cache_budget: if private_storage.is_some() {
                settings.output_budget_bytes
            } else {
                settings.completed_cache_bytes
            },
            materialize_budget: settings.materialize_budget,
            source_burst_secs: settings.source_burst_secs,
            manifest: Mutex::new(manifest),
            output_measurement: StdMutex::new(PublishedOutputMeasurement::default()),
            private_storage,
            copy_preparation: StdMutex::new(None),
            resume_preparation: StdMutex::new(None),
            preparation_epoch: AtomicU64::new(0),
            retained_offer: StdMutex::new(None),
            cancelled_preparation_epoch: AtomicU64::new(0),
            identity: Mutex::new(identity_state),
            slot: Arc::new(ProducerSlot::new()),
            source_owners: SourceRenditionOwners::default(),
            retained_admission: crate::vodencode::RetainedEncodeAdmission::default(),
            readers: Mutex::new(HashMap::new()),
            publication_serial: AtomicU64::new(0),
            publication_versions: StdMutex::new(vec![None; plan_len]),
            marker_prewarm_dispatch: StdMutex::new(None),
            active_marker_prewarms: AtomicU32::new(0),
            marker_prewarm_generation: AtomicU64::new(0),
            failed: StdMutex::new(None),
            unplaced: StdMutex::new(HashMap::new()),
            landing_origin: tokio::sync::OnceCell::new(),
            capacity_hold: StdMutex::new(None),
            ahead_hold: AtomicBool::new(false),
            init_notify: Notify::new(),
            wake: Notify::new(),
            hooks: Box::new(NoopRenditionHooks),
            gen_epoch: AtomicU64::new(0),
            #[cfg(unix)]
            indexed_fallback: AtomicBool::new(false),
            last_child_pid: AtomicU32::new(0),
            // Creation can be cancelled after the rendition is installed but
            // before a session reader attaches. Start it as dormant so that
            // abandoned resurrection preparation remains reclaimable; the
            // atomic reader/session commit clears this on success.
            dormant_since: StdMutex::new(Some(Instant::now())),
            closed: AtomicBool::new(false),
            warned_admission: AtomicBool::new(false),
            permit_wait_logged: AtomicBool::new(false),
            handoff: StdMutex::new(None),
            handoff_expiry_armed: AtomicBool::new(false),
            demand_since: StdMutex::new(HashMap::new()),
            fragment_received: StdMutex::new(None),
        });
        Ok(rendition)
    }

    /// Completion → admission (plan §2.4): reserve, make durable, complete —
    /// in that order, because admission is the durability boundary and
    /// reversing it publishes a promise before the bytes behind it are real.
    pub(super) async fn try_admit(
        self: &Arc<Shared>,
        rendition: &Rendition,
        manifest: &mut Manifest,
    ) {
        if rendition.ephemeral_processing
            || rendition.private_storage.is_some()
            || manifest.is_admitted()
        {
            return;
        }
        let budgets = Budgets {
            working_set_bytes: rendition.working_set_budget,
            admission_sizing_bytes: rendition.completed_cache_budget,
            admission_share: 0.5,
        };
        if let Err(refused) = manifest.reserve(&budgets) {
            if !rendition.warned_admission.swap(true, Relaxed) {
                tracing::info!(
                    target: "plurxd::vodserve",
                    rendition = %rendition.key,
                    "rendition stays working-set-only: {refused:?}"
                );
            }
            return;
        }
        // The identity file is part of the promise; sync it with the rest.
        if let Err(error) = sync_file(&rendition.identity_path()).await {
            tracing::warn!(
                target: "plurxd::vodserve",
                rendition = %rendition.key,
                "could not sync identity.json before admission: {error}"
            );
            return;
        }
        if let Err(error) = rendition.dir.make_durable(manifest).await {
            tracing::warn!(
                target: "plurxd::vodserve",
                rendition = %rendition.key,
                "make_durable refused, staying un-admitted: {error}"
            );
            return;
        }
        match manifest.complete(&budgets) {
            Ok(bytes) => {
                sub_saturating(&self.working_set, bytes);
                self.completed_cache.fetch_add(bytes, Relaxed);
                // The working set just shrank node-wide: producers on OTHER
                // renditions terminated for NoRoom are waiting on exactly
                // this, and the next maintain tick is a viewer's deadline
                // away.
                self.kick_all();
                tracing::info!(
                    target: "plurxd::vodserve",
                    rendition = %rendition.key,
                    bytes,
                    "rendition completed and admitted to the cache"
                );
            }
            Err(refused) => {
                if !rendition.warned_admission.swap(true, Relaxed) {
                    tracing::info!(
                        target: "plurxd::vodserve",
                        rendition = %rendition.key,
                        "completion refused, staying un-admitted: {refused:?}"
                    );
                }
            }
        }
    }

    /// Give a dormant, un-admitted rendition up whole — but only after
    /// serializing against creation for this exact key and re-verifying that
    /// it is still dormant.
    ///
    /// The re-check is the point: maintain's collect-then-purge scan races a
    /// create, and a session attached between the scan and the commit would
    /// be pinned to a closed rendition — its driver exited, its wait keys
    /// answering nothing, every GET pending forever. `attach_rendition` keeps
    /// the same per-key gate through session attach, while maintenance skips
    /// a key whose build/attach is active; different keys never wait for it.
    pub(super) async fn purge_if_dormant(self: &Arc<Shared>, key: &str, ttl: Duration) {
        self.purge_dormant(key, ttl, None).await;
    }

    async fn purge_dormant(
        self: &Arc<Self>,
        key: &str,
        ttl: Duration,
        pressure_donor: Option<&Arc<Rendition>>,
    ) {
        if crate::playback_cache::is_pinned(&self.base.join(key)) {
            return;
        }
        let Ok(build_guard) = self.rendition_build_gate(key).try_lock_owned() else {
            return;
        };
        let rendition = {
            let renditions = self.renditions.lock().await;
            renditions.get(key).map(Arc::clone)
        };
        let Some(rendition) = rendition else {
            return;
        };
        if let Some(storage) = rendition.private_storage.as_ref() {
            if rendition.preparation().is_none() {
                storage.release();
            }
            return;
        }
        if !rendition.readers.lock().await.is_empty() {
            return;
        }
        let dormant = rendition
            .dormant_since
            .lock()
            .expect("dormant lock")
            .is_some_and(|since| since.elapsed() > ttl);
        if !dormant {
            return;
        }
        if !rendition.ephemeral_processing {
            match self.store.quality_reserved_intervals(key).await {
                Ok(intervals) if intervals.is_empty() => {}
                Ok(_) => return,
                Err(error) => {
                    tracing::warn!(target: "plurxd::vodserve", rendition = %key,
                    %error, "retaining dormant media with unknown continuous dependencies");
                    return;
                }
            }
        }
        // Keep the manifest fence through the short exact map removal. That
        // makes admission and purge mutually exclusive without ever holding
        // the node-wide registry while awaiting a rendition-local lock.
        let manifest = rendition.manifest.lock().await;
        if manifest.is_admitted() {
            return;
        }
        if pressure_donor.is_some_and(|donor| {
            !Arc::ptr_eq(donor, &rendition)
                || manifest.is_reserved()
                || rendition.preparation().is_some()
                || crate::playback_cache::is_pinned(rendition.dir.path())
                || self.pool.blocked_on(key).is_some()
                || !self.pool.retained(key).is_empty()
        }) {
            return;
        }
        let removed = {
            let mut renditions = self.renditions.lock().await;
            let exact = renditions
                .get(key)
                .is_some_and(|current| Arc::ptr_eq(current, &rendition));
            if exact {
                rendition.closed.store(true, Relaxed);
                rendition.gen_epoch.fetch_add(1, Relaxed);
                // A private processed instance remains discoverable and
                // charged until its directory has physically disappeared.
                if !rendition.ephemeral_processing {
                    renditions.remove(key);
                }
            }
            exact
        };
        drop(manifest);
        if !removed {
            return;
        }
        // The removal commit has no following request-owned await. Transfer
        // exact key authority, child termination, accounting, directory and
        // identity cleanup to one detached settlement owner first. Awaiting
        // its handle is only a convenience for maintenance/tests; cancellation
        // drops the handle, not the transaction or its build gate.
        let shared = Arc::clone(self);
        let settlement = tokio::spawn(async move {
            let _build_guard = build_guard;
            shared.hooks.get().after_dormant_purge_removed().await;
            let _ = perform_driver_step(
                &shared,
                &rendition,
                Step::Terminate {
                    why: Termination::Idle,
                },
            )
            .await;
            shared.pool.close(&rendition.key);
            if rendition.ephemeral_processing {
                let deletion = if shared
                    .hooks
                    .get()
                    .private_cleanup_failure_for("processed_directory", &rendition.key)
                {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "processed cleanup seam",
                    ))
                } else {
                    tokio::fs::remove_dir_all(rendition.dir.path()).await
                };
                if let Err(error) = deletion {
                    if error.kind() != io::ErrorKind::NotFound {
                        tracing::warn!(target: "plurxd::vodserve", rendition = %rendition.key,
                            %error, "processed storage cleanup retained for retry");
                        return;
                    }
                }
                let claimed = rendition.manifest.lock().await.materialized_bytes();
                let mut registry = shared.renditions.lock().await;
                if registry
                    .get(&rendition.key)
                    .is_some_and(|current| Arc::ptr_eq(current, &rendition))
                {
                    registry.remove(&rendition.key);
                    sub_saturating(&shared.working_set, claimed);
                }
                drop(registry);
                rendition.kick();
                shared.kick_all();
                return;
            }
            {
                let mut manifest = rendition.manifest.lock().await;
                let freed = rendition.dir.purge(&mut manifest).await;
                sub_saturating(&shared.working_set, freed.bytes);
                // Whatever a failing unlink left both on disk and claimed is
                // no longer managed; subtract its final claim exactly once
                // while same-key rebuild is still excluded by the gate.
                sub_saturating(&shared.working_set, manifest.materialized_bytes());
                if let Some(error) = freed.error {
                    tracing::warn!(
                        target: "plurxd::vodserve",
                        rendition = %rendition.key,
                        "purging a dormant rendition: {error}"
                    );
                }
            }
            let _ = tokio::fs::remove_file(rendition.identity_path()).await;
            rendition.kick();
            // Freed bytes are node-wide news (see `try_admit`).
            shared.kick_all();
            tracing::info!(
                target: "plurxd::vodserve",
                rendition = %rendition.key,
                "purged a dormant un-admitted rendition"
            );
        });
        let _ = settlement.await;
    }

    /// A blocked reader can free ordinary working-set space owned by other
    /// renditions. The caller never waits for donor locks with its own held.
    pub(super) fn reclaim_working_set(self: &Arc<Self>, requester: &str, release_limit: u64) {
        if self.working_set.load(Relaxed) <= release_limit {
            return;
        }
        let mut requests = self
            .working_set_requests
            .lock()
            .expect("working-set requests");
        requests.insert(requester.to_owned(), release_limit);
        let Ok(reclaim) = Arc::clone(&self.working_set_reclaim).try_lock_owned() else {
            return;
        };
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                let requests = {
                    let mut pending = shared
                        .working_set_requests
                        .lock()
                        .expect("working-set requests");
                    if pending.is_empty() {
                        // Unlock while still holding the inbox: a concurrent
                        // caller either left a pending request for this worker
                        // or observes an available sweep gate and starts one.
                        drop(reclaim);
                        return;
                    }
                    std::mem::take(&mut *pending)
                };
                shared.reclaim_for_blocked_readers(requests).await;
            }
        });
    }

    async fn reclaim_for_blocked_readers(self: &Arc<Self>, requests: HashMap<String, u64>) {
        let release_limit = || {
            requests
                .iter()
                .filter(|(key, _)| self.pool.blocked_on(key).is_some())
                .map(|(_, limit)| *limit)
                .min()
        };
        if release_limit().is_none() {
            return;
        }
        let mut donors = {
            let renditions = self.renditions.lock().await;
            renditions
                .values()
                .filter(|rendition| {
                    !rendition.ephemeral_processing && rendition.private_storage.is_none()
                })
                .map(|rendition| {
                    let since = *rendition.dormant_since.lock().expect("dormant lock");
                    (since, Arc::clone(rendition))
                })
                .collect::<Vec<_>>()
        };
        donors.sort_unstable_by_key(|(since, _)| (since.is_none(), *since));
        let before = self.working_set.load(Relaxed);
        let waiting_requester = |donor: &Rendition| {
            requests.contains_key(&donor.key) && self.pool.blocked_on(&donor.key).is_some()
        };
        for (_, donor) in donors.iter().take_while(|(since, _)| since.is_some()) {
            if !release_limit().is_some_and(|limit| self.working_set.load(Relaxed) > limit) {
                break;
            }
            if !waiting_requester(donor) {
                self.purge_dormant(&donor.key, Duration::ZERO, Some(donor))
                    .await;
            }
        }
        let mut donors = donors
            .into_iter()
            .map(|(_, donor)| donor)
            .collect::<Vec<_>>();
        let mut trimmed = 0_u64;
        // A busy attachment or reader transition is temporary. Give only
        // those donors one bounded retry, without scheduling another driver
        // pass when every remaining byte is protected.
        for attempt in 0..2 {
            let mut busy = Vec::new();
            for donor in donors {
                let Some(limit) = release_limit() else {
                    break;
                };
                let wanted = self.working_set.load(Relaxed).saturating_sub(limit);
                if wanted == 0 {
                    break;
                }
                // An earlier requester can become a safe donor after its
                // wait and readers are gone, even within the same batch.
                if waiting_requester(&donor) {
                    continue;
                }
                match self.trim_working_set_donor(&donor, wanted).await {
                    Some(bytes) => trimmed += bytes,
                    None => busy.push(donor),
                }
            }
            if attempt == 1 || busy.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            donors = busy;
        }
        if trimmed > 0 {
            self.kick_all();
        }
        tracing::debug!(
            target: "plurxd::vodserve", requests = requests.len(), before,
            after = self.working_set.load(Relaxed), trimmed,
            "node-wide working-set pressure sweep"
        );
    }

    async fn trim_working_set_donor(
        self: &Arc<Self>,
        donor: &Arc<Rendition>,
        wanted: u64,
    ) -> Option<u64> {
        let Ok(_build) = self.rendition_build_gate(&donor.key).try_lock_owned() else {
            return None;
        };
        if donor.closed.load(Relaxed)
            || donor.ephemeral_processing
            || donor.private_storage.is_some()
            || donor.preparation().is_some()
            || crate::playback_cache::is_pinned(donor.dir.path())
        {
            return Some(0);
        }
        let intervals = match self.store.quality_reserved_intervals(&donor.key).await {
            Ok(intervals) => intervals,
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", rendition = %donor.key, %error,
                    "retaining donor media with unknown continuous dependencies");
                return Some(0);
            }
        };
        let Ok(mut windows) = continuous_dependency_windows(&donor.plan, &intervals) else {
            return Some(0);
        };
        let mut manifest = donor.manifest.lock().await;
        if manifest.is_admitted() || manifest.is_reserved() {
            return Some(0);
        }
        // Some attachment paths acquire readers before manifest. Never wait
        // for readers while holding a manifest that attachment may need.
        let Ok(readers) = donor.readers.try_lock() else {
            return None;
        };
        windows.extend(
            readers
                .values()
                .filter(|reader| !reader.authority_only)
                .map(|reader| reader_window(reader, donor.seconds_per_segment)),
        );
        windows.extend(
            self.pool
                .retained(&donor.key)
                .into_iter()
                .chain(
                    self.pool
                        .demands(&donor.key)
                        .into_iter()
                        .map(|wait| wait.index),
                )
                .map(|index| ReaderWindow {
                    back: 0,
                    playhead: index,
                    frontier: index,
                    ahead: 0,
                }),
        );
        match donor.dir.make_room(&mut manifest, &windows, wanted).await {
            Ok(freed) => {
                donor.free_unadmitted(self, freed.bytes);
                if let Some(error) = freed.error {
                    tracing::warn!(target: "plurxd::vodserve", rendition = %donor.key,
                        bytes = freed.bytes, %error, "working-set donor sweep stopped early");
                }
                Some(freed.bytes)
            }
            Err(error) => {
                tracing::warn!(target: "plurxd::vodserve", rendition = %donor.key, %error,
                    "evicting working-set donor media");
                Some(0)
            }
        }
    }

    /// Kick EVERY rendition's driver — for events that change the node-wide
    /// working set. A producer terminated for `NoRoom` on another rendition
    /// is waiting on exactly this; without it, the hold stands until the next
    /// maintain tick while a blocked viewer's deadline burns.
    ///
    /// Spawned rather than inline so callers already holding the renditions
    /// lock (or a manifest lock ordered after it) cannot deadlock.
    pub(super) fn kick_all(self: &Arc<Shared>) {
        let shared = Arc::clone(self);
        tokio::spawn(async move {
            let renditions: Vec<Arc<Rendition>> = shared
                .renditions
                .lock()
                .await
                .values()
                .map(Arc::clone)
                .collect();
            for rendition in renditions {
                rendition.kick();
            }
        });
    }
}

// ---------------------------------------------------------------------------
// the producer driver
// ---------------------------------------------------------------------------
