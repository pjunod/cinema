use super::shared::AttachmentPurpose;
use super::*;

impl VodServe {
    /// Attach the Analysis worker's inbox for v3 copy-index defects. The
    /// first attachment stands.
    pub(crate) fn attach_copy_analysis(
        &self,
        registry: Arc<crate::copy_analysis::CopyAnalysisRegistry>,
    ) {
        let _ = self.shared.copy_analysis.set(registry);
    }

    pub(crate) fn set_source_identity(&self, identity: crate::source_custody::SourceIdentity) {
        *self.shared.source_identity.lock().expect("source identity") = Some(identity);
    }

    /// Record the durable incarnation a speculative (prepared) session was
    /// primed as, and wake its rendition so an earlier refusal can now look
    /// for the predecessor that staged it.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn mark_prepared_incarnation(&self, session_id: &str, incarnation: &str) {
        self.mark_prepared_incarnation_with_bootstrap(session_id, incarnation, false)
            .await;
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn mark_prepared_incarnation_with_bootstrap(
        &self,
        session_id: &str,
        incarnation: &str,
        bootstrap: bool,
    ) {
        let Some(facts) = self.hls_facts(session_id).await else {
            return;
        };
        self.mark_prepared_incarnation_for_owner(
            session_id,
            &facts.response_owner,
            incarnation,
            bootstrap,
        )
        .await;
    }

    /// The first-prime ledger authorizes only the captured attachment's bounded
    /// manual to Auto bootstrap. Check and mutate under the same registry lock;
    /// a same-id replacement never acquires its incarnation or reader purpose.
    pub(crate) async fn mark_prepared_incarnation_for_owner(
        &self,
        session_id: &str,
        owner: &ResponseOwner,
        incarnation: &str,
        bootstrap: bool,
    ) -> bool {
        let rendition = {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = sessions.get_mut(session_id).filter(|session| {
                session.tombstone.is_none()
                    && Arc::ptr_eq(&session.lifecycle, &owner.lifecycle)
                    && Arc::ptr_eq(&session.incarnation, &owner.incarnation)
                    && session.owns_response_media(owner)
            }) else {
                return false;
            };
            session.prepared_incarnation = Some(incarnation.to_owned());
            if bootstrap {
                session
                    .set_prepared_bootstrap_reader_purpose(session_id)
                    .await;
            }
            session
                .set_reader_admission_priority(session_id, crate::admission::Priority::Speculative)
                .await;
            session.rendition.clone()
        };
        if let Some(rendition) = rendition {
            rendition.kick();
        }
        true
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) async fn test_prepared_reader_state(
        &self,
        session_id: &str,
    ) -> (Option<String>, crate::admission::Priority, bool) {
        let sessions = self.shared.sessions.lock().await;
        let session = sessions.get(session_id).expect("attached session");
        let readers = session
            .rendition
            .as_ref()
            .expect("rendition")
            .readers
            .lock()
            .await;
        let reader = readers.get(session_id).expect("attached reader");
        (
            session.prepared_incarnation.clone(),
            reader.admission_priority,
            reader.nonpreemptive_trial,
        )
    }

    /// Convert an attached prepared VOD rendition to ordinary foreground
    /// admission after its durable pointer commit. A copy rendition has no
    /// encoder and therefore needs no transition.
    pub(crate) async fn promote_prepared_session(&self, session_id: &str) -> bool {
        let renditions = {
            let sessions = self.shared.sessions.lock().await;
            let Some(session) = sessions
                .get(session_id)
                .filter(|session| session.tombstone.is_none())
            else {
                return false;
            };
            let Some(root) = session.rendition.as_ref() else {
                return false;
            };
            session
                .set_reader_admission_priority(session_id, crate::admission::Priority::Live)
                .await;
            std::iter::once(Arc::clone(root))
                .chain(
                    session
                        .children
                        .iter()
                        .map(|child| Arc::clone(&child.rendition)),
                )
                .collect::<Vec<_>>()
        };
        for rendition in renditions {
            if let Some(encoding) = rendition.recipe.encoding.as_ref() {
                encoding.promote();
            }
            rendition.kick();
        }
        true
    }

