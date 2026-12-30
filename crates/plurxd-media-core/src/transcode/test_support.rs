use super::*;

/// The host supplies the manager built by its normal fixture constructor.
pub trait HlsDeliveryFixtureHost: Sized {
    fn new_hls_delivery_host(
        store: Arc<dyn Store>,
        dirs: crate::dirs::Dirs,
        unhooked: bool,
    ) -> Self;
    fn transcode(&self) -> &Arc<TranscodeManager>;
}

/// A live HLS session installed in the host's real manager. The session and
/// its process remain owned here so daemon route fixtures use the same type.
pub struct HlsDeliveryFixture<S: HlsDeliveryFixtureHost> {
    pub store: Arc<dyn Store>,
    pub state: S,
    pub(super) session: Arc<Session>,
    _executor_registration: Option<crate::playback_control::RollingProducerExecutorRegistration>,
}

#[cfg(test)]
pub(crate) struct MediaHlsDeliveryFixtureHost {
    pub(super) node_id: String,
    pub(super) transcode: Arc<TranscodeManager>,
}

#[cfg(test)]
impl HlsDeliveryFixtureHost for MediaHlsDeliveryFixtureHost {
    fn new_hls_delivery_host(
        store: Arc<dyn Store>,
        dirs: crate::dirs::Dirs,
        unhooked: bool,
    ) -> Self {
        assert!(
            !unhooked,
            "the unhooked mode belongs to daemon route fixtures"
        );
        let node_id = "test-node".to_owned();
        let transcode =
            TranscodeManager::new(store, dirs.transcode, EncoderCaps::default(), Pipeline::Cpu)
                .with_cache_layout(
                    dirs.cache,
                    dirs.runtime_cache,
                    dirs.subs,
                    dirs.renditions,
                    String::new(),
                    node_id.clone(),
                    None,
                    None,
                    None,
                );
        Self {
            node_id,
            transcode: Arc::new(transcode),
        }
    }

    fn transcode(&self) -> &Arc<TranscodeManager> {
        &self.transcode
    }
}

enum DeliveryFixtureKind {
    Hooked,
    #[cfg(feature = "test-support")]
    Unhooked,
    #[cfg(feature = "test-support")]
    ProcessFree,
    #[cfg(feature = "test-support")]
    NativeSplit,
    #[cfg(feature = "test-support")]
    WriterNativeSplit(Vec<plurx_core::domain::DownloadedSubtitle>),
}

impl<S: HlsDeliveryFixtureHost> HlsDeliveryFixture<S> {
    /// Install a compatibility serving window without publishing first media
    /// to the control actor. Response-race tests use this narrow state to open
    /// predecessor bytes before an actor-authorized successor attempt begins.
    #[cfg(feature = "test-support")]
    pub async fn make_segment_window_servable(&self) {
        let mut index = self.session.segments.lock().await;
        if index.segs.is_empty() {
            for segment in 0..12_i64 {
                index.segs.push(SegmentMeta {
                    index: segment,
                    name: format!("seg{segment:05}.ts"),
                    start_ms: segment * 4_000,
                    end_ms: (segment + 1) * 4_000,
                    bytes: 0,
                    visibility: SegmentVisibility::Advertised,
                });
            }
            index.revision = index.revision.saturating_add(1);
        }
        drop(index);
        let producer_attempt = self.session.control.current_producer_attempt();
        self.session.publication.lock().await.served = Some(ServedPlaylistSnapshot {
            raw: Arc::from(&b"#EXTM3U\n"[..]),
            producer_attempt,
            revision: 1,
            last_segment: 11,
            first_segment: 0,
            end_ms: 48_000,
            duration_ms: 48_000,
            end_list: false,
            available_at: Instant::now(),
        });
    }

    /// Mark this synthetic session as having presented media to its client.
    ///
    /// A fixture session has an empty segment index, which is exactly the
    /// shape of a session that has not started — and a `hold` from a client
    /// that has not started is deliberately ignored, because obeying it is the
    /// startup deadlock (see
    /// `a_starting_client_cannot_hold_a_session_that_has_published_nothing`).
    /// A test about steady-state flow control has to say it is past that point
    /// rather than borrow the startup exemption by accident.
    pub async fn mark_started(&self) {
        let mut index = self.session.segments.lock().await;
        if index.segs.is_empty() {
            // A published rolling fixture must satisfy the same initial
            // runway as production. Seed the ordinary four-second grid so
            // HTTP tests can resolve any of the early segment names they
            // materialize without borrowing a pre-publication state.
            for segment in 0..16_i64 {
                index.segs.push(SegmentMeta {
                    index: segment,
                    name: format!("seg{segment:05}.ts"),
                    start_ms: segment * 4_000,
                    end_ms: (segment + 1) * 4_000,
                    bytes: 0,
                    visibility: SegmentVisibility::Advertised,
                });
            }
            index.revision = index.revision.saturating_add(1);
        }
        drop(index);
        let producer_attempt = self.session.control.current_producer_attempt();
        let accepted = self
            .session
            .control
            .observe_publication(crate::playback_control::RollingPublicationObservation {
                producer_attempt,
                publication_commit: true,
                demand_sequence: None,
                produced_segment: Some(15),
                produced_end_ms: Some(64_000),
                playlist_ready: true,
                published_segment: Some(11),
                published_end_ms: Some(48_000),
                published_first_segment: Some(0),
                published_start_ms: Some(0),
                media_origin_ms: 0,
                next_media_sequence: 12,
                resolved_fetched_segment: None,
                resolved_fetched_end_ms: None,
            })
            .await;
        assert!(accepted, "fixture publication must reach the control actor");
        let mut publication = self.session.publication.lock().await;
        if publication.served.is_none() {
            publication.served = Some(ServedPlaylistSnapshot {
                raw: Arc::from(&b"#EXTM3U\n"[..]),
                producer_attempt,
                revision: 1,
                last_segment: 11,
                first_segment: 0,
                end_ms: 48_000,
                duration_ms: 48_000,
                end_list: false,
                available_at: Instant::now(),
            });
        }
        publication.staged_attempt = Some(producer_attempt);
        publication.staged_last_segment = Some(15);
        publication.staged_end_ms = Some(64_000);
        drop(publication);
        // A started fixture is one whose actor has accepted presentation, not
        // merely one whose producer filled the old publication floor.
        self.session.playlist_published.store(true, Relaxed);
        self.session.control.mark_startup_presented_for_test().await;
    }

