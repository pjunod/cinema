//! A local range's custody, pressure, lifetime and reaping.
//!
//! The trace test compares what the source domain sees of a local range with
//! what it sees today of a rolling local session of the same file and
//! session, at the same points of one playback, against a real store with a
//! real catalogue file. Both sides register through their production path
//! (`SourceInput::open` for the rolling session; `LocalCopyRange::census`,
//! the first half of `LocalCopyRange::start`, for the range). Both sides'
//! source observations come from the one rule, `rolling_source_observation`:
//! the rolling side calls it as `maintenance.rs` does, with the flow's hold
//! (`rolling` each evaluation, `refill` before a resume), and the range's
//! read bank calls it through `observe_control` and `refresh`. The range's
//! committed media is set by hand, because the fixture title is shorter than
//! the low watermark; no generation runs on that side and no rolling session
//! is run.
//!
//! The custody test runs a range's census and primary on the real engine and
//! samples the store between them: one row, registered once, from census to
//! settlement. The drop test drops a running range unsettled. The engine
//! test runs a whole local range and holds its settlement to leaving nothing
//! behind: no custody row, no pressure, no payload, no manifest, no session
//! directory. The panic test unwinds a run task. The reaping test kills
//! ranges of both owners and boots.
use super::*;
use crate::copyrange::reap_range_manifests;

const NODE: &str = "origin-node";
const NAMESPACE: &str = "catalogue";

/// A killed process leaves its ranges' files behind: nothing retired them.
/// The next boot removes them all, payloads with the scratch and manifests
/// with [`reap_range_manifests`], for the shared owner and the local one. A
/// range made after that boot is live, and its files are kept: nothing but
/// its own retirement removes them.
#[tokio::test]
async fn boot_removes_a_killed_ranges_files_and_a_live_ranges_are_kept() {
    let work = crate::test_tempdir().expect("transcode scratch");
    let data = crate::test_tempdir().expect("data directory");
    let observations = data.path().join("copy-ranges").join("observations");
    reap_range_manifests(data.path()).expect("nothing to reap is not an error");
    let local_range = |session: &'static str| {
        let (work, observations) = (work.path().to_owned(), observations.clone());
        async move {
            CopyRangeFiles::create(
                &work,
                &observations,
                NAMESPACE.into(),
                plurx_core::store::analysis_coordination::AnalysisCoordinationSource {
                    file_id: 7,
                    source_size: 4096,
                    source_mtime: 77,
                    origin_node_id: NODE.into(),
                    object_version: "object-version".into(),
                    video_identity: "ab".repeat(32),
                    contract_version: plurx_core::store::FRAGMENT_INDEX_CONTRACT,
                    requested_generation: "normal".into(),
                },
                CopyRangeOwner::Local {
                    session: session.into(),
                    viewer: LocalPlaybackOwner::of(
                        &crate::playback_viewer_demand::PlaybackViewerDemand {
                            principal:
                                plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                                    user_id: 7,
                                },
                            playback_id: "playback-1".into(),
                        },
                    )
                    .expect("a local user's own named playback"),
                },
                uuid::Uuid::new_v4(),
                1,
                plurx_core::segplan::ranges::SourceTimestamp {
                    dts: 0,
                    time_base_num: 1,
                    time_base_den: 90000,
                },
                0,
                "c".repeat(64),
                plurx_core::fmp4::PromotionInputs::default(),
            )
            .await
            .expect("a range's files")
        }
    };
    let populate = |payload: &Path, manifests: &Path| {
        std::fs::write(payload.join("init.mp4"), b"init").expect("a payload file");
        std::fs::write(manifests.join("checkpoint-1-1.json"), b"{}").expect("a manifest");
        std::fs::write(manifests.join("current.json"), b"{}").expect("the pointer");
    };

    // The previous process: a local range through the real storage, and a
    // shared range laid out as the Source owner lays it out (only a Source
    // session makes that owner). Both die unretired.
    let killed_local = local_range("killed-session").await;
    let (killed_local_payload, killed_local_manifests) = (
        killed_local.payload_path.clone(),
        data.path()
            .join("copy-ranges")
            .join("local-observations")
            .join(killed_local.payload_path.file_name().expect("a range")),
    );
    populate(&killed_local_payload, &killed_local_manifests);
    drop(killed_local);
    let range = uuid::Uuid::new_v4().to_string();
    let killed_source_payload = work
        .path()
        .join("source-copy-ranges")
        .join(uuid::Uuid::new_v4().to_string())
        .join(&range);
    let killed_source_manifests = observations.join(&range);
    for directory in [&killed_source_payload, &killed_source_manifests] {
        std::fs::create_dir_all(directory).expect("a Source range's directory");
    }
    populate(&killed_source_payload, &killed_source_manifests);

    // The next boot: the scratch clear, then the manifest reap beside it.
    plurx_core::fs_secure::clear_scratch_blocking(work.path()).expect("the scratch clear");
    reap_range_manifests(data.path()).expect("the reap");
    for gone in [
        &killed_local_payload,
        &killed_local_manifests,
        &killed_source_payload,
        &killed_source_manifests,
    ] {
        assert!(!gone.exists(), "{}", gone.display());
    }
    for owner in ["observations", "local-observations"] {
        assert_eq!(
            std::fs::read_dir(data.path().join("copy-ranges").join(owner))
                .expect("the manifest directory itself stays")
                .count(),
            0,
            "{owner}"
        );
    }

    // This process's range is live: its files are where it put them.
    let mut live = local_range("live-session").await;
    let live_manifests = data
        .path()
        .join("copy-ranges")
        .join("local-observations")
        .join(live.payload_path.file_name().expect("a range"));
    populate(&live.payload_path, &live_manifests);
    assert!(live.payload_path.join("init.mp4").is_file());
    assert!(live_manifests.join("current.json").is_file());
    // Only its own retirement removes them.
    live.retire_payload().await.expect("retirement");
    assert!(!live.payload_path.exists());
    assert!(!live_manifests.exists());
}

mod engine {
    use super::*;
    use plurx_core::store::background_jobs_resources::ForegroundSourceOwner;
    use plurx_core::transcode::CopyVideoOptions;
    use std::time::Duration;

    const SESSION: &str = "local-session-1";

    async fn memory() -> Arc<crate::admission::CopyMemoryPermit> {
        use crate::admission::{CopyMemoryPool, CopyPriority};

        let pool = CopyMemoryPool::with_ceiling(1 << 29, 1 << 29);
        Arc::new(
            pool.acquire(64 << 20, CopyPriority::Live, tokio::time::Instant::now())
                .await
                .expect("local copy memory"),
        )
    }

    fn identity() -> SourceIdentity {
        SourceIdentity {
            node_id: NODE.into(),
            boot_id: uuid::Uuid::new_v4(),
        }
    }