    /// A preparation gate for one live session, or `None` when this engine
    /// has no live attachment under that id.
    ///
    /// **`None` does not mean "ask the rolling actor".** This engine tracks
    /// in-flight creates in `preparing_sessions` precisely because absence
    /// from `sessions` is not absence from this engine —
    /// [`VodServe::owns_or_preparing`] exists for that question and is the one
    /// a router must ask. `None` here means only that there is no live
    /// attachment to hold a slot *right now*; a session still being created
    /// will have one shortly. Returning a gate that always answered `false`
    /// would look like a full slot and hide that distinction.
    ///
    /// The liveness read below is not a guarantee — the gate outlives it, and
    /// re-checks on every call, pinned to the exact incarnation seen here.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) async fn preparation_gate(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Option<Arc<dyn crate::playback_control::PreparationGate>> {
        let sessions = self.shared.sessions.lock().await;
        let live = sessions
            .get(session_id)
            .filter(|session| session.tombstone.is_none())
            .map(|session| Arc::downgrade(&session.incarnation));
        drop(sessions);
        live.map(|incarnation| {
            Arc::new(VodPreparationGate {
                shared: Arc::clone(&self.shared),
                session_id: session_id.to_owned(),
                incarnation,
            }) as Arc<dyn crate::playback_control::PreparationGate>
        })
    }

    /// `base` is the renditions root directory (created lazily).
    pub fn new(base: PathBuf, store: Arc<dyn Store>) -> Arc<VodServe> {
        let runtime_cache = base
            .parent()
            .unwrap_or(base.as_path())
            .join(".runtime-cache");
        Self::new_configured(base, runtime_cache, store, None, None, None, None, None)
    }

    /// [`Self::new`] holding the node resource runtime, as the daemon's
    /// standalone `VodServe` does; finite VOD builds renditions through it.
    #[cfg(test)]
    pub(crate) fn new_with_runtime(
        base: PathBuf,
        store: Arc<dyn Store>,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Arc<VodServe> {
        let runtime_cache = base
            .parent()
            .unwrap_or(base.as_path())
            .join(".runtime-cache");
        Self::new_configured(
            base,
            runtime_cache,
            store,
            None,
            None,
            None,
            None,
            resource_runtime,
        )
    }

    /// Publish a producer-less VOD attachment for HTTP response-finalization
    /// tests. The fixture uses the real session/reader/incarnation machinery;
    /// only materialization and the producer driver are bypassed.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn install_http_test_session(&self, session_id: &str, file: MediaFile, base: &Path) {
        use plurx_core::fmp4::CutClass;
        use plurx_core::segplan::IndexRow;

        let mut rows = Vec::new();
        let mut dts = 0_u64;
        for index in 0..240 {
            let duration = if index % 2 == 0 { 28_016 } else { 28_032 };
            rows.push(IndexRow {
                dts,
                first_cto: None,
                duration,
                bytes: 100_000,
                video_bytes: 99_400,
                class: CutClass::CleanIdr,
            });
            dts += duration;
        }
        let source_identity = SourceIdentity::new(
            u64::try_from(file.size).unwrap_or_default(),
            file.mtime,
            "http-test",
        );
        let index = FragmentIndex::new(16_000, rows, "http-test", source_identity);
        let policy = CutPolicy::new(6, 2, 64 * 1024 * 1024, 15, 16_000);
        let duration_ms = index_video_ms(&index);
        let plan = plurx_core::segplan::plan_copy(
            &index,
            &policy,
            &TrackDurations {
                video_ms: duration_ms,
                audio_ms: duration_ms,
                audio_bits_per_second: 256_000,
            },
        );
        let dir = RenditionDir::new(base.join(format!("http-test-{}", uuid::Uuid::new_v4())));
        dir.create().await.expect("create HTTP VOD test rendition");
        let plan_len = plan.len();
        let rendition = Arc::new(Rendition {
            ephemeral_processing: false,
            _processed_instance_allowance: None,
            key: format!("http-test-{}", uuid::Uuid::new_v4()),
            dir,
            recipe: Recipe {
                audio_excluded: false,
                dv_refit_gain: None,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file: file.clone(),
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                source_object_version: None,
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: None,
            },
            source: None,
            playlist: plan.muxed_copy_playlist().into_bytes(),
            timescale: plan.timescale,
            seconds_per_segment: plan.duration_ticks() as f64
                / f64::from(plan.timescale)
                / plan.len() as f64,
            index: Some(index),
            policy,
            working_set_budget: 8 << 30,
            completed_cache_budget: 50 << 30,
            materialize_budget: Duration::from_secs(30),
            source_burst_secs: crate::transcode::HLS_BURST_SECS_DEFAULT,
            build_settings: None,
            manifest: Mutex::new(Manifest::new(plan.clone())),
            output_measurement: StdMutex::new(PublishedOutputMeasurement::default()),
            private_storage: None,
            copy_preparation: StdMutex::new(None),
            resume_preparation: StdMutex::new(None),
            preparation_epoch: AtomicU64::new(0),
            retained_offer: StdMutex::new(None),
            cancelled_preparation_epoch: AtomicU64::new(0),
            plan,
            identity: Mutex::new(IdentityState::default()),
            slot: Arc::new(ProducerSlot::new()),
            source_owners: SourceRenditionOwners::default(),
            retained_admission: crate::vodencode::RetainedEncodeAdmission::default(),
            readers: Mutex::new(ReaderTable::legacy()),
            publication_serial: AtomicU64::new(0),
            publication_versions: StdMutex::new(vec![None; plan_len]),
            marker_prewarm_dispatch: StdMutex::new(None),
            active_marker_prewarms: AtomicU32::new(0),
            marker_prewarm_generation: AtomicU64::new(0),
            failed: StdMutex::new(None),
            unplaced: StdMutex::new(HashMap::new()),
            landing_origin: tokio::sync::OnceCell::new(),
            copied_audio: tokio::sync::OnceCell::new(),
            copied_audio_evidence: std::sync::OnceLock::new(),
            capacity_hold: StdMutex::new(None),
            ahead_hold: AtomicBool::new(false),
            init_notify: Notify::new(),
            wake: Notify::new(),
            hooks: Box::new(NoopRenditionHooks),
            gen_epoch: AtomicU64::new(0),
            last_child_pid: AtomicU32::new(0),
            dormant_since: StdMutex::new(None),
            closed: AtomicBool::new(false),
            warned_admission: AtomicBool::new(false),
            permit_wait_logged: AtomicBool::new(false),
            space_hold_since: StdMutex::new(None),
            handoff: StdMutex::new(None),
            handoff_expiry_armed: AtomicBool::new(false),
            demand_since: StdMutex::new(DemandTable::legacy()),
            fragment_received: StdMutex::new(None),
            #[cfg(target_os = "linux")]
            finite_metadata_lease: None,
            #[cfg(target_os = "linux")]
            finite_client_lease: None,
            #[cfg(target_os = "linux")]
            processed_owner_release: std::sync::OnceLock::new(),
        });

        let lifecycle = self.shared.session_lifecycle(session_id);
        let _lifecycle = lifecycle.lock().await;
        let (previous, children, root_admission) = self
            .shared
            .sessions
            .lock()
            .await
            .get_mut(session_id)
            .map(|session| {
                (
                    session.rendition.as_ref().map(Arc::clone),
                    std::mem::take(&mut session.children),
                    session.root_admission.take(),
                )
            })
            .unwrap_or_default();
        for child in children {
            child.detach(&self.shared.pool).await;
        }
        let original_subtitle_catalog = previous.is_none();
        if let Some(previous) = previous {
            previous.detach_reader(&self.shared.pool, session_id).await;
        }
        drop(root_admission);
        rendition.attach_reader(session_id, 0).await;
        self.shared.sessions.lock().await.insert(
            session_id.to_owned(),
            Session {
                original_subtitle_catalog,
                adopted_reader: None,
                requested_audio_index: None,
                speaker_atmos_source: None,
                vod_copy_layout: None,
                encoded_projection: None,
                children: Vec::new(),
                parked_children: Vec::new(),
                #[cfg(target_os = "linux")]
                succession: None,
                root_admission: None,
                processed_reuse_scope: None,
                processed_reuse_seed: None,

                preferred_start_ms: None,
                passive_grant: None,
                retained_output: None,
                rendition: Some(Arc::clone(&rendition)),
                rendition_key: rendition.key.clone(),
                client: None,
                file: Arc::new(file.clone()),
                playback_id: "http-vod-test".to_owned(),
                user_name: "test".to_owned(),
                item_title: "HTTP VOD fixture".to_owned(),
                started_unix: 1,
                target_height: file.height.unwrap_or(0),
                kind: SessionKind::Copy {
                    aac: true,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                },
                supersession_user: "[\"user_id\",1]".to_owned(),
                block_budget: Duration::from_secs(1),
                lifecycle: Arc::clone(&lifecycle),
                incarnation: Arc::new(()),
                last_touch: StdMutex::new(Instant::now()),
                delivery: Arc::new(crate::meter::Meter::new()),
                control: StdMutex::new(crate::playback_control::ControlState::default()),
                marker_destinations: Vec::new(),
                control_observed_at: None,
                placed_by: std::sync::OnceLock::new(),
                last_control_snapshot: None,
                control_end: None,
                control_end_snapshot: None,
                prepared_incarnation: None,
                #[cfg(target_os = "linux")]
                finite_session_slot: None,
                #[cfg(target_os = "linux")]
                finite_control_slot: None,
                terminal_cleanup: None,
                tombstone: None,
            },
        );
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn last_touch_for_test(&self, session_id: &str) -> Option<Instant> {
        let sessions = self.shared.sessions.lock().await;
        let touch = sessions.get(session_id)?.last_touch.lock().ok()?;
        Some(*touch)
    }

    /// Arm the pause before the session-owned terminal cleanup detaches its
    /// reader.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn arm_terminal_detach_pause_for_test(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.shared
            .test_hooks()
            .terminal_detach
            .arm("vod terminal cleanup before reader detach")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) async fn has_attached_reader_for_test(&self, session_id: &str) -> bool {
        let rendition = self
            .shared
            .sessions
            .lock()
            .await
            .get(session_id)
            .and_then(|session| session.rendition.as_ref().map(Arc::clone));
        let Some(rendition) = rendition else {
            return false;
        };
        let attached = rendition.readers.lock().await.contains_key(session_id);
        attached
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn new_cluster(
        base: PathBuf,
        store: Arc<dyn Store>,
        node_id: String,
        cluster_index_root: PathBuf,
        calls: Option<crate::cluster::calls::PeerTransport>,
        directory: Option<crate::cluster::Directory>,
    ) -> Arc<VodServe> {
        let runtime_cache = cluster_index_root
            .parent()
            .unwrap_or(cluster_index_root.as_path())
            .to_owned();
        Self::new_cluster_with_runtime(
            base,
            runtime_cache,
            store,
            node_id,
            cluster_index_root,
            calls,
            directory,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_cluster_with_runtime(
        base: PathBuf,
        runtime_cache: PathBuf,
        store: Arc<dyn Store>,
        node_id: String,
        cluster_index_root: PathBuf,
        calls: Option<crate::cluster::calls::PeerTransport>,
        directory: Option<crate::cluster::Directory>,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Arc<VodServe> {
        Self::new_configured(
            base,
            runtime_cache,
            store,
            Some(node_id),
            Some(cluster_index_root),
            calls,
            directory,
            resource_runtime,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn new_configured(
        base: PathBuf,
        runtime_cache: PathBuf,
        store: Arc<dyn Store>,
        cluster_node_id: Option<String>,
        cluster_index_root: Option<PathBuf>,
        cluster_calls: Option<crate::cluster::calls::PeerTransport>,
        cluster_directory: Option<crate::cluster::Directory>,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Arc<VodServe> {
        let mut encoded_generation_scanner = EncodedGenerationScanner::new(base.clone());
        let obsolete_encoded_generations = encoded_generation_scanner.discover(
            crate::ffmpeg::encoded_process_identity(),
            ENCODED_RECONCILE_BATCH,
            ENCODED_RECONCILE_BATCH,
            &HashSet::new(),
        );
        let rendition_builds = shared::RenditionBuildDirectory::default();
        #[cfg(target_os = "linux")]
        let ordinary_finalizer = Some(Arc::new(Mutex::new(
            plurx_core::adaptive_resources::runtime::ordinary_finite_collector::OrdinaryFinalizerLifecycle::new(rendition_builds.clone()),
        )));
        Arc::new(VodServe {
            #[cfg(target_os = "linux")]
            ordinary_finalizer,
            shared: Arc::new(Shared {
                source_identity: StdMutex::new(None),
                base,
                runtime_cache,
                store,
                resource_runtime,
                #[cfg(target_os = "linux")]
                ordinary_collector: StdMutex::new(None),
                #[cfg(target_os = "linux")]
                ordinary_collector_required: AtomicBool::new(false),
                #[cfg(target_os = "linux")]
                ordinary_collector_draining: AtomicBool::new(false),
                resume_predictions: Default::default(),
                obsolete_encoded_generations: Mutex::new(VecDeque::from(
                    obsolete_encoded_generations,
                )),
                encoded_generation_scanner: Arc::new(StdMutex::new(encoded_generation_scanner)),
                cluster_node_id,
                cluster_index_root,
                cluster_calls,
                cluster_directory,
                catalog_namespace: tokio::sync::OnceCell::new(),
                copy_analysis: std::sync::OnceLock::new(),
                sessions: Mutex::new(HashMap::new()),
                passive_grants: passive_grant::Registry::default(),
                preparing_sessions: StdMutex::new(HashMap::new()),
                session_lifecycles: StdMutex::new(HashMap::new()),
                rendition_builds,
                renditions: Mutex::new(HashMap::new()),
                #[cfg(target_os = "linux")]
                finite_closing: Mutex::new(std::collections::BTreeMap::new()),
                #[cfg(target_os = "linux")]
                indexed_failures: Default::default(),
                #[cfg(target_os = "linux")]
                finite_close_progress: Arc::new(tokio::sync::Notify::new()),
                #[cfg(target_os = "linux")]
                pending_successors: std::sync::Mutex::new(HashMap::new()),
                #[cfg(target_os = "linux")]
                successions: std::sync::Mutex::new(std::collections::HashSet::new()),
                head_regeneration_slots: Arc::new(Semaphore::new(HEAD_REGENERATION_CAPACITY)),
                pool: WaitPool::new(DEFAULT_GLOBAL_WAIT_CAP, PER_SESSION_WAIT_CAP),
                working_set: AtomicU64::new(0),
                working_set_reclaim: Arc::new(Mutex::new(())),
                working_set_requests: StdMutex::new(HashMap::new()),
                preparation_media: AtomicU64::new(0),
                preparation_storage: preparation_storage::StorageRegistry::default(),
                preparation_attachment: StdMutex::new(0),
                completed_cache: AtomicU64::new(0),
                retained_artifacts: retained::RetainedArtifactRegistry::default(),
                terminal_eviction_cursor: AtomicU64::new(0),
                hooks: crate::seam_hooks::HookSlot::new(&NoopVodSharedHooks),
            }),
        })
    }

    /// None means this node has no source attestation yet. The caller may
    /// still use a local index; only a complete index miss queues analysis.
    pub(crate) async fn cluster_index_available(
        &self,
        file: &MediaFile,
        video: CopyVideoOptions,
    ) -> Result<bool, String> {
        let Some(node_id) = self.shared.cluster_node_id.as_deref() else {
            return Ok(false);
        };
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Ok(false);
        }
        let object_version = crate::fragment_index_cluster::inspect_copy_source(file).await?;
        let Some(observation) = self
            .shared
            .store
            .fragment_index_source(node_id, file.id, &object_version)
            .await
            .map_err(|error| format!("reading source attestation: {error}"))?
        else {
            return Ok(false);
        };
        let engine = crate::ffmpeg::fragment_index_engine_digest().await;
        let pipeline = crate::fragment_index_cluster::pipeline_digest(file, &engine, video);
        let Some(key) = plurx_core::store::cluster_fragment_index_key(
            file.id,
            file.size,
            file.mtime,
            &observation.source_sha256,
            &pipeline,
        ) else {
            return Ok(false);
        };
        Ok(self
            .shared
            .store
            .cluster_fragment_index_artifact(&key)
            .await
            .map_err(|error| format!("reading cluster index catalog: {error}"))?
            .is_some_and(|artifact| {
                artifact.source_size == file.size
                    && artifact.source_sha256 == observation.source_sha256
                    && artifact.pipeline_sha256 == pipeline
            }))
    }

    /// Whether a copy start of `file` on this node would plan from an index
    /// it already has or can fetch, in the order the start looks: the shared
    /// v3 index, the cluster index, this node's own. Placement asks every
    /// node this, so it only reads: nothing is queued, fetched or hydrated,
    /// and a source still owed a census answers no rather than running one.
    pub(crate) async fn copy_index_usable(
        &self,
        file: &MediaFile,
        copy: &crate::media_pool::CopyOffer,
    ) -> Result<bool, String> {
        let Some(node_id) = self.shared.cluster_node_id.as_deref() else {
            return Ok(false);
        };
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Ok(false);
        }
        let store = self.shared.store.as_ref();
        let probe = store
            .get_file_probe_json(file.id)
            .await
            .map_err(|error| format!("reading the file probe: {error}"))?;
        if plurx_core::transcode::hevc_census::needs_census(file, probe.as_deref()) {
            return Ok(false);
        }
        let video = copy_video_pipeline(
            file,
            probe.as_deref(),
            crate::ffmpeg::has_dovi_rpu().await,
            copy.preserve_dolby_vision,
            copy.convert_dolby_vision,
        );
        let (video, _) = crate::dv_refit_serving::rendition_refit(
            store,
            file,
            video,
            copy.dv_refit_digest.as_deref(),
        )
        .await?;
        let video = super::vod_serve_create::generated_copy_video(
            store,
            file,
            video,
            copy.generated_hdr10plus,
        )
        .await;
        let namespace = self
            .shared
            .catalog_namespace
            .get_or_try_init(|| async {
                store
                    .instance_id()
                    .await
                    .map_err(|error| format!("reading the catalogue namespace: {error}"))
            })
            .await?;
        // The shared indexes cannot describe a copy carrying generated
        // HDR10+; that one is chosen only where this node's own index is built.
        if video.hdr10plus_generated().is_none()
            && (crate::copy_index_v3::listed(
                store,
                node_id,
                namespace,
                &self.shared.runtime_cache,
                file,
                video,
            )
            .await?
                || self.cluster_index_available(file, video).await?)
        {
            return Ok(true);
        }
        let Some(index) = store
            .fragment_index(file.id, &crate::fragindex::identity_for(file, video))
            .await
            .map_err(|error| format!("reading the fragment index: {error}"))?
        else {
            return Ok(false);
        };
        if !matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
            || video.retains_hevc_parameter_sets()
        {
            return Ok(true);
        }
        let current = crate::fragment_index_cluster::inspect_source(file).await?;
        if index
            .promotion
            .hevc_configuration
            .as_ref()
            .is_some_and(|proof| proof.permits_on_node(&current, node_id))
        {
            return Ok(true);
        }
        let unverified = store
            .get_setting(plurx_core::store::keys::HEVC_UNVERIFIED_COPY)
            .await
            .map_err(|error| format!("reading the HEVC copy setting: {error}"))?;
        Ok(plurx_core::store::stored_switch(
            unverified.as_deref(),
            false,
        ))
    }

    /// Cluster artifacts and shared copy heads for the caller's observed
    /// objects. Each index format gets one metadata query per chunk through
    /// the bounded catalogue reader. Never re-stat an item-detail source.
    pub(crate) async fn cluster_index_availability(
        &self,
        catalogue: &plurx_core::store::CatalogueReader,
        lookups: &[(&MediaFile, CopyVideoOptions, String)],
    ) -> Result<Vec<bool>, String> {
        let Some(node_id) = self.shared.cluster_node_id.as_deref() else {
            return Ok(vec![false; lookups.len()]);
        };
        if lookups.is_empty() {
            return Ok(Vec::new());
        }
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Ok(vec![false; lookups.len()]);
        }
        let engine = crate::ffmpeg::fragment_index_engine_digest().await;
        let probes: Vec<plurx_core::store::ClusterIndexAvailabilityProbe> = lookups
            .iter()
            .map(
                |(file, video, object_version)| plurx_core::store::ClusterIndexAvailabilityProbe {
                    file_id: file.id,
                    source_size: file.size,
                    source_mtime: file.mtime,
                    object_version: object_version.clone(),
                    pipeline_sha256: crate::fragment_index_cluster::pipeline_digest(
                        file, &engine, *video,
                    ),
                },
            )
            .collect();
        let mut present = Vec::with_capacity(probes.len());
        for chunk in probes.chunks(plurx_core::store::FRAGMENT_INDEX_STATUS_CHUNK) {
            let answers = catalogue
                .cluster_fragment_index_availability(node_id, chunk)
                .await
                .map_err(|error| format!("reading cluster index catalog: {error}"))?;
            if answers.len() != chunk.len() {
                return Err("cluster index availability batch lost input order".to_owned());
            }
            present.extend(answers);
        }
        // Only probe pipelines absent from the older index. A miss in
        // one part must not turn the whole title into shared-index work.
        let missing: Vec<_> = lookups
            .iter()
            .zip(&present)
            .filter_map(|(lookup, ready)| (!ready).then_some(lookup.clone()))
            .collect();
        if !missing.is_empty() {
            match crate::copy_index_v3::listed_batch(catalogue, node_id, &missing).await {
                Ok(shared) => {
                    for (slot, listed) in present.iter_mut().filter(|ready| !**ready).zip(shared) {
                        *slot = listed;
                    }
                }
                Err(error) => {
                    tracing::debug!(target: "plurxd::vodserve", %error, "shared copy coverage is unavailable")
                }
            }
        }
        Ok(present)
    }

    /// The published v3 copy index for this node's current source object,
    /// when one is usable: the exact head this node published, or another
    /// origin's head whose content this node has itself attested. It reads
    /// metadata and one verified blob (hydrated from a listed holder when
    /// absent here); it queues nothing and joins no viewer interest, so a
    /// miss or a refusal leaves the existing index order untouched.
    pub(super) async fn try_copy_index_v3_matching(
        &self,
        file: &MediaFile,
        video: CopyVideoOptions,
        purpose: AttachmentPurpose,
        expected_key: Option<&str>,
    ) -> Result<Option<crate::copy_index_v3::Resolution>, String> {
        use crate::copy_index_v3::ResolveMode;
        let Some(node_id) = self.shared.cluster_node_id.as_deref() else {
            return Ok(None);
        };
        // A recipe planned from a shared index is fenced on the engine at
        // every generation, exactly as a v2 one is. With a changed engine it
        // could not produce, so the node-local index keeps the title playing.
        // Nothing is returned, so no index is asked for either: a changed
        // engine could not build one.
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Ok(None);
        }
        let mode = match purpose {
            AttachmentPurpose::Playback => ResolveMode::Foreground,
            AttachmentPurpose::SelectedDetail => ResolveMode::LocalOnly,
        };
        let resolved =
            async {
                let namespace =
                    self.shared
                        .catalog_namespace
                        .get_or_try_init(|| async {
                            self.shared.store.instance_id().await.map_err(|error| {
                                format!("reading the catalogue namespace: {error}")
                            })
                        })
                        .await?;
                crate::copy_index_v3::resolve(
                    self.shared.store.as_ref(),
                    self.shared.cluster_calls.as_ref(),
                    self.shared.cluster_directory.as_ref(),
                    node_id,
                    namespace,
                    &self.shared.runtime_cache,
                    file,
                    video,
                    self.shared.copy_analysis.get().map(Arc::as_ref),
                    mode,
                    expected_key,
                )
                .await
            }
            .await;
        match resolved {
            Ok(resolved) => Ok(Some(resolved)),
            Err(reason) if purpose == AttachmentPurpose::SelectedDetail => Err(reason),
            Err(reason) => {
                tracing::debug!(target: "plurxd::vodserve", file_id = file.id, %reason, "v3 copy index unavailable");
                Ok(None)
            }
        }
    }

    /// Ask the Analysis worker for the v3 copy index of the file a local
    /// viewer is starting, when planning found none. `own` is the source the
    /// lookup just derived, so nothing is read here: the authority is
    /// checked, and one inbox message is sent unless one already was. The
    /// start itself is served by the existing index order and waits on
    /// nothing. The worker builds the index with its own generations of the
    /// copy engine once the source is idle, and a later start of the title
    /// plans from it. A Sharing principal has no local authority and asks
    /// for nothing.
    pub(super) fn demand_copy_index(
        &self,
        file: &MediaFile,
        own: plurx_core::store::analysis_coordination::AnalysisCoordinationSource,
        recipe: crate::copy_analysis::CopyRecipe,
        viewer: &crate::playback_viewer_demand::PlaybackViewerDemand,
    ) {
        if let Err(reason) = viewer.require_local_authority() {
            tracing::debug!(target: "plurxd::vodserve", file_id = file.id, reason, "no copy index demand");
            return;
        }
        let (Some(registry), Some(namespace)) = (
            self.shared.copy_analysis.get(),
            self.shared.catalog_namespace.get(),
        ) else {
            return;
        };
        if let Ok(demand) = crate::copy_analysis::CopyIndexDemand::local(
            viewer,
            Arc::new(file.clone()),
            namespace.clone(),
            own,
            recipe,
        ) {
            registry.notify_demand(demand);
        }
    }

    #[cfg(test)]
    pub(super) async fn try_cluster_fragment_index(
        &self,
        file: &MediaFile,
        video: CopyVideoOptions,
        viewer: Option<&crate::playback_viewer_demand::PlaybackViewerDemand>,
        purpose: AttachmentPurpose,
        verify_hevc: bool,
    ) -> Result<Option<(FragmentIndex, String, String)>, String> {
        self.try_cluster_fragment_index_matching(file, video, viewer, purpose, None, verify_hevc)
            .await
    }

    pub(super) async fn try_cluster_fragment_index_matching(
        &self,
        file: &MediaFile,
        video: CopyVideoOptions,
        viewer: Option<&crate::playback_viewer_demand::PlaybackViewerDemand>,
        purpose: AttachmentPurpose,
        expected_key: Option<&str>,
        verify_hevc: bool,
    ) -> Result<Option<(FragmentIndex, String, String)>, String> {
        if let Some(viewer) = viewer {
            viewer.require_local_authority().map_err(str::to_owned)?;
        }
        if !crate::ffmpeg::fragment_index_engine_is_current().await {
            return Err("the fragment-index engine changed; restart is required".to_owned());
        }
        let node_id = self
            .shared
            .cluster_node_id
            .as_deref()
            .ok_or_else(|| "this process has no cluster index identity".to_owned())?;
        let root = self
            .shared
            .cluster_index_root
            .as_deref()
            .ok_or_else(|| "this process has no cluster index cache root".to_owned())?;
        let object_version = crate::fragment_index_cluster::inspect_copy_source(file).await?;
        let Some(observation) = self
            .shared
            .store
            .fragment_index_source(node_id, file.id, &object_version)
            .await
            .map_err(|error| format!("reading source attestation: {error}"))?
        else {
            return Ok(None);
        };
        let engine = crate::ffmpeg::fragment_index_engine_digest().await;
        let pipeline = crate::fragment_index_cluster::pipeline_digest(file, &engine, video);
        let cache_key = plurx_core::store::cluster_fragment_index_key(
            file.id,
            file.size,
            file.mtime,
            &observation.source_sha256,
            &pipeline,
        )
        .ok_or_else(|| "source attestation contained an invalid digest".to_owned())?;
        let now = crate::fragment_index_cluster::unix_ms();
        let repair = plurx_core::store::NewClusterFragmentIndexJob {
            cache_key: cache_key.clone(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256: observation.source_sha256.clone(),
            pipeline_sha256: pipeline.clone(),
            priority: "foreground".to_owned(),
            trigger: "foreground".to_owned(),
            target_node_id: node_id.to_owned(),
            not_before_ms: now,
            created_at_ms: now,
        };
        let artifact = self
            .shared
            .store
            .cluster_fragment_index_artifact(expected_key.unwrap_or(&cache_key))
            .await
            .map_err(|error| format!("reading cluster index catalog: {error}"))?
            .filter(|artifact| {
                expected_key.is_none_or(|key| artifact.cache_key == key)
                    && artifact.file_id == file.id
                    && artifact.source_size == file.size
                    && artifact.source_sha256 == observation.source_sha256
                    && artifact.pipeline_sha256 == pipeline
            });
        let Some(artifact) = artifact else {
            if expected_key.is_some() || purpose == AttachmentPurpose::SelectedDetail {
                return Ok(None);
            }
            let queued = self
                .shared
                .store
                .enqueue_cluster_fragment_index(&repair)
                .await
                .map_err(|error| format!("queueing the exact v2 artifact: {error}"))?;
            if queued {
                if let Some(viewer) = viewer {
                    self.shared
                        .store
                        .join_artifact_viewer(plurx_core::store::ArtifactViewerInterest {
                            cache_key: cache_key.clone(),
                            file_id: file.id,
                            target_node_id: node_id.to_owned(),
                            principal: viewer.principal.clone(),
                            playback_id: viewer.playback_id.clone(),
                            now_ms: crate::fragment_index_cluster::unix_ms(),
                        })
                        .await
                        .map_err(|error| format!("joining the exact v2 artifact: {error}"))?;
                }
            }
            return Err(if queued {
                "the exact v2 artifact is queued".to_owned()
            } else {
                "the exact v2 artifact is awaiting queue admission".to_owned()
            });
        };
        let index = if purpose == AttachmentPurpose::SelectedDetail {
            let blob = crate::fragment_index_cluster::read_local_blob(root, &artifact)
                .await?
                .ok_or_else(|| {
                    "the exact v2 copy index requires foreground hydration".to_owned()
                })?;
            Some(crate::fragment_index_cluster::decode_artifact(
                &blob, &artifact,
            )?)
        } else {
            crate::fragment_index_cluster::hydrate(
                self.shared.store.as_ref(),
                self.shared.cluster_calls.as_ref(),
                self.shared.cluster_directory.as_ref(),
                node_id,
                root,
                &artifact,
            )
            .await?
        };
        let Some(mut index) = index else {
            if expected_key.is_some() {
                return Ok(None);
            }
            let repair = repair_job_for_artifact(repair, &artifact);
            // Lost work: without this transition the exact artifact remains
            // permanently complete even though no verified holder can serve it.
            crate::store_result::observe(
                crate::store_result::Operation::RequeueFragmentIndexNoHolder,
                crate::store_result::Discard::LostWork,
                plurx_core::store::requeue_cluster_fragment_index_after_no_holder(
                    self.shared.store.as_ref(),
                    &repair,
                )
                .await,
            );
            return Err("no verified holder could supply the v2 artifact".to_owned());
        };
        let object_version =
            crate::fragment_index_cluster::local_object_version(&object_version).to_owned();
        if let Some(proof) = index.promotion.hevc_configuration.as_mut() {
            if !proof.bind_equivalent_source(&observation.source_sha256, node_id, &object_version) {
                return Err("HEVC artifact is not bound to the fully attested source".into());
            }
            // Let the caller use a fresh local index or queue preparation.
            // The attested portable artifact itself remains intact.
            if verify_hevc
                && !video.retains_hevc_parameter_sets()
                && proof.refusal_needs_reanalysis()
            {
                return Ok(None);
            }
        }
        Ok(Some((index, object_version, artifact.cache_key)))
    }

    /// Keep VOD lifecycle telemetry on the same node-local event stream as
    /// every legacy presentation. The VOD registry is the only place every
    /// terminal path converges (client release, supersession, admin, revoked,
    /// replacement), so emitting here cannot miss one of those arms.
    pub(super) fn emit_lifecycle(
        &self,
        session_id: &str,
        file_id: i64,
        height: i64,
        kind: SessionKind,
        event: &str,
        reason: Option<&str>,
    ) {
        crate::telemetry::emit(
            Arc::clone(&self.shared.store),
            plurx_core::domain::PlaybackEvent {
                at_unix_ms: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
                    .unwrap_or(0),
                session_id: Some(session_log_id(session_id)),
                file_id: Some(file_id),
                event: event.to_owned(),
                method: Some(
                    match kind {
                        SessionKind::Copy { .. } => "remux",
                        SessionKind::Transcode { .. } => "transcode",
                    }
                    .to_owned(),
                ),
                encoder: Some("vod".to_owned()),
                height: Some(height),
                suspended: Some(false),
                reason: reason.map(str::to_owned),
                extra: Some(r#"{"presentation":"vod"}"#.to_owned()),
                ..plurx_core::domain::PlaybackEvent::default()
            },
        );
    }

    pub(super) fn emit_marker_prewarm(
        &self,
        session_id: &str,
        file_id: i64,
        kind: SessionKind,
        outcome: MarkerPrewarmOutcome,
    ) {
        let produced_range = outcome.produced_range.map(|range| {
            serde_json::json!({
                "first_entry": range.first,
                "last_entry": range.last,
            })
        });
        crate::telemetry::emit(
            Arc::clone(&self.shared.store),
            plurx_core::domain::PlaybackEvent {
                at_unix_ms: now_ms(),
                session_id: Some(session_log_id(session_id)),
                file_id: Some(file_id),
                event: "marker_prewarm".to_owned(),
                level: Some("info".to_owned()),
                method: Some(
                    match kind {
                        SessionKind::Copy { .. } => "remux",
                        SessionKind::Transcode { .. } => "transcode",
                    }
                    .to_owned(),
                ),
                encoder: Some("vod".to_owned()),
                detail: Some(if outcome.hit { "hit" } else { "miss" }.to_owned()),
                extra: Some(
                    serde_json::json!({
                        "presentation": "vod",
                        "marker": outcome.destination.kind.as_str(),
                        "destination_ms": outcome.destination.end_ms,
                        "destination_entry": outcome.destination.target_entry,
                        "requested_sequence": outcome.requested_sequence,
                        "produced_range": produced_range,
                    })
                    .to_string(),
                ),
                ..plurx_core::domain::PlaybackEvent::default()
            },
        );
    }
}