    /// Publish a producer-less session under `session_id`, serving whatever
    /// files the caller writes into `dir`.
    pub async fn publish(dir: &std::path::Path, session_id: &str) -> Self {
        Self::publish_with_takeover(dir, session_id, None, false, false).await
    }

    /// C06 pressure proof needs a published session without an OS descendant:
    /// its bounded test-process parent may kill it on failure. Ordinary
    /// producer-less fixtures still retain their historical idle stand-in.
    #[cfg(feature = "test-support")]
    pub async fn publish_without_process(dir: &std::path::Path, session_id: &str) -> Self {
        let fixture = Self::publish_with_takeover_and_state_root(
            dir,
            dir,
            session_id,
            None,
            false,
            false,
            DeliveryFixtureKind::ProcessFree,
        )
        .await;
        assert!(
            fixture.session.child.lock().await.is_none(),
            "process-free fixture"
        );
        fixture
    }

    pub async fn publish_actor_managed(dir: &std::path::Path, session_id: &str) -> Self {
        Self::publish_with_takeover(dir, session_id, None, false, true).await
    }

    #[cfg(feature = "test-support")]
    pub async fn publish_copy_actor_managed(dir: &std::path::Path, session_id: &str) -> Self {
        Self::publish_with_takeover(dir, session_id, None, true, true).await
    }

    #[cfg(feature = "test-support")]
    pub async fn publish_native_split_actor_managed(
        dir: &std::path::Path,
        session_id: &str,
    ) -> (Self, crate::copyseg::NativeSplitInitIds) {
        let fixture = Self::publish_with_takeover_and_state_root(
            dir,
            dir,
            session_id,
            None,
            true,
            true,
            DeliveryFixtureKind::NativeSplit,
        )
        .await;
        fixture.mark_started().await;
        let ids = fixture
            .session
            .native_split
            .as_ref()
            .expect("split fixture")
            .seed_for_http_test(13);
        let mut raw = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n".to_owned();
        use std::fmt::Write as _;
        for index in 0..12 {
            let _ = writeln!(raw, "#EXTINF:4.0,\nseg{index:05}.m4s");
        }
        fixture
            .session
            .publication
            .lock()
            .await
            .served
            .as_mut()
            .expect("split served window")
            .raw = Arc::from(raw.into_bytes());
        (fixture, ids)
    }

    #[cfg(feature = "test-support")]
    pub async fn publish_writer_native_split_actor_managed(
        dir: &std::path::Path,
        session_id: &str,
        subtitles: Vec<plurx_core::domain::DownloadedSubtitle>,
    ) -> (Self, crate::copyseg::NativeSplitInitIds) {
        let fixture = Self::publish_with_takeover_and_state_root(
            dir,
            dir,
            session_id,
            None,
            true,
            true,
            DeliveryFixtureKind::WriterNativeSplit(subtitles),
        )
        .await;
        let ids = crate::copyseg::write_native_fel_opening_for_http_test(
            dir,
            Arc::clone(
                fixture
                    .session
                    .native_split
                    .as_ref()
                    .expect("split fixture"),
            ),
        )
        .await;
        fixture.mark_started().await;
        let raw = tokio::fs::read(dir.join("index.m3u8"))
            .await
            .expect("writer playlist");
        let mut publication = fixture.session.publication.lock().await;
        let served = publication.served.as_mut().expect("split served window");
        served.raw = Arc::from(raw);
        served.last_segment = 0;
        drop(publication);
        (fixture, ids)
    }

    #[cfg(feature = "test-support")]
    pub async fn publish_takeover(
        dir: &std::path::Path,
        session_id: &str,
        incarnation_id: &str,
        owner_epoch: i64,
    ) -> Self {
        Self::publish_with_takeover(
            dir,
            session_id,
            Some(SessionTakeoverStart {
                provisional_session_id: session_id.to_owned(),
                incarnation_id: incarnation_id.to_owned(),
                origin_base_ms: 0,
                frontier_offset_ms: 0,
                media_sequence: owner_epoch
                    .saturating_mul(crate::media_sessions::TAKEOVER_SEQUENCE_STRIDE),
                discontinuity_sequence: owner_epoch.saturating_sub(1),
                owner_epoch,
                predecessor_node_id: None,
            }),
            false,
            false,
        )
        .await
    }