    /// A sqlite store whose catalogue holds `path` as one HEVC file.
    async fn catalogue(path: &Path, duration_ms: i64) -> (Arc<dyn Store>, MediaFile) {
        let store: Arc<dyn Store> =
            Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&plurx_core::domain::NewLibrary {
                name: "Local ranges".to_owned(),
                kind: plurx_core::domain::LibraryKind::Movies,
                paths: Vec::new(),
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&plurx_core::domain::NewItem {
                library_id: library.id,
                kind: plurx_core::domain::ItemKind::Movie,
                parent_id: None,
                title: "A local range".to_owned(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let metadata = std::fs::metadata(path).expect("source metadata");
        let mtime = metadata
            .modified()
            .expect("mtime")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("unix mtime")
            .as_secs() as i64;
        let file_id = store
            .upsert_file(
                item,
                &path.to_string_lossy(),
                metadata.len() as i64,
                mtime,
                &plurx_core::domain::ProbeResult {
                    duration_ms: Some(duration_ms),
                    container: Some("mkv".to_owned()),
                    video_codec: Some("hevc".to_owned()),
                    video_profile: Some("Main".to_owned()),
                    width: Some(640),
                    height: Some(360),
                    bit_depth: Some(8),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        let file = store
            .get_file(file_id)
            .await
            .expect("read file")
            .expect("stored file");
        (store, file)
    }

    /// What identifies a custody row to the source domain. The row's own id,
    /// its incarnation and its producer attempt are per registration.
    #[derive(Debug, PartialEq, Eq)]
    struct OwnerKeys {
        lifetime_id: String,
        node_id: String,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
        source_generation: String,
        policy: ForegroundSourcePolicy,
    }
    impl From<ForegroundSourceOwner> for OwnerKeys {
        fn from(owner: ForegroundSourceOwner) -> Self {
            Self {
                lifetime_id: owner.lifetime_id,
                node_id: owner.node_id,
                file_id: owner.file_id,
                source_size: owner.source_size,
                source_mtime: owner.source_mtime,
                source_generation: owner.source_generation,
                policy: owner.policy,
            }
        }
    }

    /// One point of a trace: the custody rows of the node and what the domain
    /// answers a background reader of the file.
    #[derive(Debug, PartialEq, Eq)]
    struct TracePoint {
        at: &'static str,
        owners: Vec<OwnerKeys>,
        pressure: bool,
    }

    async fn point(store: &Arc<dyn Store>, file: &MediaFile, at: &'static str) -> TracePoint {
        TracePoint {
            at,
            owners: store
                .list_foreground_source_owners(NODE)
                .await
                .expect("custody rows")
                .into_iter()
                .map(|token| token.owner.into())
                .collect(),
            pressure: store
                .foreground_source_pressure(file.id, crate::fragment_index_cluster::unix_ms())
                .await
                .expect("pressure"),
        }
    }

    /// The one bound every wait of these tests runs under. `None` is the bound.
    async fn within<T>(wait: impl std::future::Future<Output = T>) -> Option<T> {
        tokio::time::timeout(Duration::from_secs(120), wait)
            .await
            .ok()
    }

    /// A closed Input releases its custody from its own owner task. Wait for
    /// the row to go, on the signal that task raises.
    async fn released(store: &Arc<dyn Store>) {
        let gone = async {
            loop {
                let changed = crate::source_custody::source_pressure_changed().notified();
                if store
                    .list_foreground_source_owners(NODE)
                    .await
                    .expect("custody rows")
                    .is_empty()
                {
                    return;
                }
                changed.await;
            }
        };
        within(gone)
            .await
            .expect("a closed Input releases its custody");
    }

    fn demand(
        position_ms: i64,
        render_state: crate::playback_control::RenderState,
    ) -> crate::playback_control::PlaybackDemandSnapshot {
        let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Web,
        );
        snapshot.position_ms = position_ms;
        snapshot.buffered_from_ms = Some(position_ms);
        snapshot.buffered_through_ms = position_ms;
        snapshot.playback_rate = 1.0;
        snapshot.render_state = render_state;
        snapshot.seek_target_ms = None;
        snapshot
    }

    /// A local user's own named playback.
    fn local_owner() -> LocalPlaybackOwner {
        LocalPlaybackOwner::of(&crate::playback_viewer_demand::PlaybackViewerDemand {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            playback_id: "playback-1".into(),
        })
        .expect("a local user's own named playback")
    }

    /// What a local VOD session hands a range's start, over temporary roots.
    struct Session {
        store: Arc<dyn Store>,
        file: MediaFile,
        identity: SourceIdentity,
        work: tempfile::TempDir,
        data: tempfile::TempDir,
        cache: tempfile::TempDir,
        observation_root: std::path::PathBuf,
        stop: CancellationToken,
    }
    impl Session {
        async fn on(path: &Path, duration_ms: i64) -> Self {
            let (store, file) = catalogue(path, duration_ms).await;
            let data = crate::test_tempdir().expect("data directory");
            Self {
                store,
                file,
                identity: identity(),
                work: crate::test_tempdir().expect("work directory"),
                observation_root: data.path().join("copy-ranges").join("observations"),
                data,
                cache: crate::test_tempdir().expect("runtime cache"),
                stop: CancellationToken::new(),
            }
        }
        async fn start(&self) -> LocalCopyRangeStart<'_> {
            LocalCopyRangeStart {
                store: Arc::clone(&self.store),
                identity: &self.identity,
                file: Arc::new(self.file.clone()),
                recipe: CopyRecipe {
                    video: plurx_core::transcode::CopyVideoOptions::new(false, false),
                    audio_index: None,
                    transcode_audio: false,
                    audio_delivery: None,
                },
                analysis: None,
                memory: memory().await,
                start_seconds: 0.0,
                session: SESSION,
                owner: local_owner(),
                ledger: Arc::new(SourceRenditionOwners::default()),
                work_dir: self.work.path(),
                observation_root: &self.observation_root,
                runtime_cache: self.cache.path(),
                catalog_namespace: NAMESPACE.into(),
                node_id: NODE,
                deadline: Instant::now() + Duration::from_secs(120),
                stop: &self.stop,
            }
        }
        /// The census half of a start, bounded.
        async fn census(&self, start: &LocalCopyRangeStart<'_>) -> LocalRangeHead {
            within(LocalCopyRange::census(start))
                .await
                .expect("the census ends in 120 s")
                .expect("a local range's census")
        }
        /// The node's custody rows, by owner id and attempt.
        async fn rows(&self) -> Vec<(String, String)> {
            self.store
                .list_foreground_source_owners(NODE)
                .await
                .expect("custody rows")
                .into_iter()
                .map(|token| (token.owner.owner_id, token.owner.producer_attempt))
                .collect()
        }
    }

    /// Close a range's source reads: the bank's own hold, through its custody.
    /// Its generation cannot read past its open until a refill, so it runs for
    /// as long as the test needs it to.
    async fn hold_reads(custody: &SourceCustody) {
        let (low, high) = crate::transcode::rolling_source_watermarks(1.0);
        custody
            .observer()
            .rolling(Some(high), low, high, true, true)
            .await
            .expect("the range's reads are held");
    }

    /// Say this much media is committed from the range's origin.
    async fn bank(range: &LocalCopyRange, committed_ms: u64) {
        let mut files = range.production.files.lock().await;
        files.set_origin(0).expect("the range's origin");
        files.segments = vec![crate::copyrange::storage::StoredCopySegment {
            index: 0,
            name: "segment-0.m4s".into(),
            bytes: 0,
            sha256: String::new(),
            seconds: committed_ms as f64 / 1000.0,
            first_row: 0,
            rows: 0,
        }];
        files.committed_segments = 1;
    }

    /// The files of a range under `session`'s roots.
    async fn range_files(session: &Session, source: &SourceFence) -> CopyRangeFiles {
        CopyRangeFiles::create(
            session.work.path(),
            &session.observation_root,
            NAMESPACE.into(),
            crate::copy_analysis::source_for_copy(
                NAMESPACE,
                &session.file,
                &"ab".repeat(32),
                source.object_version(),
                NODE,
            )
            .expect("a copy source"),
            CopyRangeOwner::Local {
                session: SESSION.into(),
                viewer: local_owner(),
            },
            uuid::Uuid::new_v4(),
            1,
            plurx_core::segplan::ranges::SourceTimestamp {
                dts: 0,
                time_base_num: 1,
                time_base_den: 90000,
            },
            0,
            "c".repeat(64),
            plurx_core::fmp4::PromotionInputs::default(),
        )
        .await
        .expect("the range's files")
    }

    /// The source domain sees a local range as it sees a rolling local session
    /// of the same file today: one custody row with the same keys, and the same
    /// answer to a background reader at every point of the same playback,
    /// including a buffering or paused viewer that is still reporting, which
    /// lifts pressure while the producer is held.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_local_range_charges_the_source_as_a_rolling_local_session_does() {
        use crate::playback_control::{PlaybackDemand, RenderState};
        use crate::transcode::rolling_source_observation;
        plurx_core::testfixtures::require_ffmpeg();
        let session = Session::on(&plurx_core::testfixtures::source("clean-cra"), 12_000).await;
        let (store, file) = (&session.store, &session.file);
        let (low, high) = crate::transcode::rolling_source_watermarks(1.0);
        let margin = 10_000;
        // Media committed ahead of the viewer at each point of the playback.
        let below_high = low + margin;
        let above_high = high + margin;
        let seek_to = (above_high - (low - margin)) as i64;
        let mut paused = demand(seek_to, RenderState::Rendering);
        paused.demand = PlaybackDemand::Hold;
        let mut seeking = demand(0, RenderState::Seeking);
        seeking.seek_target_ms = Some(seek_to);

        // Today: a rolling local session, by the request its start makes and
        // the custody calls its flow evaluation makes, each observation the one
        // `maintenance.rs` computes from its lease and its produced end.
        let manager = crate::transcode::TranscodeManager::new(
            Arc::clone(store),
            session.work.path().join("workers"),
            plurx_core::transcode::EncoderCaps::default(),
            plurx_core::transcode::Pipeline::Cpu,
        )
        .with_source_identity(session.identity.node_id.clone(), session.identity.boot_id);
        let request = manager
            .foreground_source_request(
                file,
                SESSION,
                uuid::Uuid::new_v4(),
                ForegroundSourcePolicy::Rolling,
            )
            .expect("a rolling session's request");
        let input = SourceInput::open(request, "rolling-attempt")
            .await
            .expect("the rolling session's Input");
        let observer = input.observer();
        let evaluate = |demand: &crate::playback_control::PlaybackDemandSnapshot,
                        produced_end_ms: u64,
                        startup_protected: bool,
                        held: bool| {
            let observation = rolling_source_observation(
                Some(demand),
                Some(Duration::ZERO),
                startup_protected,
                0,
                Some(produced_end_ms as i64),
                held,
            );
            let observer = observer.clone();
            async move {
                observer
                    .rolling(
                        observation.lead_ms,
                        observation.low_ms,
                        observation.high_ms,
                        observation.held,
                        observation.fresh,
                    )
                    .await
                    .expect("a flow evaluation's source observation");
            }
        };
        let mut rolling = vec![point(store, file, "opened").await];
        // The producer has read: only a reader known to be idle can be held.
        drop(observer.try_active_read());
        evaluate(&demand(0, RenderState::Rendering), below_high, false, false).await;
        rolling.push(point(store, file, "banked below high").await);
        evaluate(&demand(0, RenderState::Rendering), above_high, false, true).await;
        rolling.push(point(store, file, "held above high").await);
        // A resume refills before its signal and observes after it.
        observer
            .refill()
            .await
            .expect("resumed below the low watermark");
        evaluate(&seeking, above_high, false, false).await;
        rolling.push(point(store, file, "seek ahead").await);
        let ahead = above_high + seek_to as u64;
        evaluate(&demand(seek_to, RenderState::Waiting), ahead, false, true).await;
        rolling.push(point(store, file, "held, viewer buffering").await);
        evaluate(&paused, ahead, false, true).await;
        rolling.push(point(store, file, "held, viewer paused").await);
        evaluate(&paused, ahead, true, true).await;
        rolling.push(point(store, file, "held, startup protected").await);
        input.close_and_wait().await.expect("the Input closes");
        released(store).await;
        rolling.push(point(store, file, "closed").await);

        // The range: its start's own census under its one custody, then the
        // primary Input that takes the custody over, as the start's primary
        // does, and the engine's read bank driven by the session's control.
        let start = session.start().await;
        let head = session.census(&start).await;
        let Ok(custody) = Arc::try_unwrap(head.custody) else {
            panic!("the census joined its Input");
        };
        let input = SourceInput::open_foreground_with_custody(
            custody,
            head.source
                .reopen(file)
                .await
                .expect("an independent descriptor"),
            &file.path,
        )
        .await
        .expect("the range's primary Input");
        let seek_bootstrap = input
            .seal_seek_bootstrap_limit(crate::copyrange::SOURCE_SEEK_BOOTSTRAP_BYTES)
            .expect("a seek bootstrap");
        let range = LocalCopyRange {
            production: CopyRangeProduction::new(
                range_files(&session, &head.source).await,
                input.observer(),
                0,
                (low, high),
                seek_bootstrap,
                crate::copyrange::production::ReadBankRule::Rolling,
                &memory().await,
                None,
            ),
            source: head.source,
            file: Arc::new(file.clone()),
        };
        let mut ranged = vec![point(store, file, "opened").await];
        drop(input.observer().try_active_read());
        bank(&range, below_high).await;
        range
            .observe_control(demand(0, RenderState::Rendering), false)
            .await
            .expect("an accepted control exchange");
        ranged.push(point(store, file, "banked below high").await);
        // More media commits; the session's maintenance re-reads the bank.
        bank(&range, above_high).await;
        range
            .refresh(false)
            .await
            .expect("the session's maintenance");
        ranged.push(point(store, file, "held above high").await);
        range
            .observe_control(seeking, false)
            .await
            .expect("an accepted seek");
        ranged.push(point(store, file, "seek ahead").await);
        bank(&range, ahead).await;
        range
            .observe_control(demand(seek_to, RenderState::Waiting), false)
            .await
            .expect("an accepted exchange of a buffering viewer");
        ranged.push(point(store, file, "held, viewer buffering").await);
        range
            .observe_control(paused, false)
            .await
            .expect("an accepted exchange of a paused viewer");
        ranged.push(point(store, file, "held, viewer paused").await);
        range
            .refresh(true)
            .await
            .expect("the session's maintenance while its startup is protected");
        ranged.push(point(store, file, "held, startup protected").await);
        input.close_and_wait().await.expect("the Input closes");
        released(store).await;
        ranged.push(point(store, file, "closed").await);

        assert_eq!(ranged, rolling);
        // And the trace is the one a playback has: charged once, keyed by the
        // session, pressing on the domain except while held with a viewer whose
        // last report is fresh and whose startup is not protected.
        let keys: Vec<_> = ranged.iter().map(|point| point.owners.len()).collect();
        assert_eq!(keys, [1, 1, 1, 1, 1, 1, 1, 0]);
        let owner = &ranged[0].owners[0];
        assert_eq!(owner.lifetime_id, SESSION);
        assert_eq!(owner.policy, ForegroundSourcePolicy::Rolling);
        assert_eq!(owner.file_id, file.id);
        let pressure: Vec<_> = ranged.iter().map(|point| point.pressure).collect();
        assert_eq!(
            pressure,
            [true, true, false, true, false, false, true, false]
        );
    }

    /// A range registers one custody for its census and its primary: the row
    /// the census reads under is the row the primary generation reads under,
    /// never released and never registered again between them, and its
    /// settlement releases it.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_local_range_reads_its_census_and_primary_under_one_custody() {
        plurx_core::testfixtures::require_ffmpeg();
        let session = Session::on(&plurx_core::testfixtures::source("clean-cra"), 12_000).await;
        let start = session.start().await;
        let head = session.census(&start).await;
        // The census has joined its Input; the custody it read under stays.
        let rows = session.rows().await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].1, "local-copy-range");
        assert!(
            point(&session.store, &session.file, "census")
                .await
                .pressure,
            "a starting range presses as a rolling start does"
        );
        hold_reads(&head.custody).await;
        let range = within(LocalCopyRange::primary(start, head))
            .await
            .expect("the primary starts in 120 s")
            .expect("a local range");
        assert!(range.is_live().await);
        assert_eq!(
            session.rows().await,
            rows,
            "the primary took the census's custody over"
        );
        within(range.settle())
            .await
            .expect("settlement is bounded")
            .expect("a range its session retired settles well");
        released(&session.store).await;
        assert!(session.rows().await.is_empty());
    }

    /// A range its session drops unsettled stops: its run task reaps the child
    /// and closes the Input, which releases the custody. Its files are left for
    /// the next boot.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_dropped_local_range_releases_its_custody_and_leaves_its_files() {
        plurx_core::testfixtures::require_ffmpeg();
        let session = Session::on(&plurx_core::testfixtures::source("clean-cra"), 12_000).await;
        let start = session.start().await;
        let head = session.census(&start).await;
        // Held, the generation could only end by being stopped.
        hold_reads(&head.custody).await;
        let range = within(LocalCopyRange::primary(start, head))
            .await
            .expect("the primary starts in 120 s")
            .expect("a local range");
        assert_eq!(session.rows().await.len(), 1);
        drop(range);
        released(&session.store).await;
        let payload = session.work.path().join("local-copy-ranges").join(SESSION);
        assert_eq!(
            std::fs::read_dir(&payload)
                .expect("the session's payload stays")
                .count(),
            1
        );
        assert_eq!(
            std::fs::read_dir(
                session
                    .data
                    .path()
                    .join("copy-ranges")
                    .join("local-observations")
            )
            .expect("local manifests stay")
            .count(),
            1
        );
    }

    /// A run task that unwinds before it stored an outcome still ends the
    /// range: its settlement returns `copy_range_panicked` instead of waiting
    /// for an outcome no task will store.
    #[tokio::test]
    async fn a_run_task_that_panics_ends_its_range() {
        let directory = crate::test_tempdir().expect("source directory");
        let path = directory.path().join("film.mkv");
        std::fs::write(&path, vec![7u8; 64 * 1024]).expect("source bytes");
        let session = Session::on(&path, 600_000).await;
        let source = crate::fragment_index_cluster::open_source_playback_fence(&session.file, None)
            .await
            .expect("the held source");
        let custody = local_range_source_request(
            &session.identity,
            Arc::clone(&session.store),
            &session.file,
            SESSION,
        )
        .object_version(source.object_version())
        .register("local-copy-range")
        .await
        .expect("the range's custody");
        let input = SourceInput::open_foreground_with_custody(
            custody,
            source.reopen(&session.file).await.expect("a descriptor"),
            &session.file.path,
        )
        .await
        .expect("the range's Input");
        let production = CopyRangeProduction::new(
            range_files(&session, &source).await,
            input.observer(),
            0,
            crate::transcode::rolling_source_watermarks(1.0),
            input
                .seal_seek_bootstrap_limit(crate::copyrange::SOURCE_SEEK_BOOTSTRAP_BYTES)
                .expect("a seek bootstrap"),
            crate::copyrange::production::ReadBankRule::Rolling,
            &memory().await,
            None,
        );
        let task = {
            let production = Arc::clone(&production);
            tokio::spawn(async move {
                let _ended = production.end_on_drop();
                panic!("a run task unwinds");
            })
        };
        assert!(task.await.expect_err("the task panicked").is_panic());
        assert_eq!(
            within(production.wait_stopped())
                .await
                .expect("the range's end is bounded by its task's"),
            Err("copy_range_settlement_unconfirmed".to_owned())
        );
        assert!(!production.is_live());
        input.close_and_wait().await.expect("the Input closes");
        released(&session.store).await;
    }

    /// A whole local range on the real engine, through its real foreground
    /// Inputs: it starts, the session's control, maintenance and rendered report
    /// reach it, and the session's retirement leaves nothing behind, not even
    /// the session's payload directory.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_rolling_session_serves_and_retires_its_local_range() {
        use crate::transcode::{
            attach_test_local_rolling_range, SessionRecoveryIdentity, TranscodeManager,
        };
        use plurx_core::playback_principal::PlaybackPrincipal;
        use plurx_core::transcode::{EncoderCaps, Pipeline};

        plurx_core::testfixtures::require_ffmpeg();
        let fixture = Session::on(&plurx_core::testfixtures::source("closed-gop"), 12_000).await;
        let manager = Arc::new(
            TranscodeManager::new(
                Arc::clone(&fixture.store),
                fixture.work.path().to_owned(),
                EncoderCaps::default(),
                Pipeline::Cpu,
            )
            .with_source_identity(NODE.into(), fixture.identity.boot_id)
            .with_copy_observation_dir(Some(fixture.observation_root.clone())),
        );
        let mut recovery = SessionRecoveryIdentity {
            principal: PlaybackPrincipal::LocalUser { user_id: 0 },
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            recovery_epoch: String::new(),
        };
        assert!(attach_test_local_rolling_range(
            &manager,
            &fixture.file,
            CopyVideoOptions::new(false, false),
            0.0,
            &recovery
        )
        .await
        .expect("a refusal can fall back")
        .is_none());

        recovery.principal = PlaybackPrincipal::LocalUser { user_id: 7 };
        let started = within(attach_test_local_rolling_range(
            &manager,
            &fixture.file,
            CopyVideoOptions::new(false, false),
            0.0,
            &recovery,
        ))
        .await
        .expect("local attachment is bounded")
        .expect("registration")
        .expect("the local range serves");
        assert!(!started.vod);
        let playlist = manager
            .playlist(&started.session_id)
            .await
            .expect("EVENT playlist");
        assert!(playlist.starts_with(b"#EXTM3U"));
        assert!(!advertised(&playlist).is_empty());
        // A B-frame head: its first picture is shown after its first decode
        // time. The session reports that picture and tells hls.js the rest.
        let lead = String::from_utf8(playlist)
            .expect("a text playlist")
            .lines()
            .find_map(|line| {
                line.strip_prefix("#PLURX-PICTURE-LEAD-MS:")?
                    .parse::<i64>()
                    .ok()
            })
            .expect("the playlist names the picture lead");
        assert!((1..=1_000).contains(&lead), "{lead}");
        assert!(
            started.media_origin_seconds.abs() <= 0.025,
            "a head start's first picture is the film's zero: {}",
            started.media_origin_seconds
        );
        let payload = fixture
            .work
            .path()
            .join("local-copy-ranges")
            .join(&started.session_id);
        assert!(payload.is_dir());
        assert!(
            manager
                .stop_session(&started.session_id, "client_released")
                .await
        );
        released(&fixture.store).await;
        assert!(!payload.exists(), "the rolling session retires its range");
    }

    /// A film served without its Dolby Vision layers loses them in a range as
    /// it does in the rolling copy, whose own reader drops them. A range has
    /// no such reader: what it serves would keep them, and differ from what
    /// it measures.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_local_range_strips_the_layers_a_rolling_copy_would_drop() {
        use crate::transcode::{
            attach_test_local_rolling_range, SessionRecoveryIdentity, TranscodeManager,
        };

        plurx_core::testfixtures::require_ffmpeg();
        let title = crate::test_tempdir().expect("title");
        let (vector, path) = (
            title.path().join("vector.mp4"),
            title.path().join("title.mp4"),
        );
        let bytes = plurx_core::testfixtures::synthetic_dv_vector("p7-fel");
        std::fs::write(&vector, bytes).expect("the vector");
        // Without in-band parameter sets: FFmpeg's strip deletes those of an
        // `hvc1` copy after the packet clock counted them, and a range
        // declines such a film for the rolling copy.
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-i"])
            .arg(&vector)
            .args(["-c", "copy", "-tag:v", "hvc1"])
            .args(["-bsf:v", "filter_units=remove_types=32-34"])
            .args(["-movflags", "frag_keyframe+empty_moov+default_base_moof"])
            .arg(&path)
            .status()
            .expect("ffmpeg runs");
        assert!(made.success());
        let source = std::fs::read(&path).expect("the title");
        let mut fixture = Session::on(&path, 248).await;
        fixture.file.hdr = Some("dolby_vision".to_owned());
        fixture.file.bit_depth = Some(10);
        fixture.file.video_profile = Some("Main 10".to_owned());
        fixture.file.container = Some("mp4".to_owned());
        let video = plurxd_media::copyseg::rolling_copy_video_options(
            &fixture.file,
            None,
            true,
            false,
            false,
        );
        assert!(video.drops_dolby_vision_after_mux(&fixture.file));
        let manager = Arc::new(
            TranscodeManager::new(
                Arc::clone(&fixture.store),
                fixture.work.path().to_owned(),
                plurx_core::transcode::EncoderCaps::default(),
                plurx_core::transcode::Pipeline::Cpu,
            )
            .with_source_identity(NODE.into(), fixture.identity.boot_id)
            .with_copy_observation_dir(Some(fixture.observation_root.clone())),
        );
        let recovery = SessionRecoveryIdentity {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            recovery_epoch: String::new(),
        };
        let started = within(attach_test_local_rolling_range(
            &manager,
            &fixture.file,
            video,
            0.0,
            &recovery,
        ))
        .await
        .expect("local attachment is bounded")
        .expect("registration")
        .expect("the local range serves");
        let playlist = manager
            .playlist(&started.session_id)
            .await
            .expect("EVENT playlist");
        let payload = fixture
            .work
            .path()
            .join("local-copy-ranges")
            .join(&started.session_id);
        // The one generation's own directory.
        let payload = std::fs::read_dir(&payload)
            .expect("the session's directory")
            .map(|entry| entry.expect("an entry").path())
            .find(|path| path.join("init.mp4").is_file())
            .expect("a generation with its init");
        let mut served = std::fs::read(payload.join("init.mp4")).expect("the init");
        for name in advertised(&playlist) {
            served.extend(std::fs::read(payload.join(name)).expect("a segment"));
        }
        assert!(
            manager
                .stop_session(&started.session_id, "client_released")
                .await
        );
        released(&fixture.store).await;

        let kinds = |stream: &[u8]| -> Vec<u8> {
            crate::copyseg::tests::video_nals(stream)
                .iter()
                .map(|nal| (nal[0] >> 1) & 63)
                .collect()
        };
        let pictures = |kinds: &[u8]| kinds.iter().filter(|kind| **kind < 32).count();
        let (before, after) = (kinds(&source), kinds(&served));
        assert!(before.iter().any(|kind| matches!(kind, 62 | 63)));
        assert!(after.iter().all(|kind| !matches!(kind, 62 | 63)));
        assert_eq!(pictures(&after), pictures(&before));
    }

    /// A resumed range keeps the source's clock, so its captions are mapped
    /// onto its landing. Mapped onto zero they would be early by the whole
    /// seek, and never show.
    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_resumed_local_ranges_captions_use_its_media_clock() {
        use crate::transcode::{
            attach_test_local_rolling_range, SessionRecoveryIdentity, TranscodeManager,
        };
        use plurx_core::playback_principal::PlaybackPrincipal;
        use plurx_core::transcode::{EncoderCaps, Pipeline};

        plurx_core::testfixtures::require_ffmpeg();
        let fixture = Session::on(&plurx_core::testfixtures::source("closed-gop"), 12_000).await;
        let manager = Arc::new(
            TranscodeManager::new(
                Arc::clone(&fixture.store),
                fixture.work.path().to_owned(),
                EncoderCaps::default(),
                Pipeline::Cpu,
            )
            .with_source_identity(NODE.into(), fixture.identity.boot_id)
            .with_copy_observation_dir(Some(fixture.observation_root.clone())),
        );
        let recovery = SessionRecoveryIdentity {
            principal: PlaybackPrincipal::LocalUser { user_id: 7 },
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            recovery_epoch: String::new(),
        };
        let started = within(attach_test_local_rolling_range(
            &manager,
            &fixture.file,
            CopyVideoOptions::new(false, false),
            6.0,
            &recovery,
        ))
        .await
        .expect("local attachment is bounded")
        .expect("registration")
        .expect("the local range serves");
        let (playlist, owner) = manager
            .playlist_with_owner(&started.session_id)
            .await
            .map_err(|_| "no playlist")
            .expect("EVENT playlist");
        let lead = String::from_utf8(playlist)
            .expect("a text playlist")
            .lines()
            .find_map(|line| {
                line.strip_prefix("#PLURX-PICTURE-LEAD-MS:")?
                    .parse::<f64>()
                    .ok()
            })
            .unwrap_or(0.0)
            / 1_000.0;
        // The film's clock starts at zero, so the media's clock at the
        // playlist's start is the film time of its earliest packet.
        assert!(
            started.media_origin_seconds > 3.0,
            "it resumed: {}",
            started.media_origin_seconds
        );
        let zero = owner.range_zero_90khz().expect("a range has its own clock") as f64 / 90_000.0;
        assert!(
            (zero - (started.media_origin_seconds - lead)).abs() <= 0.003,
            "captions map onto {zero}, the media starts at {} less {lead}",
            started.media_origin_seconds
        );
        drop(owner);
        assert!(
            manager
                .stop_session(&started.session_id, "client_released")
                .await
        );
        released(&fixture.store).await;
    }

    #[cfg_attr(not(target_os = "linux"), ignore = "requires the Linux FFmpeg fixture")]
    #[tokio::test]
    async fn a_local_range_runs_under_its_own_request_and_settles_to_nothing() {
        use crate::playback_control::RenderState;
        plurx_core::testfixtures::require_ffmpeg();
        let session = Session::on(&plurx_core::testfixtures::source("clean-cra"), 12_000).await;
        let analysis = Arc::new(crate::copy_analysis::CopyAnalysisRegistry::default());
        let mut start = session.start().await;
        start.analysis = Some(Arc::clone(&analysis));
        let started = within(LocalCopyRange::start(start)).await;
        let Some(started) = started else {
            // The stop token ends the head census; a primary generation that
            // had started belongs to a range this test never received, which
            // its drop retires.
            session.stop.cancel();
            panic!("the local range did not start in 120 s");
        };
        let range = started.expect("a local range");
        let ended = within(range.production.wait_stopped()).await;
        if ended.is_none() {
            // Retirement stops the child and joins it, its pipe tasks and its
            // Input, so no ffmpeg outlives the test.
            let settled = within(range.settle()).await;
            panic!(
            "the local range did not reach its end in 120 s; retired, it settled with {settled:?}"
        );
        }
        ended
            .expect("bounded above")
            .expect("the range reaches the end of the title");

        // The whole title is committed and the range is still its session's.
        assert!(range.is_live().await);
        range
            .physical_fence()
            .await
            .expect("the held object is unchanged");
        let payload = session.work.path().join("local-copy-ranges").join(SESSION);
        assert_eq!(
            std::fs::read_dir(&payload)
                .expect("the session's payload")
                .count(),
            1
        );
        // What it can serve is one view: the playlist advertises exactly the
        // committed segments and ends, and the bytes it says it holds in the
        // playback cache are the bytes on disk.
        let snapshot = range.snapshot().await;
        assert!(snapshot.live && snapshot.init && snapshot.complete);
        assert!(!snapshot.segments.is_empty());
        assert_eq!(
            advertised(&snapshot.playlist),
            snapshot
                .segments
                .iter()
                .map(|segment| segment.name.clone())
                .collect::<Vec<_>>()
        );
        assert!(snapshot.playlist.ends_with(b"#EXT-X-ENDLIST\n"));
        let on_disk: u64 = std::fs::read_dir(&payload)
            .expect("the session's payload")
            .flat_map(|range| std::fs::read_dir(range.expect("a range").path()).expect("its files"))
            .map(|file| {
                file.expect("a payload file")
                    .metadata()
                    .expect("its size")
                    .len()
            })
            .sum();
        assert_eq!(snapshot.payload_bytes, on_disk);
        assert_eq!(range.payload_bytes().await, on_disk);

        use crate::playback_control::{RollingControlHandle, RollingStartupPhase};
        let control = RollingControlHandle::spawn_for_test("local-range-presentation");
        let mut lease = control.snapshot().await.expect("a rolling lease");
        lease.startup.phase = RollingStartupPhase::AwaitingPresentation;
        crate::transcode::apply_test_local_rolling_lease(Arc::clone(&range), &lease)
            .await
            .expect("flow before presentation");
        let checkpoint = range
            .production
            .files
            .lock()
            .await
            .current()
            .expect("a committed checkpoint");
        assert!(!checkpoint.first_frame_rendered);
        assert!(analysis.take_pending().is_empty());

        for epoch in 1..=2 {
            assert!(
                analysis.notify_defect(crate::copy_analysis::CopyIndexDefect {
                    source_key: "fixture".into(),
                    head_epoch: epoch,
                    blob_sha256: String::new(),
                    kind: crate::copy_analysis::CopyIndexDefectKind::SealedInit,
                })
            );
        }
        lease.startup.phase = RollingStartupPhase::Presented;
        crate::transcode::apply_test_local_rolling_lease(Arc::clone(&range), &lease)
            .await
            .expect("presentation commits even with a full inbox");
        assert_eq!(analysis.take_pending().len(), 2);
        crate::transcode::apply_test_local_rolling_lease(Arc::clone(&range), &lease)
            .await
            .expect("maintenance retries the retained checkpoint");
        let offered = analysis.take_pending();
        let [crate::copy_analysis::CopyAnalysisMessage::Range(observation)] = offered.as_slice()
        else {
            panic!("expected one committed rendered observation");
        };
        assert!(observation.checkpoint.first_frame_rendered);
        assert!(matches!(
            &observation.authority,
            crate::copy_analysis::CopyObservationAuthority::Local(authority)
                if authority.user_id() == 7 && authority.playback_id() == "playback-1"
        ));
        crate::transcode::apply_test_local_rolling_lease(Arc::clone(&range), &lease)
            .await
            .expect("another maintenance pass");
        assert!(
            analysis.take_pending().is_empty(),
            "the same manifest is submitted once"
        );
        let rendered = range
            .production
            .files
            .lock()
            .await
            .current()
            .expect("a rendered checkpoint");
        assert!(rendered.first_frame_rendered);
        assert!(rendered.boundaries.begins_title && rendered.boundaries.eof);
        range
            .observe_control(demand(1_000, RenderState::Rendering), false)
            .await
            .expect("an accepted control exchange");
        range
            .refresh(false)
            .await
            .expect("the session's maintenance");

        // The final observation is folded even if the inbox stays full
        // through Stop and the rolling maintenance loop never runs again.
        for epoch in 3..=4 {
            assert!(
                analysis.notify_defect(crate::copy_analysis::CopyIndexDefect {
                    source_key: "fixture".into(),
                    head_epoch: epoch,
                    blob_sha256: String::new(),
                    kind: crate::copy_analysis::CopyIndexDefectKind::SealedInit,
                })
            );
        }
        within(range.settle_for_rolling())
            .await
            .expect("settlement is bounded")
            .expect("a range that ended well settles well");
        assert_eq!(analysis.take_pending().len(), 2);
        assert!(analysis.holds_retired_range_for_test(observation).await);
        assert!(!range.is_live().await);
        assert!(range.physical_fence().await.is_err());
        released(&session.store).await;
        let after = point(&session.store, &session.file, "settled").await;
        assert!(after.owners.is_empty());
        assert!(!after.pressure);
        assert!(!payload.exists(), "the session's payload directory goes");
        assert!(session.work.path().join("local-copy-ranges").is_dir());
        assert_eq!(
            std::fs::read_dir(
                session
                    .data
                    .path()
                    .join("copy-ranges")
                    .join("local-observations")
            )
            .expect("local manifests")
            .count(),
            0
        );
        assert!(!session.observation_root.exists());
    }

    /// The whole range over a title whose keyframes lack the parameter sets
    /// in force: it reaches the end, and offers Analysis nothing, because an
    /// index built from its rows would not know which sets to write. A start
    /// whose census already says the sets change takes the rolling copy.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_local_range_reaches_the_end_of_a_title_with_bare_keyframes() {
        let (_fixture, file, video) =
            crate::copyrange::start_window::engine_tests::title_with_bare_keyframes();
        let session = Session::on(&file.path, 36_000).await;
        let analysis = Arc::new(crate::copy_analysis::CopyAnalysisRegistry::default());
        let mut start = session.start().await;
        start.recipe.video = video;
        start.analysis = Some(Arc::clone(&analysis));
        let range = within(LocalCopyRange::start(start))
            .await
            .expect("the start is bounded")
            .expect("a local range");
        range.mark_rendered().await.expect("a rendered report");
        let ended = within(range.production.wait_stopped()).await;
        let snapshot = range.snapshot().await;
        let rendered = range.mark_rendered().await;
        range.refresh(false).await.expect("maintenance");
        let offered = analysis.take_pending().len();
        within(range.settle_for_rolling())
            .await
            .expect("settlement is bounded")
            .expect("the range's files go");
        ended
            .expect("the range ends in 120 s")
            .expect("the range reaches the end of the title");
        assert!(snapshot.complete);
        assert!(rendered
            .expect("a rendered report")
            .is_some_and(|checkpoint| checkpoint.first_frame_rendered));
        assert_eq!(offered, 0);

        use crate::transcode::{
            attach_test_local_rolling_range, SessionRecoveryIdentity, TranscodeManager,
        };
        let manager = TranscodeManager::new(
            Arc::clone(&session.store),
            session.work.path().to_owned(),
            plurx_core::transcode::EncoderCaps::default(),
            plurx_core::transcode::Pipeline::Cpu,
        )
        .with_source_identity(NODE.into(), session.identity.boot_id)
        .with_copy_observation_dir(Some(session.observation_root.clone()));
        let recovery = SessionRecoveryIdentity {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            incarnation_id: uuid::Uuid::new_v4().to_string(),
            recovery_epoch: String::new(),
        };
        assert!(video.hevc_parameter_sets_vary());
        assert!(within(attach_test_local_rolling_range(
            &manager,
            &session.file,
            video,
            0.0,
            &recovery,
        ))
        .await
        .expect("declined at once")
        .expect("a decline is no error")
        .is_none());
    }

    /// A range made by hand over `session`'s file, with no generation: its
    /// committed media is what [`bank`] says. The Input holds its custody.
    async fn idle_range(session: &Session) -> (LocalCopyRange, SourceInput) {
        let source = crate::fragment_index_cluster::open_source_playback_fence(&session.file, None)
            .await
            .expect("the held source");
        let custody = local_range_source_request(
            &session.identity,
            Arc::clone(&session.store),
            &session.file,
            SESSION,
        )
        .object_version(source.object_version())
        .register("local-copy-range")
        .await
        .expect("the range's custody");
        let input = SourceInput::open_foreground_with_custody(
            custody,
            source.reopen(&session.file).await.expect("a descriptor"),
            &session.file.path,
        )
        .await
        .expect("the range's Input");
        let range = LocalCopyRange {
            production: CopyRangeProduction::new(
                range_files(session, &source).await,
                input.observer(),
                0,
                crate::transcode::rolling_source_watermarks(1.0),
                input
                    .seal_seek_bootstrap_limit(crate::copyrange::SOURCE_SEEK_BOOTSTRAP_BYTES)
                    .expect("a seek bootstrap"),
                crate::copyrange::production::ReadBankRule::Rolling,
                &memory().await,
                None,
            ),
            source,
            file: Arc::new(session.file.clone()),
        };
        (range, input)
    }

    /// A 64 KiB stand-in for a title nothing decodes.
    fn stand_in(directory: &tempfile::TempDir) -> std::path::PathBuf {
        let path = directory.path().join("film.mkv");
        std::fs::write(&path, vec![7u8; 64 * 1024]).expect("source bytes");
        path
    }

    /// The segment names a media playlist advertises, in order.
    fn advertised(playlist: &[u8]) -> Vec<String> {
        std::str::from_utf8(playlist)
            .expect("a text playlist")
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect()
    }

    /// A local range answers a start's first playlist by A1-N's one rule, the
    /// one rolling publication and the shared range apply: three 16-second
    /// targets of usable media forward of the requested position for native,
    /// missing and unknown transports (the contract's 48-second native rate-1
    /// case, where 21.897 s stays insufficient), one target for exact `hlsjs`,
    /// and a range's whole end when it is shorter. Every refusal is typed.
    #[tokio::test]
    async fn a_local_range_admits_a_start_by_the_one_a1n_rule() {
        use crate::transcode::copy_range_startup_window_ms;
        assert_eq!(copy_range_startup_window_ms(None, 1.0), 48_000);
        assert_eq!(copy_range_startup_window_ms(Some("native"), 1.0), 48_000);
        assert_eq!(copy_range_startup_window_ms(Some("mpv"), 1.0), 48_000);
        assert_eq!(copy_range_startup_window_ms(Some("HLSJS"), 1.0), 48_000);
        assert_eq!(copy_range_startup_window_ms(Some("hlsjs"), 1.0), 16_000);
        assert!(copy_range_startup_window_ms(None, 2.0) > 48_000);

        let directory = crate::test_tempdir().expect("source directory");
        let session = Session::on(&stand_in(&directory), 600_000).await;
        let (range, input) = idle_range(&session).await;
        let soon = || Instant::now() + Duration::from_millis(200);
        let deadline = Err("copy_range_start_deadline".to_owned());

        // Nothing committed: no start is answered.
        assert_eq!(range.wait_admitted(None, 0.0, 1.0, soon()).await, deadline);
        // 21.897 s is not three targets for a native viewer, and is one for
        // exact hls.js.
        bank(&range, 21_897).await;
        assert_eq!(range.wait_admitted(None, 0.0, 1.0, soon()).await, deadline);
        assert_eq!(
            range.wait_admitted(Some("native"), 0.0, 1.0, soon()).await,
            deadline
        );
        assert_eq!(
            range.wait_admitted(Some("hlsjs"), 0.0, 1.0, soon()).await,
            Ok(0)
        );
        // 48 s at rate 1 is three targets.
        bank(&range, 47_999).await;
        assert_eq!(range.wait_admitted(None, 0.0, 1.0, soon()).await, deadline);
        bank(&range, 48_000).await;
        assert_eq!(range.wait_admitted(None, 0.0, 1.0, soon()).await, Ok(0));
        // Measured forward of the requested position, and scaled by the rate.
        assert_eq!(range.wait_admitted(None, 1.0, 1.0, soon()).await, deadline);
        assert_eq!(range.wait_admitted(None, 0.0, 2.0, soon()).await, deadline);
        // A start the range cannot place is refused before it waits.
        for (requested, rate) in [(f64::NAN, 1.0), (0.0, 0.0), (0.0, f64::INFINITY)] {
            assert_eq!(
                range.wait_admitted(None, requested, rate, soon()).await,
                Err("copy_range_start_invalid".to_owned())
            );
        }

        // A range shorter than the window answers once it has committed its end,
        // and refuses a start past that end.
        bank(&range, 10_000).await;
        assert_eq!(range.wait_admitted(None, 0.0, 1.0, soon()).await, deadline);
        range.production.files.lock().await.committed_eof = true;
        assert_eq!(range.wait_admitted(None, 0.0, 1.0, soon()).await, Ok(0));
        assert_eq!(
            range.wait_admitted(None, 11.0, 1.0, soon()).await,
            Err("copy_range_seek_past_end".to_owned())
        );

        // A retired range that has not ended answers no start.
        range.production.files.lock().await.committed_eof = false;
        range.retire();
        assert_eq!(
            range.wait_admitted(None, 0.0, 1.0, soon()).await,
            Err("copy_range_cancelled".to_owned())
        );
        input.close_and_wait().await.expect("the Input closes");
        released(&session.store).await;
    }

    /// A snapshot is one view: its playlist advertises exactly its segments, in
    /// order, at the fixed 16-second target, as an EVENT that ends only once the
    /// range committed its end; it says where the range starts, whether it is
    /// live, and what it holds in the playback cache.
    #[tokio::test]
    async fn a_local_range_snapshot_is_one_coherent_view() {
        let directory = crate::test_tempdir().expect("source directory");
        let session = Session::on(&stand_in(&directory), 600_000).await;
        let (range, input) = idle_range(&session).await;

        let empty = range.snapshot().await;
        assert!(advertised(&empty.playlist).is_empty());
        assert!(empty.segments.is_empty() && !empty.init && !empty.complete);
        assert_eq!((empty.media_origin_ms, empty.payload_bytes), (None, 0));
        assert!(empty.live);

        bank(&range, 20_000).await;
        let growing = range.snapshot().await;
        let text = String::from_utf8(growing.playlist.clone()).expect("a text playlist");
        assert!(text.contains("#EXT-X-TARGETDURATION:16\n"), "{text}");
        assert!(text.contains("#EXT-X-PLAYLIST-TYPE:EVENT\n"), "{text}");
        assert!(!text.contains("#EXT-X-ENDLIST"), "{text}");
        assert_eq!(
            advertised(&growing.playlist),
            growing
                .segments
                .iter()
                .map(|segment| segment.name.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(growing.media_origin_ms, Some(0));

        range.production.files.lock().await.committed_eof = true;
        let ended = range.snapshot().await;
        assert!(ended.complete);
        assert!(String::from_utf8(ended.playlist)
            .expect("a text playlist")
            .ends_with("#EXT-X-ENDLIST\n"));

        range.retire();
        assert!(!range.snapshot().await.live);
        input.close_and_wait().await.expect("the Input closes");
        released(&session.store).await;
    }

    #[tokio::test]
    async fn local_object_reads_follow_the_committed_inventory_and_source() {
        use tokio::io::AsyncReadExt as _;

        let directory = crate::test_tempdir().expect("source directory");
        let source = stand_in(&directory);
        let session = Session::on(&source, 600_000).await;
        let (range, input) = idle_range(&session).await;
        let range = Arc::new(range);
        let name = "segment-0.m4s";
        let payload = range.production.files.lock().await.payload.clone();
        payload
            .atomic_write_child(name, b"film")
            .await
            .expect("write a staged object");
        assert!(range
            .open_committed_object(name)
            .await
            .expect("check the staged object")
            .is_none());
        assert!(range
            .open_committed_object("init.mp4")
            .await
            .expect("check the uncommitted init")
            .is_none());

        bank(&range, 20_000).await;
        range.production.files.lock().await.segments[0].bytes = 4;
        let opened = crate::transcode::open_test_local_rolling_object(Arc::clone(&range), name)
            .await
            .expect("the local backing opens committed media")
            .expect("published media");
        assert_eq!(opened.len, 4);
        let mut media = Vec::new();
        opened
            .file
            .take(5)
            .read_to_end(&mut media)
            .await
            .expect("read opened media");
        assert_eq!(media, b"film");

        payload
            .atomic_write_child(name, b"changed")
            .await
            .expect("replace the payload");
        assert_eq!(
            range.open_committed_object(name).await.err().as_deref(),
            Some("copy_range_object_changed")
        );
        payload
            .atomic_write_child(name, b"film")
            .await
            .expect("restore the fixture payload");
        tokio::fs::rename(&source, directory.path().join("replaced"))
            .await
            .expect("move the original input");
        tokio::fs::write(&source, b"new source")
            .await
            .expect("install the replacement input");
        assert!(range.open_committed_object(name).await.is_err());

        range.retire();
        assert_eq!(
            range.open_committed_object(name).await.err().as_deref(),
            Some("copy_range_retired")
        );
        input.close_and_wait().await.expect("the Input closes");
        released(&session.store).await;
    }

    /// A second range of a session that starts while the settlement of the
    /// session's last range removes the session's payload directory finds the
    /// directory it opened unlinked. It is refused `copy_range_session_settling`,
    /// one of the engine's typed refusals, so its session serves that start
    /// another way; a Source owner's directory, which nothing removes under a
    /// live range, keeps its own error. A start after the removal makes the
    /// directory again.
    #[tokio::test]
    async fn a_range_starting_while_its_session_settles_is_refused_as_settling() {
        use crate::copyrange::storage::create_owned_directory;
        let directory = crate::test_tempdir().expect("source directory");
        let session = Session::on(&stand_in(&directory), 600_000).await;
        let owner = session.work.path().join("local-copy-ranges").join(SESSION);
        // The second start has opened its session's directory...
        let opened = plurx_core::fs_secure::SecureDirectory::open(session.work.path())
            .await
            .expect("the transcode scratch")
            .create_child_directory("local-copy-ranges")
            .await
            .expect("the local namespace")
            .create_child_directory(SESSION)
            .await
            .expect("the session's directory");
        // ...when the settlement of the session's last range removes it.
        remove_empty_owner_directory(&owner).await;
        assert!(!owner.exists());
        let range = uuid::Uuid::new_v4().to_string();
        assert_eq!(
            create_owned_directory(&opened, &range, true, "copy_payload_range_unavailable")
                .await
                .err()
                .as_deref(),
            Some("copy_range_session_settling")
        );
        assert_eq!(
            create_owned_directory(&opened, &range, false, "copy_payload_range_unavailable")
                .await
                .err()
                .as_deref(),
            Some("copy_payload_range_unavailable")
        );
        // A later start makes the session's directory again.
        let source = crate::fragment_index_cluster::open_source_playback_fence(&session.file, None)
            .await
            .expect("the held source");
        let mut files = range_files(&session, &source).await;
        assert!(files.payload_path.starts_with(&owner) && files.payload_path.is_dir());
        files.retire_payload().await.expect("retirement");
    }
}