    pub async fn publish_with_separate_state_root(
        session_dir: &std::path::Path,
        state_root: &std::path::Path,
        session_id: &str,
    ) -> Self {
        Self::publish_with_takeover_and_state_root(
            session_dir,
            state_root,
            session_id,
            None,
            false,
            false,
            DeliveryFixtureKind::Hooked,
        )
        .await
    }

    async fn publish_with_takeover(
        dir: &std::path::Path,
        session_id: &str,
        takeover: Option<SessionTakeoverStart>,
        copy: bool,
        actor_managed: bool,
    ) -> Self {
        Self::publish_with_takeover_and_state_root(
            dir,
            dir,
            session_id,
            takeover,
            copy,
            actor_managed,
            DeliveryFixtureKind::Hooked,
        )
        .await
    }

    /// [`Self::publish`], with the state built by
    /// the daemon host's unhooked constructor. Every HLS route point reads
    /// the no-op production installs.
    #[cfg(feature = "test-support")]
    pub async fn publish_unhooked(dir: &std::path::Path, session_id: &str) -> Self {
        Self::publish_with_takeover_and_state_root(
            dir,
            dir,
            session_id,
            None,
            false,
            false,
            DeliveryFixtureKind::Unhooked,
        )
        .await
    }

    /// An actor-managed transcode generation that owns a durable route the
    /// way a started one does: it names the route's incarnation at the first
    /// owner epoch and retires through its manager. Its prepublication executor runs
    /// only once [`Self::spawn_prepublication_executor`] starts it.
    #[cfg(feature = "test-support")]
    pub async fn publish_actor_managed_route_owner(
        dir: &std::path::Path,
        session_id: &str,
        recovery: SessionRecoveryIdentity,
    ) -> Self {
        Self::publish_fixture(
            dir,
            dir,
            session_id,
            None,
            false,
            true,
            DeliveryFixtureKind::Hooked,
            Some(recovery),
        )
        .await
    }

    /// Start the real prepublication executor on this fixture's registration.
    /// It acts once the returned sender is sent on, the manager publication
    /// a real start signals.
    #[cfg(feature = "test-support")]
    pub fn spawn_prepublication_executor(
        &mut self,
        session_id: &str,
    ) -> tokio::sync::oneshot::Sender<()> {
        let registration = self
            ._executor_registration
            .take()
            .expect("an actor-managed fixture holds its executor registration");
        let (activation, manager_publication) = tokio::sync::oneshot::channel();
        spawn_prepublication_executor_owner(
            &self.session,
            registration,
            manager_publication,
            None,
            session_id.to_owned(),
        );
        activation
    }

    /// The fixture's actor, for a test that drives its decisions.
    #[cfg(feature = "test-support")]
    pub fn control(&self) -> &crate::playback_control::RollingControlHandle {
        &self.session.control
    }

    async fn publish_with_takeover_and_state_root(
        session_dir: &std::path::Path,
        state_root: &std::path::Path,
        session_id: &str,
        takeover: Option<SessionTakeoverStart>,
        copy: bool,
        actor_managed: bool,
        fixture_kind: DeliveryFixtureKind,
    ) -> Self {
        Self::publish_fixture(
            session_dir,
            state_root,
            session_id,
            takeover,
            copy,
            actor_managed,
            fixture_kind,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn publish_fixture(
        session_dir: &std::path::Path,
        state_root: &std::path::Path,
        session_id: &str,
        takeover: Option<SessionTakeoverStart>,
        copy: bool,
        actor_managed: bool,
        fixture_kind: DeliveryFixtureKind,
        route_owner: Option<SessionRecoveryIdentity>,
    ) -> Self {
        use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
        use plurx_core::store::SqliteStore;

        #[cfg(feature = "test-support")]
        let mut fixture_kind = fixture_kind;
        #[cfg(not(feature = "test-support"))]
        let DeliveryFixtureKind::Hooked = fixture_kind;

        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Heat".into(),
                year: Some(1995),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        // Consumers of stored subtitles bind a live source inode. Give this
        // shared HTTP fixture a real file instead of a synthetic /media path.
        let source = session_dir.join(format!("fixture-source-{}.mkv", uuid::Uuid::new_v4()));
        std::fs::write(&source, b"fixture source").expect("fixture source");
        let metadata = std::fs::metadata(&source).expect("fixture source metadata");
        let stamp = crate::fragment_index_cluster::source_stamp(&metadata);
        let file_id = store
            .upsert_file(
                item,
                source.to_str().expect("fixture source path"),
                stamp.size as i64,
                stamp.mtime,
                &ProbeResult {
                    duration_ms: Some(6_000_000),
                    #[cfg(feature = "test-support")]
                    video_codec: matches!(fixture_kind, DeliveryFixtureKind::WriterNativeSplit(_))
                        .then(|| "hevc".into()),
                    #[cfg(feature = "test-support")]
                    raw_json: matches!(&fixture_kind, DeliveryFixtureKind::WriterNativeSplit(tracks) if !tracks.is_empty())
                        .then(|| r#"{"streams":[]}"#.into()),
                    ..ProbeResult::default()
                },
            )
            .await
            .expect("file");
        #[cfg(feature = "test-support")]
        if let DeliveryFixtureKind::WriterNativeSplit(subtitles) = &mut fixture_kind {
            for track in subtitles {
                track.source_size = stamp.size as i64;
                track.source_mtime = stamp.mtime;
                assert!(
                    store
                        .add_downloaded_subtitle(file_id, track)
                        .await
                        .expect("seed stored subtitle before freezing the writer presentation"),
                    "Store declined fixture subtitle {}",
                    track.stable_id()
                );
            }
        }

        let (control, mut executor_registration) = if actor_managed {
            let (control, registration) = if copy {
                crate::playback_control::RollingControlHandle::spawn_prepublication_producer_for_test(
                    "test-copy-start",
                )
            } else {
                crate::playback_control::RollingControlHandle::spawn_prepublication_transcode_for_test(
                    "test-transcode-start",
                )
            };
            (control, Some(registration))
        } else {
            (
                crate::playback_control::RollingControlHandle::spawn_for_test("test-start"),
                None,
            )
        };
        #[cfg(feature = "test-support")]
        let (spawn_idle_child, unhooked) = (
            !matches!(fixture_kind, DeliveryFixtureKind::ProcessFree),
            matches!(fixture_kind, DeliveryFixtureKind::Unhooked),
        );
        #[cfg(not(feature = "test-support"))]
        let (spawn_idle_child, unhooked) = (true, false);
        let mut raw_session =
            test_session_with_optional_child(session_dir.to_path_buf(), control, spawn_idle_child);
        raw_session.takeover = takeover;
        #[cfg(feature = "test-support")]
        {
            raw_session.native_split = match fixture_kind {
                DeliveryFixtureKind::NativeSplit => {
                    Some(Arc::new(crate::copyseg::NativeSplitInventory::default()))
                }
                DeliveryFixtureKind::WriterNativeSplit(_) => Some(Arc::new(
                    crate::copyseg::NativeSplitInventory::with_budget(0, u64::MAX)
                        .with_writer_layout(),
                )),
                _ => None,
            };
        }
        raw_session.file_id = file_id;
        if copy {
            raw_session.kind = SessionKind::Copy {
                aac: true,
                preserve_dolby_vision: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            };
            raw_session.method = crate::delivery::Method::HlsCopy;
            raw_session.encoder_label = Mutex::new("copy");
        }
        let frozen_file = store
            .get_file(file_id)
            .await
            .expect("fixture file lookup")
            .expect("fixture file");
        let codecs = "avc1.640034,mp4a.40.2";
        #[cfg(feature = "test-support")]
        let codecs = match fixture_kind {
            DeliveryFixtureKind::NativeSplit | DeliveryFixtureKind::WriterNativeSplit(_) => {
                "hvc1.2.4.L153.B0,mp4a.40.2"
            }
            _ => codecs,
        };
        raw_session.frozen_presentation = Some(FrozenHlsPresentation::new(
            frozen_file,
            HlsContext {
                codec_facts: None,
                bandwidth: None,
                file_id,
                start_seconds: 0.0,
                media_origin_seconds: 0.0,
                film_zero_seconds: 0,
                codecs: codecs.into(),
                supplemental_codecs: None,
                frame_rate: None,
            },
            &raw_session.kind,
        ));
        if let Some(registration) = executor_registration.as_mut() {
            registration
                .register()
                .await
                .expect("register actor-managed fixture executor");
            let presentation_contract = raw_session
                .frozen_presentation
                .as_ref()
                .expect("fixture presentation")
                .contract_fingerprint
                .clone();
            raw_session
                .control
                .bind_response_publication_contract(
                    presentation_contract.clone(),
                    Arc::clone(&raw_session.failed),
                )
                .await
                .expect("bind actor-managed fixture response contract");
            let policy = if copy {
                crate::playback_control::InitialProducerPolicy::copy_immediate(
                    presentation_contract,
                    PROGRESS_STALL,
                )
            } else {
                crate::playback_control::InitialProducerPolicy::software(
                    presentation_contract,
                    PROGRESS_STALL,
                )
            };
            let attempt = raw_session
                .control
                .begin_initial_producer_attempt(policy)
                .await
                .expect("admit actor-managed fixture producer");
            raw_session.bind_retry_compatibility_attempt(attempt).await;
            raw_session.actor_managed_response_publication = true;
            raw_session.actor_managed_prepublication_process = true;
            raw_session
                .actor_prepublication_producer
                .store(true, Release);
        }
        let state = S::new_hls_delivery_host(
            Arc::clone(&store),
            crate::dirs::Dirs {
                artwork: state_root.join("artwork"),
                transcode: state_root.join("transcode"),
                cache: state_root.join("cache"),
                subs: state_root.join("subs"),
                runtime_cache: state_root.join("runtime"),
                renditions: state_root.join("renditions"),
            },
            unhooked,
        );
        // On Linux a non-cached rolling session without scratch is, by
        // construction, a selected core copy that owns `core_copy`; publication
        // and retirement branch on exactly that. This fixture is an ordinary
        // rolling session, so it holds the scratch admission one always does,
        // from its own manager's ledger.
        #[cfg(target_os = "linux")]
        {
            raw_session.scratch = Some(
                state
                    .transcode()
                    .scratch_ledger
                    .reserve(0, super::HLS_SCRATCH_MAX_BYTES_DEFAULT)
                    .expect("fixture scratch admission")
                    .bound_to(session_id, 0),
            );
        }
        if let Some(recovery) = route_owner {
            raw_session.recovery = Some(recovery);
            raw_session.retirement_context = Some(state.transcode().rolling_retirement_context());
        }
        let session = Arc::new(raw_session);
        state
            .transcode()
            .register_session_for_test(session_id, Arc::clone(&session))
            .await;
        Self {
            store,
            state,
            session,
            _executor_registration: executor_registration,
        }
    }

    #[cfg(feature = "test-support")]
    pub async fn hold_actor_managed_producer(&self) {
        let attempt = self.session.control.current_producer_attempt();
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            self.session
                .control
                .request_producer_flow_before(attempt, true, deadline)
                .await,
            crate::playback_control::ProducerFlowIntentionOutcome::Issue { hold: true, .. }
        ));
        {
            let transition = self.session.control.lock_producer_transition();
            assert!(self
                .session
                .control
                .reserve_producer_flow_applied(&transition, attempt));
            self.session
                .control
                .finish_producer_flow_applied(&transition, attempt, true, true);
        }
        tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if self
                    .session
                    .control
                    .snapshot()
                    .await
                    .is_some_and(|snapshot| snapshot.producer_control.physical_flow == "held")
                {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actor applies fixture hold");
    }

    /// What this session's delivery meter has recorded — the figure behind
    /// `delivered_bps` in status and in every playback event.
    #[cfg(feature = "test-support")]
    pub fn delivered_bytes(&self) -> i64 {
        self.session.delivery.total_bytes()
    }

    /// Seed one closed delivery-rate window without making an HTTP test sleep
    /// for the meter's 1.5-second minimum.
    #[cfg(feature = "test-support")]
    pub fn set_delivered_bps_for_test(&self, bits_per_second: i64) {
        self.session.delivery.idle_for_test(2_000);
        self.session
            .delivery
            .note(u64::try_from(bits_per_second / 4).unwrap_or_default());
    }

    #[cfg(feature = "test-support")]
    pub fn file_id(&self) -> i64 {
        self.session.file_id
    }

    #[cfg(feature = "test-support")]
    pub async fn last_renewal_kind(&self) -> &'static str {
        self.session
            .control
            .snapshot()
            .await
            .expect("fixture control actor")
            .last_renewal_kind
    }

    #[cfg(feature = "test-support")]
    pub async fn actor_snapshot(&self) -> crate::playback_control::RollingLeaseSnapshot {
        self.session
            .control
            .snapshot()
            .await
            .expect("fixture control actor")
    }

    #[cfg(feature = "test-support")]
    pub fn fetched_segment(&self) -> i64 {
        self.session.high_segment.load(Relaxed)
    }

    #[cfg(feature = "test-support")]
    pub async fn actor_delivery(&self) -> crate::playback_control::RollingDeliverySnapshot {
        self.session
            .control
            .snapshot()
            .await
            .expect("fixture control actor")
            .delivery
    }

    #[cfg(feature = "test-support")]
    pub async fn wait_for_delivery_projection(
        &self,
        expected_kind: &'static str,
        expected_fetched_segment: Option<i64>,
    ) -> crate::playback_control::RollingDeliverySnapshot {
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                let snapshot = self
                    .session
                    .control
                    .snapshot()
                    .await
                    .expect("fixture control actor");
                if snapshot.last_renewal_kind == expected_kind
                    && snapshot.delivery.fetched_segment == expected_fetched_segment
                {
                    return snapshot.delivery;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("detached response completion reached the control actor")
    }

    #[cfg(feature = "test-support")]
    pub async fn refresh_frozen_presentation_from_store(&mut self, session_id: &str) {
        let file = self
            .store
            .get_file(self.session.file_id)
            .await
            .expect("fixture file lookup")
            .expect("fixture file");
        self.edit_frozen_presentation(session_id, |frozen, _| *frozen = file)
            .await;
    }

    /// Replace the frozen file and codec context a session was published with.
    #[cfg(feature = "test-support")]
    pub async fn edit_frozen_presentation(
        &mut self,
        session_id: &str,
        edit: impl FnOnce(&mut plurx_core::domain::MediaFile, &mut HlsContext),
    ) {
        let registered = self
            .state
            .transcode()
            .sessions
            .lock()
            .await
            .remove(session_id)
            .expect("registered fixture session");
        assert!(Arc::ptr_eq(&registered, &self.session));
        drop(registered);

        let session = Arc::get_mut(&mut self.session)
            .expect("fixture owns the only session reference while rebuilding presentation");
        let frozen = session
            .frozen_presentation
            .as_ref()
            .expect("frozen fixture presentation");
        let (mut file, mut context) = (frozen.file.clone(), frozen.context.clone());
        edit(&mut file, &mut context);
        session.frozen_presentation =
            Some(FrozenHlsPresentation::new(file, context, &session.kind));
        self.state
            .transcode()
            .register_session_for_test(session_id, Arc::clone(&self.session))
            .await;
    }

    #[cfg(feature = "test-support")]
    pub async fn begin_producer_attempt(
        &self,
    ) -> Result<u64, crate::playback_control::ProducerAttemptRejection> {
        let producer_attempt = self.session.control.begin_producer_attempt().await?;
        self.session
            .reset_compatibility_delivery(producer_attempt)
            .await;
        Ok(producer_attempt)
    }

    #[cfg(feature = "test-support")]
    pub async fn hold_child_transition(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.session.child_transition.lock().await
    }

    #[cfg(feature = "test-support")]
    pub fn pause_response_projection(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.session
            .test_hooks()
            .media_committed
            .arm("media_committed")
    }

    #[cfg(feature = "test-support")]
    pub fn pause_playlist_publication(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.session
            .test_hooks()
            .playlist_publication
            .arm("playlist_publication")
    }

    #[cfg(feature = "test-support")]
    pub fn pause_control_after_acceptance(&self) -> Arc<crate::seam_hooks::AsyncPause> {
        self.session
            .test_hooks()
            .control_applied
            .arm("control_applied")
    }

    #[cfg(feature = "test-support")]
    pub fn worker_retirement_debug(&self, session_id: &str) -> String {
        format!(
            "registered={:?} retired={} cleanup_started={} cleanup_finished={} child_present={:?} child_transition_available={}",
            self.state.transcode().sessions.try_lock().ok().map(|sessions| sessions.contains_key(session_id)),
            self.session.control.is_retired(),
            self.session.retirement_cleanup_started.load(Relaxed),
            self.session.retirement_cleanup_finished.load(Relaxed),
            self.session.child.try_lock().ok().map(|child| child.is_some()),
            self.session.child_transition.try_lock().is_ok(),
        )
    }

    #[cfg(feature = "test-support")]
    pub async fn worker_is_registered(&self, session_id: &str) -> bool {
        self.state
            .transcode()
            .sessions
            .lock()
            .await
            .contains_key(session_id)
    }

    #[cfg(feature = "test-support")]
    pub async fn reaper_pass_keeps_worker(&self, session_id: &str) -> bool {
        let Some(session) = self
            .state
            .transcode()
            .sessions
            .lock()
            .await
            .get(session_id)
            .cloned()
        else {
            return false;
        };
        matches!(
            self.state
                .transcode()
                .session_reap_verdict(session_id.to_owned(), session)
                .await,
            SessionReapVerdict::Live(_, _)
        )
    }

    /// Every `segment_delivery_*` row recorded so far, once at least `want` of
    /// them have landed. Telemetry is written off the request path.
    #[cfg(feature = "test-support")]
    pub async fn delivery_events(&self, want: usize) -> Vec<PlaybackEvent> {
        tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                let events: Vec<_> = self
                    .store
                    .playback_events(&plurx_core::domain::PlaybackEventQuery {
                        since_ms: None,
                        event: None,
                        limit: 50,
                        ..Default::default()
                    })
                    .await
                    .expect("delivery telemetry query")
                    .into_iter()
                    .filter(|event| event.event.starts_with("segment_delivery_"))
                    .collect();
                if events.len() >= want {
                    return events;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("delivery telemetry persisted")
    }

    /// The same read, after giving any pending telemetry a chance to land —
    /// for asserting that a path recorded *nothing*.
    #[cfg(feature = "test-support")]
    pub async fn settle(&self) -> Vec<PlaybackEvent> {
        tokio::time::sleep(Duration::from_millis(250)).await;
        self.store
            .playback_events(&plurx_core::domain::PlaybackEventQuery {
                since_ms: None,
                event: None,
                limit: 50,
                ..Default::default()
            })
            .await
            .expect("delivery telemetry query")
            .into_iter()
            .filter(|event| event.event.starts_with("segment_delivery_"))
            .collect()
    }
}

impl TranscodeManager {
    /// A producer-less muxed rolling session with the speaker-sidecar facts a
    /// real start records: its file, selected soundtrack, achieved origin and
    /// (when pinned) the create's source version.
    pub async fn install_speaker_atmos_test_session(
        &self,
        session_id: &str,
        file_id: i64,
        audio_index: Option<i64>,
        (origin_seconds, origin_exact): (f64, bool),
        pin: Option<&str>,
        dir: PathBuf,
    ) {
        let mut session = test_session_with_optional_child(
            dir,
            crate::playback_control::RollingControlHandle::spawn_for_test("speaker-atmos"),
            false,
        );
        session.file_id = file_id;
        session.source_audio_index = audio_index;
        session.media_origin_seconds = origin_seconds;
        session.media_origin_exact = origin_exact;
        if let Some(pin) = pin {
            session
                .speaker_atmos_source
                .set(pin.to_owned())
                .expect("fresh pin");
        }
        self.sessions
            .lock()
            .await
            .insert(session_id.to_owned(), Arc::new(session));
    }
}

/// A session with no encoder behind it, for exercising the index, the
/// retention window and the pruner without spawning ffmpeg. The child is a
/// real (idle) process because `Session` owns one; nothing here signals it.
#[cfg(test)]
pub(super) fn test_session(dir: PathBuf) -> Session {
    test_session_with_control(
        dir,
        crate::playback_control::RollingControlHandle::spawn_for_test("test-start"),
    )
}

#[cfg(test)]
fn test_session_with_control(
    dir: PathBuf,
    control: crate::playback_control::RollingControlHandle,
) -> Session {
    test_session_with_optional_child(dir, control, true)
}

pub(super) fn test_session_with_optional_child(
    dir: PathBuf,
    control: crate::playback_control::RollingControlHandle,
    stand_in_child: bool,
) -> Session {
    let child = stand_in_child.then(|| {
        let mut command = tokio::process::Command::new("sleep");
        #[cfg(unix)]
        command.process_group(0);
        #[allow(clippy::disallowed_methods)] // AttemptChild owns this fixture process.
        let child = command
            .arg("30")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .expect("spawn placeholder child");
        AttemptChild::new(0, child, control.clone(), None)
    });
    Session {
        #[cfg(target_os = "linux")]
        playback_lane: std::sync::Mutex::new(None),
        audio_delivery: None,
        source_audio_index: None,
        speaker_atmos_source: std::sync::OnceLock::new(),
        media_origin_exact: true,
        picture_lead_ms: 0,
        muxer_picture_lead_ms: std::sync::OnceLock::new(),
        dir,
        recovery: None,
        response_incarnation: uuid::Uuid::new_v4(),
        frozen_presentation: None,
        hdr10plus_outcome: std::sync::Mutex::new(None),
        fallback_analysis_interest: std::sync::Mutex::new(None),
        source_request: None,
        rolling_provenance: None,
        rolling_collection: None,
        rolling_artifact: None,
        copy_output_measurement: std::sync::Mutex::new(None),
        copy_reader_task: Mutex::new(CopyReaderTask::default()),
        #[cfg(target_os = "linux")]
        core_copy: Mutex::new(None),
        #[cfg(target_os = "linux")]
        core_copy_close: Mutex::new(None),
        #[cfg(target_os = "linux")]
        core_copy_quota: std::sync::Mutex::new(None),
        #[cfg(target_os = "linux")]
        core_copy_refresh_gate: Mutex::new(()),
        selected_core_copy: false,
        actor_managed_response_publication: false,
        actor_managed_prepublication_process: false,
        actor_prepublication_producer: Arc::new(AtomicBool::new(false)),
        response_publication_transition: Mutex::new(()),
        first_media_handoff_applied: AtomicBool::new(false),
        first_media_handoff_notify: tokio::sync::Notify::new(),
        prepublication_cleanup_active: AtomicBool::new(false),
        retirement_cleanup_started: AtomicBool::new(false),
        retirement_cleanup_finished: AtomicBool::new(false),
        retirement_settlement: std::sync::Mutex::new(None),
        scratch_cleanup_started: AtomicBool::new(false),
        retirement_context: None,
        cache_integrity_cleanup_started: AtomicBool::new(false),
        child: Mutex::new(child),
        child_transition: Mutex::new(()),
        replacing_child: AtomicBool::new(false),
        terminal_response_pending: Arc::new(AtomicBool::new(false)),
        terminal_control: std::sync::Mutex::new(None),
        hooks: crate::seam_hooks::HookSlot::new(&NoopSessionHooks),
        cached: false,
        _cache_reader: None,
        subtitle_handle: None,
        #[cfg(windows)]
        source_handle: None,
        #[cfg(windows)]
        output_handle: None,
        cache_manifest: None,
        cache_location: None,
        control,
        // Historical flow/retention controls explicitly retain the old cushion.
        // Production and new startup regressions bind the short phase below.
        publication: Mutex::new(RollingPublicationClock::historical_control_for_test()),
        native_split: None,
        publication_worker_started: AtomicBool::new(false),
        flow_worker_started: AtomicBool::new(false),
        client: std::sync::OnceLock::new(),
        file_id: 1,
        item_id: 1,
        item_title: "T".into(),
        user_name: "paul".into(),
        supersession_user: serde_json::json!(["username", "paul"]).to_string(),
        playback_id: "pb-test".into(),
        // The steppable shape: server-chosen height, and a kind that agrees
        // with `method` and `target_height` below. A stall reopen bound to
        // this session may move it down the ladder, so a test that wants the
        // sticky case has to say so by overriding `automatic`.
        automatic: true,
        kind: SessionKind::Transcode { height: 720 },
        method: crate::delivery::Method::Transcode,
        start_seconds: 0.0,
        media_origin_seconds: 0.0,
        grade: OutputGrade::Sdr,
        target_height: 720,
        tone_map_peak_nits: None,
        tone_map_peak_source: None,
        tone_mapped: false,
        encoder_label: Mutex::new("test"),
        started_unix: 0,
        failed: Arc::new(AtomicBool::new(false)),
        failure: std::sync::Mutex::new(None),
        playlist_published: AtomicBool::new(false),
        high_segment: Arc::new(AtomicI64::new(-1)),
        compatibility_attempt: Arc::new(std::sync::Mutex::new(0)),
        fetched_end_ms: Arc::new(AtomicI64::new(0)),
        segments: Mutex::new(SegmentIndex::default()),
        ahead_bytes: AtomicI64::new(0),
        live_bytes: Arc::new(AtomicI64::new(0)),
        scratch: None,
        retired_release: Arc::new(RetiredRelease::new()),
        scratch_envelope: 0,
        upload: None,
        retention_garbage_bytes: Arc::new(AtomicI64::new(0)),
        retention_cleanup_queue: Arc::new(std::sync::Mutex::new(Vec::new())),
        retention_cleanup_active: Arc::new(AtomicBool::new(false)),
        progress: Arc::new(Progress::new()),
        class: std::sync::Mutex::new(String::new()),
        hw_slot: std::sync::Mutex::new(None),
        sw_permit: std::sync::Mutex::new(None),
        sw_delta_permit: std::sync::Mutex::new(None),
        delivery: Meter::new(),
        http_waits: HttpWaitLedger::default(),
        readrate: 0.0,
        suspended: AtomicBool::new(false),
        suspended_at: Mutex::new(None),
        suspend_count: AtomicU64::new(0),
        placed_by: std::sync::OnceLock::new(),
        takeover: None,
        first_slide_logged: AtomicBool::new(false),
    }
}

/// Fail in terms of the dependency that is actually missing.
///
/// Several tests here and in [`crate::http`] drive the real spawn path. They
/// don't need ffmpeg to *succeed* — the fixtures are placeholder bytes, so it
/// always exits with an error — they need it to *start*, because what they
/// assert on is the session bookkeeping that only exists once there is a child
/// process to track. Absent ffmpeg that arrives as `No such file or directory
/// (os error 2)` under twenty frames of tokio, or, having been through the HTTP
/// layer first, as nothing more informative than `left: 500, right: 200`.
///
/// plurxd shells out to ffmpeg at runtime, so this is a dependency to install
/// rather than a test to skip: skipping would let CI report green on the
/// transcode paths without having run any of them.
pub fn require_ffmpeg() {
    let bin = ffmpeg_bin();
    #[allow(clippy::disallowed_methods)] // This test prerequisite probe waits for ffmpeg to exit.
    let probe = std::process::Command::new(&bin)
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    if let Err(err) = probe {
        panic!(
            "this test needs ffmpeg, and running `{bin}` failed: {err}\n\
             install it (`apt-get install ffmpeg`, `brew install ffmpeg`) or point \
             PLURX_FFMPEG at a build — plurxd requires it at runtime too"
        );
    }
}

#[cfg(feature = "test-support")]
pub async fn assert_reap_loop_retirement_for_test<S: HlsDeliveryFixtureHost>(
    root: &std::path::Path,
    #[cfg(target_os = "linux")] source_start_compactor: impl FnOnce(&S) -> Box<dyn Fn() + Send + Sync>,
) {
    let session_dir = root.join("session");
    tokio::fs::create_dir(&session_dir)
        .await
        .expect("create empty session scratch");
    let session_id = uuid::Uuid::new_v4().to_string();
    let fixture = HlsDeliveryFixture::<S>::publish_with_separate_state_root(
        &session_dir,
        &root.join("state"),
        &session_id,
    )
    .await;
    // Model a caller disappearing after the actor committed explicit
    // retirement but before it entered manager teardown. The actor-level
    // regression drops the actual oneshot reply; this exercises the real
    // repair loop that must recover the committed fence.
    fixture.session.control.end().await.expect("end verdict");
    assert!(fixture.session.control.is_retired());
    assert!(!fixture
        .state
        .transcode()
        .renewable_session_ids()
        .await
        .contains(&session_id));

    #[cfg(target_os = "linux")]
    let compacted = Arc::new(tokio::sync::Notify::new());
    #[cfg(target_os = "linux")]
    let compact_source_starts = {
        let compact = source_start_compactor(&fixture.state);
        let compacted = Arc::clone(&compacted);
        Box::new(move || {
            compact();
            compacted.notify_one();
        })
    };
    let reaper = tokio::spawn(Arc::clone(fixture.state.transcode()).reap_loop(
        #[cfg(target_os = "linux")]
        compact_source_starts,
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        #[cfg(target_os = "linux")]
        compacted.notified().await;
        loop {
            let map_gone = !fixture
                .state
                .transcode()
                .sessions
                .lock()
                .await
                .contains_key(&session_id);
            let child_exited = {
                let mut child = fixture.session.child.lock().await;
                child.as_mut().is_none_or(|child| {
                    child
                        .try_wait()
                        .expect("placeholder child status")
                        .is_some()
                })
            };
            let scratch_gone = tokio::fs::metadata(&fixture.session.dir).await.is_err();
            if map_gone && child_exited && scratch_gone {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("repair loop must finish compaction, map, child, and scratch teardown");

    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if let Some(event) = fixture
                .store
                .playback_events(&plurx_core::domain::PlaybackEventQuery {
                    event: Some("session_end".to_owned()),
                    limit: 20,
                    ..plurx_core::domain::PlaybackEventQuery::default()
                })
                .await
                .expect("playback events")
                .into_iter()
                .find(|event| event.reason.as_deref() == Some("retired_recovery"))
            {
                break event;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("retired recovery event persisted");
    assert_eq!(
        event.session_id.as_deref(),
        Some(session_log_id(&session_id).as_str())
    );
    reaper.abort();
    assert!(matches!(reaper.await, Err(error) if error.is_cancelled()));
}
