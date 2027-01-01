// Included in vodserve::tests to exercise the real attachment/GET/producer
// seams with the same fixtures and publication commit as the copy tests.

fn encoded_plan(
    file: &MediaFile,
    options: &plurx_core::transcode::TranscodeOptions,
    encoder: plurx_core::transcode::Encoder,
) -> plurx_core::transcode::ResolvedTranscode {
    use plurx_core::transcode::{
        resolve_transcode, AttemptRestrictions, DecodeCapabilities,
        DecodeCapabilitySnapshotIdentity, DecodeFacts, DecodePlanPolicy, DecodePolicySnapshot,
        DecodeSourceIdentity, SoftwareDecoder, TranscodeMediaOptions, TranscodeRequest,
    };

    let codec = file.video_codec.as_deref().unwrap_or("h264");
    let transfer = match plurx_core::transcode::routing_hdr(file) {
        Some("hdr10" | "hdr10plus" | "dolby_vision") => Some("smpte2084"),
        Some("hlg") => Some("arib-std-b67"),
        _ => Some("bt709"),
    };
    let facts = DecodeFacts::from_ffprobe_json(
        &serde_json::json!({
            "streams": [{
                "index": 0,
                "codec_type": "video",
                "codec_name": codec,
                "width": file.width.unwrap_or(320),
                "height": file.height.unwrap_or(180),
                "sample_aspect_ratio": "1:1",
                "pix_fmt": if file.bit_depth.unwrap_or(8) >= 10 { "yuv420p10le" } else { "yuv420p" },
                "avg_frame_rate": "24000/1001",
                "r_frame_rate": "24000/1001",
                "color_transfer": transfer,
                "disposition": {"attached_pic": 0}
            }]
        }),
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source identity"),
    )
    .expect("decode facts");
    let capabilities = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new("b".repeat(64), "vod-test-node".to_owned(), None)
            .expect("capability identity"),
        vec![],
        vec![SoftwareDecoder {
            codec: codec.to_owned(),
            implementation: Some(codec.to_owned()),
        }],
    )
    .expect("capabilities");
    resolve_transcode(
        &TranscodeRequest::new(encoder, TranscodeMediaOptions::from_options(file, options)),
        &facts,
        &capabilities,
        &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
        &AttemptRestrictions::none(),
    )
    .expect("resolved VOD fixture plan")
}

fn refresh_encoded_plan(file: &MediaFile, encoding: &mut crate::vodencode::Encoding) {
    let plan = encoded_plan(file, &encoding.options, encoding.plan.encoder());
    let resources = crate::admission::TranscodeResourceEstimate::of(
        &plan,
        &crate::admission::Workload::of(file, encoding.options.target_height),
    );
    encoding.plan = plan;
    encoding.resources = resources;
}

#[test]
fn encoded_vod_frozen_cpu_floor_preserves_empty_pool_and_lowered_policy() {
    use crate::admission::{Admissions, Priority, TranscodeResourceEstimate, Workload};
    use crate::vodencode::{frozen_software_threads, try_admit_frozen_bundle, FrozenRefusal};
    use plurx_core::transcode::{
        vod_pipe_args, Encoder, Pacing, TranscodeExecution, TranscodeOptions, VodFrameGrid,
    };

    // Metadata-only: no media generation, child process, or runtime measurement.
    let mut file = media_file_at(PathBuf::from("/s02-source-chain-only.mkv"), 45_000);
    file.width = Some(3840);
    file.height = Some(2160);
    file.bit_depth = Some(10);
    file.hdr = Some("hdr10".into());
    let work = Workload::of(&file, 2160);
    assert_eq!(work.software_threads(), 8);
    let options = TranscodeOptions {
        target_height: 2160,
        software_threads: Some(frozen_software_threads(&work, 3)),
        ..Default::default()
    };
    assert_eq!(options.software_threads, Some(3));
    let plan = encoded_plan(&file, &options, Encoder::Software);
    let resources = TranscodeResourceEstimate::of(&plan, &work);
    assert_eq!(resources.cpu_threads, 8);
    assert_eq!(resources.decoder_threads, None);
    assert!(!resources.hardware_slot);
    let execution = TranscodeExecution::from_options(&file, &options, Pacing::unpaced(), ".")
        .expect("frozen execution");
    let args = vod_pipe_args(
        &file,
        &plan,
        &execution,
        VodFrameGrid::new(24000, 1001).expect("grid"),
        45.0,
    );
    let input = args.iter().position(|arg| arg == "-i").expect("input");
    let encoder_threads = args
        .windows(2)
        .position(|pair| pair == ["-threads", "3"])
        .expect("frozen output encoder threads");
    assert!(encoder_threads > input);
    assert!(!args[..input].iter().any(|arg| arg == "-threads"));
    assert!(!args
        .iter()
        .any(|arg| matches!(arg.as_str(), "-filter_threads" | "-filter_complex_threads")));

    let admissions = Admissions::new();
    let permit = try_admit_frozen_bundle(
        &admissions,
        1,
        3,
        &resources,
        options.software_threads,
        Priority::Live,
        None,
    )
    .expect("empty pool admits the capped frozen recipe");
    assert_eq!(admissions.software_in_use(), 8);
    for priority in [Priority::Live, Priority::Background, Priority::Speculative] {
        assert!(admissions
            .try_admit_bundle(1, 3, &resources, priority)
            .is_none());
        assert_eq!(admissions.software_in_use(), 8);
    }
    let (hardware, software) = permit.into_parts();
    assert!(hardware.is_none());
    let software = software.expect("full CPU reservation");
    assert_eq!(software.threads(), 8);
    drop(software);
    assert_eq!(admissions.software_in_use(), 0);
    for lowered in [2, 0] {
        assert!(matches!(
            try_admit_frozen_bundle(
                &admissions,
                1,
                lowered,
                &resources,
                options.software_threads,
                Priority::Live,
                None
            ),
            Err(FrozenRefusal::OverBudget)
        ));
        assert_eq!(admissions.software_in_use(), 0);
    }
    let restored = try_admit_frozen_bundle(
        &admissions,
        1,
        3,
        &resources,
        options.software_threads,
        Priority::Live,
        None,
    )
    .expect("restored policy admits the unchanged recipe");
    drop(restored);
    let unknown = TranscodeOptions {
        software_threads: None,
        ..options.clone()
    };
    assert!(matches!(
        try_admit_frozen_bundle(
            &admissions,
            1,
            3,
            &resources,
            unknown.software_threads,
            Priority::Live,
            None
        ),
        Err(FrozenRefusal::OverBudget)
    ));
    let hardware_only = TranscodeResourceEstimate {
        hardware_slot: true,
        cpu_threads: 0,
        decoder_threads: None,
    };
    // Resolve a real hardware encoder with a CPU filter graph: its output
    // does not enforce options.software_threads, so Some(3) cannot excuse8.
    let mixed_plan = encoded_plan(&file, &options, Encoder::Vaapi);
    assert!(!mixed_plan.options().pipeline.keeps_frames_off_the_cpu());
    let mixed = TranscodeResourceEstimate::of(&mixed_plan, &work);
    assert!(mixed.hardware_slot);
    assert_eq!(mixed.cpu_threads, 8);
    assert!(matches!(
        try_admit_frozen_bundle(
            &admissions,
            1,
            3,
            &mixed,
            options.software_threads,
            Priority::Live,
            None
        ),
        Err(FrozenRefusal::OverBudget)
    ));
    assert_eq!(admissions.software_in_use(), 0);
    assert_eq!(admissions.in_use(), 0);
    let hardware = try_admit_frozen_bundle(
        &admissions,
        1,
        0,
        &hardware_only,
        unknown.software_threads,
        Priority::Live,
        None,
    )
    .expect("CPU-free hardware still follows hardware admission");
    assert_eq!(admissions.in_use(), 1);
    assert_eq!(admissions.software_in_use(), 0);
    drop(hardware);
    assert_eq!(admissions.in_use(), 0);
}

// Each test below owns a fresh `Admissions`, while production encoders on
// one daemon share a single admission budget. Running these restart campaigns
// concurrently can therefore launch more real FFmpeg processes than a daemon
// permits and make a healthy child lose its init or seek preroll under load.
// Serialize only this real-FFmpeg integration module so the fixture preserves the
// production resource boundary without weakening any product concurrency.
//
// The mutex serializes them inside one test process (`cargo test`). nextest runs
// every test in a process of its own, where the mutex alone serializes nothing, so
// the campaign also holds an exclusive lock on a file in the temporary directory,
// which every test process on the host shares.
static ENCODED_INTEGRATION_CAMPAIGN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) struct EncodedIntegrationCampaign {
    _process: tokio::sync::MutexGuard<'static, ()>,
    // Closing the file releases the lock.
    _host: std::fs::File,
}

fn encoded_integration_campaign_lock_path() -> std::path::PathBuf {
    std::env::temp_dir().join("plurxd-encoded-integration-campaign.lock")
}

#[tokio::test]
async fn encoded_integration_campaign_excludes_other_test_processes() {
    let _campaign = encoded_integration_campaign().await;
    // A lock taken through another open file, as another test process takes it, must wait.
    let other = std::fs::OpenOptions::new()
        .write(true)
        .open(encoded_integration_campaign_lock_path())
        .expect("campaign lock file");
    assert!(matches!(
        other.try_lock(),
        Err(std::fs::TryLockError::WouldBlock)
    ));
}

pub(crate) async fn encoded_integration_campaign() -> EncodedIntegrationCampaign {
    let process = ENCODED_INTEGRATION_CAMPAIGN.lock().await;
    let host = tokio::task::spawn_blocking(|| {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(encoded_integration_campaign_lock_path())?;
        file.lock()?;
        std::io::Result::Ok(file)
    })
    .await
    .expect("campaign lock task")
    .expect("encoded integration campaign lock");
    EncodedIntegrationCampaign {
        _process: process,
        _host: host,
    }
}

async fn ffmpeg_has_filters(names: &[&str]) -> bool {
    let Ok(output) = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-filters"])
        .kill_on_drop(true)
        .output()
        .await
    else {
        return false;
    };
    output.status.success()
        && crate::pipeprobe::declares_filters(&String::from_utf8_lossy(&output.stdout), names)
}

async fn encoded_fixture(base: &Path) -> (MediaFile, Arc<crate::vodencode::Encoding>) {
    use plurx_core::transcode::{Encoder, TranscodeOptions, VodFrameGrid};
    testfixtures::require_ffmpeg();
    let path = base.join("ntsc-source.mkv");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "testsrc2=size=320x180:rate=24000/1001,drawbox=x=0:y=120:w=iw:h=60:color=black:t=fill,drawbox=x=0:y=0:w=32:h=32:color=red:t=fill:enable='lt(t,2)',drawbox=x=0:y=0:w=32:h=32:color=green:t=fill:enable='gte(t,2)*lt(t,80)',drawbox=x=0:y=0:w=32:h=32:color=blue:t=fill:enable='gte(t,80)'", "-f", "lavfi", "-i", "aevalsrc=0.08*sin(2*PI*440*t)+if(eq(mod(n\\,96096)\\,95936)\\,0.4\\,0)+if(eq(mod(n\\,96096)\\,160)\\,0.6\\,0):s=48000", "-t", "96", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "30", "-threads", "2", "-g", "120", "-c:a", "aac"])
        .arg(&path).kill_on_drop(true).output().await.expect("generate source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut file = media_file_at(path, 96_000);
    file.video_codec = Some("h264".into());
    file.width = Some(320);
    file.height = Some(180);
    file.audio_streams = vec![plurx_core::domain::AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index: 0,
        codec: "aac".into(),
        channels: Some(1),
        sample_rate: Some(48_000),
        channel_layout: None,
        language: Some("eng".into()),
        title: None,
        default: true,
    }];
    let metadata = std::fs::metadata(&file.path).expect("source metadata");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let options = TranscodeOptions {
        auto_quality_rate_profile: None,
        normalized_geometry: false,
        target_height: 144,
        video_bitrate_kbps: 300,
        software_threads: Some(2),
        ..Default::default()
    };
    let plan = encoded_plan(&file, &options, Encoder::Software);
    let resources = crate::admission::TranscodeResourceEstimate::of(
        &plan,
        &crate::admission::Workload::of(&file, options.target_height),
    );
    let encoding = Arc::new(crate::vodencode::Encoding {
        hdr10plus: None,
        hdr10plus_generated: None,
        #[cfg(target_os = "linux")]
        planning_metadata: None,
        #[cfg(target_os = "linux")]
        placement_request_digest: None,
        source_clock: plurx_core::transcode::VodSourceClock::ReportedOrigin(0),
        shared_audio: None,
        #[cfg(unix)]
        prepared_truehd: None,
        candidate_recipe: None,
        production_proofs: Arc::new(crate::vodencode::CandidateProductionProofs::default()),
        active_production: StdMutex::new(crate::vodencode::ActiveProductionWindow::default()),
        nonpreemptive_trial: false,
        source_object_version: crate::fragment_index_cluster::open_source_fence(&file, None)
            .await
            .expect("source identity")
            .object_version()
            .to_owned(),
        dv_processing: plurx_core::transcode::dv_processing::DvSelection::KeepExisting(
            plurx_core::transcode::dv_processing::DvFallbackReason::PreferenceDisabled,
        ),
        #[cfg(target_os = "linux")]
        dv_runtime: None,
        plan,
        resources,
        options,
        grid: VodFrameGrid::new(24000, 1001).expect("NTSC grid"),
        reorder_frames: false,
        subtitle: None,
        subtitle_digest: None,
        ffmpeg_build: crate::ffmpeg::ffmpeg_build().await,
        executable: crate::ffmpeg::EncodedExecutable::capture()
            .await
            .expect("frozen encoder"),
        engine: crate::ffmpeg::EncodedEngine::capture(None)
            .await
            .expect("frozen engine"),
        admissions: crate::admission::Admissions::new(),
        store: Arc::new(SqliteStore::open_in_memory().expect("capacity policy")),
        speculative: AtomicBool::new(false),
        queued: StdMutex::new(None),
        policy_retry: AtomicBool::new(false),
        handoff_wait: AtomicBool::new(false),
        last_refusal: StdMutex::new(None),
        handoff_claim: StdMutex::new(None),
        hooks: Box::new(crate::vodencode::EncodingAdmissionPause::default()),
    });
    (file, encoding)
}

#[tokio::test]
async fn ordinary_auto_vod_start_registers_live_wait_over_background() {
    use crate::admission::{Priority, TranscodeResourceEstimate};
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("ordinary Auto admission");
    let (serve, _serve_runtime) = bare_serve_with_runtime(base.path()).await;
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    // This is the fresh encoding marker prepare_vod_encoding derives from
    // automatic + candidate_context. It describes possible Auto trials, not
    // this already active viewer's attachment purpose.
    Arc::get_mut(&mut encoding)
        .expect("unshared recipe")
        .nonpreemptive_trial = true;
    let budget = encoding.resources().cpu_threads + 1;
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &budget.to_string(),
        )
        .await
        .expect("software budget");
    let background = encoding
        .admissions
        .try_admit_bundle(
            2,
            budget,
            &TranscodeResourceEstimate {
                hardware_slot: false,
                cpu_threads: 1,
                decoder_threads: None,
            },
            Priority::Background,
        )
        .expect("background owns the settlement barrier");
    let mut req = request("ordinary-auto", 0.0);
    req.kind = SessionKind::Transcode { height: 144 };
    req.automatic = true;
    // The Live wait over background may be registered by the attachment
    // itself (Linux's finite build admits its encoder at create) or by the
    // first fetch (the lazily admitted legacy rendition). Either way the
    // viewer's own Live purpose waits for background to yield, then is
    // admitted; observe it across both steps.
    let started = tokio::spawn({
        let serve = Arc::clone(&serve);
        let encoding = Arc::clone(&encoding);
        let file = file.clone();
        let req = req.clone();
        async move {
            serve
                .try_create(
                    VodRecipeRequest {
                        admission_priority: Priority::Live,
                        encoding: Some(encoding),
                        ..(&req).into()
                    },
                    &file,
                    &settings(),
                    VodAttribution {
                        user_name: "test",
                        item_title: "ordinary Auto",
                        supersession_user: "test",
                    },
                    "ordinary-auto".into(),
                )
                .await
                .expect("ordinary attachment");
            fetched_bytes(&serve, "ordinary-auto", INIT_NAME).await
        }
    });
    wait_until(
        "ordinary Auto asks background to yield",
        Duration::from_secs(5),
        async || encoding.admissions.live_is_waiting(),
    )
    .await;
    assert!(
        !started.is_finished(),
        "the real background permit still blocks admission"
    );
    drop(background);
    assert!(!tokio::time::timeout(Duration::from_secs(20), started)
        .await
        .expect("init after background settlement")
        .expect("attach and init task")
        .is_empty());
    let rendition = rendition_of(&serve, "ordinary-auto").await;
    assert_eq!(
        rendition.readers.lock().await["ordinary-auto"].admission_priority,
        Priority::Live
    );
    assert!(
        encoding.nonpreemptive_trial,
        "cached recipe metadata is not mutated"
    );
    serve.end("ordinary-auto", Terminal::Deleted).await;
}

#[tokio::test]
async fn explicit_vod_attachment_priority_isolated_from_cached_auto_recipe() {
    use crate::admission::{Priority, TranscodeResourceEstimate};
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("attachment purpose isolation");
    let (file, source) = encoded_fixture(base.path()).await;
    for cached_trial in [false, true] {
        let cache = base.path().join(if cached_trial {
            "cached-trial"
        } else {
            "cached-live"
        });
        let (serve, _serve_runtime) = bare_serve_with_runtime(&cache).await;
        let mut encoding = source
            .clone_with_admissions_for_test(crate::admission::Admissions::new())
            .await;
        Arc::get_mut(&mut encoding)
            .expect("unshared recipe")
            .nonpreemptive_trial = cached_trial;
        if cached_trial {
            encoding.mark_speculative();
        }
        let budget = encoding.resources().cpu_threads + 1;
        encoding
            .store
            .put_setting(
                plurx_core::store::keys::SW_POOL_THREADS,
                &budget.to_string(),
            )
            .await
            .expect("software budget");
        let background = encoding
            .admissions
            .try_admit_bundle(
                2,
                budget,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: 1,
                    decoder_threads: None,
                },
                Priority::Background,
            )
            .expect("background barrier");
        let mut prepared = request("prepared-purpose", 0.0);
        prepared.kind = SessionKind::Transcode { height: 144 };
        prepared.automatic = cached_trial;
        if cfg!(target_os = "linux") {
            // A finite build admits at attachment. Speculative admission uses
            // only spare capacity, so a prepared attach is refused while
            // background holds the pool, instead of registering: the typed,
            // retryable capacity outcome, with nothing left behind.
            let refused = serve
                .try_create(
                    VodRecipeRequest {
                        admission_priority: Priority::Speculative,
                        encoding: Some(Arc::clone(&encoding)),
                        ..(&prepared).into()
                    },
                    &file,
                    &settings(),
                    VodAttribution {
                        user_name: "test",
                        item_title: "prepared",
                        supersession_user: "test",
                    },
                    "prepared-purpose".into(),
                )
                .await
                .expect_err("a prepared attach never takes background capacity");
            assert!(
                refused.contains("vod_family_capacity")
                    && refused.contains("compatibility pool is occupied"),
                "typed capacity, not a producer failure: {refused}"
            );
            assert!(!refused.contains("producer_failed"), "{refused}");
            assert!(
                !encoding.admissions.live_is_waiting(),
                "preparation cannot preempt background work"
            );
            assert!(serve.shared.sessions.lock().await.is_empty(), "no reader");
            assert!(
                serve.shared.renditions.lock().await.is_empty(),
                "no rendition or child"
            );
            assert_eq!(
                encoding.admissions.software_in_use(),
                1,
                "only background's own reservation remains"
            );
            // The ordinary viewer's own Live purpose is what waits for
            // background to yield; the cached Auto recipe does not lend it.
            let mut active = request("active-purpose", 0.0);
            active.kind = SessionKind::Transcode { height: 144 };
            active.automatic = true;
            let attach = tokio::spawn({
                let serve = Arc::clone(&serve);
                let encoding = Arc::clone(&encoding);
                let file = file.clone();
                async move {
                    serve
                        .try_create(
                            VodRecipeRequest {
                                admission_priority: Priority::Live,
                                encoding: Some(encoding),
                                ..(&active).into()
                            },
                            &file,
                            &settings(),
                            VodAttribution {
                                user_name: "test",
                                item_title: "active",
                                supersession_user: "test",
                            },
                            "active-purpose".into(),
                        )
                        .await
                }
            });
            wait_until(
                "the active attachment waits Live over background",
                Duration::from_secs(5),
                async || encoding.admissions.live_is_waiting(),
            )
            .await;
            drop(background);
            tokio::time::timeout(Duration::from_secs(20), attach)
                .await
                .expect("admitted after background yields")
                .expect("attach task")
                .expect("active attachment");
            let rendition = rendition_of(&serve, "active-purpose").await;
            {
                let readers = rendition.readers.lock().await;
                assert_eq!(readers["active-purpose"].admission_priority, Priority::Live);
                assert_eq!(
                    reader_admission_priority(&serve.shared.pool, &rendition, &readers),
                    Some(Priority::Live)
                );
            }
            assert_eq!(
                encoding.is_speculative(),
                cached_trial,
                "shared recipe state is unchanged"
            );
            serve.end("active-purpose", Terminal::Deleted).await;
            continue;
        }
        serve
            .try_create(
                VodRecipeRequest {
                    admission_priority: Priority::Speculative,
                    encoding: Some(Arc::clone(&encoding)),
                    ..(&prepared).into()
                },
                &file,
                &settings(),
                VodAttribution {
                    user_name: "test",
                    item_title: "prepared",
                    supersession_user: "test",
                },
                "prepared-purpose".into(),
            )
            .await
            .expect("prepared attachment");
        let rendition = rendition_of(&serve, "prepared-purpose").await;
        assert_eq!(rendition.readers.lock().await["prepared-purpose"].admission_priority, Priority::Speculative,
            "a prepared attachment never inherits foreground admission from an ordinary cached recipe");
        assert!(
            !encoding.admissions.live_is_waiting(),
            "preparation cannot preempt background work"
        );
        let mut active = request("active-purpose", 0.0);
        active.kind = SessionKind::Transcode { height: 144 };
        active.automatic = true;
        serve
            .try_create(
                VodRecipeRequest {
                    admission_priority: Priority::Live,
                    encoding: Some(Arc::clone(&encoding)),
                    ..(&active).into()
                },
                &file,
                &settings(),
                VodAttribution {
                    user_name: "test",
                    item_title: "active",
                    supersession_user: "test",
                },
                "active-purpose".into(),
            )
            .await
            .expect("active attachment on the same cache");
        assert!(Arc::ptr_eq(
            &rendition,
            &rendition_of(&serve, "active-purpose").await
        ));
        {
            let readers = rendition.readers.lock().await;
            assert_eq!(
                readers["prepared-purpose"].admission_priority,
                Priority::Speculative
            );
            assert_eq!(readers["active-purpose"].admission_priority, Priority::Live);
            assert_eq!(
                reader_admission_priority(&serve.shared.pool, &rendition, &readers),
                Some(Priority::Live)
            );
        }
        serve.end("active-purpose", Terminal::Deleted).await;
        {
            let readers = rendition.readers.lock().await;
            assert_eq!(
                reader_admission_priority(&serve.shared.pool, &rendition, &readers),
                Some(Priority::Speculative)
            );
        }
        assert_eq!(
            encoding.is_speculative(),
            cached_trial,
            "shared recipe state is unchanged"
        );
        serve.end("prepared-purpose", Terminal::Deleted).await;
        drop(background);
    }
}

#[tokio::test]
async fn playback_info_stream_format_is_the_attached_frozen_recipe() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let (file, encoding) = encoded_fixture(base.path()).await;
    let mut rendition = synthetic_rendition(base.path()).await;
    let live = Arc::get_mut(&mut rendition).expect("unshared rendition");
    live.recipe.file = file;
    // Source tags cannot turn an ordinary frozen SDR encoding into DV. Only
    // its own admitted processing plan may describe a processed DV carrier.
    live.recipe.file.hdr = Some("dolby_vision".into());
    live.recipe.file.dolby_vision.profile = Some(7);
    live.recipe.encoding = Some(Arc::clone(&encoding));
    let touched = Instant::now();
    insert_control_session(&serve, "attached-a", rendition.clone(), touched).await;
    // A saved setting cannot relabel an already frozen rendition as Metal.
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::MACOS_VIDEO_PROCESSING_ENABLED,
            "true",
        )
        .await
        .expect("operator preference");
    let status = serve.status("attached-a").await.expect("attached status");
    let json = serde_json::to_value(status).expect("status JSON");
    assert_eq!(json["stream_format"]["video_codec"], "h264");
    assert_eq!(json["stream_format"]["width"], 256);
    assert_eq!(json["stream_format"]["height"], 144);
    assert_eq!(json["stream_format"]["dimensions_basis"], "recipe");
    assert_eq!(json["stream_format"]["video_action"], "encode");
    // An ordinary encoding delivers its plan's encoder; only an admitted
    // processing graph reports a different one.
    assert_eq!(encoding.processed_window_encoder(), None);
    assert_eq!(encoding.delivered_output_encoder(), "libx264");
    assert_eq!(json["stream_format"]["encoder"], "libx264");
    assert_eq!(json["stream_format"]["pipeline"], "cpu");
    assert_eq!(json["stream_format"]["dynamic_range"], "sdr");
    assert_eq!(json["stream_format"]["rendition_id"], rendition.key);
    assert_eq!(json["stream_format"]["ffmpeg_build"], encoding.ffmpeg_build);
    assert!(
        json["tone_map_peak_nits"].is_null(),
        "an SDR encode has no HDR tone-map peak"
    );
    assert_eq!(
        *serve.shared.sessions.lock().await["attached-a"]
            .last_touch
            .lock()
            .expect("touch"),
        touched
    );
}

#[tokio::test]
async fn playback_info_stream_format_copy_does_not_relabel_source_hdr_as_output() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let mut rendition = synthetic_rendition(base.path()).await;
    let live = Arc::get_mut(&mut rendition).expect("unshared rendition");
    live.recipe.file.video_codec = Some("hevc".into());
    live.recipe.file.width = Some(3840);
    live.recipe.file.height = Some(2160);
    live.recipe.file.hdr = Some("dolby_vision".into());
    insert_control_session(&serve, "copy-a", rendition, Instant::now()).await;
    let status = serve.status("copy-a").await.expect("copy status");
    let json = serde_json::to_value(status).expect("status JSON");
    assert_eq!(json["stream_format"]["width"], 3840);
    assert_eq!(json["stream_format"]["height"], 2160);
    assert_eq!(json["stream_format"]["video_action"], "copy");
    assert_eq!(json["stream_format"]["dimensions_basis"], "source_copy");
    assert_eq!(json["stream_format"]["encoder"], "copy");
    assert!(
        json["stream_format"]["dynamic_range"].is_null(),
        "copy can change DV signaling"
    );
    assert!(json["tone_map_peak_nits"].is_null());
}

/// The shared sent-stream description (playback info §6 item 9) is keyed to
/// the session and rendition, reports an encode's plan as planned values, and
/// states a copy without repeating the source's size or range.
#[tokio::test]
async fn sent_stream_is_keyed_to_the_session_and_never_relabels_source_values() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let (file, encoding) = encoded_fixture(base.path()).await;
    let mut encoded = synthetic_rendition(base.path()).await;
    let live = Arc::get_mut(&mut encoded).expect("unshared rendition");
    live.recipe.file = file;
    live.recipe.encoding = Some(Arc::clone(&encoding));
    insert_control_session(&serve, "sent-encode", encoded.clone(), Instant::now()).await;
    let json = serde_json::to_value(serve.status("sent-encode").await.expect("status"))
        .expect("status JSON");
    let sent = &json["sent_stream"];
    assert_eq!(
        sent["session"],
        serde_json::json!({"kind": "hls", "id": "sent-encode"})
    );
    assert_eq!(sent["rendition"], encoded.key);
    assert_eq!(
        sent["packaging"],
        serde_json::json!({"value": "hls", "basis": "planned"})
    );
    assert_eq!(
        sent["container"],
        serde_json::json!({"value": "fmp4", "basis": "planned"})
    );
    let planned = |value: serde_json::Value| serde_json::json!({"value": value, "basis": "planned"});
    assert_eq!(sent["video"]["action"], planned("encode".into()));
    assert_eq!(sent["video"]["codec"], planned("h264".into()));
    assert_eq!(sent["video"]["width"], planned(256.into()));
    assert_eq!(sent["video"]["height"], planned(144.into()));
    assert_eq!(sent["video"]["dynamic_range"], planned("sdr".into()));
    assert_eq!(
        sent["video"]["frame_rate"]["value"],
        serde_json::json!({
            "numerator": encoding.grid.numerator,
            "denominator": encoding.grid.denominator,
        })
    );

    // A Dolby Vision Profile 7 copy, once stripped for a client without
    // Dolby Vision and once converted to 8.1 for one that takes only 8.
    for (session, video, expected) in [
        (
            "sent-copy-strip",
            plurx_core::transcode::CopyVideoOptions::new(true, false),
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("hdr10".into()),
            }),
        ),
        (
            "sent-copy-convert",
            plurx_core::transcode::CopyVideoOptions::new(true, true)
                .with_dolby_vision_conversion(true),
            serde_json::json!({
                "action": planned("copy".into()),
                "dynamic_range": planned("dolby_vision".into()),
                "dolby_vision_profile": planned(8.into()),
            }),
        ),
    ] {
        let mut copied = synthetic_rendition(&base.path().join(session)).await;
        let live = Arc::get_mut(&mut copied).expect("unshared rendition");
        live.recipe.file.video_codec = Some("hevc".into());
        live.recipe.file.width = Some(3840);
        live.recipe.file.height = Some(2160);
        live.recipe.file.hdr = Some("dolby_vision".into());
        live.recipe.file.dolby_vision.profile = Some(7);
        live.recipe.video = video;
        insert_control_session(&serve, session, copied, Instant::now()).await;
        let json = serde_json::to_value(serve.status(session).await.expect("status"))
            .expect("status JSON");
        assert_eq!(
            json["sent_stream"]["session"],
            serde_json::json!({"kind": "hls", "id": session})
        );
        // The copy's signalling is planned; the source's size, codec and
        // profile 7 are not output values, so no key carries them.
        assert_eq!(json["sent_stream"]["video"], expected, "{session}");
    }
}

/// Two source tracks, French then English, on the file every fixture here
/// carries.
fn two_language_file(file: &mut plurx_core::domain::MediaFile) {
    file.audio_streams = vec![
        plurx_core::domain::AudioStream {
            index: 0,
            codec: "ac3".into(),
            channels: Some(6),
            language: Some("fre".into()),
            ..Default::default()
        },
        plurx_core::domain::AudioStream {
            index: 1,
            codec: "ac3".into(),
            channels: Some(6),
            language: Some("eng".into()),
            ..Default::default()
        },
    ];
}

#[tokio::test]
async fn sent_stream_reports_the_soundtrack_a_muxed_rendition_plans() {
    use plurx_core::playback::audio::{AudioAction, AudioDelivery};
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let planned = |value: serde_json::Value| serde_json::json!({"value": value, "basis": "planned"});
    let typed = |action| AudioDelivery {
        action,
        downmix: None,
        reason: "test".into(),
        source_index: None,
    };
    for (session, aac, delivery, expected) in [
        (
            "audio-typed-encode",
            true,
            Some(typed(AudioAction::Encode {
                codec: "aac".into(),
                channels: 6,
                layout: None,
                bitrate_kbps: 384,
                sample_rate: 48_000,
            })),
            serde_json::json!({
                "action": planned("encode".into()),
                "source_index": planned(1.into()),
                "codec": planned("aac".into()),
                "channels": planned(6.into()),
                "bitrate_bps": planned(384_000.into()),
                "language": planned("eng".into()),
            }),
        ),
        (
            "audio-typed-copy",
            false,
            Some(typed(AudioAction::Copy {
                codec: "ac3".into(),
                channels: 6,
            })),
            serde_json::json!({
                "action": planned("copy".into()),
                "source_index": planned(1.into()),
                "language": planned("eng".into()),
            }),
        ),
        (
            // The legacy flag says AAC and nothing about its format.
            "audio-legacy-aac",
            true,
            None,
            serde_json::json!({
                "action": planned("encode".into()),
                "source_index": planned(1.into()),
                "codec": planned("aac".into()),
                "language": planned("eng".into()),
            }),
        ),
        (
            "audio-legacy-copy",
            false,
            None,
            serde_json::json!({
                "action": planned("copy".into()),
                "source_index": planned(1.into()),
                "language": planned("eng".into()),
            }),
        ),
    ] {
        let mut rendition = synthetic_rendition(&base.path().join(session)).await;
        let live = Arc::get_mut(&mut rendition).expect("unshared rendition");
        two_language_file(&mut live.recipe.file);
        live.recipe.audio_index = Some(1);
        live.recipe.aac = aac;
        live.recipe.audio_delivery = delivery;
        insert_control_session(&serve, session, rendition, Instant::now()).await;
        let json = serde_json::to_value(serve.status(session).await.expect("status"))
            .expect("status JSON");
        assert_eq!(json["sent_stream"]["audio"], expected, "{session}");
    }
}

#[tokio::test]
async fn sent_stream_names_the_split_default_soundtrack_from_its_own_recipe() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let planned = |value: serde_json::Value| serde_json::json!({"value": value, "basis": "planned"});
    let (_, mut encoded) = encoded_fixture(base.path()).await;
    let aac = Arc::get_mut(&mut encoded).expect("fresh soundtrack recipe");
    aac.shared_audio = plurx_core::transcode::VodSharedAudioRecipe::from_plan(&aac.plan);
    let shared = aac.shared_audio.clone().expect("AAC soundtrack recipe");
    let mut copied = aac.clone_with_admissions_for_test(aac.admissions.clone()).await;
    Arc::get_mut(&mut copied)
        .expect("fresh copy recipe")
        .shared_audio
        .as_mut()
        .expect("soundtrack")
        .select_source_copy(
            plurx_core::transcode::VodSourceAudio::new("ac3", 6, 0, vec![([0; 32], 1536)])
                .expect("source copy proof"),
        )
        .then_some(())
        .expect("copy selected");

    // A split copy: one soundtrack per source stream, attached in rendition
    // order (English sorts first here), under the shared video.
    let child = |name: &str, index: i64, encoding: &Arc<crate::vodencode::Encoding>| {
        let path = base.path().join(name);
        let encoding = Arc::clone(encoding);
        async move {
            let mut rendition = synthetic_rendition(&path).await;
            let live = Arc::get_mut(&mut rendition).expect("unshared soundtrack");
            two_language_file(&mut live.recipe.file);
            live.recipe.audio_index = Some(index);
            live.recipe.encoding = Some(encoding);
            rendition
        }
    };
    let english = child("soundtrack-eng", 1, &encoded).await;
    let french = child("soundtrack-fre", 0, &copied).await;
    for (session, requested, companion, expected) in [
        (
            // Nothing requested: the master's default is the first soundtrack.
            "split-default",
            None,
            false,
            serde_json::json!({
                "action": planned("encode".into()),
                "source_index": planned(1.into()),
                "codec": planned("aac".into()),
                "channels": planned(shared.audio_channels().into()),
                "bitrate_bps": planned((u64::from(shared.audio_bitrate_kbps()) * 1000).into()),
                "language": planned("eng".into()),
            }),
        ),
        (
            // French requested: its soundtrack is a prepared source copy, so
            // the provisional AAC plan is not what it sends.
            "split-requested",
            Some(0),
            false,
            serde_json::json!({
                "action": planned("copy".into()),
                "source_index": planned(0.into()),
                "language": planned("fre".into()),
            }),
        ),
        (
            // English requested beside an encoded picture, and its verified
            // French-tagged sibling copied: described for the request, with
            // what is really sent.
            "companion",
            Some(1),
            true,
            serde_json::json!({
                "action": planned("copy".into()),
                "source_index": planned(1.into()),
                "codec": planned("ac3".into()),
                "channels": planned(6.into()),
                "language": planned("fre".into()),
            }),
        ),
    ] {
        let mut video = synthetic_rendition(&base.path().join(session)).await;
        let live = Arc::get_mut(&mut video).expect("unshared video");
        two_language_file(&mut live.recipe.file);
        live.recipe.audio_excluded = true;
        insert_control_session(&serve, session, video, Instant::now()).await;
        {
            let mut sessions = serve.shared.sessions.lock().await;
            let parent = sessions.get_mut(session).expect("parent fixture");
            parent.requested_audio_index = requested;
            let soundtracks = if companion {
                parent.vod_copy_layout =
                    Some(plurx_core::transcode::VodCopyLayout::EncodedCompanionV1 {
                        producer_id: "a".repeat(64),
                        video_rendition_id: "b".repeat(64),
                        video_init_id: "c".repeat(64),
                        soundtrack: plurx_core::transcode::VodSoundtrackIdentity {
                            source_index: 0,
                            rendition_id: "d".repeat(64),
                            init_id: "e".repeat(64),
                            source_copy: true,
                            prepared_truehd: None,
                        },
                    });
                vec![&french]
            } else {
                vec![&english, &french]
            };
            for soundtrack in soundtracks {
                parent.children.push(ParentMediaReader {
                    versioned_family: true,
                    companion_bootstrap: false,
                    controlled: false,
                    candidate_id: None,
                    reader_id: uuid::Uuid::new_v4().to_string(),
                    rendition: Arc::clone(soundtrack),
                    _reservation: None,
                });
            }
        }
        let json = serde_json::to_value(serve.status(session).await.expect("status"))
            .expect("status JSON");
        assert_eq!(json["sent_stream"]["audio"], expected, "{session}");
        // The shared video sends no soundtrack of its own.
        assert_eq!(json["sent_stream"]["video"]["action"], planned("copy".into()));
    }
}

async fn fetched_bytes(serve: &Arc<VodServe>, session: &str, name: &str) -> Vec<u8> {
    let mut ready = fetch(serve, session, name).await;
    let read = ready
        .file
        .read_all_bounded(
            ready.len,
            Instant::now() + std::time::Duration::from_secs(30),
        )
        .await;
    let bytes = match read {
        Ok(bytes) => bytes,
        Err(error) => {
            // Name the exact file and, for a finite rendition, where its
            // producer stood, so a lane failure localizes itself.
            #[cfg(target_os = "linux")]
            let producer = rendition_of(serve, session)
                .await
                .dir
                .finite_producer()
                .map(|producer| {
                    format!(
                        "{:?}, {}, start entry {}",
                        producer.belief(),
                        producer.idle_stage(),
                        producer.start_entry()
                    )
                });
            #[cfg(not(target_os = "linux"))]
            let producer: Option<String> = None;
            panic!(
                "read served {name} ({} bytes): {error:?}; finite producer: {producer:?}",
                ready.len
            );
        }
    };
    assert_eq!(bytes.len() as u64, ready.len);
    bytes.to_vec()
}

#[tokio::test]
async fn encoded_identity_never_shares_a_renderer_across_processes() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("process-isolated identity");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let dependency = base.path().join("driver");
    tokio::fs::write(&dependency, b"same renderer inputs")
        .await
        .expect("driver identity");
    let mutable = Arc::get_mut(&mut encoding).expect("unique recipe");
    mutable.engine = crate::ffmpeg::EncodedEngine::capture_test_objects(
        std::slice::from_ref(&dependency),
        "node-a-process",
    )
    .await
    .expect("first process");
    let first = mutable.identity(&file, 96.0);
    mutable.engine = crate::ffmpeg::EncodedEngine::capture_test_objects(
        std::slice::from_ref(&dependency),
        "node-b-process",
    )
    .await
    .expect("other process");
    let other = mutable.identity(&file, 96.0);
    assert_ne!(
        first, other,
        "different nodes must never share encoded bytes"
    );
}

#[tokio::test]
async fn fresh_shared_audio_publication_reports_service_for_its_original_generation() {
    use crate::vodgen::Sink as _;
    use plurx_core::resource_observation::{ServiceUnit, WorkPhase};

    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("shared soundtrack service");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let audio = Arc::get_mut(&mut encoding).expect("fresh soundtrack recipe");
    audio.shared_audio = plurx_core::transcode::VodSharedAudioRecipe::from_plan(&audio.plan);
    assert!(audio.shared_audio.is_some());
    // The pool, not this host's core count, decides whether the recipe fits.
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &encoding.resources().cpu_threads.max(1).to_string(),
        )
        .await
        .expect("one recipe exactly fills the pool");
    let (serve, _serve_runtime) = local_serve_with_runtime(
        base.path().to_path_buf(),
        Arc::new(SqliteStore::open_in_memory().expect("schedule store")),
    )
    .await;
    let (_, first, next) = encoded_pair(&serve, &file, &encoding, 0).await;
    let encoding = encoding
        .clone_with_admissions_for_test(encoding.admissions.clone())
        .await;
    let mut rendition = synthetic_rendition(&base.path().join("audio-publication")).await;
    let audio = Arc::get_mut(&mut rendition).expect("unattached soundtrack fixture");
    audio.key = "a5".repeat(32);
    audio.plan = encoding.media_plan(file.duration_ms.expect("source duration"));
    audio.timescale = audio.plan.timescale;
    audio.manifest = Mutex::new(Manifest::new(audio.plan.clone()));
    audio.publication_versions = StdMutex::new(vec![None; audio.plan.len()]);
    audio.recipe.file = file;
    audio.recipe.encoding = Some(Arc::clone(&encoding));
    let generation = rendition.gen_epoch.load(Relaxed);
    encoding.reset_active_production(generation, true);
    let sink = RenditionSink {
        retirement: tokio_util::sync::CancellationToken::new(),
        shared: Arc::clone(&serve.shared),
        rendition: Arc::clone(&rendition),
        epoch: generation,
    };
    sink.materialize(0, first.clone())
        .await
        .expect("fresh AAC publication");
    let (event, observation) = encoding
        .resource_service_sample(Instant::now())
        .expect("AAC service sample");
    let end = rendition
        .plan
        .entry(0)
        .expect("first AAC interval")
        .end_ticks();
    assert_eq!(observation.generation, generation);
    assert_eq!(observation.phase, WorkPhase::Producing);
    assert_eq!(observation.unit, ServiceUnit::MediaMilliseconds);
    assert_eq!(
        observation.completed,
        ticks_to_ms(end, rendition.timescale) as u64
    );
    assert!(encoding.active_production_evidence().is_none());

    let parent = uuid::Uuid::new_v4().to_string();
    let primary = synthetic_rendition(&base.path().join("audio-parent")).await;
    insert_control_session(&serve, &parent, primary, Instant::now()).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&parent)
        .expect("parent fixture")
        .children
        .push(ParentMediaReader {
            versioned_family: true,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: uuid::Uuid::new_v4().to_string(),
            rendition: Arc::clone(&rendition),
            _reservation: None,
        });
    let status = serve.status(&parent).await.expect("parent status");
    assert_eq!(status.audio_resource_service, Some(observation));
    assert!(status.resource_service.is_none());

    sink.materialize(0, first)
        .await
        .expect("retained AAC replay");
    assert_eq!(
        encoding
            .resource_service_sample(Instant::now())
            .expect("unchanged service sample")
            .0
            .at,
        event.at
    );
    rendition.gen_epoch.fetch_add(1, Relaxed);
    let stale = sink
        .materialize(1, next)
        .await
        .expect_err("stale producer cannot publish");
    assert_eq!(stale.kind(), std::io::ErrorKind::NotFound);
    assert_eq!(
        encoding
            .resource_service_sample(Instant::now())
            .expect("unchanged service sample")
            .0
            .at,
        event.at
    );
    assert!(serve
        .status(&parent)
        .await
        .expect("parent status")
        .audio_resource_service
        .is_none());
    assert!(serve.end(&parent, Terminal::Deleted).await);
}

/// Bounds a wait whose length this test does not check. Only a hang guard.
///
/// Every read of a finite rendition journals its open, read and close, so a step
/// that verifies a family or a quality schedule is dozens of durable writes and
/// takes as long as the host's disk makes them take. This test therefore says
/// nothing about production's 12 s schedule budget, which the HTTP layer sets.
/// The cost that once broke it, replaying the journal for each read, is pinned by
/// `transferred_output_replays_its_history_once_and_again_when_the_transfer_row_differs`.
const FINITE_IO_HANG_GUARD: Duration = Duration::from_secs(60);

#[tokio::test]
async fn shared_audio_vod_reserves_cpu_only_and_publishes_one_audio_track() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("shared soundtrack");
    let schedule_store = Arc::new(SqliteStore::open_in_memory().expect("schedule store"));
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let mutable = Arc::get_mut(&mut encoding).expect("unique recipe");
    mutable.store = schedule_store.clone();
    let video_identity = mutable.identity(&file, 4.0);
    mutable.shared_audio = plurx_core::transcode::VodSharedAudioRecipe::from_plan(&mutable.plan);
    assert!(mutable.shared_audio.is_some());
    mutable.resources = crate::admission::TranscodeResourceEstimate {
        hardware_slot: true,
        cpu_threads: 1,
        decoder_threads: None,
    };
    let soundtrack_identity = mutable.identity(&file, 4.0);
    assert_ne!(video_identity, soundtrack_identity);
    mutable.options.video_bitrate_kbps += 1000;
    refresh_encoded_plan(&file, mutable);
    mutable.resources.hardware_slot = true;
    mutable.resources.cpu_threads = 1;
    assert_eq!(soundtrack_identity, mutable.identity(&file, 4.0));
    assert_eq!(mutable.media_plan(4_000).timescale, 48_000);
    let soundtrack = mutable.media_plan(4_000);
    let last = soundtrack.entries.last().expect("soundtrack tail");
    let soundtrack_end = last.start_ticks + last.duration_ticks;
    assert_eq!(soundtrack_end, mutable.grid.shared_audio_end_ticks(4_000));
    let arguments = mutable.args(&file, 0.0, 4.0);
    let duration_arg = arguments
        .windows(2)
        .find(|pair| pair[0] == "-t")
        .expect("audio duration");
    let encoded_end: f64 = duration_arg[1].parse().expect("duration seconds");
    assert!((encoded_end - soundtrack_end as f64 / 48_000.0).abs() < 1e-9);
    assert!(mutable
        .media_plan(4_000)
        .entries
        .iter()
        .all(|entry| entry.kind == plurx_core::segplan::PlanEntryKind::AudioTail));
    assert!(!mutable.resources().hardware_slot);
    assert_eq!(mutable.resources().cpu_threads, 3);
    assert!(encoding
        .try_permit_after(std::future::ready(Ok(
            (Some("0".into()), Some("2".into()),)
        )))
        .await
        .is_none());
    let permit = encoding
        .try_permit_after(std::future::ready(Ok((Some("0".into()), Some("3".into())))))
        .await
        .expect("audio admits without a video hardware slot");
    assert_eq!(encoding.admissions.software_in_use(), 3);
    let recipe = Recipe {
        audio_excluded: false,
        source_telemetry: false,
        retained_logical: None,
        measured_candidate: None,
        file: file.clone(),
        audio_index: None,
        aac: true,
        audio_delivery: None,
        video: CopyVideoOptions::new(false, false),
        dv_refit_gain: None,
        source_object_version: Some(encoding.source_object_version.clone()),
        cluster_cache_key: None,
        copy_index_init_contract: None,
        split_video_index_artifact: None,
        encoding: Some(Arc::clone(&encoding)),
    };
    let producer_args = recipe_pipe_args(&recipe, 0.0, false);
    let duration_arg = producer_args
        .windows(2)
        .find(|pair| pair[0] == "-t")
        .expect("producer duration");
    let producer_end: f64 = duration_arg[1].parse().expect("producer end");
    let plan = encoding.media_plan(file.duration_ms.expect("source duration"));
    let tail = plan.entries.last().expect("planned tail");
    assert!(
        (producer_end - (tail.start_ticks + tail.duration_ticks) as f64 / 48_000.0).abs() < 1e-9,
        "production must not round an already aligned end onto another frame"
    );
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error"])
        .args(encoding.args(&file, 0.0, 4.0))
        .kill_on_drop(true)
        .output()
        .await
        .expect("encode soundtrack");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut reader = FragmentReader::new();
    reader.push(&output.stdout);
    let Some(Unit::Init(init)) = reader.next_unit().expect("soundtrack init") else {
        panic!("soundtrack must start with an init");
    };
    assert_eq!(init.tracks.len(), 1);
    assert_eq!(init.tracks[0].kind, plurx_core::fmp4::TrackKind::Audio);
    assert_eq!(init.tracks[0].timescale, 48_000);
    let facts = encoding
        .shared_audio
        .as_ref()
        .expect("soundtrack recipe")
        .verify_init(&init)
        .expect("actual soundtrack matches frozen recipe");
    assert_eq!(facts.codec, "mp4a.40.2");
    assert!(matches!(
        reader.next_unit().expect("soundtrack media"),
        Some(Unit::Fragment(_))
    ));
    drop(permit);
    assert_eq!(encoding.admissions.software_in_use(), 0);
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "3")
        .await
        .expect("bounded audio policy");
    let (serve, _serve_runtime) = local_serve_with_runtime(
        base.path().join("shared-audio-cache"),
        schedule_store.clone(),
    )
    .await;
    // The soundtrack stays registered and dormant, as production caches it.
    let (cached_init, first, second, _) = encoded_pair_kept(&serve, &file, &encoding, 0).await;
    let soundtrack = serve
        .shared
        .renditions
        .lock()
        .await
        .values()
        .find(|rendition| {
            rendition
                .recipe
                .encoding
                .as_ref()
                .is_some_and(|encoding| encoding.shared_audio.is_some())
        })
        .cloned()
        .expect("cached real soundtrack");
    wait_until(
        "cached soundtrack releases the fixture reader's encoder credit",
        FINITE_IO_HANG_GUARD,
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
    let parent = uuid::Uuid::new_v4().to_string();
    let other = uuid::Uuid::new_v4().to_string();
    let mut video = encoding
        .clone_with_admissions_for_test(encoding.admissions.clone())
        .await;
    let mutable = Arc::get_mut(&mut video).expect("new video recipe");
    mutable.shared_audio = None;
    mutable.options.normalized_geometry = true;
    mutable.options.video_sample_envelope =
        plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50;
    mutable.options.effective_rate_control = plurx_core::transcode::EffectiveRateControl::Vbr;
    refresh_encoded_plan(&file, mutable);
    let budget = video.resources().cpu_threads + encoding.resources().cpu_threads;
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &(budget - 1).to_string(),
        )
        .await
        .expect("one missing CPU credit");
    let mut parent_request = request(&parent, 0.0);
    parent_request.kind = SessionKind::Transcode {
        height: video.options.target_height,
    };
    parent_request.continuous_media = Some(Box::new(crate::transcode::ContinuousMediaRequest {
        controlled: false,
        autonomous_companion: None,
        companion_catalog: None,
        family_descriptor: None,
        companion_context: None,
        version: 1,
        family_generation: uuid::Uuid::new_v4().to_string(),
        role: crate::transcode::ContinuousMediaRole::Video,
    }));
    let attach = || VodRecipeRequest {
        split_soundtracks: Vec::new(),
        admission_priority: crate::admission::Priority::Live,
        root_admission: None,
        measured_candidate: None,
        retained_capture: RetainedOutputCapture::New,
        companion: None,
        request: &parent_request,
        encoding: Some(Arc::clone(&video)),
        soundtrack: Some(Arc::clone(&encoding)),
    };
    let attribution = VodAttribution {
        user_name: "test",
        item_title: "paired continuous attachment",
        supersession_user: "test",
    };
    let rendition_keys = async || {
        serve
            .shared
            .renditions
            .lock()
            .await
            .keys()
            .cloned()
            .collect::<std::collections::HashSet<_>>()
    };
    let refund_refused_family = async |previous: &std::collections::HashSet<String>,
                                       unrelated_threads: usize| {
        let current = rendition_keys().await;
        let new_keys = current.difference(previous).collect::<Vec<_>>();
        // A finite rendition can finish building before family admission
        // refuses. Collect those dormant builds while the unrelated credit
        // remains live, and wait for their original close owners to refund.
        wait_until(
            "refused family returns its finite compatibility credits",
            FINITE_IO_HANG_GUARD,
            async || {
                for key in &new_keys {
                    serve.shared.purge_if_dormant(key, Duration::ZERO).await;
                }
                encoding.admissions.software_in_use() == unrelated_threads
            },
        )
        .await;
    };
    // Idle exclusive-family admission is legal; refusal requires real
    // unrelated work, while retaining the original one-thread-short budget.
    let unrelated_live = encoding
        .admissions
        .try_admit_software(budget - 1, 1, crate::admission::Priority::Live)
        .expect("unrelated live CPU credit");
    assert_eq!(
        encoding.admissions.software_in_use(),
        unrelated_live.threads()
    );
    let previous = rendition_keys().await;
    assert!(serve
        .try_create(attach(), &file, &settings(), attribution, parent.clone())
        .await
        .is_err());
    assert!(!serve.shared.sessions.lock().await.contains_key(&parent));
    assert!(soundtrack.readers.lock().await.is_empty());
    refund_refused_family(&previous, unrelated_live.threads()).await;
    drop(unrelated_live);
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "refused group leaves no partial capacity"
    );
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &budget.to_string(),
        )
        .await
        .expect("exact group budget");
    serve
        .try_create(attach(), &file, &settings(), attribution, parent.clone())
        .await
        .expect("atomic paired parent attachment");
    let video_rendition = rendition_of(&serve, &parent).await;
    {
        let sessions = serve.shared.sessions.lock().await;
        let children = &sessions[&parent].children;
        assert_eq!(children.len(), 2);
        assert!(children.iter().all(|child| child._reservation.is_some()));
        assert!(children
            .iter()
            .any(|child| Arc::ptr_eq(&child.rendition, &soundtrack)));
        assert!(children
            .iter()
            .any(|child| Arc::ptr_eq(&child.rendition, &video_rendition)));
    }
    assert_eq!(encoding.admissions.software_in_use(), budget);
    insert_control_session(&serve, &other, Arc::clone(&soundtrack), Instant::now()).await;
    let deadline = || Instant::now() + FINITE_IO_HANG_GUARD;
    let playlist = serve
        .child_playlist_before(&parent, "audio", &soundtrack.key, deadline())
        .await
        .expect("parent")
        .result
        .expect("actual AAC playlist")
        .expect("owned audio");
    let playlist = String::from_utf8(playlist).expect("playlist UTF-8");
    let init_sha = hex::encode(Sha256::digest(&cached_init));
    assert!(playlist.contains(&format!("init/{init_sha}.mp4")));
    assert!(playlist.contains("#EXTINF:2.005333,\nsegment/0.m4s"));
    assert!(playlist.ends_with("#EXT-X-ENDLIST\n"));
    assert!(serve
        .child_playlist_before(&other, "audio", &soundtrack.key, deadline())
        .await
        .expect("other parent")
        .result
        .expect("lookup")
        .is_none());
    assert!(serve
        .child_playlist_before(&parent, "video", &soundtrack.key, deadline())
        .await
        .expect("parent")
        .result
        .expect("role refusal")
        .is_none());
    let mut request = ChildMediaRequest {
        role: "audio".into(),
        rendition: soundtrack.key.clone(),
        kind: "init".into(),
        object: format!("{init_sha}.mp4"),
    };
    let publication = serve
        .child_segment_before(&parent, &request, deadline())
        .await
        .expect("parent");
    let mut ready = publication.result.expect("init ready").expect("exact init");
    assert_eq!(ready.etag, init_sha);
    let child_init = ready
        .file
        .read_all_bounded(ready.len, Instant::now() + FINITE_IO_HANG_GUARD)
        .await
        .expect("verified open descriptor");
    assert_eq!(child_init, cached_init);
    assert!(
        serve
            .commit_resolved_media(&parent, &publication.owner, None)
            .await
    );
    request.object = format!("{}.mp4", "0".repeat(64));
    assert!(serve
        .child_segment_before(&parent, &request, deadline())
        .await
        .expect("parent")
        .result
        .expect("wrong init identity")
        .is_none());
    assert!(serve.end(&parent, Terminal::Deleted).await);
    assert!(serve.end(&other, Terminal::Deleted).await);
    for rendition in [&soundtrack, &video_rendition] {
        rendition.gen_epoch.fetch_add(1, Relaxed);
        let _ = rendition
            .slot
            .perform(
                Step::Terminate {
                    why: Termination::Idle,
                },
                || {},
            )
            .await;
        assert!(rendition.readers.lock().await.is_empty());
    }
    // On Linux the video role is finite: its dormant incarnation owns its
    // claim until the dormant purge retires it, and that close waits for
    // every strong alias. Hold only a Weak from here.
    drop(publication.owner);
    let video_key = video_rendition.key.clone();
    let _legacy_alias = (!cfg!(target_os = "linux")).then(|| Arc::clone(&video_rendition));
    let video_rendition = {
        let strong = video_rendition;
        Arc::downgrade(&strong)
    };
    serve
        .shared
        .purge_if_dormant(&video_key, Duration::ZERO)
        .await;
    // End and slot reap do not join an in-flight driver preparation pass. Wait
    // for that pass to observe the removed demand and release its permit too.
    wait_until(
        "shared audio family physically releases its credits",
        FINITE_IO_HANG_GUARD,
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
    assert!(
        soundtrack.retained_admission.current().is_none(),
        "cache owns no family credit"
    );
    if let Some(video_rendition) = video_rendition.upgrade() {
        assert!(
            video_rendition.retained_admission.current().is_none(),
            "cache owns no family credit"
        );
    }
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "End and confirmed reap release the whole group"
    );
    // End above tombstoned the paired parent, and a terminal session id never
    // starts again; the three-role family is a new presentation of the same playback.
    let parent = uuid::Uuid::new_v4().to_string();
    // Reuse the existing AAC campaign to exercise the real three-role parent.
    let mut companion = video
        .clone_with_admissions_for_test(encoding.admissions.clone())
        .await;
    let mutable = Arc::get_mut(&mut companion).expect("new companion recipe");
    mutable.options.target_height = 72;
    refresh_encoded_plan(&file, mutable);
    let companion_id = plurx_core::playback::candidate::CandidateId([9; 16]);
    let mut companion_request = parent_request.clone();
    companion_request.kind = SessionKind::Transcode { height: 72 };
    companion_request.candidate_context = Some(Box::new(
        crate::transcode::continuous_test_candidate_context(companion_id, [10; 32], 72),
    ));
    parent_request.candidate_context = Some(Box::new(
        crate::transcode::continuous_test_candidate_context(
            plurx_core::playback::candidate::CandidateId([7; 16]),
            [8; 32],
            72,
        ),
    ));
    let media = parent_request.continuous_media.as_mut().expect("role");
    media.autonomous_companion = Some(companion_id);
    let family_budget = budget + companion.resources().cpu_threads;
    let autonomous = || VodRecipeRequest {
        split_soundtracks: Vec::new(),
        admission_priority: crate::admission::Priority::Live,
        root_admission: None,
        measured_candidate: None,
        retained_capture: RetainedOutputCapture::New,
        request: &parent_request,
        encoding: Some(Arc::clone(&video)),
        soundtrack: Some(Arc::clone(&encoding)),
        companion: Some((companion_request.clone(), Arc::clone(&companion))),
    };
    #[cfg(target_os = "linux")]
    let retained_companion = {
        // Resolve the same video recipe as a single reader. A finished,
        // retained companion can attach to the family while a new primary
        // owns the node's one unprofiled producer slot.
        let session = uuid::Uuid::new_v4().to_string();
        let mut prewarm = companion_request.clone();
        prewarm.playback_id = session.clone();
        prewarm.continuous_media = None;
        serve
            .try_create(
                VodRecipeRequest {
                    encoding: Some(Arc::clone(&companion)),
                    ..VodRecipeRequest::from(&prewarm)
                },
                &file,
                &settings(),
                attribution,
                session.clone(),
            )
            .await
            .expect("companion prewarm attaches");
        let rendition = rendition_of(&serve, &session).await;
        let producer = rendition.dir.finite_producer().expect("finite companion");
        let entries = u64::try_from(rendition.plan.len()).expect("companion entries");
        let retained = Arc::downgrade(&rendition);
        drop(rendition);
        for index in 0..entries {
            drop(fetch(&serve, &session, &segment_name(index)).await);
        }
        wait_until(
            "the companion finishes and returns its own producer credit",
            FINITE_IO_HANG_GUARD,
            async || {
                producer.retained_without_producer() && encoding.admissions.software_in_use() == 0
            },
        )
        .await;
        assert!(serve.end(&session, Terminal::Deleted).await);
        retained
    };
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &(family_budget - 1).to_string(),
        )
        .await
        .expect("one short family budget");
    // This separate refusal phase also needs unrelated live work: a whole
    // oversized family is otherwise allowed to own the idle pool.
    let unrelated_live = encoding
        .admissions
        .try_admit_software(family_budget - 1, 1, crate::admission::Priority::Live)
        .expect("unrelated live CPU credit for autonomous refusal");
    assert_eq!(
        encoding.admissions.software_in_use(),
        unrelated_live.threads()
    );
    let previous = rendition_keys().await;
    assert!(serve
        .try_create(
            autonomous(),
            &file,
            &settings(),
            attribution,
            parent.clone()
        )
        .await
        .is_err());
    assert!(!serve.shared.sessions.lock().await.contains_key(&parent));
    assert!(soundtrack.readers.lock().await.is_empty());
    refund_refused_family(&previous, unrelated_live.threads()).await;
    drop(unrelated_live);
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "three-role refusal is atomic"
    );
    encoding
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &family_budget.to_string(),
        )
        .await
        .expect("whole family budget");
    serve
        .try_create(
            autonomous(),
            &file,
            &settings(),
            attribution,
            parent.clone(),
        )
        .await
        .expect("autonomous parent attachment");
    let owned = {
        let sessions = serve.shared.sessions.lock().await;
        assert_eq!(sessions[&parent].children.len(), 3);
        assert!(sessions[&parent]
            .children
            .iter()
            .all(|child| child._reservation.is_some()));
        #[cfg(target_os = "linux")]
        {
            let child = sessions[&parent]
                .children
                .iter()
                .find(|child| child.candidate_id == Some(companion_id))
                .expect("owned companion");
            assert!(std::sync::Weak::ptr_eq(
                &Arc::downgrade(&child.rendition),
                &retained_companion,
            ));
            let readers = child.rendition.readers.lock().await;
            assert!(
                readers
                    .get(&child.reader_id)
                    .expect("exact companion reader")
                    ._finite_slot
                    .is_some(),
                "the retained companion owns its private reader charge"
            );
        }
        sessions[&parent]
            .children
            .iter()
            .map(|child| Arc::clone(&child.rendition))
            .collect::<Vec<_>>()
    };
    assert_eq!(encoding.admissions.software_in_use(), family_budget);
    // Publishing the family binds it to the parent's durable route, so the
    // route exists before the first master is served, as a real start's does.
    let generation = uuid::Uuid::new_v4().to_string();
    // The durable recipe is the worker envelope a real start records: the
    // family bind only accepts a route whose recipe names this parent's video
    // role, its own candidate and its autonomous companion.
    let mut worker_request = parent_request.clone();
    worker_request.request_id = Some(generation.clone());
    let route_recipe = crate::media_sessions::RemoteStartRequest {
        retained_output_receiver: None,
        retained_output: None,
        candidate_catalog: None,
        candidate_id: parent_request
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id),
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: generation.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        source_size: file.size,
        source_mtime: file.mtime,
        typeless_playlist: false,
        library_channel: None,
        request: worker_request,
    };
    // A real start's route is owned by the node that serves it, and that node
    // schedules quality under its own id.
    let owner_node = serve
        .shared
        .cluster_node_id
        .clone()
        .expect("serving cluster node");
    activate_control_route_with_recipe(
        schedule_store.as_ref(),
        &parent,
        &generation,
        &owner_node,
        &serde_json::to_string(&route_recipe).expect("route recipe"),
    )
    .await;
    let master = serve
        .continuous_master_before(&parent, Instant::now() + FINITE_IO_HANG_GUARD)
        .await
        .expect("continuous parent");
    let master_text = master
        .result
        .expect("verified family")
        .expect("master presentation")
        .master_text()
        .expect("master text");
    assert_eq!(master_text.matches("#EXT-X-STREAM-INF:").count(), 2);
    assert_eq!(master_text.matches("#EXT-X-MEDIA:TYPE=AUDIO").count(), 1);
    assert!(!master_text.contains("AVERAGE-BANDWIDTH"));
    assert!(!master_text.contains("INDEPENDENT-SEGMENTS"));
    for rendition in &owned {
        let role = if rendition
            .recipe
            .encoding
            .as_ref()
            .expect("recipe")
            .shared_audio
            .is_some()
        {
            "audio"
        } else {
            "video"
        };
        assert!(master_text.contains(&format!("{role}/{}/index.m3u8", rendition.key)));
        assert!(serve
            .child_playlist_before(
                &parent,
                role,
                &rendition.key,
                Instant::now() + FINITE_IO_HANG_GUARD
            )
            .await
            .expect("parent child")
            .result
            .expect("verified child")
            .is_some());
    }
    assert_eq!(
        serve
            .continuous_master_before(&parent, Instant::now() + FINITE_IO_HANG_GUARD)
            .await
            .expect("same parent")
            .result
            .expect("stable family")
            .expect("master")
            .master_text()
            .expect("master text"),
        master_text
    );
    let description = serve
        .continuous_family_description_before(&parent, Instant::now() + FINITE_IO_HANG_GUARD)
        .await
        .expect("family parent")
        .result
        .expect("verified description")
        .expect("description bytes");
    let description: serde_json::Value = serde_json::from_slice(&description).expect("family JSON");
    assert_eq!(description["version"], 1);
    assert_eq!(description["mode"], "autonomous_reserved");
    assert_eq!(description["video"].as_array().expect("rungs").len(), 2);
    assert!(description["video"]
        .as_array()
        .expect("rungs")
        .iter()
        .any(|rung| rung["candidate_id"] == companion_id.to_hex()));
    assert!(description["video"]
        .as_array()
        .expect("rungs")
        .iter()
        .all(|rung| rung["candidate_id"].is_string()));
    assert_eq!(description["audio"]["rendition_id"], soundtrack.key);
    // Clients read each role's link rate beside its publication ceiling.
    for row in description["video"]
        .as_array()
        .expect("rungs")
        .iter()
        .chain([&description["audio"]])
    {
        let sustained = row["sustained_bps"].as_u64().expect("declared link rate");
        assert!(sustained > 0 && sustained < row["peak_bps"].as_u64().expect("ceiling"));
    }
    let verified = serve
        .verified_continuous_family_before(&parent, Instant::now() + FINITE_IO_HANG_GUARD)
        .await
        .expect("private family")
        .result
        .expect("verified facts")
        .expect("family");
    let rung = verified
        .family
        .video()
        .rungs()
        .iter()
        .find(|rung| verified.candidates.get(rung.rendition_id()) == Some(&companion_id))
        .expect("companion catalog provenance");
    // The durable descriptor never carries them: its bytes are compared exactly
    // on re-bind and parsed by older nodes during a rolling deploy.
    let durable: plurx_core::store::ContinuousFamilyDescription =
        serde_json::from_slice(&verified.description().expect("durable bytes"))
            .expect("the durable shape older nodes parse");
    assert_eq!(durable.video.len(), 2);
    assert!(
        !String::from_utf8(verified.description().expect("durable bytes"))
            .expect("utf8")
            .contains("sustained_bps")
    );
    let intervals = serve
        .quality_ready_before(
            &parent,
            &verified.family,
            rung.rendition_id(),
            rung.grid().numerator,
            0,
            Instant::now() + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("actual video and AAC readiness");
    assert_eq!(intervals.len(), 2);
    assert_eq!(intervals[0].through_tick, intervals[1].from_tick);
    assert!(intervals
        .iter()
        .all(|interval| interval.valid() && interval.rendition_id == rung.rendition_id()));
    use plurx_core::playback::continuous_quality::{
        QualityAttachment, QualityOperation, QualityState, QualityTransitionRequest,
    };
    let attachment = QualityAttachment {
        client_instance_id: uuid::Uuid::new_v4().to_string(),
        lifetime_id: "movie".into(),
        attachment_id: uuid::Uuid::new_v4().to_string(),
        family_id: verified.family.id().to_owned(),
    };
    let transaction_id = uuid::Uuid::new_v4().to_string();
    let prepare = QualityTransitionRequest {
        version: 1,
        generation: generation.clone(),
        control_epoch: 1,
        sequence: 1,
        attachment: attachment.clone(),
        transaction_id: transaction_id.clone(),
        operation: QualityOperation::Prepare {
            intent_revision: 1,
            target_rendition_id: rung.rendition_id().into(),
        },
    };
    let mut schedule = super::vod_serve_quality::QualityScheduleRequest {
        version: 1,
        generation: generation.clone(),
        control_epoch: 1,
        attachment,
        transition: Some(prepare.clone()),
        window: None,
        frontier: Some(super::vod_serve_quality::QualityAppendFrontier {
            timescale: rung.grid().numerator,
            through_tick: 0,
        }),
    };
    let preparation_started = Instant::now();
    let prepared = serve
        .quality_schedule_before(
            &parent,
            &owner_node,
            &schedule,
            preparation_started + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("owner prepares actual family");
    assert_eq!(
        prepared.ledger.transactions[0].state,
        QualityState::Ready,
        "owner preparation took {:?}",
        preparation_started.elapsed()
    );
    let replay = serve
        .quality_schedule_before(
            &parent,
            &owner_node,
            &schedule,
            Instant::now() + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("prepare replay");
    assert_eq!(prepared.receipt, replay.receipt);
    assert_eq!(
        prepared.ledger.transactions[0].preparation,
        replay.ledger.transactions[0].preparation
    );
    schedule.frontier = None;
    let mut transition = prepare.clone();
    transition.sequence = 2;
    transition.operation = QualityOperation::Scheduled {
        intervals: prepared.ledger.transactions[0].ready.clone(),
    };
    schedule.transition = Some(transition.clone());
    let reserved = serve
        .quality_schedule_before(
            &parent,
            &owner_node,
            &schedule,
            Instant::now() + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("physical reservation CAS");
    assert_eq!(
        reserved.ledger.transactions[0].state,
        QualityState::Scheduled
    );
    assert!(
        !reserved.ledger.shared_audio_reserved().is_empty(),
        "same CAS pins verified AAC dependencies"
    );
    // The store deduplicates physical dependencies by artifact id; the ledger
    // keeps append order. Compare the exact pins in the store's key order.
    let mut expected_pins = reserved.ledger.transactions[0].reserved.clone();
    expected_pins.sort_by(|left, right| left.artifact_id.cmp(&right.artifact_id));
    assert_eq!(
        schedule_store
            .quality_reserved_intervals(rung.rendition_id())
            .await
            .expect("durable video pins"),
        expected_pins
    );
    let mut window = schedule.clone();
    window.transition = None;
    window.window = Some(super::vod_serve_quality::QualityReadyWindow {
        transaction_id: transaction_id.clone(),
        frontier: super::vod_serve_quality::QualityAppendFrontier {
            timescale: rung.grid().numerator,
            through_tick: reserved.ledger.transactions[0].reserved[0].through_tick,
        },
    });
    let extended = serve
        .quality_schedule_before(
            &parent,
            &owner_node,
            &window,
            Instant::now() + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("next append window");
    assert_eq!(
        extended.ledger.latest_intent_revision,
        reserved.ledger.latest_intent_revision
    );
    assert_eq!(
        extended.ledger.accepted_sequence,
        reserved.ledger.accepted_sequence
    );
    assert_eq!(
        extended.ledger.transactions[0].reserved,
        reserved.ledger.transactions[0].reserved
    );
    assert_eq!(
        extended.ledger.shared_audio_reserved(),
        reserved.ledger.shared_audio_reserved()
    );
    assert!(
        extended.ledger.transactions[0].ready[0].from_tick
            >= reserved.ledger.transactions[0].reserved[0].through_tick
    );
    transition.sequence = 3;
    transition.operation = QualityOperation::CancelUnappended {
        completed: reserved.ledger.transactions[0].reserved.clone(),
    };
    schedule.transition = Some(transition.clone());
    let cancelled = serve
        .quality_schedule_before(
            &parent,
            &owner_node,
            &schedule,
            Instant::now() + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("lost append cancellation");
    assert_eq!(
        cancelled.ledger.transactions[0].state,
        QualityState::Appended
    );
    // Name the refusal: a missed deadline is an error too, and proves nothing.
    assert_eq!(
        serve
            .quality_schedule_before(
                &parent,
                &owner_node,
                &window,
                Instant::now() + FINITE_IO_HANG_GUARD
            )
            .await
            .err()
            .as_deref(),
        Some("quality window target is no longer wanted"),
        "cancelled intent cannot renew readiness"
    );
    assert_eq!(
        cancelled.ledger.transactions[0].reserved,
        reserved.ledger.transactions[0].reserved
    );
    assert_eq!(
        cancelled.ledger.shared_audio_reserved(),
        reserved.ledger.shared_audio_reserved()
    );
    transition.sequence = 4;
    transition.operation = QualityOperation::Disposed {
        artifacts: cancelled.ledger.transactions[0]
            .reserved
            .iter()
            .chain(cancelled.ledger.shared_audio_reserved())
            .map(|interval| interval.artifact_id.clone())
            .collect(),
    };
    schedule.transition = Some(transition);
    let disposed = serve
        .quality_schedule_before(
            &parent,
            &owner_node,
            &schedule,
            Instant::now() + FINITE_IO_HANG_GUARD,
        )
        .await
        .expect("named completed disposal");
    assert!(disposed.ledger.transactions[0].reserved.is_empty());
    assert!(disposed.ledger.shared_audio_reserved().is_empty());
    assert!(schedule_store
        .quality_reserved_intervals(rung.rendition_id())
        .await
        .expect("released pins")
        .is_empty());
    assert!(
        serve
            .commit_resolved_media(&parent, &master.owner, None)
            .await
    );
    assert!(serve.end(&parent, Terminal::Deleted).await);
    assert!(
        !serve
            .commit_resolved_media(&parent, &master.owner, None)
            .await,
        "ended master cannot commit"
    );
    assert_eq!(
        serve
            .quality_ready_before(
                &parent,
                &verified.family,
                rung.rendition_id(),
                rung.grid().numerator,
                0,
                Instant::now() + FINITE_IO_HANG_GUARD
            )
            .await
            .err()
            .as_deref(),
        Some("controlled parent ended"),
        "End refuses preparation"
    );
    // This fixture ends the local session directly. Public Stop also
    // terminates the durable route before the collector releases its slots.
    let ended = schedule_store
        .end_media_session(&parent, "deleted", crate::media_sessions::unix_ms())
        .await
        .expect("end the durable family route")
        .expect("the family route exists");
    assert_eq!(ended.state, "ended");
    assert_eq!(ended.incarnation_id, generation);
    drop(master.owner);
    let mut dormant = Vec::with_capacity(owned.len());
    for rendition in owned {
        rendition.gen_epoch.fetch_add(1, Relaxed);
        let _ = rendition
            .slot
            .perform(
                Step::Terminate {
                    why: Termination::Idle,
                },
                || {},
            )
            .await;
        assert!(rendition.readers.lock().await.is_empty());
        dormant.push((rendition.key.clone(), Arc::downgrade(&rendition)));
    }
    wait_until(
        "autonomous family physically releases its credits",
        FINITE_IO_HANG_GUARD,
        async || {
            // The collector needs all rich aliases to drain before it can
            // return the finite producer's original compatibility credit.
            for (key, _) in &dormant {
                serve.shared.purge_if_dormant(key, Duration::ZERO).await;
            }
            encoding.admissions.software_in_use() == 0
        },
    )
    .await;
    for rendition in dormant
        .iter()
        .filter_map(|(_, rendition)| rendition.upgrade())
    {
        assert!(
            rendition.retained_admission.current().is_none(),
            "cache owns no autonomous family credit"
        );
    }
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "every autonomous credit releases after reap"
    );
    let mut cached_reader = FragmentReader::new();
    cached_reader.push(&cached_init);
    let Some(Unit::Init(cached)) = cached_reader.next_unit().expect("cached AAC init") else {
        panic!("init first");
    };
    let audio = plurx_core::transcode::VodSharedAudioRendition::from_verified_init(
        &encoding.plan,
        encoding.shared_audio.as_ref().expect("AAC recipe"),
        &cached,
        &"f".repeat(64),
        &encoding.source_object_version,
    )
    .expect("verified cached AAC");
    let plan = encoding.media_plan(file.duration_ms.expect("source duration"));
    let verify = super::vod_serve_serve::verify_cached_shared_audio_interval;
    for (index, bytes) in [first, second].iter().enumerate() {
        let entry = &plan.entries[index];
        let interval = plurx_core::playback::continuous_quality::QualityInterval {
            artifact_id: hex::encode(Sha256::digest(bytes)),
            rendition_id: audio.rendition_id().into(),
            timescale: 48_000,
            from_tick: entry.start_ticks,
            through_tick: entry.end_ticks(),
            byte_length: bytes.len() as u64,
        };
        verify(&cached_init, bytes, &audio, &interval, false).expect("actual cached AAC samples");
        let mut shifted = interval.clone();
        shifted.from_tick += 1_024;
        shifted.through_tick += 1_024;
        assert!(verify(&cached_init, bytes, &audio, &shifted, false).is_err());
        let mut shortened = interval.clone();
        shortened.through_tick -= 1_024;
        assert!(verify(&cached_init, bytes, &audio, &shortened, false).is_err());
        let damaged = &bytes[..bytes.len() - 1];
        let mut truncated = interval.clone();
        truncated.artifact_id = hex::encode(Sha256::digest(damaged));
        truncated.byte_length = damaged.len() as u64;
        assert!(verify(&cached_init, damaged, &audio, &truncated, false).is_err());
    }
}

#[tokio::test]
async fn continuous_reservation_verifies_actual_init_and_sample_bounds() {
    use plurx_core::transcode::*;
    testfixtures::require_ffmpeg();
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("reservation media");
    let mut file = media_file_at(base.path().join("verified-source.mkv"), 4_004);
    file.video_codec = Some("h264".into());
    file.width = Some(128);
    file.height = Some(72);
    file.audio_streams.clear();
    let options = TranscodeOptions {
        target_height: 36,
        video_bitrate_kbps: 300,
        software_threads: Some(1),
        ..Default::default()
    };
    let facts = DecodeFacts::from_ffprobe_json(
        &serde_json::json!({"streams":[{
            "index":0,"codec_type":"video","codec_name":"h264","width":128,"height":72,
            "pix_fmt":"yuv420p","avg_frame_rate":"24000/1001","r_frame_rate":"24000/1001",
            "sample_aspect_ratio":"1:1","disposition":{"attached_pic":0}
        }]}),
        DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source"),
    )
    .expect("facts");
    let capabilities = DecodeCapabilities::new(
        DecodeCapabilitySnapshotIdentity::new("b".repeat(64), "reservation-fixture".into(), None)
            .expect("capability identity"),
        vec![],
        vec![SoftwareDecoder {
            codec: "h264".into(),
            implementation: Some("h264".into()),
        }],
    )
    .expect("capabilities");
    let plan = resolve_transcode(
        &TranscodeRequest::new(
            Encoder::Software,
            TranscodeMediaOptions::from_options(&file, &options),
        )
        .with_continuous_avc_video(),
        &facts,
        &capabilities,
        &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
        &AttemptRestrictions::none(),
    )
    .expect("continuous video plan");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x36:rate=24000/1001",
            "-frames:v",
            "96",
            // The continuous recipe's tagging: newer ffmpeg leaves the stream
            // unspecified unless the frames carry BT.709 themselves.
            "-vf",
            "setparams=range=limited:color_primaries=bt709:color_trc=bt709:colorspace=bt709",
            "-c:v",
            "libx264",
            "-preset",
            "veryfast",
            "-threads",
            "1",
            "-profile:v",
            "high",
            "-level:v",
            "5.0",
            "-pix_fmt",
            "yuv420p",
            "-bf",
            "0",
            "-g",
            "48",
            "-keyint_min",
            "48",
            "-sc_threshold",
            "0",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-colorspace",
            "bt709",
            "-color_range",
            "tv",
            "-an",
            "-video_track_timescale",
            "24000",
            // As the continuous recipe does: newer ffmpeg writes `colr` only on request.
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov+write_colr",
            "-f",
            "mp4",
            "pipe:1",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .expect("encode interval fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut reader = FragmentReader::new();
    reader.push(&output.stdout);
    let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
        panic!("init first");
    };
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("fragment") else {
        panic!("media second");
    };
    let grid = VodFrameGrid::new(24_000, 1_001).expect("grid");
    let rung = VodVideoRung::from_verified_init(
        &file,
        &plan,
        &init,
        grid,
        &"c".repeat(64),
        "held-object-fixture",
        None,
    )
    .expect("actual verified rung");
    let interval = plurx_core::playback::continuous_quality::QualityInterval {
        artifact_id: hex::encode(Sha256::digest(&fragment.bytes)),
        rendition_id: rung.rendition_id().into(),
        timescale: grid.numerator,
        from_tick: 0,
        through_tick: grid.segment_ticks(),
        byte_length: fragment.bytes.len() as u64,
    };
    let verify = super::vod_serve_serve::verify_cached_quality_interval;
    verify(&init.bytes, &fragment.bytes, &rung, &interval).expect("exact real samples");
    let mut short = interval.clone();
    short.through_tick -= 1_001;
    assert!(verify(&init.bytes, &fragment.bytes, &rung, &short).is_err());
    let mut shifted = interval.clone();
    shifted.from_tick += 1_001;
    shifted.through_tick += 1_001;
    assert!(verify(&init.bytes, &fragment.bytes, &rung, &shifted).is_err());
    let truncated = &fragment.bytes[..fragment.bytes.len() - 1];
    let mut incomplete = interval.clone();
    incomplete.artifact_id = hex::encode(Sha256::digest(truncated));
    incomplete.byte_length = truncated.len() as u64;
    assert!(verify(&init.bytes, truncated, &rung, &incomplete).is_err());
    let mut wrong_init = init.bytes.clone();
    let last = wrong_init.len() - 1;
    wrong_init[last] ^= 1;
    assert!(verify(&wrong_init, &fragment.bytes, &rung, &interval).is_err());
}

#[tokio::test]
async fn candidate_vod_cache_requires_exact_complete_present_members() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("candidate cache proof");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let candidate = [9; 32];
    Arc::get_mut(&mut encoding)
        .expect("unique recipe")
        .candidate_recipe = Some(candidate);
    let file_id = file.id;
    let plan_digest = encoding.plan.plan_digest();
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.path().join("renditions")).await;
    let rendition = serve
        .shared
        .build_rendition(
            // Linux builds an ordinary encoded key as a finite producer that
            // admits at build and owns its output directory; this exercises
            // the lazily admitted legacy rendition that Source playback
            // renditions still take in production.
            "source-candidate-cache",
            None,
            Recipe {
                audio_excluded: false,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file,
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                dv_refit_gain: None,
                source_object_version: Some(encoding.source_object_version.clone()),
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: Some(Arc::clone(&encoding)),
            },
            encoding.grid.plan(8_000, 428_000),
            &settings(),
        )
        .await
        .expect("resolved rendition without producer");
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(rendition.key.clone(), Arc::clone(&rendition));
    assert!(
        !serve
            .complete_candidate_cache(file_id, candidate, &plan_digest)
            .await
    );
    let init = b"identity-bound init fixture";
    rendition.dir.write_init(init).await.expect("init");
    *rendition.identity.lock().await = IdentityState {
        identity: Some(InitIdentity {
            muxer_init: "fixture".into(),
            served_init: hex::encode(Sha256::digest(init)),
            promotion: Default::default(),
        }),
        from_disk: false,
    };
    {
        let mut manifest = rendition.manifest.lock().await;
        for index in 0..manifest.len() as u32 {
            rendition
                .dir
                .materialize(&mut manifest, index, b"complete segment fixture", now_ms())
                .await
                .expect("publication");
        }
        manifest
            .complete(&Budgets {
                working_set_bytes: u64::MAX,
                admission_sizing_bytes: u64::MAX,
                admission_share: 0.5,
            })
            .expect("complete manifest");
    }
    assert!(
        serve
            .complete_candidate_cache(file_id, candidate, &plan_digest)
            .await
    );
    assert!(
        !serve
            .complete_candidate_cache(file_id, [8; 32], &plan_digest)
            .await
    );
    assert!(
        !serve
            .complete_candidate_cache(file_id, candidate, "different plan")
            .await
    );
    let pipeline = plurx_core::transcode::PipelineDigest {
        ffmpeg_build: encoding.ffmpeg_build.clone(),
    };
    assert!(
        serve
            .complete_candidate_cache_bound(
                file_id,
                candidate,
                &plan_digest,
                Some(&pipeline),
                Some(&encoding.source_object_version),
                false
            )
            .await
    );
    assert!(
        !serve
            .complete_candidate_cache_bound(
                file_id,
                candidate,
                &plan_digest,
                Some(&pipeline),
                Some("another-held-source-object"),
                true
            )
            .await
    );
    let wrong_pipeline = plurx_core::transcode::PipelineDigest {
        ffmpeg_build: "different executable build".into(),
    };
    assert!(
        !serve
            .complete_candidate_cache_bound(
                file_id,
                candidate,
                &plan_digest,
                Some(&wrong_pipeline),
                Some(&encoding.source_object_version),
                true
            )
            .await
    );

    let mut legacy_encoding = encoding
        .clone_with_admissions_for_test(encoding.admissions.clone())
        .await;
    Arc::get_mut(&mut legacy_encoding)
        .expect("unique legacy fixture")
        .candidate_recipe = None;
    assert!(
        !legacy_encoding.options.normalized_geometry,
        "fixture is the ordinary legacy recipe"
    );
    let legacy = serve
        .shared
        .build_rendition(
            // A source- key is the legacy directory Source renditions still
            // take on Linux; any other key there is a finite producer's own.
            "source-legacy-candidate-cache",
            None,
            Recipe {
                audio_excluded: false,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                audio_delivery: None,
                file: rendition.recipe.file.clone(),
                audio_index: None,
                aac: true,
                video: CopyVideoOptions::new(false, false),
                dv_refit_gain: None,
                source_object_version: Some(legacy_encoding.source_object_version.clone()),
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: Some(Arc::clone(&legacy_encoding)),
            },
            legacy_encoding.grid.plan(8_000, 428_000),
            &settings(),
        )
        .await
        .expect("legacy cached rendition without producer");
    legacy.dir.write_init(init).await.expect("legacy init");
    *legacy.identity.lock().await = IdentityState {
        identity: Some(InitIdentity {
            muxer_init: "fixture".into(),
            served_init: hex::encode(Sha256::digest(init)),
            promotion: Default::default(),
        }),
        from_disk: false,
    };
    {
        let mut manifest = legacy.manifest.lock().await;
        for index in 0..manifest.len() as u32 {
            legacy
                .dir
                .materialize(&mut manifest, index, b"complete segment fixture", now_ms())
                .await
                .expect("legacy publication");
        }
        manifest
            .complete(&Budgets {
                working_set_bytes: u64::MAX,
                admission_sizing_bytes: u64::MAX,
                admission_share: 0.5,
            })
            .expect("legacy complete");
    }
    // Remove the candidate-tagged member to exercise the actual legacy branch.
    serve.shared.renditions.lock().await.clear();
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(legacy.key.clone(), Arc::clone(&legacy));
    assert!(
        !serve
            .complete_candidate_cache_bound(
                file_id,
                candidate,
                &plan_digest,
                Some(&pipeline),
                Some(&encoding.source_object_version),
                false
            )
            .await
    );
    assert!(
        serve
            .complete_candidate_cache_bound(
                file_id,
                candidate,
                &plan_digest,
                Some(&pipeline),
                Some(&encoding.source_object_version),
                true
            )
            .await
    );
    assert!(
        !serve
            .complete_candidate_cache_bound(
                file_id,
                candidate,
                "normalized-or-other-plan",
                Some(&pipeline),
                Some(&encoding.source_object_version),
                true
            )
            .await
    );
    serve.shared.renditions.lock().await.clear();
    serve
        .shared
        .renditions
        .lock()
        .await
        .insert(rendition.key.clone(), Arc::clone(&rendition));
    let member = rendition.dir.path().join(segment_name(0));
    tokio::fs::write(&member, b"short")
        .await
        .expect("simulate truncated restore");
    assert!(
        !serve
            .complete_candidate_cache(file_id, candidate, &plan_digest)
            .await
    );
    tokio::fs::write(&member, b"complete segment fixture")
        .await
        .expect("restore member");
    tokio::fs::write(rendition.dir.path().join(INIT_NAME), b"wrong init")
        .await
        .expect("simulate init corruption");
    assert!(
        !serve
            .complete_candidate_cache(file_id, candidate, &plan_digest)
            .await
    );
    tokio::fs::remove_file(&member)
        .await
        .expect("simulate missing member");
    assert!(
        !serve
            .complete_candidate_cache(file_id, candidate, &plan_digest)
            .await
    );
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "lookup never starts a producer"
    );
}

#[tokio::test]
async fn encoded_vod_resurrection_cannot_adopt_same_size_mtime_replacement() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("source replacement");
    let (mut file, mut encoding) = encoded_fixture(base.path()).await;
    for color in ["red", "blue"] {
        let generated = tokio::process::Command::new(ffmpeg_bin())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("color=c={color}:s=64x64:r=24"),
                "-t",
                "6",
                "-c:v",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-threads",
                "1",
                "-f",
                "nut",
            ])
            .arg(base.path().join(format!("{color}.nut")))
            .kill_on_drop(true)
            .output()
            .await
            .expect("valid replacement video");
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
    }
    file.path = base.path().join("red.nut");
    let metadata = std::fs::metadata(&file.path).expect("source metadata");
    let modified = metadata.modified().expect("original nanosecond mtime");
    file.size = metadata.len() as i64;
    file.mtime = modified
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    file.duration_ms = Some(6_000);
    file.width = Some(64);
    file.height = Some(64);
    file.video_codec = Some("rawvideo".into());
    file.audio_streams.clear();
    assert_eq!(
        std::fs::metadata(base.path().join("blue.nut"))
            .expect("replacement")
            .len(),
        metadata.len(),
        "different pixels but identical source length"
    );
    let mutable = Arc::get_mut(&mut encoding).expect("unique recipe");
    mutable.source_object_version = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .expect("original fence")
        .object_version()
        .to_owned();
    mutable.options.target_height = 64;
    mutable.plan = encoded_plan(
        &file,
        &mutable.options,
        plurx_core::transcode::Encoder::Software,
    );
    mutable.resources = crate::admission::TranscodeResourceEstimate::of(
        &mutable.plan,
        &crate::admission::Workload::of(&file, mutable.options.target_height),
    );
    mutable.grid = plurx_core::transcode::VodFrameGrid::new(24, 1).expect("grid");
    let cache = base.path().join("renditions");
    let (old, _old_runtime) = bare_serve_with_runtime(&cache).await;
    let mut req = request("source-replacement", 0.0);
    req.kind = SessionKind::Transcode { height: 64 };
    old.try_create(
        VodRecipeRequest {
            split_soundtracks: Vec::new(),
            admission_priority: crate::admission::Priority::Live,
            root_admission: None,
            measured_candidate: None,
            retained_capture: RetainedOutputCapture::New,
            companion: None,
            soundtrack: None,
            request: &req,
            encoding: Some(Arc::clone(&encoding)),
        },
        &file,
        &settings(),
        VodAttribution {
            user_name: "test",
            item_title: "source fence",
            supersession_user: "test",
        },
        "old".into(),
    )
    .await
    .expect("old source session");
    assert_eq!(
        old.shared.sessions.lock().await["old"].delivery.method(),
        "transcode",
        "an encoded VOD session's bytes are transcode bytes"
    );
    let _ = fetched_bytes(&old, "old", "seg00000.m4s").await;
    let old_rendition = rendition_of(&old, "old").await;
    let old_key = old_rendition.key.clone();
    // Both serves share this recipe's admissions. On Linux the old finite
    // producer holds its admitted claim until it retains its whole output;
    // let it finish, so the old cache is complete and intact on disk and the
    // new attempt meets the identity check rather than an occupied pool.
    #[cfg(target_os = "linux")]
    wait_until(
        "the old finite producer retains its output and returns its claim",
        Duration::from_secs(30),
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
    old.end("old", Terminal::Deleted).await;
    old_rendition.closed.store(true, Relaxed);
    old_rendition.kick();
    let _ = old_rendition
        .slot
        .perform(
            Step::Terminate {
                why: Termination::Idle,
            },
            || {},
        )
        .await;
    // Keep the old cache intact: resurrection must reject it by identity,
    // not pass because the test deleted all evidence of the wrong film.
    std::fs::rename(base.path().join("blue.nut"), &file.path).expect("atomic replacement");
    std::fs::File::options()
        .write(true)
        .open(&file.path)
        .expect("replacement file")
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("preserve exact old mtime");
    let (new, _new_runtime) = bare_serve_with_runtime(&cache).await;
    let refused = new
        .try_create(
            VodRecipeRequest {
                split_soundtracks: Vec::new(),
                admission_priority: crate::admission::Priority::Live,
                root_admission: None,
                measured_candidate: None,
                retained_capture: RetainedOutputCapture::New,
                companion: None,
                soundtrack: None,
                request: &req,
                encoding: Some(Arc::clone(&encoding)),
            },
            &file,
            &settings(),
            VodAttribution {
                user_name: "test",
                item_title: "source fence",
                supersession_user: "test",
            },
            "stale".into(),
        )
        .await
        .expect_err("a captured old source cannot attach a new object");
    assert!(refused.contains("source changed"), "{refused}");
    let fresh = Arc::new(crate::vodencode::Encoding {
        hdr10plus: None,
        hdr10plus_generated: None,
        #[cfg(target_os = "linux")]
        planning_metadata: None,
        #[cfg(target_os = "linux")]
        placement_request_digest: None,
        source_clock: plurx_core::transcode::VodSourceClock::ReportedOrigin(0),
        shared_audio: None,
        #[cfg(unix)]
        prepared_truehd: None,
        candidate_recipe: None,
        production_proofs: Arc::new(crate::vodencode::CandidateProductionProofs::default()),
        active_production: StdMutex::new(crate::vodencode::ActiveProductionWindow::default()),
        nonpreemptive_trial: false,
        source_object_version: crate::fragment_index_cluster::open_source_fence(&file, None)
            .await
            .expect("new source fence")
            .object_version()
            .to_owned(),
        dv_processing: encoding.dv_processing.clone(),
        #[cfg(target_os = "linux")]
        dv_runtime: encoding.dv_runtime.clone(),
        plan: encoding.plan.clone(),
        resources: encoding.resources,
        options: encoding.options.clone(),
        grid: encoding.grid,
        reorder_frames: encoding.reorder_frames,
        subtitle: None,
        subtitle_digest: None,
        ffmpeg_build: encoding.ffmpeg_build.clone(),
        executable: crate::ffmpeg::EncodedExecutable::capture()
            .await
            .expect("encoder"),
        engine: crate::ffmpeg::EncodedEngine::capture(None)
            .await
            .expect("engine"),
        admissions: encoding.admissions.clone(),
        store: Arc::clone(&encoding.store),
        speculative: AtomicBool::new(false),
        queued: StdMutex::new(None),
        policy_retry: AtomicBool::new(false),
        handoff_wait: AtomicBool::new(false),
        last_refusal: StdMutex::new(None),
        handoff_claim: StdMutex::new(None),
        hooks: Box::new(crate::vodencode::EncodingAdmissionPause::default()),
    });
    new.try_create(
        VodRecipeRequest {
            split_soundtracks: Vec::new(),
            admission_priority: crate::admission::Priority::Live,
            root_admission: None,
            measured_candidate: None,
            retained_capture: RetainedOutputCapture::New,
            companion: None,
            soundtrack: None,
            request: &req,
            encoding: Some(fresh),
        },
        &file,
        &settings(),
        VodAttribution {
            user_name: "test",
            item_title: "source fence",
            supersession_user: "test",
        },
        "new".into(),
    )
    .await
    .expect("fresh source session");
    let rendition = rendition_of(&new, "new").await;
    assert_ne!(old_key, rendition.key);
    let media = fetched_bytes(&new, "new", "seg00000.m4s").await;
    let init = fetched_bytes(&new, "new", "init.mp4").await;
    let output = base.path().join("new-source-get.mp4");
    tokio::fs::write(&output, [init, media].concat())
        .await
        .expect("actual GETs");
    let decoded = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-xerror", "-i"])
        .arg(output)
        .args([
            "-vf",
            "crop=2:2:8:8,format=rgb24",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .expect("new pixels");
    assert!(decoded.status.success());
    assert!(
        decoded.stdout[2] > 150 && decoded.stdout[0] < 40,
        "new GET must show blue, never cached red: {:?}",
        decoded.stdout
    );
    new.end("new", Terminal::Deleted).await;
}

#[tokio::test]
async fn encoded_vod_restarts_obey_current_capacity_policy() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("capacity policy");
    let (_, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("pool enabled");
    let first = encoding.try_permit().await.expect("initial permit");
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "0")
        .await
        .expect("pool disabled");
    assert!(encoding.try_permit().await.is_none());
    assert_eq!(
        encoding.admissions.software_in_use(),
        2,
        "existing child retains admission"
    );
    drop(first);
    assert!(
        encoding.try_permit().await.is_none(),
        "old rendition cannot resurrect old policy"
    );
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("pool restored");
    assert!(encoding.try_permit().await.is_some());
    assert!(!encoding.is_waiting());
}

#[tokio::test]
async fn absent_producer_scheduler_idle_revokes_rate_before_next_processed_window() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("logical production hold");
    let (_, mut encoding) = encoded_fixture(base.path()).await;
    Arc::get_mut(&mut encoding)
        .expect("unattached encoding")
        .candidate_recipe = Some([9; 32]);
    let permit = encoding.try_permit().await.expect("exact reservation");
    encoding.reset_active_production(7, true);
    encoding.note_active_segment(7, 0, 4000);
    encoding.note_active_segment(7, 1, 8000);
    tokio::time::sleep(Duration::from_millis(2050)).await;
    encoding.note_active_segment(7, 2, 12_000);
    assert!(encoding.active_production_evidence().is_some());
    assert!(encoding.production_proofs.get([9; 32]).is_some());
    let serve = bare_serve(base.path());
    let mut rendition = synthetic_rendition(base.path()).await;
    Arc::get_mut(&mut rendition)
        .expect("unattached rendition")
        .recipe
        .encoding = Some(Arc::clone(&encoding));
    rendition.retained_admission.bind(permit.clone());
    assert!(matches!(
        rendition.slot.belief().await,
        Producer::Absent { .. }
    ));
    driver_pass(&serve.shared, &rendition).await;
    assert!(matches!(
        rendition.slot.belief().await,
        Producer::Absent { .. }
    ));
    assert!(
        encoding.active_production_evidence().is_none(),
        "idle without an OS stop revokes evidence"
    );
    assert!(encoding.production_proofs.get([9; 32]).is_none());
    encoding.begin_processed_window(8, 3, &permit);
    encoding.note_active_segment(8, 3, 16_000);
    assert!(
        encoding.active_production_evidence().is_none(),
        "contiguous next entry starts a new episode after hold"
    );
}

#[tokio::test]
async fn prepared_root_reuses_one_credit_without_private_readers_and_refuses_substitution() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("prepared root");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("exact pool");
    let permit = encoding.try_permit().await.expect("one complete admission");
    let (serve, _serve_runtime) =
        local_serve_with_runtime(base.path().join("vod"), Arc::clone(&encoding.store)).await;
    let mut req = request("prepared-root", 0.0);
    req.kind = SessionKind::Transcode {
        height: encoding.options.target_height,
    };
    let attribution = VodAttribution {
        user_name: "user",
        item_title: "prepared root",
        supersession_user: "user",
    };
    let attach = |admitted_encoding: Arc<crate::vodencode::Encoding>, permit| VodRecipeRequest {
        split_soundtracks: Vec::new(),
        admission_priority: crate::admission::Priority::Live,
        root_admission: Some(PreparedRootAdmission {
            reuse_scope: None,
            reused_parent: None,
            instance_allowance: None,
            instance_nonce: None,
            encoding: admitted_encoding,
            permit,
        }),
        request: &req,
        encoding: Some(Arc::clone(&encoding)),
        measured_candidate: None,
        retained_capture: RetainedOutputCapture::New,
        soundtrack: None,
        companion: None,
    };
    serve
        .try_create(
            attach(Arc::clone(&encoding), permit),
            &file,
            &settings(),
            attribution,
            "prepared-root-first".into(),
        )
        .await
        .expect("transfer prepared root");
    let rendition = rendition_of(&serve, "prepared-root-first").await;
    {
        let sessions = serve.shared.sessions.lock().await;
        let parent = &sessions["prepared-root-first"];
        assert!(parent.root_admission.is_some());
        assert!(
            parent.children.is_empty(),
            "the root has no stale private demand"
        );
    }
    assert_eq!(rendition.readers.lock().await.len(), 1);
    let reopen = rendition
        .retained_admission
        .current()
        .expect("exact live credit");
    serve
        .try_create(
            attach(Arc::clone(&encoding), reopen),
            &file,
            &settings(),
            attribution,
            "prepared-root-reopen".into(),
        )
        .await
        .expect("saturated same-rendition attachment");
    assert_eq!(encoding.admissions.software_in_use(), 2);
    assert_eq!(rendition.readers.lock().await.len(), 2);
    let substitute = encoding
        .clone_with_admissions_for_test(encoding.admissions.clone())
        .await;
    let borrowed = rendition
        .retained_admission
        .current()
        .expect("existing exact credit");
    let refused = serve
        .try_create(
            attach(substitute, borrowed),
            &file,
            &settings(),
            attribution,
            "prepared-root-substitute".into(),
        )
        .await
        .expect_err("same-key substitution refused");
    assert!(refused.contains("vod_preparation_changed"));
    assert!(!serve
        .shared
        .sessions
        .lock()
        .await
        .contains_key("prepared-root-substitute"));
    assert_eq!(encoding.admissions.software_in_use(), 2);
    assert!(serve.end("prepared-root-first", Terminal::Deleted).await);
    assert_eq!(
        encoding.admissions.software_in_use(),
        2,
        "second parent retains capacity"
    );
    assert!(serve.end("prepared-root-reopen", Terminal::Deleted).await);
    rendition.gen_epoch.fetch_add(1, Relaxed);
    let _ = rendition
        .slot
        .perform(
            Step::Terminate {
                why: Termination::Idle,
            },
            || {},
        )
        .await;
    assert!(rendition.readers.lock().await.is_empty());
    // A finite root stays a dormant owner of its claim after its last
    // session ends; the daemon's dormant purge retires it. That close drains
    // the rendition's own client allocations, which every rich alias keeps,
    // so hold only a weak view while it retires. A legacy root (not Linux)
    // has no such drain and keeps its alias for the checks below.
    let key = rendition.key.clone();
    let _legacy_alias = (!cfg!(target_os = "linux")).then(|| Arc::clone(&rendition));
    // Move the strong handle in, so this test holds only the Weak after it.
    let rendition = {
        let strong = rendition;
        Arc::downgrade(&strong)
    };
    serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
    wait_until(
        "prepared root physically reaped",
        Duration::from_secs(5),
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
    if let Some(rendition) = rendition.upgrade() {
        assert!(rendition.readers.lock().await.is_empty());
        assert!(
            rendition.retained_admission.current().is_none(),
            "cache owns no credit"
        );
    }
}

#[tokio::test]
async fn processed_root_reuse_needs_no_speed_or_missing_qualification_window() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("correctness-only reuse");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("one graph fills the pool");
    let permit = encoding.try_permit().await.expect("incumbent admission");
    let worker = permit
        .clone()
        .try_claim_worker()
        .expect("one physical producer");
    let serve = local_serve(base.path().join("vod"), Arc::clone(&encoding.store));
    // Custody control, not normal driver/reap qualification: this fixture holds
    // the real worker externally, so coordinate the otherwise empty slot before
    // the first create can kick its driver. Guard drop exits, never resumes it.
    let _driver = serve.control_driver_for_test(&encoding);
    let mut req = request("correctness-only", 0.0);
    req.request_id = Some(uuid::Uuid::new_v4().to_string());
    req.kind = SessionKind::Transcode {
        height: encoding.options.target_height,
    };
    let scope = [51; 32];
    let attribution = VodAttribution {
        user_name: "user",
        item_title: "reuse",
        supersession_user: "user",
    };
    serve
        .try_create(
            VodRecipeRequest {
                root_admission: Some(PreparedRootAdmission {
                    reuse_scope: Some(scope),
                    reused_parent: None,
                    instance_allowance: None,
                    instance_nonce: Some([8; 16]),
                    encoding: Arc::clone(&encoding),
                    permit,
                }),
                request: &req,
                encoding: Some(Arc::clone(&encoding)),
                ..(&req).into()
            },
            &file,
            &settings(),
            attribution,
            "incumbent".into(),
        )
        .await
        .expect("incumbent");
    serve
        .assert_controlled_driver_held_for_test(&encoding)
        .await;
    let rendition = rendition_of(&serve, "incumbent").await;
    assert!(
        encoding.try_permit().await.is_none(),
        "unrelated graph still needs fresh capacity"
    );
    let last = rendition.plan.entries.last().expect("finite plan").index;
    for (case, start, complete) in [
        ("idle", 0, false),
        ("last-two", last.saturating_sub(1), false),
        ("complete", last, true),
    ] {
        if complete {
            let mut manifest = rendition.manifest.lock().await;
            for entry in &rendition.plan.entries {
                manifest.materialize(entry.index, 100, 0);
            }
            assert!(manifest.next_gap(0).is_none(), "no refresh window remains");
        }
        encoding.reset_active_production(100, false);
        assert!(encoding.active_production_evidence().is_none());
        let mut successor = req.clone();
        successor.request_id = Some(uuid::Uuid::new_v4().to_string());
        successor.previous_session_id = Some("incumbent".into());
        successor.start_seconds = ticks_to_ms(
            rendition.plan.entry(start).expect("start").start_ticks,
            rendition.timescale,
        ) as f64
            / 1000.0;
        let root = serve
            .capture_processed_root(
                &successor,
                "user",
                scope,
                Instant::now() + Duration::from_secs(5),
            )
            .await
            .expect("exact retained root");
        assert!(
            root.permit.clone().try_claim_worker().is_none(),
            "no concurrent producer under borrowed credit"
        );
        let readers_before = rendition.readers.lock().await.len();
        serve
            .try_create(
                VodRecipeRequest {
                    root_admission: Some(root),
                    request: &successor,
                    encoding: Some(Arc::clone(&encoding)),
                    ..(&successor).into()
                },
                &file,
                &settings(),
                attribution,
                case.into(),
            )
            .await
            .expect("same graph attaches without a speed receipt");
        serve
            .assert_controlled_driver_held_for_test(&encoding)
            .await;
        assert!(Arc::ptr_eq(&rendition, &rendition_of(&serve, case).await));
        assert_eq!(
            rendition.readers.lock().await.len(),
            readers_before + 1,
            "only the actual successor reader was added"
        );
        assert_eq!(encoding.admissions.software_in_use(), 2);
        assert!(serve.end(case, Terminal::Deleted).await);
    }
    let mut cancelled = req.clone();
    cancelled.request_id = Some(uuid::Uuid::new_v4().to_string());
    cancelled.previous_session_id = Some("incumbent".into());
    let root = serve
        .capture_processed_root(
            &cancelled,
            "user",
            scope,
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("capture for cancellation");
    drop(root);
    assert_eq!(
        rendition.readers.lock().await.len(),
        1,
        "cancellation installed no private demand"
    );
    assert!(serve.end("incumbent", Terminal::Deleted).await);
    serve.finish_controlled_driver_for_test(&encoding).await;
    assert_eq!(
        encoding.admissions.software_in_use(),
        2,
        "unreaped worker retains credit after last parent"
    );
    drop(worker);
    wait_until(
        "last worker releases credit",
        Duration::from_secs(5),
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
    assert!(
        rendition.retained_admission.current().is_none(),
        "cached graph cannot pin capacity"
    );
    assert!(
        encoding.try_permit().await.is_some(),
        "fresh admission works after actual release"
    );
}

#[tokio::test]
async fn processed_root_reuse_rejects_expiry_scope_and_ended_exact_owner() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("exact processed reuse");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("pool");
    let permit = encoding.try_permit().await.expect("root capacity");
    let serve = local_serve(base.path().join("vod"), Arc::clone(&encoding.store));
    let mut req = request("exact-root", 0.0);
    req.request_id = Some("original-incarnation".into());
    req.kind = SessionKind::Transcode {
        height: encoding.options.target_height,
    };
    let scope = [42; 32];
    let attribution = VodAttribution {
        user_name: "user",
        item_title: "processed",
        supersession_user: "user",
    };
    serve
        .try_create(
            VodRecipeRequest {
                root_admission: Some(PreparedRootAdmission {
                    reuse_scope: Some(scope),
                    reused_parent: None,
                    instance_allowance: None,
                    instance_nonce: Some([7; 16]),
                    encoding: Arc::clone(&encoding),
                    permit,
                }),
                request: &req,
                encoding: Some(Arc::clone(&encoding)),
                ..(&req).into()
            },
            &file,
            &settings(),
            attribution,
            "original".into(),
        )
        .await
        .expect("original");
    let (rendition, permit, owner) = {
        let sessions = serve.shared.sessions.lock().await;
        let session = &sessions["original"];
        (
            Arc::clone(session.live_rendition().expect("live")),
            session.root_admission.clone().expect("credit"),
            session.response_owner(),
        )
    };
    let mut token = ProcessedRootReuse {
        session_id: "original".into(),
        scope,
        owner,
        rendition: Arc::clone(&rendition),
        deadline: Instant::now() + Duration::from_secs(10),
    };
    {
        let sessions = serve.shared.sessions.lock().await;
        let session = &sessions["original"];
        assert!(token.matches(session, &permit));
        token.scope = [43; 32];
        assert!(
            !token.matches(session, &permit),
            "different immutable query scope"
        );
        token.scope = scope;
        token.deadline = Instant::now() - Duration::from_millis(1);
        assert!(
            !token.matches(session, &permit),
            "fixed expiry cannot renew"
        );
        token.deadline = Instant::now() + Duration::from_secs(10);
    }
    let mut successor = req.clone();
    successor.previous_session_id = Some("original".into());
    successor.request_id = Some("successor-incarnation".into());
    assert!(serve
        .capture_processed_root(&successor, "another-user", scope, token.deadline)
        .await
        .is_none());
    assert!(serve
        .capture_processed_root(&successor, "user", [43; 32], token.deadline)
        .await
        .is_none());
    let mut wrong_owner = serve
        .capture_processed_root(&successor, "user", scope, token.deadline)
        .await
        .expect("capture before replacement");

    wrong_owner
        .reused_parent
        .as_mut()
        .expect("token")
        .owner
        .incarnation = Arc::new(());

    let refusal = serve
        .try_create(
            VodRecipeRequest {
                root_admission: Some(wrong_owner),
                request: &successor,
                encoding: Some(Arc::clone(&encoding)),
                ..(&successor).into()
            },
            &file,
            &settings(),
            attribution,
            "wrong-incarnation".into(),
        )
        .await
        .expect_err("replacement incarnation");
    assert!(refusal.contains("vod_preparation_changed"));
    let qualified = serve
        .capture_processed_root(&successor, "user", scope, token.deadline)
        .await
        .expect("exact parent capture");
    // Pacing/absence of speed observations cannot revoke retained capacity.
    encoding.reset_active_production(100, false);
    assert!(encoding.active_production_evidence().is_none());
    serve
        .try_create(
            VodRecipeRequest {
                root_admission: Some(qualified),
                request: &successor,
                encoding: Some(Arc::clone(&encoding)),
                ..(&successor).into()
            },
            &file,
            &settings(),
            attribution,
            "positive-successor".into(),
        )
        .await
        .expect("exact saturated reuse");
    assert_eq!(
        encoding.admissions.software_in_use(),
        2,
        "one physical credit for both parents"
    );
    let qualified = serve
        .capture_processed_root(&successor, "user", scope, token.deadline)
        .await
        .expect("still exact predecessor");
    assert!(serve.end("original", Terminal::Deleted).await);
    // The retained graph and capacity remain accessible through local Arcs,
    // but no longer confer the exact parent's live authority.
    let refused = serve
        .try_create(
            VodRecipeRequest {
                root_admission: Some(qualified),
                request: &successor,
                encoding: Some(Arc::clone(&encoding)),
                ..(&successor).into()
            },
            &file,
            &settings(),
            attribution,
            "refused-successor".into(),
        )
        .await
        .expect_err("ended predecessor");
    assert!(refused.contains("vod_preparation_changed"));
    assert!(!serve
        .shared
        .sessions
        .lock()
        .await
        .contains_key("refused-successor"));
    assert!(serve.end("positive-successor", Terminal::Deleted).await);
}

#[tokio::test]
async fn encoded_vod_capacity_read_has_one_deadline_and_no_orphaned_wait() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("held admission policy");
    let (_, mut encoding) = encoded_fixture(base.path()).await;
    // The deadline under test is production's, not the fixtures' hang guard.
    Arc::get_mut(&mut encoding)
        .expect("unshared encoding")
        .hooks = Box::new(crate::vodencode::NoopEncodingHooks);
    tokio::time::pause();
    let before = tokio::time::Instant::now();
    assert!(encoding
        .try_permit_after(std::future::pending())
        .await
        .is_none());
    assert!(before.elapsed() >= Duration::from_secs(1));
    assert!(
        before.elapsed() <= Duration::from_millis(1010),
        "the timer wheel may round up one tick, not restart admission"
    );
    assert_eq!(encoding.admissions.software_in_use(), 0);
    assert!(
        !encoding.admissions.live_is_waiting(),
        "backend failure must not strand a foreground permit waiter"
    );
    assert!(
        encoding.is_waiting(),
        "the sole driver still owns a bounded retry"
    );
    let permit = encoding
        .try_permit_after(std::future::ready(Ok((Some("0".into()), Some("2".into())))))
        .await;
    assert!(
        permit.is_some(),
        "fresh readable policy may admit after the old read timed out"
    );
    assert!(!encoding.is_waiting());
    drop(permit);
    assert_eq!(encoding.admissions.software_in_use(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn encoded_vod_held_capacity_keeps_cached_gets_open_and_rechecks_seek_after_reap() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("driver admission ownership");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("one recipe exactly fills the pool");
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.path().join("renditions")).await;
    let plan = encoding.grid.plan(96_000, 428_000);
    let rendition = serve
        .shared
        .build_rendition(
            // Linux builds an ordinary encoded key as a finite producer that
            // admits at build and owns its output directory; this exercises
            // the lazily admitted legacy rendition that Source playback
            // renditions still take in production.
            "source-held-admission",
            None,
            Recipe {
                audio_excluded: false,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file,
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                dv_refit_gain: None,
                source_object_version: Some(encoding.source_object_version.clone()),
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: Some(Arc::clone(&encoding)),
            },
            plan,
            &settings(),
        )
        .await
        .expect("real encoded rendition without an automatic driver");
    rendition.attach_reader("viewer", 45).await;
    rendition
        .readers
        .lock()
        .await
        .get_mut("viewer")
        .expect("reader")
        .accept_control(1, 45);
    rendition
        .dir
        .materialize(
            &mut *rendition.manifest.lock().await,
            0,
            b"ready cached media",
            now_ms(),
        )
        .await
        .expect("already materialized response");
    let old_permit = encoding.try_permit().await.expect("old generation permit");
    let old_child = tokio::process::Command::new("/bin/sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .expect("old still-running generation");
    let old_pid = old_child.id().expect("old PID");
    rendition
        .slot
        .attach_owned(old_child, 0, Some(Box::new(old_permit)))
        .await;
    let old_wait = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 45,
            },
            "viewer",
        )
        .expect("admitted forward seek");
    let pause = encoding.pause_next_admission();
    let pass = {
        let shared = Arc::clone(&serve.shared);
        let rendition = Arc::clone(&rendition);
        tokio::spawn(async move { driver_pass(&shared, &rendition).await })
    };
    // The driver reaches the policy await.
    let held = pause.reached().await;
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "restart reaps its own sole permit before admission"
    );
    assert_eq!(
        unsafe { libc::kill(old_pid as libc::pid_t, 0) },
        -1,
        "old process really reaped"
    );
    let ready = tokio::time::timeout(
        Duration::from_secs(5),
        serve.serve_segment(
            &rendition,
            "viewer",
            0,
            Duration::from_secs(5),
            Arc::new(crate::meter::Meter::new()),
        ),
    )
    .await
    .expect("cached GET must not wait for the held admission read")
    .expect("cached response");
    assert_eq!(read_ready(ready).await, b"ready cached media");
    drop(old_wait);
    rendition
        .readers
        .lock()
        .await
        .get_mut("viewer")
        .expect("reader")
        .accept_control(2, 1);
    let latest_wait = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 1,
            },
            "viewer",
        )
        .expect("admitted backward seek");
    held.release();
    tokio::time::timeout(Duration::from_secs(5), pass)
        .await
        .expect("one permit cannot self-deadlock")
        .expect("driver task");
    assert_eq!(
        rendition.slot.belief().await.positioned_at(),
        Some(1),
        "spawn must use the latest seek, not the pre-admission decision at45"
    );
    assert_eq!(encoding.admissions.software_in_use(), 2);
    drop(latest_wait);
    rendition.gen_epoch.fetch_add(1, Relaxed);
    rendition
        .slot
        .perform(
            Step::Terminate {
                why: Termination::Idle,
            },
            || {},
        )
        .await
        .expect("final child reap");
    assert_eq!(encoding.admissions.software_in_use(), 0);
}

/// S-02: the materialize deadline expiring while the encoder pool refuses
/// the rendition's permit is a capacity answer, not `producer_failed`.
///
/// A background permit is held, so live admission is refused (by design:
/// background yields, live waits). No producer ever runs for the entry. When
/// the unchanged 30 s deadline expires, the waiter must receive the capacity
/// outcome with the pool's refusal attached, so the failure record names the
/// phase that was actually slow.
#[tokio::test]
async fn an_expired_deadline_without_an_encoder_permit_is_capacity_not_producer_failed() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("capacity verdict");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("one recipe exactly fills the pool");
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.path().join("renditions")).await;
    let plan = encoding.grid.plan(96_000, 0);
    let rendition = serve
        .shared
        .build_rendition(
            // Linux builds an ordinary encoded key as a finite producer that
            // admits at build; this exercises the lazily admitted driver that
            // Source playback renditions still take in production.
            "source-capacity-verdict",
            None,
            Recipe {
                audio_excluded: false,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file,
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                dv_refit_gain: None,
                source_object_version: Some(encoding.source_object_version.clone()),
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: Some(Arc::clone(&encoding)),
            },
            plan,
            &settings(),
        )
        .await
        .expect("real encoded rendition without an automatic driver");
    assert_eq!(rendition.materialize_budget, Duration::from_secs(30));
    rendition.attach_reader("viewer", 0).await;
    rendition
        .readers
        .lock()
        .await
        .get_mut("viewer")
        .expect("reader")
        .accept_control(1, 0);
    let background = encoding
        .admissions
        .try_admit_software(2, 1, crate::admission::Priority::Background)
        .expect("background work holds a permit");
    // The driver pass a viewer's demand triggers: admission is refused.
    let demand = serve
        .shared
        .pool
        .register(
            WaitKey {
                rendition: rendition.key.clone(),
                index: 0,
            },
            "viewer",
        )
        .expect("admitted demand");
    driver_pass(&serve.shared, &rendition).await;
    drop(demand);
    assert!(encoding.is_waiting(), "the live start is queued");
    assert!(
        encoding
            .last_refusal()
            .is_some_and(|refusal| refusal.pool.background_active),
        "refused because background work holds the permit"
    );
    assert!(matches!(
        rendition.slot.belief().await,
        Producer::Absent { .. }
    ));

    tokio::time::pause();
    let get = {
        let serve = Arc::clone(&serve);
        let rendition = Arc::clone(&rendition);
        tokio::spawn(async move {
            serve
                .serve_segment(
                    &rendition,
                    "viewer",
                    0,
                    Duration::from_secs(120),
                    Arc::new(crate::meter::Meter::new()),
                )
                .await
        })
    };
    tokio::time::advance(Duration::from_secs(31)).await;
    let result = tokio::time::timeout(Duration::from_secs(5), get)
        .await
        .expect("the deadline answers the parked GET")
        .expect("GET task");
    match result {
        Err(VodError::CapacityUnavailable {
            reason,
            retry_after,
        }) => {
            assert!(reason.contains("30.0s producer deadline"), "{reason}");
            assert!(reason.contains("waiting for an encoder permit"), "{reason}");
            assert!(reason.contains("background holds a permit"), "{reason}");
            assert_eq!(retry_after, MATERIALIZE_EXPIRY_RETAINED);
        }
        Err(other) => panic!("expected the capacity verdict, got {other:?}"),
        Ok(_) => panic!("nothing was produced"),
    }
    assert!(
        rendition.failure().is_none(),
        "a capacity verdict does not record a producer failure"
    );
    drop(background);
    encoding.cancel_wait();
}

/// A request that sees the deadline expire before the watchdog records its
/// verdict classifies from the producer's real state, never a contended
/// guess. It used to read the slot with `try_belief`, so while a step held
/// the slot a running producer read as "no producer" and, with a permit wait
/// in flight on the encoding (an init-head regeneration probes the same
/// encoding's permit while its producer runs), the expiry answered capacity.
#[tokio::test]
async fn an_expired_verdict_waits_for_the_producer_state_instead_of_guessing() {
    use futures_util::FutureExt;

    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("verdict read");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("one recipe exactly fills the pool");
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.path().join("renditions")).await;
    let plan = encoding.grid.plan(96_000, 0);
    let rendition = serve
        .shared
        .build_rendition(
            // Linux builds an ordinary encoded key as a finite producer that
            // admits at build; this exercises the lazily admitted driver that
            // Source playback renditions still take in production.
            "source-verdict-read",
            None,
            Recipe {
                audio_excluded: false,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file,
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                dv_refit_gain: None,
                source_object_version: Some(encoding.source_object_version.clone()),
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: Some(Arc::clone(&encoding)),
            },
            plan,
            &settings(),
        )
        .await
        .expect("real encoded rendition without an automatic driver");
    let background = encoding
        .admissions
        .try_admit_software(2, 1, crate::admission::Priority::Background)
        .expect("background work holds a permit");
    assert!(
        encoding.try_permit().await.is_none(),
        "the permit is refused"
    );
    assert!(encoding.is_waiting() && encoding.last_refusal().is_some());
    // The rendition's producer is running all the same.
    let child = tokio::process::Command::new("/bin/sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .expect("a producer that never writes");
    rendition.slot.attach(child, 0).await;

    let demand = MaterializeDemand {
        rendition: Arc::clone(&rendition),
        index: 1,
        started: Instant::now() - Duration::from_secs(31),
    };
    let held = rendition.slot.hold().await;
    let mut verdict = Box::pin(demand.expired_verdict());
    assert!(
        verdict.as_mut().now_or_never().is_none(),
        "with the slot held, the verdict waits for the real producer state"
    );
    drop(held);
    match verdict.await.expect("the budget is spent") {
        MaterializeVerdict::Producer(cause) => assert!(
            cause.contains("the producer started at seg00000.m4s did not deliver it"),
            "{cause}"
        ),
        other => panic!("a running producer is not a capacity wait: {other:?}"),
    }

    rendition.gen_epoch.fetch_add(1, Relaxed);
    rendition
        .slot
        .perform(
            Step::Terminate {
                why: Termination::Idle,
            },
            || {},
        )
        .await
        .expect("producer reap");
    drop(background);
    encoding.cancel_wait();
}

#[tokio::test]
async fn encoded_vod_burn_sidecar_cannot_reuse_replaced_source_captions() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("burn identity");
    let video = testfixtures::source("h264");
    for caption in ["ALPHA", "BRAVO"] {
        let text = base.path().join(format!("{caption}.srt"));
        tokio::fs::write(
            &text,
            format!("1\n00:00:00,000 --> 00:00:04,000\n{caption}\n\n"),
        )
        .await
        .expect("source caption");
        let muxed = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&video)
            .arg("-i")
            .arg(text)
            .args(["-map", "0", "-map", "1", "-c", "copy"])
            .arg(base.path().join(format!("{caption}.mkv")))
            .kill_on_drop(true)
            .output()
            .await
            .expect("source mux");
        assert!(
            muxed.status.success(),
            "{}",
            String::from_utf8_lossy(&muxed.stderr)
        );
    }
    let mut file = media_file_at(base.path().join("ALPHA.mkv"), 6_000);
    let metadata = std::fs::metadata(&file.path).expect("source metadata");
    let modified = metadata.modified().expect("mtime");
    file.size = metadata.len() as i64;
    file.mtime = modified
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    assert_eq!(
        metadata.len(),
        std::fs::metadata(base.path().join("BRAVO.mkv"))
            .expect("replacement")
            .len()
    );
    let cache = base.path().join("subtitles");
    let mut old = crate::subtitles::ensure_burn_file(
        &cache,
        &file,
        0,
        None,
        crate::subtitles::SIDECAR_JOIN_UNBOUNDED,
    )
    .await
    .expect("first burn extraction");
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut old, &mut bytes).expect("first sidecar");
    assert!(bytes.windows(5).any(|window| window == b"ALPHA"));
    std::fs::rename(base.path().join("BRAVO.mkv"), &file.path).expect("replace captions");
    std::fs::File::options()
        .write(true)
        .open(&file.path)
        .expect("replacement handle")
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("preserve exact mtime");
    let mut new = crate::subtitles::ensure_burn_file(
        &cache,
        &file,
        0,
        None,
        crate::subtitles::SIDECAR_JOIN_UNBOUNDED,
    )
    .await
    .expect("new source burn extraction");
    bytes.clear();
    std::io::Read::read_to_end(&mut new, &mut bytes).expect("new sidecar");
    assert!(bytes.windows(5).any(|window| window == b"BRAVO"));
    assert!(!bytes.windows(5).any(|window| window == b"ALPHA"));
}

#[cfg(unix)]
#[tokio::test]
async fn burn_extractor_physically_caps_oversized_matroska_attachment() {
    let _campaign = encoded_integration_campaign().await;
    const CAP: u64 = 64 * 1024 * 1024;
    let base = crate::test_tempdir().expect("oversized burn attachment");
    let attachment = base.path().join("oversized-font.bin");
    std::fs::File::create(&attachment)
        .expect("attachment")
        .set_len(CAP + 1024 * 1024)
        .expect("sparse attachment");
    let captions = base.path().join("caption.srt");
    tokio::fs::write(&captions, "1\n00:00:00,000 --> 00:00:04,000\nCAP TEST\n\n")
        .await
        .expect("caption");
    let source = base.path().join("oversized.mkv");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(testfixtures::source("h264"))
        .arg("-i")
        .arg(&captions)
        .args(["-map", "0:v:0", "-map", "1:s:0", "-c", "copy", "-attach"])
        .arg(&attachment)
        .args([
            "-metadata:s:t",
            "mimetype=application/octet-stream",
            "-metadata:s:t",
            "filename=oversized-font.bin",
        ])
        .arg(&source)
        .kill_on_drop(true)
        .output()
        .await
        .expect("mux oversized attachment");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut file = media_file_at(source, 6_000);
    let metadata = std::fs::metadata(&file.path).expect("source metadata");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let cache = base.path().join("subtitles");
    let error = crate::subtitles::ensure_burn_file(
        &cache,
        &file,
        0,
        None,
        crate::subtitles::SIDECAR_JOIN_UNBOUNDED,
    )
    .await
    .expect_err("oversized attachment must be stopped before publication");
    assert!(error.contains("disk bound"), "{error}");
    for entry in std::fs::read_dir(&cache).expect("cache directory") {
        let metadata = entry.expect("cache entry").metadata().expect("metadata");
        assert!(metadata.len() <= CAP, "temporary output crossed the cap");
    }
}

#[tokio::test]
async fn encoded_vod_hdr10_gets_keep_main10_and_pq_across_restarts() {
    let _campaign = encoded_integration_campaign().await;
    testfixtures::require_ffmpeg();
    if !ffmpeg_has_filters(&["zscale"]).await {
        eprintln!(
            "skipping encoded_vod_hdr10_gets_keep_main10_and_pq_across_restarts: \
             `{}` has no zscale filter",
            ffmpeg_bin()
        );
        return;
    }
    let base = crate::test_tempdir().expect("HDR10 grid");
    let (mut file, mut encoding) = encoded_fixture(base.path()).await;
    let path = base.path().join("pq-source.mkv");
    let generated = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&file.path)
        .args([
            "-vf",
            "zscale=matrixin=bt709:transferin=bt709:primariesin=bt709:matrix=bt2020nc:transfer=smpte2084:primaries=bt2020,format=yuv420p10le,setparams=color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc",
            "-c:v",
            "libx265",
            "-preset",
            "ultrafast",
            "-x265-params",
            "pools=2:frame-threads=2:log-level=error",
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
            "-colorspace",
            "bt2020nc",
            "-c:a",
            "copy",
        ])
        .arg(&path)
        .kill_on_drop(true)
        .output()
        .await
        .expect("synthetic PQ source");
    assert!(
        generated.status.success(),
        "{}",
        String::from_utf8_lossy(&generated.stderr)
    );
    file.path = path;
    file.video_codec = Some("hevc".into());
    file.hdr = Some("hdr10".into());
    file.bit_depth = Some(10);
    let metadata = std::fs::metadata(&file.path).expect("PQ metadata");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let mutable = Arc::get_mut(&mut encoding).expect("unique recipe");
    mutable.options.pipeline = plurx_core::transcode::Pipeline::Hdr10Passthrough;
    mutable.source_object_version = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .expect("PQ source fence")
        .object_version()
        .to_owned();
    refresh_encoded_plan(&file, mutable);
    let serve = bare_serve(&base.path().join("renditions"));
    let mut first_init = None;
    for entry in [0, 45, 1] {
        let (init, first, next) = encoded_pair(&serve, &file, &encoding, entry).await;
        if let Some(expected) = &first_init {
            assert_eq!(&init, expected);
        } else {
            first_init = Some(init.clone());
        }
        let output = base.path().join(format!("pq-get-{entry}.mp4"));
        tokio::fs::write(&output, [init, first, next].concat())
            .await
            .expect("actual HDR GETs");
        let probe = plurx_core::scan::probe::probe(&output)
            .await
            .expect("actual output probe");
        let json: serde_json::Value =
            serde_json::from_str(probe.raw_json.as_deref().expect("probe JSON"))
                .expect("probe fields");
        let video = json["streams"]
            .as_array()
            .expect("streams")
            .iter()
            .find(|stream| stream["codec_type"] == "video")
            .expect("video");
        assert_eq!(video["codec_name"], "hevc");
        assert_eq!(video["pix_fmt"], "yuv420p10le");
        assert_eq!(video["color_transfer"], "smpte2084");
        let decoded = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-xerror", "-i"])
            .arg(output)
            .args(["-map", "0:v", "-map", "0:a", "-f", "null", "-"])
            .kill_on_drop(true)
            .output()
            .await
            .expect("decode actual Main10 GETs");
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
    }
}

async fn encoded_pair(
    serve: &Arc<VodServe>,
    file: &MediaFile,
    encoding: &Arc<crate::vodencode::Encoding>,
    entry: u32,
) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let (init, first, next, key) = encoded_pair_kept(serve, file, encoding, entry).await;
    // Force a fresh generation the way the daemon does: retire the dormant
    // rendition (on Linux, its finite producer and output) so the next pair
    // builds a new owner from its own entry rather than reusing this one.
    // A dormant purge yields to a briefly held build gate; like the
    // maintenance tick, ask again until the rendition is gone.
    wait_until(
        "the pair's rendition is retired",
        Duration::from_secs(30),
        async || {
            serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
            !serve.shared.renditions.lock().await.contains_key(&key)
        },
    )
    .await;
    (init, first, next)
}

/// The pair's session ends, and its rendition stays registered and dormant
/// as production keeps it within its TTL.
async fn encoded_pair_kept(
    serve: &Arc<VodServe>,
    file: &MediaFile,
    encoding: &Arc<crate::vodencode::Encoding>,
    entry: u32,
) -> (Vec<u8>, Vec<u8>, Vec<u8>, String) {
    let session = uuid::Uuid::new_v4().to_string();
    let start = f64::from(entry) * encoding.grid.segment_ticks() as f64
        / f64::from(encoding.grid.numerator);
    let mut req = request(&session, start);
    req.kind = SessionKind::Transcode { height: 144 };
    serve
        .try_create(
            VodRecipeRequest {
                split_soundtracks: Vec::new(),
                admission_priority: crate::admission::Priority::Live,
                root_admission: None,
                measured_candidate: None,
                retained_capture: RetainedOutputCapture::New,
                companion: None,
                soundtrack: None,
                request: &req,
                encoding: Some(Arc::clone(encoding)),
            },
            file,
            &settings(),
            VodAttribution {
                user_name: "test",
                item_title: "AAC join",
                supersession_user: "test",
            },
            session.clone(),
        )
        .await
        .expect("pair session");
    let first = fetched_bytes(serve, &session, &segment_name(u64::from(entry))).await;
    let next = fetched_bytes(serve, &session, &segment_name(u64::from(entry + 1))).await;
    let init = fetched_bytes(serve, &session, "init.mp4").await;
    let rendition = rendition_of(serve, &session).await;
    assert!(rendition.failure().is_none(), "{:?}", rendition.failure());
    serve.end(&session, Terminal::Deleted).await;
    let key = rendition.key.clone();
    drop(rendition);
    (init, first, next, key)
}

fn audio_interval(init: &[u8], media: &[u8]) -> (u64, u64) {
    let mut reader = FragmentReader::new();
    reader.push(init);
    reader.push(media);
    let mut audio = None;
    let mut interval = None;
    while let Some(unit) = reader.next_unit().expect("parse served AAC timeline") {
        match unit {
            Unit::Init(init) => {
                audio = init
                    .tracks
                    .iter()
                    .find(|track| track.kind == plurx_core::fmp4::TrackKind::Audio)
                    .map(|track| track.id)
            }
            Unit::Fragment(fragment) => {
                if let Some(track) = audio.and_then(|id| fragment.track(id)) {
                    assert!(interval.is_none(), "one muxed audio interval per segment");
                    interval = Some((
                        track.base_decode_time,
                        track.base_decode_time + track.duration(),
                    ));
                }
            }
            _ => {}
        }
    }
    interval.expect("AAC must not disappear at a restarted video boundary")
}

async fn decoded_audio(path: &Path, init: &[u8], first: &[u8], next: &[u8]) -> Vec<f32> {
    tokio::fs::write(path, [init, first, next].concat())
        .await
        .expect("independently assembled GETs");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-xerror", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-ac", "1", "-f", "f32le", "-"])
        .kill_on_drop(true)
        .output()
        .await
        .expect("decode joined AAC");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
        .stdout
        .chunks_exact(4)
        .map(|sample| f32::from_le_bytes(sample.try_into().expect("float sample")))
        .collect()
}

#[tokio::test]
async fn encoded_vod_aac_is_continuous_across_independently_regenerated_neighbors() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("AAC continuity fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    assert_encoded_neighbor_continuity(base.path(), &file, &encoding).await;
}

/// A cold start at a later position builds its finite producer at that
/// entry: the first segment is served without encoding the entries before
/// it, and the finished suffix is never retired, admitted or cached as the
/// title. Its whole charge returns when it retires.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn encoded_vod_cold_resume_starts_its_finite_producer_at_the_resume_entry() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("suffix start fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    let (serve, serve_runtime) =
        bare_serve_with_runtime(&base.path().join("suffix-renditions")).await;
    let runtime = serve_runtime
        .as_ref()
        .map(crate::test_runtime::RealRuntime::handle)
        .expect("Linux fixture runtime");
    let idle = runtime.accounting().expect("idle accounting").used;
    let entry = 44_u32;
    let session = uuid::Uuid::new_v4().to_string();
    let start = f64::from(entry) * encoding.grid.segment_ticks() as f64
        / f64::from(encoding.grid.numerator);
    let mut req = request(&session, start);
    req.kind = SessionKind::Transcode { height: 144 };
    serve
        .try_create(
            VodRecipeRequest {
                split_soundtracks: Vec::new(),
                admission_priority: crate::admission::Priority::Live,
                root_admission: None,
                measured_candidate: None,
                retained_capture: RetainedOutputCapture::New,
                companion: None,
                soundtrack: None,
                request: &req,
                encoding: Some(Arc::clone(&encoding)),
            },
            &file,
            &settings(),
            VodAttribution {
                user_name: "test",
                item_title: "Suffix start",
                supersession_user: "test",
            },
            session.clone(),
        )
        .await
        .expect("resume session");
    // One producer deadline covers the first segment: nothing before it is
    // owed or made.
    let _ = fetched_bytes(&serve, &session, &segment_name(u64::from(entry))).await;
    let rendition = rendition_of(&serve, &session).await;
    let producer = rendition.dir.finite_producer().expect("finite producer");
    // Still producing (positioned at the resume entry) or already finished.
    match producer.belief() {
        crate::prodexec::Producer::Running { positioned_at, .. }
        | crate::prodexec::Producer::Stopped { positioned_at, .. } => {
            assert_eq!(
                positioned_at, entry,
                "the producer starts at the resume entry"
            );
        }
        crate::prodexec::Producer::Absent { .. } => {}
    }
    {
        let manifest = rendition.manifest.lock().await;
        for earlier in 0..entry {
            assert!(
                !manifest
                    .state(earlier)
                    .is_some_and(crate::titlestore::SegState::is_materialized),
                "seg{earlier:05} is before the suffix and was never made"
            );
        }
    }
    // Read the suffix to the end of the title, as a player would.
    for later in entry + 1..u32::try_from(rendition.plan.len()).expect("plan length") {
        let _ = fetched_bytes(&serve, &session, &segment_name(u64::from(later))).await;
    }
    // The finished suffix retires its own range to a read-only S.
    wait_until(
        "the suffix producer retires its range",
        Duration::from_secs(30),
        async || producer.has_retained_output(),
    )
    .await;
    assert!(
        !producer.retained_without_producer(),
        "a suffix S still lets an earlier entry reach a successor"
    );
    assert!(
        !rendition.manifest.lock().await.is_admitted(),
        "a suffix is never admitted as the complete title"
    );
    wait_until(
        "the finished suffix returns its producer CPU (S holds none)",
        Duration::from_secs(30),
        async || {
            runtime
                .accounting()
                .is_ok_and(|accounting| accounting.used.cpu_ns_per_second == idle.cpu_ns_per_second)
        },
    )
    .await;
    // It stays readable from S.
    let _ = fetched_bytes(&serve, &session, &segment_name(u64::from(entry))).await;
    serve.end(&session, Terminal::Deleted).await;
    let key = rendition.key.clone();
    drop((producer, rendition));
    wait_until(
        "the suffix rendition retires",
        Duration::from_secs(30),
        async || {
            serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
            !serve.shared.renditions.lock().await.contains_key(&key)
        },
    )
    .await;
    wait_until(
        "the suffix producer's whole charge returns",
        Duration::from_secs(30),
        async || {
            runtime
                .accounting()
                .is_ok_and(|accounting| accounting.used == idle)
        },
    )
    .await;
}

/// A back-seek from a retired suffix S gets a successor generation: the S
/// is evicted and the successor's R admitted in one ledger section.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn encoded_vod_back_seek_from_a_retired_suffix_gets_a_successor() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("suffix S fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    let (serve, serve_runtime) = bare_serve_with_runtime(&base.path().join("suffix-s")).await;
    let runtime = serve_runtime
        .as_ref()
        .map(crate::test_runtime::RealRuntime::handle)
        .expect("Linux fixture runtime");
    let entry = 44_u32;
    let session = encoded_session_at(&serve, &file, &encoding, entry).await;
    let _ = fetched_bytes(&serve, &session, &segment_name(u64::from(entry))).await;
    let suffix = rendition_of(&serve, &session).await;
    let producer = suffix.dir.finite_producer().expect("suffix producer");
    wait_until(
        "the suffix retires to S",
        Duration::from_secs(30),
        async || producer.has_retained_output(),
    )
    .await;
    drop((producer, suffix));
    // An entry before the suffix: the successor starts there.
    let _ = fetched_bytes(&serve, &session, &segment_name(0)).await;
    let successor = rendition_of(&serve, &session).await;
    assert_eq!(
        successor
            .dir
            .finite_producer()
            .expect("successor")
            .start_entry(),
        0
    );
    assert_eq!(
        runtime
            .accounting()
            .expect("accounting")
            .unknown_peak_producers,
        1,
        "the successor's R replaced the S"
    );
    drop(successor);
    serve.end(&session, Terminal::Deleted).await;
}

/// After a restart, a recovered suffix S is evicted rather than left to
/// poison its key: a fresh create of the same recipe builds normally.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_restart_evicts_a_recovered_suffix_s_and_its_key_builds_fresh() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("suffix restart fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    let cache = base.path().join("suffix-restart");
    {
        let (serve, _runtime) = bare_serve_with_runtime(&cache).await;
        let entry = 44_u32;
        let session = encoded_session_at(&serve, &file, &encoding, entry).await;
        let _ = fetched_bytes(&serve, &session, &segment_name(u64::from(entry))).await;
        let suffix = rendition_of(&serve, &session).await;
        let producer = suffix.dir.finite_producer().expect("suffix producer");
        wait_until(
            "the suffix retires to S",
            Duration::from_secs(30),
            async || producer.has_retained_output(),
        )
        .await;
        drop((producer, suffix));
        serve.end(&session, Terminal::Deleted).await;
    }
    let (serve, _runtime) = bare_serve_with_runtime(&cache).await;
    let session = encoded_session_at(&serve, &file, &encoding, 0).await;
    let _ = fetched_bytes(&serve, &session, &segment_name(0)).await;
    assert_eq!(
        rendition_of(&serve, &session)
            .await
            .dir
            .finite_producer()
            .expect("fresh producer")
            .start_entry(),
        0,
        "the evicted suffix left the key to a fresh producer"
    );
    serve.end(&session, Terminal::Deleted).await;
}

/// One 144p encoded session whose first demand is at `entry`.
#[cfg(target_os = "linux")]
async fn encoded_session_at(
    serve: &Arc<VodServe>,
    file: &MediaFile,
    encoding: &Arc<crate::vodencode::Encoding>,
    entry: u32,
) -> String {
    let session = uuid::Uuid::new_v4().to_string();
    let start = f64::from(entry) * encoding.grid.segment_ticks() as f64
        / f64::from(encoding.grid.numerator);
    let mut req = request(&session, start);
    req.kind = SessionKind::Transcode { height: 144 };
    serve
        .try_create(
            VodRecipeRequest {
                split_soundtracks: Vec::new(),
                admission_priority: crate::admission::Priority::Live,
                root_admission: None,
                measured_candidate: None,
                retained_capture: RetainedOutputCapture::New,
                companion: None,
                soundtrack: None,
                request: &req,
                encoding: Some(Arc::clone(encoding)),
            },
            file,
            &settings(),
            VodAttribution {
                user_name: "test",
                item_title: "Successor generation",
                supersession_user: "test",
            },
            session.clone(),
        )
        .await
        .expect("encoded session");
    session
}

/// A seek further than a restart costs, on a fresh finite rendition, is
/// served by a successor generation at that entry, which holds the one
/// rebound charge; retiring it returns the whole charge.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn encoded_vod_far_seek_is_served_by_a_successor_generation_with_one_charge() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("far seek fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    let (serve, serve_runtime) = bare_serve_with_runtime(&base.path().join("successor")).await;
    let runtime = serve_runtime
        .as_ref()
        .map(crate::test_runtime::RealRuntime::handle)
        .expect("Linux fixture runtime");
    let idle = runtime.accounting().expect("idle accounting").used;
    let pause = &serve.shared.test_hooks().finite_second_segment;
    let incumbent_pause = pause.arm("predecessor waits after publishing its first segment");
    let session = encoded_session_at(&serve, &file, &encoding, 0).await;
    let _ = fetched_bytes(&serve, &session, &segment_name(0)).await;
    let incumbent_hold = incumbent_pause.reached().await;
    let predecessor = Arc::downgrade(&rendition_of(&serve, &session).await);
    let held = runtime.accounting().expect("one producer").used;
    let far = 44_u32;
    let name = segment_name(u64::from(far));
    let successor_pause = pause.arm("successor waits after publishing its first segment");
    let reattach = serve
        .shared
        .test_hooks()
        .successor_reattach
        .arm("published successor has not reattached its readers");
    let key = predecessor
        .upgrade()
        .expect("predecessor still published")
        .key
        .clone();
    let _ = tokio::join!(fetched_bytes(&serve, &session, &name), async {
        wait_until(
            "the far seek closes its predecessor",
            Duration::from_secs(10),
            async || {
                predecessor
                    .upgrade()
                    .is_none_or(|rendition| rendition.closed.load(Acquire))
            },
        )
        .await;
        drop(incumbent_hold);
        let reattach_hold = reattach.reached().await;
        let successor = {
            let renditions = serve.shared.renditions.lock().await;
            Arc::clone(renditions.get(&key).expect("successor already published"))
        };
        assert!(
            successor.readers.lock().await.is_empty(),
            "reattachment is parked"
        );
        let published = Arc::downgrade(&successor);
        drop(successor);
        tokio::time::timeout(
            Duration::from_secs(2),
            serve.shared.purge_if_dormant(&key, Duration::ZERO),
        )
        .await
        .expect("dormant pressure must skip a successor committing its first attachment");
        assert!(
            published
                .upgrade()
                .is_some_and(|rendition| !rendition.closed.load(Acquire)),
            "the original successor must survive maintenance until its reader attaches"
        );
        drop(reattach_hold);
    });
    let successor_hold = successor_pause.reached().await;
    let successor = rendition_of(&serve, &session).await;
    assert!(
        !std::sync::Weak::ptr_eq(&predecessor, &Arc::downgrade(&successor)),
        "a successor incarnation replaced the producer started at 0"
    );
    assert_eq!(
        successor
            .dir
            .finite_producer()
            .expect("successor producer")
            .start_entry(),
        far,
        "the successor starts at the far entry"
    );
    let accounting = runtime.accounting().expect("successor accounting");
    assert_eq!(
        accounting.unknown_peak_producers, 1,
        "exactly one live producer charge"
    );
    assert!(
        accounting.used.cpu_ns_per_second <= held.cpu_ns_per_second,
        "the successor holds the rebound charge, not a second one"
    );
    drop(successor_hold);
    serve.end(&session, Terminal::Deleted).await;
    let key = successor.key.clone();
    drop(successor);
    wait_until(
        "the successor retires",
        Duration::from_secs(30),
        async || {
            serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
            !serve.shared.renditions.lock().await.contains_key(&key)
        },
    )
    .await;
    wait_until(
        "the successor's whole charge returns",
        Duration::from_secs(30),
        async || {
            runtime
                .accounting()
                .is_ok_and(|accounting| accounting.used == idle)
        },
    )
    .await;
}

/// Two sessions share one suffix rendition. One seeks before the suffix;
/// the successor generation starts there and both sessions keep playing on
/// it, each with its reader re-reserved from the successor's lease.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn encoded_vod_two_sessions_both_play_after_one_seeks_before_the_suffix() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("shared suffix fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    let (serve, serve_runtime) = bare_serve_with_runtime(&base.path().join("shared-suffix")).await;
    let runtime = serve_runtime
        .as_ref()
        .map(crate::test_runtime::RealRuntime::handle)
        .expect("Linux fixture runtime");
    let suffix = 10_u32;
    let watcher = encoded_session_at(&serve, &file, &encoding, suffix).await;
    let seeker = encoded_session_at(&serve, &file, &encoding, suffix).await;
    let _ = fetched_bytes(&serve, &watcher, &segment_name(u64::from(suffix))).await;
    let predecessor = rendition_of(&serve, &watcher).await;
    assert!(Arc::ptr_eq(
        &predecessor,
        &rendition_of(&serve, &seeker).await
    ));
    drop(predecessor);
    // The seeker wants the start of the title, before the suffix.
    let _ = fetched_bytes(&serve, &seeker, &segment_name(0)).await;
    let successor = rendition_of(&serve, &seeker).await;
    assert_eq!(
        successor
            .dir
            .finite_producer()
            .expect("successor")
            .start_entry(),
        0
    );
    assert!(
        Arc::ptr_eq(&successor, &rendition_of(&serve, &watcher).await),
        "the watcher moved to the same successor"
    );
    {
        let readers = successor.readers.lock().await;
        assert!(readers.get(&watcher).is_some() && readers.get(&seeker).is_some());
    }
    drop(successor);
    // Both keep playing on the successor.
    let _ = fetched_bytes(&serve, &seeker, &segment_name(1)).await;
    let _ = fetched_bytes(&serve, &watcher, &segment_name(u64::from(suffix + 1))).await;
    assert_eq!(
        runtime
            .accounting()
            .expect("accounting")
            .unknown_peak_producers,
        1,
        "one charge across both generations"
    );
    serve.end(&watcher, Terminal::Deleted).await;
    serve.end(&seeker, Terminal::Deleted).await;
}

async fn assert_encoded_neighbor_continuity(
    base: &Path,
    file: &MediaFile,
    encoding: &Arc<crate::vodencode::Encoding>,
) {
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.join("neighbor-renditions")).await;
    for entry in [0, 44] {
        let (init, old_first, old_next) = encoded_pair(&serve, file, encoding, entry).await;
        let (new_init, new_next, following) = encoded_pair(&serve, file, encoding, entry + 1).await;
        let (reverse_init, regenerated_first, _) =
            encoded_pair(&serve, file, encoding, entry).await;
        assert_eq!(init, new_init);
        assert_eq!(init, reverse_init);
        let first_interval = audio_interval(&init, &old_first);
        let next_interval = audio_interval(&init, &old_next);
        assert_eq!(
            first_interval.1, next_interval.0,
            "continuous producer audio boundary"
        );
        assert_eq!(
            audio_interval(&init, &new_next),
            next_interval,
            "regeneration must not reset AAC phase or packet assignment"
        );
        assert_eq!(audio_interval(&init, &regenerated_first), first_interval);
        assert_eq!(next_interval.1, audio_interval(&init, &following).0);
        let baseline = decoded_audio(
            &base.join("audio-baseline.mp4"),
            &init,
            &old_first,
            &old_next,
        )
        .await;
        for (label, left, right) in [
            ("forward", &old_first, &new_next),
            ("reverse", &regenerated_first, &old_next),
        ] {
            if encoding.reorder_frames {
                assert_reordered_video_splice(
                    &base.join(format!("video-{entry}-{label}.mp4")),
                    &init,
                    left,
                    right,
                    encoding.grid.frames_per_segment as usize * 2,
                )
                .await;
            }
            let joined =
                decoded_audio(&base.join(format!("audio-{label}.mp4")), &init, left, right).await;
            assert_eq!(
                joined.len(),
                baseline.len(),
                "no duplicated or missing decoded samples at {entry}/{label}"
            );
            let join = (first_interval.1 - first_interval.0) as usize;
            let low = join.saturating_sub(2048);
            let high = (join + 4096).min(joined.len());
            let square_error = baseline[low..high]
                .iter()
                .zip(&joined[low..high])
                .map(|(left, right)| f64::from(left - right).powi(2))
                .sum::<f64>();
            let rms = (square_error / (high - low) as f64).sqrt();
            let alignment_start = join + 2048;
            let alignment_end = (join + 4096).min(joined.len() - 64);
            let (sample_lag, aligned_square_error) = (-64isize..=64)
                .map(|lag| {
                    let error = (alignment_start..alignment_end)
                        .map(|index| {
                            f64::from(
                                baseline[index]
                                    - joined
                                        [index.checked_add_signed(lag).expect("positive window")],
                            )
                            .powi(2)
                        })
                        .sum::<f64>();
                    (lag, error)
                })
                .min_by(|left, right| left.1.total_cmp(&right.1))
                .expect("bounded AAC alignment search");
            let aligned_rms =
                (aligned_square_error / (alignment_end - alignment_start) as f64).sqrt();
            // Independently restarted AAC encoders can expose a small,
            // decoder-version-specific priming displacement even though the
            // fMP4 decode timeline and decoded sample count are identical.
            // Those exact interval and length assertions above own continuity;
            // this comparison proves the neighboring fragment still carries
            // the same audio rather than demanding one decoder's priming.
            assert!(
                sample_lag.unsigned_abs() <= 64 && aligned_rms < 0.005,
                "AAC content changed at {entry}/{label}: unaligned RMS {rms}, best sample lag {sample_lag}, aligned RMS {aligned_rms}"
            );
        }
    }
}

#[tokio::test]
async fn encoded_vod_ntsc_gets_decode_after_forward_and_backward_restarts() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("encoded fixture");
    let (file, encoding) = encoded_fixture(base.path()).await;
    assert_encoded_restarts(base.path(), file, encoding).await;
}

async fn assert_reordered_video_splice(
    path: &Path,
    init: &[u8],
    left: &[u8],
    right: &[u8],
    count: usize,
) {
    tokio::fs::write(path, [init, left, right].concat())
        .await
        .expect("restart splice bytes");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-xerror", "-i"])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-an",
            "-fps_mode",
            "passthrough",
            "-f",
            "framemd5",
            "-",
        ])
        .kill_on_drop(true)
        .output()
        .await
        .expect("decode reordered restart splice");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8(output.stdout).expect("frame records");
    let frames = text
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .map(|line| line.split(',').map(str::trim).collect::<Vec<_>>())
        .collect::<Vec<_>>();
    assert_eq!(
        frames.len(),
        count,
        "splice must neither drop nor duplicate pictures: {text}"
    );
    for pair in frames.windows(2) {
        let before = pair[0][2].parse::<i64>().expect("PTS");
        let duration = pair[0][3].parse::<i64>().expect("duration");
        let next = pair[1][2].parse::<i64>().expect("PTS");
        assert_eq!(
            next,
            before + duration,
            "presentation must be contiguous across restart"
        );
    }
}

#[tokio::test]
async fn encoded_vod_signed_reorder_keeps_restart_init_and_presentation_grid() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("reordered encoded fixture");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let original = encoding.identity(&file, 96.0);
    Arc::get_mut(&mut encoding)
        .expect("new fixture")
        .reorder_frames = true;
    assert_ne!(
        encoding.identity(&file, 96.0),
        original,
        "reordered bytes need their own rendition"
    );
    Box::pin(assert_encoded_neighbor_continuity(
        base.path(),
        &file,
        &encoding,
    ))
    .await;
    let encoding = encoding
        .clone_with_admissions_for_test(crate::admission::Admissions::new())
        .await;
    Box::pin(assert_encoded_restarts(base.path(), file, encoding)).await;
}

/// Explicit qualification benchmark, not part of the fast unit lane. The
/// seed is loop-remuxed into a real two-hour indexed Matroska file: seeking
/// near its end must decode two hours of AAC, not a ninety-second proxy.
#[tokio::test]
#[ignore = "explicit two-hour audio preparation benchmark"]
async fn encoded_vod_two_hour_audio_restart_budget() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("long audio benchmark");
    let (mut file, mut encoding) = encoded_fixture(base.path()).await;
    let surround = base.path().join("surround-seed.mkv");
    let seed = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-i"]).arg(&file.path)
        .args(["-f", "lavfi", "-i", "aevalsrc=0.08*sin(2*PI*311*t)|0.08*sin(2*PI*440*t)|0.08*sin(2*PI*523*t)|0.08*sin(2*PI*61*t)|0.08*sin(2*PI*659*t)|0.08*sin(2*PI*733*t):s=48000", "-map", "0:v:0", "-map", "1:a:0", "-t", "96", "-c:v", "copy", "-c:a", "aac", "-b:a", "384k"])
        .arg(&surround).kill_on_drop(true).output().await.expect("surround seed");
    assert!(
        seed.status.success(),
        "{}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let long = base.path().join("two-hour.mkv");
    let extended = tokio::process::Command::new(ffmpeg_bin())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-stream_loop",
            "-1",
            "-i",
        ])
        .arg(&surround)
        .args(["-t", "7200", "-map", "0", "-c", "copy"])
        .arg(&long)
        .kill_on_drop(true)
        .output()
        .await
        .expect("real two-hour source");
    assert!(
        extended.status.success(),
        "{}",
        String::from_utf8_lossy(&extended.stderr)
    );
    file.path = long;
    file.duration_ms = Some(7_200_000);
    file.audio_streams[0].channels = Some(6);
    let metadata = std::fs::metadata(&file.path).expect("source metadata");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let serve = bare_serve(&base.path().join("renditions"));
    let mutable = Arc::get_mut(&mut encoding).expect("unique recipe");
    mutable.source_object_version = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .expect("long source identity")
        .object_version()
        .to_owned();
    refresh_encoded_plan(&file, mutable);
    let target = 3594.0 * 2.002;
    let args = encoding.args(&file, target, 7200.0);
    let inputs = args
        .iter()
        .enumerate()
        .filter_map(|(index, argument)| (argument == "-i").then_some(index))
        .collect::<Vec<_>>();
    let audio_input = *inputs.get(1).expect("separate audio input");
    assert_eq!(args[audio_input - 2], "-ss");
    let audio_seek = args[audio_input - 1]
        .parse::<f64>()
        .expect("numeric audio seek");
    assert!(
        audio_seek > target - 5.0,
        "the audio input must seek near the requested film position, not decode from zero: {audio_seek}"
    );
    #[cfg(unix)]
    let cpu_before = child_cpu_seconds();
    let started = std::time::Instant::now();
    let (init, media, _) = encoded_pair(&serve, &file, &encoding, 3594).await;
    let elapsed = started.elapsed();
    #[cfg(unix)]
    eprintln!(
        "two-hour production child CPU: {:.3} seconds",
        child_cpu_seconds() - cpu_before
    );
    let decoded = decoded_audio(&base.path().join("long-get.mp4"), &init, &media, &[]).await;
    assert!(!decoded.is_empty());
    eprintln!("two-hour / 5.1 AAC / local warm file / seek {target:.3}s / {} source bytes / first two GETs + reap {:?}", file.size, elapsed);
    assert!(
        elapsed < Duration::from_secs(25),
        "preparation needs headroom under the 30-second materialization deadline: {elapsed:?}"
    );
}

#[cfg(unix)]
fn child_cpu_seconds() -> f64 {
    // SAFETY: getrusage writes the complete C rusage structure supplied here.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_CHILDREN, &mut usage) },
        0
    );
    (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64
        + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1_000_000.0
}

async fn assert_encoded_restarts(
    base: &Path,
    file: MediaFile,
    mut encoding: Arc<crate::vodencode::Encoding>,
) {
    let digest = if let Some(subtitle) = &encoding.subtitle {
        Some(
            crate::vodencode::digest_subtitle(subtitle)
                .await
                .expect("held burn identity"),
        )
    } else {
        None
    };
    Arc::get_mut(&mut encoding)
        .expect("new frozen fixture recipe")
        .subtitle_digest = digest;
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.join("renditions")).await;
    let mut init = None;
    let mut key = None;
    let purge_restart_rendition = async |key: &str| {
        serve.shared.purge_if_dormant(key, Duration::ZERO).await;
    };
    for (ordinal, target) in [0.0, 90.09, 3.0].into_iter().enumerate() {
        let session = format!("encoded-{ordinal}");
        let mut req = request(&session, target);
        req.kind = SessionKind::Transcode { height: 144 };
        req.subtitle_burn = encoding
            .options
            .subtitle_burn
            .as_ref()
            .map(|burn| burn.subtitle_index);
        req.audio_offset_ms = file.audio_offset_ms;
        let started = serve
            .try_create(
                VodRecipeRequest {
                    split_soundtracks: Vec::new(),
                    admission_priority: crate::admission::Priority::Live,
                    root_admission: None,
                    measured_candidate: None,
                    retained_capture: RetainedOutputCapture::New,
                    companion: None,
                    soundtrack: None,
                    request: &req,
                    encoding: Some(Arc::clone(&encoding)),
                },
                &file,
                &settings(),
                VodAttribution {
                    user_name: "test",
                    item_title: "NTSC",
                    supersession_user: "test",
                },
                session.clone(),
            )
            .await
            .expect("encoded VOD attaches without a copy index");
        assert_eq!(started.session_id, session);
        let rendition = rendition_of(&serve, &session).await;
        if let Some(key) = &key {
            assert_eq!(&rendition.key, key);
        } else {
            key = Some(rendition.key.clone());
        }
        let entry = entry_containing(&rendition.plan, target);
        let expected = rendition.plan.entry(entry).expect("entry");
        let (start_ticks, duration_ticks) = (expected.start_ticks, expected.duration_ticks);
        let timescale = rendition.plan.timescale;
        // The GET can replace this generation and needs its rich owner to drain.
        drop(rendition);
        let media = fetched_bytes(&serve, &session, &segment_name(u64::from(entry))).await;
        let head = fetched_bytes(&serve, &session, "init.mp4").await;
        if let Some(init) = &init {
            assert_eq!(&head, init, "restart init must be byte-identical");
        } else {
            init = Some(head.clone());
        }
        let output = base.join(format!("served-{ordinal}.mp4"));
        tokio::fs::write(&output, [head, media].concat())
            .await
            .expect("persist actual GET bytes");
        let decoded = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-xerror", "-i"])
            .arg(&output)
            .args(["-map", "0:v", "-map", "0:a", "-f", "null", "-"])
            .kill_on_drop(true)
            .output()
            .await
            .expect("decode fetched init + segment");
        assert!(
            decoded.status.success(),
            "GET decode at {target}: {}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        let mut reader = FragmentReader::new();
        reader.push(&tokio::fs::read(&output).await.expect("served media"));
        let mut video_id = None;
        let mut audio_id = None;
        let mut parsed_init = None;
        let mut saw_reorder = false;
        while let Some(unit) = reader.next_unit().expect("parse actual GET bytes") {
            match unit {
                Unit::Init(init) => {
                    video_id = init.video().map(|video| video.id);
                    audio_id = init
                        .tracks
                        .iter()
                        .find(|track| track.kind == plurx_core::fmp4::TrackKind::Audio)
                        .map(|track| track.id);
                    parsed_init = Some(init);
                }
                Unit::Fragment(fragment) => {
                    if let Some(video) = video_id.and_then(|id| fragment.track(id)) {
                        assert_eq!(video.base_decode_time, start_ticks);
                        assert_eq!(video.duration(), duration_ticks);
                        plurx_core::fmp4::validate_encoded_grid(
                            &fragment,
                            parsed_init.as_ref().expect("init before media"),
                            timescale,
                            start_ticks,
                            duration_ticks,
                            encoding.grid.denominator,
                        )
                        .expect("served fragment owns the exact presentation grid");
                        saw_reorder |= video.samples().any(|sample| sample.cto != 0);
                        assert_eq!(
                            video.sample_count(),
                            encoding.grid.frames_per_segment as usize
                        );
                    }
                    if let Some(audio) = audio_id.and_then(|id| fragment.track(id)) {
                        let boundary = start_ticks * 48000 / u64::from(timescale);
                        assert_eq!(
                            audio.base_decode_time,
                            boundary.div_ceil(1024) * 1024,
                            "AAC must retain its global sample phase"
                        );
                    }
                }
                Unit::Trailer => {}
            }
        }
        if encoding.reorder_frames {
            assert!(
                saw_reorder,
                "the reordered fixture must actually exercise B pictures"
            );
        }
        // A seek attaches at the containing segment boundary, which can
        // precede the requested film time. With VFR input, the fps filter may
        // legitimately choose a preceding source frame for that boundary.
        // Inspect the frame at the actual seek target so this assertion tests
        // destination content rather than the segment's leading preroll.
        let entry_start_seconds = start_ticks as f64 / f64::from(timescale);
        let marker_offset = (target - entry_start_seconds).max(0.0);
        let marker_filter = format!("select='gte(t,{marker_offset:.9})',crop=2:2:8:8,format=rgb24");
        let pixel = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&output)
            .args([
                "-vf",
                &marker_filter,
                "-frames:v",
                "1",
                "-an",
                "-f",
                "rawvideo",
                "-",
            ])
            .kill_on_drop(true)
            .output()
            .await
            .expect("decode destination marker");
        assert!(pixel.status.success());
        assert_eq!(pixel.stdout.len(), 12, "one 2x2 RGB marker frame");
        let channel = [0, 2, 1][ordinal];
        assert!(
            pixel.stdout[channel] > 70
                && pixel.stdout[(channel + 1) % 3] < 35
                && pixel.stdout[(channel + 2) % 3] < 35,
            "seek must show destination content, not merely relabel old frame timestamps: {:?}",
            pixel.stdout
        );
        let frames = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(&output)
            .args(["-map", "0:v", "-an", "-f", "framemd5", "-"])
            .kill_on_drop(true)
            .output()
            .await
            .expect("decode every output frame");
        assert!(frames.status.success());
        let checksums = String::from_utf8(frames.stdout).expect("frame checksums");
        let frame_count = checksums
            .lines()
            .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
            .count();
        assert_eq!(
            frame_count, encoding.grid.frames_per_segment as usize,
            "standalone entry must decode every planned presentation slot"
        );
        let distinct = checksums
            .lines()
            .filter(|line| !line.starts_with('#'))
            .filter_map(|line| line.rsplit(',').next())
            .collect::<std::collections::HashSet<_>>();
        assert!(
            distinct.len() >= encoding.grid.frames_per_segment as usize / 3,
            "encoder preroll must not appear as duplicated/frozen video: {checksums}"
        );
        let rendition = rendition_of(&serve, &session).await;
        assert!(rendition.failure().is_none(), "{:?}", rendition.failure());
        // Cancel/reap the in-flight producer, then evict materialized media so
        // the same immutable URI must be regenerated on the following seek.
        assert!(serve.end(&session, Terminal::Deleted).await);
        #[cfg(target_os = "linux")]
        if rendition.dir.is_finite() {
            let restart_key = rendition.key.clone();
            drop(rendition);
            wait_until(
                "the exact finite rendition closes before the next restart",
                Duration::from_secs(30),
                async || {
                    purge_restart_rendition(&restart_key).await;
                    let published = serve
                        .shared
                        .renditions
                        .lock()
                        .await
                        .contains_key(&restart_key);
                    let closing = serve
                        .shared
                        .finite_closing
                        .lock()
                        .await
                        .contains_key(&restart_key);
                    !published && !closing && encoding.admissions.software_in_use() == 0
                },
            )
            .await;
            continue;
        }
        rendition.gen_epoch.fetch_add(1, Relaxed);
        let _ = rendition
            .slot
            .perform(
                Step::Terminate {
                    why: Termination::Idle,
                },
                || {},
            )
            .await;
        let mut manifest = rendition.manifest.lock().await;
        let freed = rendition
            .dir
            .make_room(&mut manifest, &[], u64::MAX)
            .await
            .expect("evict after reader detach");
        sub_saturating(&serve.shared.working_set, freed.bytes);
    }
    purge_restart_rendition(key.as_deref().expect("restart rendition key")).await;
    wait_until(
        "the dormant rendition retires its encoder",
        Duration::from_secs(30),
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
    assert_eq!(
        encoding.admissions.software_in_use(),
        0,
        "every cancelled encoder was reaped before releasing capacity"
    );
}

#[tokio::test]
#[ignore = "run serially by the Rust gate; real FFmpeg restart fixture"]
async fn encoded_vod_vfr_input_is_sampled_on_the_declared_rational_grid() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("VFR fixture");
    let (mut file, mut encoding) = encoded_fixture(base.path()).await;
    let path = base.path().join("vfr.mkv");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-i"])
        .arg(&file.path)
        .args([
            "-vf",
            "fps=30000/1001,select='if(lt(t,80),not(mod(n,2)),1)'",
            "-fps_mode:v",
            "vfr",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-threads",
            "2",
            "-c:a",
            "copy",
        ])
        .arg(&path)
        .kill_on_drop(true)
        .output()
        .await
        .expect("generate variable frame intervals");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    file.path = path;
    let metadata = std::fs::metadata(&file.path).expect("VFR metadata");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let probe = plurx_core::scan::probe::probe(&file.path)
        .await
        .expect("probe VFR");
    Arc::get_mut(&mut encoding).expect("unique recipe").grid =
        crate::vodencode::frame_grid(probe.raw_json.as_deref()).expect("declared output cadence");
    let mutable = Arc::get_mut(&mut encoding).expect("unique recipe");
    mutable.source_object_version = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .expect("VFR source identity")
        .object_version()
        .to_owned();
    refresh_encoded_plan(&file, mutable);
    let packets = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args([
            "-v",
            "error",
            "-select_streams",
            "v",
            "-show_entries",
            "packet=pts_time",
            "-of",
            "csv=p=0",
        ])
        .arg(&file.path)
        .kill_on_drop(true)
        .output()
        .await
        .expect("source packet intervals");
    assert!(packets.status.success());
    let times = String::from_utf8(packets.stdout)
        .expect("times")
        .lines()
        .filter_map(|line| line.trim().parse::<f64>().ok())
        .collect::<Vec<_>>();
    let gaps = times
        .windows(2)
        .map(|pair| ((pair[1] - pair[0]) * 100.0).round() as i64)
        .collect::<std::collections::HashSet<_>>();
    assert!(gaps.len() > 1, "fixture must really be VFR: {gaps:?}");
    assert_encoded_restarts(base.path(), file, encoding).await;
}

#[tokio::test]
#[ignore = "run serially by the Rust gate; real FFmpeg restart fixture"]
async fn encoded_vod_bitmap_burn_restores_cues_that_predate_video_seek_landing() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("bitmap fixture");
    let (mut file, mut encoding) = encoded_fixture(base.path()).await;
    let fixture = include_bytes!("../../../fuzz/corpus/inspect_sup/mkpgs-1920x1080.sup");
    let mut sup = Vec::new();
    for (start, end) in [(1000u32, 2000u32), (2000, 6000), (80000, 95000)] {
        let mut cursor = 0;
        while cursor + 13 <= fixture.len() {
            assert_eq!(&fixture[cursor..cursor + 2], b"PG");
            let pts = u32::from_be_bytes(fixture[cursor + 2..cursor + 6].try_into().expect("PTS"));
            let len = usize::from(u16::from_be_bytes(
                fixture[cursor + 11..cursor + 13]
                    .try_into()
                    .expect("PGS length"),
            )) + 13;
            if pts == 90_000 || pts == 630_000 {
                let mut segment = fixture[cursor..cursor + len].to_vec();
                segment[2..6]
                    .copy_from_slice(&(if pts == 90_000 { start } else { end } * 90).to_be_bytes());
                sup.extend(segment);
            }
            cursor += len;
        }
    }
    let sup_path = base.path().join("long-cue.sup");
    tokio::fs::write(&sup_path, sup)
        .await
        .expect("PGS display sets");
    let path = base.path().join("bitmap.mkv");
    let output = tokio::process::Command::new(ffmpeg_bin())
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-copyts",
            "-start_at_zero",
            "-i",
        ])
        .arg(&file.path)
        .args(["-f", "sup", "-i"])
        .arg(&sup_path)
        .args(["-map", "0", "-map", "1:s", "-c", "copy"])
        .arg(&path)
        .kill_on_drop(true)
        .output()
        .await
        .expect("mux actual PGS source");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    file.path = path;
    let metadata = std::fs::metadata(&file.path).expect("bitmap metadata");
    file.size = metadata.len() as i64;
    file.mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    file.subtitle_streams = vec![plurx_core::domain::SubtitleStream {
        index: 0,
        codec: "hdmv_pgs_subtitle".into(),
        ..Default::default()
    }];
    let subtitle = crate::subtitles::ensure_burn_file(
        &base.path().join("subtitles"),
        &file,
        0,
        None,
        crate::subtitles::SIDECAR_JOIN_UNBOUNDED,
    )
    .await
    .expect("production bitmap extraction");
    let frozen = Arc::get_mut(&mut encoding).expect("unique recipe");
    frozen.source_object_version = crate::fragment_index_cluster::open_source_fence(&file, None)
        .await
        .expect("PGS source identity")
        .object_version()
        .to_owned();
    frozen.options.subtitle_burn = Some(plurx_core::transcode::SubtitleBurn {
        subtitle_index: 0,
        bitmap: true,
    });
    frozen.options.subtitle_file = Some("/dev/fd/5".into());
    frozen.subtitle = Some(Arc::new(subtitle));
    refresh_encoded_plan(&file, frozen);
    assert_encoded_restarts(base.path(), file, encoding).await;
    for ordinal in 0..3 {
        let decoded = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(base.path().join(format!("served-{ordinal}.mp4")))
            .args([
                "-vf",
                "crop=iw:40:0:ih-40,format=gray",
                "-frames:v",
                "1",
                "-an",
                "-f",
                "rawvideo",
                "-",
            ])
            .kill_on_drop(true)
            .output()
            .await
            .expect("decode PGS pixels");
        assert!(decoded.status.success());
        let bright = decoded.stdout.iter().filter(|pixel| **pixel > 180).count();
        if ordinal == 0 {
            assert!(
                bright < 10,
                "the sidecar's first cue at one second must not be shifted to zero: {bright}"
            );
        } else {
            assert!(
                bright > 100,
                "long PGS cue must survive seek {ordinal}: {bright}"
            );
        }
    }
}

#[tokio::test]
async fn encoded_vod_manual_audio_correction_keeps_restart_init_stable() {
    let _campaign = encoded_integration_campaign().await;
    for offset in [-250, 250] {
        let base = crate::test_tempdir().expect("audio offset fixture");
        let (mut file, mut encoding) = encoded_fixture(base.path()).await;
        file.audio_offset_ms = offset;
        refresh_encoded_plan(&file, Arc::get_mut(&mut encoding).expect("unique recipe"));
        assert_encoded_restarts(base.path(), file, encoding).await;
    }
}

#[tokio::test]
async fn encoded_vod_text_burn_gets_keep_absolute_cue_time_after_seek() {
    let _campaign = encoded_integration_campaign().await;
    testfixtures::require_ffmpeg();
    if !ffmpeg_has_filters(&["subtitles"]).await {
        eprintln!(
            "skipping encoded_vod_text_burn_gets_keep_absolute_cue_time_after_seek: \
             `{}` has no subtitles filter",
            ffmpeg_bin()
        );
        return;
    }
    let base = crate::test_tempdir().expect("burn fixture");
    let (mut file, mut encoding) = encoded_fixture(base.path()).await;
    let path = base.path().join("burn.vtt");
    tokio::fs::write(&path, "WEBVTT\n\n00:00:00.000 --> 00:00:02.000\nFIRST CUE\n\n00:00:02.000 --> 00:00:06.000\nBACKWARD CUE\n\n00:01:20.000 --> 00:01:35.000\nLONG FORWARD CUE\n").await.expect("subtitle sidecar");
    file.subtitle_streams = vec![plurx_core::domain::SubtitleStream {
        index: 0,
        codec: "webvtt".into(),
        ..Default::default()
    }];
    let encoding_mut = Arc::get_mut(&mut encoding).expect("unique recipe");
    encoding_mut.options.subtitle_burn = Some(plurx_core::transcode::SubtitleBurn {
        subtitle_index: 0,
        bitmap: false,
    });
    encoding_mut.options.subtitle_file = Some("/dev/fd/5".into());
    encoding_mut.subtitle = Some(Arc::new(
        std::fs::File::open(path).expect("subtitle handle"),
    ));
    refresh_encoded_plan(&file, encoding_mut);
    assert_encoded_restarts(base.path(), file, encoding).await;
    // The source's entire bottom band is black. Cues began before the
    // decoder preroll; white pixels there prove the correct absolute-time
    // cue was actually rendered instead of merely named in the recipe.
    for ordinal in 0..3 {
        let output = base.path().join(format!("served-{ordinal}.mp4"));
        let decoded = tokio::process::Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(output)
            .args([
                "-vf",
                "crop=iw:40:0:ih-40,format=gray",
                "-frames:v",
                "1",
                "-an",
                "-f",
                "rawvideo",
                "-",
            ])
            .kill_on_drop(true)
            .output()
            .await
            .expect("decode burned pixels");
        assert!(decoded.status.success());
        let bright = decoded.stdout.iter().filter(|pixel| **pixel > 180).count();
        assert!(bright > 0, "the selected absolute-time cue must be visible on the otherwise black band after seek {ordinal}: {bright} bright pixels, maximum {:?}", decoded.stdout.iter().max());
    }
}

/// A valid encoder recipe can bypass copy indexing, never the closed-film
/// duration prerequisite. Refusal must leave no reader or producer attached.
#[tokio::test]
async fn copy_and_encoded_vod_refuse_missing_or_nonpositive_duration_without_attachment() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("duration prerequisite");
    let (mut file, encoding) = encoded_fixture(base.path()).await;
    let serve = bare_serve(&base.path().join("renditions"));
    for duration in [None, Some(0), Some(-1)] {
        file.duration_ms = duration;
        for encoded in [false, true] {
            let session = format!("duration-{duration:?}-{encoded}");
            let mut req = request(&session, 0.0);
            if encoded {
                req.kind = SessionKind::Transcode { height: 144 };
            }
            let refusal = serve
                .try_create(
                    VodRecipeRequest {
                        split_soundtracks: Vec::new(),
                        admission_priority: crate::admission::Priority::Live,
                        root_admission: None,
                        measured_candidate: None,
                        retained_capture: crate::vodserve::RetainedOutputCapture::New,
                        companion: None,
                        soundtrack: None,
                        request: &req,
                        encoding: encoded.then(|| Arc::clone(&encoding)),
                    },
                    &file,
                    &settings(),
                    VodAttribution {
                        user_name: "test",
                        item_title: "duration prerequisite",
                        supersession_user: "test",
                    },
                    session,
                )
                .await
                .expect_err("no closed-film duration must refuse both recipes");
            assert!(refusal.contains("vod_source_unsupported"), "{refusal}");
            assert!(serve.shared.sessions.lock().await.is_empty());
            assert!(serve.shared.renditions.lock().await.is_empty());
        }
    }
}

fn test_demand() -> crate::admission::LiveDemand {
    crate::admission::LiveDemand::current(crate::admission::demand_purpose::TEST)
}

#[tokio::test]
async fn a_controlled_companion_wait_is_owned_by_its_sessions_playback() {
    let base = crate::test_tempdir().expect("companion admission owner");
    let (_, encoding) = encoded_fixture(base.path()).await;
    let pool = encoding.admissions.clone();
    let mut rendition = synthetic_rendition(base.path()).await;
    Arc::get_mut(&mut rendition)
        .expect("unshared rendition")
        .recipe
        .encoding = Some(encoding);
    let media = vec![rendition];
    let background = pool
        .try_admit_software(64, 1, crate::admission::Priority::Background)
        .expect("background index owns capacity");
    let companion = crate::admission::LiveDemand::owned(
        crate::admission::DemandOwner::playback("viewer-p"),
        crate::admission::demand_purpose::VOD_CONTROLLED_COMPANION,
    );
    let expected = companion.clone();
    let observer = pool.clone();
    let inspect = async move {
        let blocked = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if let Some(blocked) = observer.live_capacity_waiting_excluding("viewer-q") {
                    return blocked;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("the companion wait blocks on the background owner");
        assert_eq!(
            blocked, expected,
            "another playback sees the attributed wait"
        );
        assert!(
            observer
                .live_capacity_waiting_excluding("viewer-p")
                .is_none(),
            "a viewer's own companion wait never claims its prepared successor"
        );
        drop(background);
    };
    let (permits, ()) = tokio::join!(
        VodServe::reserve_media_group(&media, crate::admission::Priority::Live, true, companion),
        inspect
    );
    drop(permits.expect("the companion starts once background yields"));
    assert!(!pool.live_is_waiting());
    assert!(pool.live_capacity_waiting_excluding("viewer-q").is_none());
}

#[tokio::test]
async fn continuous_family_start_preempts_background_and_cleans_up_cancelled_wait() {
    let base = crate::test_tempdir().expect("family admission");
    let (_, encoding) = encoded_fixture(base.path()).await;
    let pool = encoding.admissions.clone();
    let mut rendition = synthetic_rendition(base.path()).await;
    Arc::get_mut(&mut rendition)
        .expect("unshared rendition")
        .recipe
        .encoding = Some(encoding);
    let media = vec![rendition];
    let background = pool
        .try_admit_software(64, 1, crate::admission::Priority::Background)
        .expect("background index owns capacity");
    // Speculative work must remain an immediate, non-preempting attempt.
    assert!(VodServe::reserve_media_group(
        &media,
        crate::admission::Priority::Speculative,
        true,
        test_demand(),
    )
    .await
    .is_err());
    assert!(!pool.live_is_waiting());
    // The control exchange can try once without entering the foreground queue.
    let control_attempt = tokio::time::timeout(
        Duration::from_millis(250),
        VodServe::reserve_media_group(
            &media,
            crate::admission::Priority::Live,
            false,
            test_demand(),
        ),
    )
    .await
    .expect("control admission does not wait for the background owner");
    assert!(control_attempt.is_err());
    assert!(!pool.live_is_waiting());
    let cancelled = tokio::time::timeout(
        Duration::from_millis(50),
        VodServe::reserve_media_group(
            &media,
            crate::admission::Priority::Live,
            true,
            test_demand(),
        ),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "a foreground start must wait for the background owner"
    );
    assert!(
        !pool.live_is_waiting(),
        "cancellation releases the foreground waiter"
    );
    assert_eq!(
        pool.software_in_use(),
        1,
        "no partial family reservation leaked"
    );
    let observer = pool.clone();
    let yield_background = async move {
        tokio::time::timeout(Duration::from_secs(2), async {
            while !observer.live_is_waiting() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("foreground signals the background worker");
        drop(background);
        assert!(
            observer
                .try_admit_software(64, 1, crate::admission::Priority::Background)
                .is_none(),
            "background cannot reclaim capacity while the viewer waits"
        );
    };
    let (permits, ()) = tokio::join!(
        VodServe::reserve_media_group(
            &media,
            crate::admission::Priority::Live,
            true,
            test_demand(),
        ),
        yield_background
    );
    let permits = permits.expect("foreground family starts after background yields");
    assert!(!pool.live_is_waiting());
    assert!(pool.software_in_use() > 0);
    drop(permits);
    assert_eq!(pool.software_in_use(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn performed_encoded_driver_phases_preserve_original_frontier_and_event_time() {
    use plurx_core::process::observation::{Metric, UnknownReason};
    use plurx_core::resource_observation::WorkPhase;

    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let (file, encoding) = encoded_fixture(base.path()).await;
    let mut rendition = synthetic_rendition(base.path()).await;
    let live = Arc::get_mut(&mut rendition).expect("unshared rendition");
    live.recipe.file = file;
    live.recipe.encoding = Some(Arc::clone(&encoding));
    let generation = rendition.gen_epoch.load(Relaxed);
    encoding.reset_active_production(generation, true);
    // Seed this diagnostic boundary through the real accepted-segment API.
    // The regression below exercises performed slot transitions; it supplies
    // no native closure, admission, trial or production qualification proof.
    encoding.note_active_segment(generation, 0, 12_000);
    let initial = encoding
        .resource_service_sample(Instant::now())
        .expect("original accepted service event")
        .0;
    assert_eq!(
        (initial.generation, initial.completed),
        (generation, 12_000)
    );

    // The real empty slot refuses Stop. An unperformed transition cannot
    // reset the window, change its phase/frontier or refresh its event time.
    assert!(perform_driver_step(&serve.shared, &rendition, Step::Stop)
        .await
        .is_err());
    let rejected = encoding
        .resource_service_sample(Instant::now())
        .expect("failed slot step retains the original accepted event")
        .0;
    assert_eq!(
        (
            rejected.at,
            rejected.generation,
            rejected.phase,
            rejected.completed
        ),
        (
            initial.at,
            initial.generation,
            initial.phase,
            initial.completed
        )
    );

    let mut command = tokio::process::Command::new("sleep");
    command.arg("60").kill_on_drop(true);
    let (child, job) = crate::process_control::spawn_job_owned(
        &mut command,
        crate::process_control::ChildWork::background("VOD service phase fixture"),
    )
    .expect("actual controllable slot child and original lifetime job");
    let (child_generation, writers) = rendition
        .slot
        .attach_registered_job_owned(child, job, 0, None)
        .await;
    // This fixture launches no output writer or pipe reader. Its originally
    // registered empty application boundary is complete; the slot must still
    // positively kill/wait THIS child before issuing its generation receipt.
    writers.settled();
    for (step, phase) in [
        (Step::Stop, WorkPhase::BufferPaced),
        (Step::Resume, WorkPhase::Producing),
    ] {
        assert!(rendition
            .slot
            .try_wait_registered(&child_generation)
            .await
            .expect("same original live child before signal")
            .is_none());
        let before = Instant::now();
        perform_driver_step(&serve.shared, &rendition, step)
            .await
            .expect("actual performed slot transition");
        let after = Instant::now();
        let (event, observation) = encoding
            .resource_service_sample(after)
            .expect("performed event survives legacy proof reset");
        assert_eq!(
            (event.generation, event.phase, event.completed),
            (generation, phase, 12_000),
            "same-generation transition keeps its accepted output frontier"
        );
        assert!(event.at >= before && event.at <= after);
        assert_eq!(observation.interval_ms, 0);
        assert_eq!(observation.advancing_samples, 0);
        assert_eq!(
            observation.units_per_second,
            Metric::Unknown(UnknownReason::InsufficientEvidence)
        );
        // Cross the actual ServiceWindow cadence before replaying the same
        // physical step. An accepted diagnostic poll must not hide the bug.
        tokio::time::timeout(
            Duration::from_secs(3),
            tokio::time::sleep(Duration::from_millis(1_100)),
        )
        .await
        .expect("bounded actual observation cadence");
        assert!(Instant::now().duration_since(event.at) >= Duration::from_secs(1));
        assert!(rendition
            .slot
            .try_wait_registered(&child_generation)
            .await
            .expect("same original child remains alive across cadence")
            .is_none());
        let (ack, effect) = rendition
            .slot
            .perform_with_effect(step, || {
                panic!("replayed step must not touch a signal clock")
            })
            .await
            .expect("actual original slot acknowledges replay without signaling");
        assert_eq!(ack, crate::prodrun::Performed::Done);
        assert_eq!(effect, crate::prodrun::StepEffect::Unchanged);
        assert_eq!(
            perform_driver_step(&serve.shared, &rendition, step)
                .await
                .expect("same real driver acknowledges unperformed replay"),
            crate::prodrun::Performed::Done,
        );
        let (replayed, _) = encoding
            .resource_service_sample(Instant::now())
            .expect("same original phase event after unperformed replay");
        assert_eq!(
            (
                replayed.at,
                replayed.generation,
                replayed.phase,
                replayed.completed
            ),
            (event.at, event.generation, event.phase, event.completed),
            "a no-signal acknowledgment after cadence must not freshen the original event",
        );
        let (retained, stale) = encoding
            .resource_service_sample(after + Duration::from_secs(30))
            .expect("poll retains the same original event");
        assert_eq!(retained.at, event.at);
        assert_eq!(retained.completed, event.completed);
        assert_eq!(retained.phase, event.phase);
        assert_eq!(
            stale.units_per_second,
            Metric::Unknown(UnknownReason::Stale)
        );
    }

    rendition.gen_epoch.fetch_add(1, Relaxed);
    let successor = rendition.gen_epoch.load(Relaxed);
    let before = Instant::now();
    tokio::time::timeout(
        Duration::from_secs(5),
        perform_driver_step(&serve.shared, &rendition, Step::Restart { at: 12 }),
    )
    .await
    .expect("original live sleep child must be killed and waited before its natural exit")
    .expect("actual original child restart termination");
    let after = Instant::now();
    let (event, observation) = encoding
        .resource_service_sample(after)
        .expect("new-generation retry event survives proof reset");
    assert_eq!(
        (event.generation, event.phase, event.completed),
        (successor, WorkPhase::Retrying, 0),
        "a successor cannot inherit the old generation's frontier"
    );
    assert!(event.at >= before && event.at <= after);
    assert_eq!(observation.interval_ms, 0);
    assert_eq!(observation.advancing_samples, 0);
    assert_eq!(
        observation.units_per_second,
        Metric::Unknown(UnknownReason::InsufficientEvidence)
    );
    let reap = tokio::time::timeout(
        Duration::from_secs(5),
        child_generation.wait_confirmed_reap(),
    )
    .await
    .expect("actual original child wait and writer join");
    assert!(reap.matches(&child_generation));
    assert_eq!(reap.writers(), crate::prodrun::WriterSettlement::Settled);
    assert!(matches!(
        rendition.slot.belief().await,
        Producer::Absent { .. }
    ));
    assert_eq!(encoding.admissions.snapshot().reservations, 0);
}

#[tokio::test]
async fn controlled_continuous_start_defers_companion_until_primary_presentation() {
    controlled_continuous_companion_case(true).await;
}

/// The parked companion holds no pool share, so the primary and soundtrack
/// start under a pool that has no room left for the companion's encoder.
#[tokio::test]
async fn controlled_continuous_primary_admits_under_a_pool_the_companion_would_fill() {
    controlled_continuous_companion_case(false).await;
}

/// The exact bytes a finite client slot reserved: the largest size its own
/// validation accepts.
#[cfg(target_os = "linux")]
fn charged_slot_bytes(slot: &super::client_state::ClientSlot) -> usize {
    let (mut low, mut high) = (0_usize, 1_usize << 34);
    while low < high {
        let middle = low + (high - low).div_ceil(2);
        if slot.validate_actual(middle).is_ok() {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    low
}

async fn controlled_continuous_companion_case(pool_includes_companion: bool) {
    use plurx_core::playback::continuous_quality::{
        QualityAttachment, QualityOperation, QualityTransitionRequest,
    };
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("deferred continuous startup");
    let store = Arc::new(SqliteStore::open_in_memory().expect("session store"));
    let (file, mut video) = encoded_fixture(base.path()).await;
    Arc::get_mut(&mut video).expect("new primary recipe").store = store.clone();
    let mut soundtrack = video
        .clone_with_admissions_for_test(video.admissions.clone())
        .await;
    let audio = Arc::get_mut(&mut soundtrack).expect("new audio recipe");
    audio.shared_audio = plurx_core::transcode::VodSharedAudioRecipe::from_plan(&audio.plan);
    let primary = Arc::get_mut(&mut video).expect("new primary recipe");
    primary.options.normalized_geometry = true;
    primary.options.video_sample_envelope =
        plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50;
    primary.options.effective_rate_control = plurx_core::transcode::EffectiveRateControl::Vbr;
    refresh_encoded_plan(&file, primary);
    let mut companion = video
        .clone_with_admissions_for_test(video.admissions.clone())
        .await;
    let optional = Arc::get_mut(&mut companion).expect("new companion recipe");
    optional.options.target_height = 72;
    refresh_encoded_plan(&file, optional);
    let budget = video.resources().cpu_threads
        + soundtrack.resources().cpu_threads
        + if pool_includes_companion {
            companion.resources().cpu_threads
        } else {
            0
        };
    video
        .store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &budget.to_string(),
        )
        .await
        .expect("family capacity");
    let (serve, _serve_runtime) =
        local_serve_with_runtime(base.path().join("deferred-cache"), store.clone()).await;
    let parent = uuid::Uuid::new_v4().to_string();
    let generation = uuid::Uuid::new_v4().to_string();
    let primary_id = plurx_core::playback::candidate::CandidateId([7; 16]);
    let companion_id = plurx_core::playback::candidate::CandidateId([9; 16]);
    let mut start = request(&parent, 0.0);
    start.kind = SessionKind::Transcode {
        height: video.options.target_height,
    };
    start.candidate_context = Some(Box::new(
        crate::transcode::continuous_test_candidate_context(
            primary_id,
            [8; 32],
            u32::try_from(video.options.target_height).expect("primary height"),
        ),
    ));
    start.continuous_media = Some(Box::new(crate::transcode::ContinuousMediaRequest {
        version: 2,
        controlled: true,
        family_generation: generation.clone(),
        role: crate::transcode::ContinuousMediaRole::Video,
        autonomous_companion: Some(companion_id),
        companion_catalog: None,
        companion_context: None,
        family_descriptor: None,
    }));
    let mut optional_request = start.clone();
    optional_request.kind = SessionKind::Transcode { height: 72 };
    optional_request.candidate_context = Some(Box::new(
        crate::transcode::continuous_test_candidate_context(companion_id, [10; 32], 72),
    ));
    let owner = serve.shared.cluster_node_id.clone().expect("owner node");
    activate_control_route_with_recipe(store.as_ref(), &parent, &generation, &owner, &serde_json::json!({
        "candidate_id":primary_id,"request":{"continuous_media":{"version":2,"role":"video","controlled":true,
            "family_generation":generation,"autonomous_companion":companion_id}}
    }).to_string()).await;
    serve
        .try_create(
            VodRecipeRequest {
                split_soundtracks: Vec::new(),
                admission_priority: crate::admission::Priority::Live,
                root_admission: None,
                measured_candidate: None,
                retained_capture: RetainedOutputCapture::New,
                request: &start,
                encoding: Some(Arc::clone(&video)),
                soundtrack: Some(Arc::clone(&soundtrack)),
                companion: Some((optional_request, Arc::clone(&companion))),
            },
            &file,
            &settings(),
            VodAttribution {
                user_name: "test",
                item_title: "deferred startup",
                supersession_user: "test",
            },
            parent.clone(),
        )
        .await
        .expect("foreground pair attaches");
    // The deferred companion is parked: no Rendition, reader, credit, R or
    // compatibility permit exists for it before the primary is presented.
    let companion_key = {
        let sessions = serve.shared.sessions.lock().await;
        let session = &sessions[&parent];
        assert!(!session
            .children
            .iter()
            .any(|child| child.candidate_id == Some(companion_id)));
        let parked = session
            .parked_children
            .iter()
            .find(|child| child.candidate_id == Some(companion_id))
            .expect("parked companion");
        assert!(parked.controlled);
        // The parked intent the parent's session record charges: its key,
        // boxed request with that request's own heap, and its recipe.
        let parked_bytes = parked
            .requested_heap_bytes()
            .expect("measurable parked child");
        assert!(
            parked_bytes
                >= parked.rendition_key.capacity()
                    + std::mem::size_of::<crate::transcode::SessionRequest>()
                    + parked
                        .request
                        .requested_heap_bytes()
                        .expect("request bytes")
                    + std::mem::size_of::<crate::vodencode::Encoding>()
        );
        parked.rendition_key.clone()
    };
    let companion_is_parked = async || {
        let parked = serve.shared.sessions.lock().await[&parent]
            .parked_children
            .iter()
            .any(|child| child.rendition_key == companion_key);
        parked
            && !serve
                .shared
                .renditions
                .lock()
                .await
                .contains_key(&companion_key)
    };
    assert!(companion_is_parked().await);
    // The first finite charge of the parent's record is the real one: it
    // covers its children and the parked intent.
    #[cfg(target_os = "linux")]
    let create_charge = {
        let sessions = serve.shared.sessions.lock().await;
        let session = &sessions[&parent];
        let charged = charged_slot_bytes(
            session
                .finite_session_slot
                .as_ref()
                .expect("a finite parent charges its record"),
        );
        let parked = session
            .parked_children
            .iter()
            .map(|child| {
                child
                    .requested_heap_bytes()
                    .expect("measurable parked child")
            })
            .sum::<usize>()
            + session.parked_children.capacity()
                * std::mem::size_of::<super::session::ParkedMediaReader>();
        let children =
            session.children.capacity() * std::mem::size_of::<super::session::ParentMediaReader>();
        assert!(
            session.children.capacity() > 0,
            "children are in the record"
        );
        assert!(
            charged >= std::mem::size_of::<super::session::Session>() + children + parked,
            "create charge {charged} covers children {children} and parked intent {parked}"
        );
        charged
    };
    if !pool_includes_companion {
        assert!(serve.end(&parent, Terminal::Deleted).await);
        return;
    }
    let deadline = || Instant::now() + Duration::from_secs(30);
    let first = serve
        .continuous_family_description_before(&parent, deadline())
        .await
        .expect("family")
        .result
        .expect("verified foreground")
        .expect("bytes");
    let first: serde_json::Value = serde_json::from_slice(&first).expect("descriptor");
    assert_eq!(first["version"], 2);
    assert_eq!(first["family_revision"], 1);
    assert_eq!(first["video"].as_array().expect("video").len(), 1);
    assert!(
        companion_is_parked().await,
        "optional producer has no source demand before presentation"
    );
    let transaction = uuid::Uuid::new_v4().to_string();
    let primary_key = first["video"][0]["rendition_id"]
        .as_str()
        .expect("primary")
        .to_owned();
    let attachment = QualityAttachment {
        client_instance_id: uuid::Uuid::new_v4().to_string(),
        lifetime_id: "one-film".into(),
        attachment_id: uuid::Uuid::new_v4().to_string(),
        family_id: first["family_id"].as_str().expect("family ID").into(),
    };
    let mut transition = QualityTransitionRequest {
        version: 1,
        generation: generation.clone(),
        control_epoch: 1,
        sequence: 1,
        attachment: attachment.clone(),
        transaction_id: transaction,
        operation: QualityOperation::Prepare {
            intent_revision: 1,
            target_rendition_id: primary_key.clone(),
        },
    };
    let mut request = super::vod_serve_quality::QualityScheduleRequest {
        version: 1,
        generation: generation.clone(),
        control_epoch: 1,
        attachment,
        transition: Some(transition.clone()),
        window: None,
        frontier: Some(super::vod_serve_quality::QualityAppendFrontier {
            timescale: 24000,
            through_tick: 0,
        }),
    };
    let prepared = serve
        .quality_schedule_before(&parent, &owner, &request, deadline())
        .await
        .expect("primary preparation");
    let intervals = prepared.ledger.transactions[0].ready.clone();
    assert!(!intervals.is_empty());
    request.frontier = None;
    for operation in [
        QualityOperation::Scheduled {
            intervals: intervals.clone(),
        },
        QualityOperation::Appended {
            intervals: intervals.clone(),
        },
    ] {
        transition.sequence += 1;
        transition.operation = operation;
        request.transition = Some(transition.clone());
        serve
            .quality_schedule_before(&parent, &owner, &request, deadline())
            .await
            .expect("accepted primary bytes");
        assert!(
            companion_is_parked().await,
            "append facts alone do not start companion"
        );
    }
    #[cfg(target_os = "linux")]
    {
        // A second unprofiled video cannot start while the primary owns an
        // unknown native task peak. Keep the primary attached and serve it
        // through completion so the optional start has real physical headroom.
        let primary = rendition_of(&serve, &parent).await;
        let producer = primary.dir.finite_producer().expect("finite primary");
        let entries = u32::try_from(primary.plan.len()).expect("primary entries");
        drop(primary);
        for index in 0..entries {
            let child = ChildMediaRequest {
                role: "video".into(),
                rendition: primary_key.clone(),
                kind: "segment".into(),
                object: format!("{index}.m4s"),
            };
            wait_until(
                "primary video fragment is available",
                Duration::from_secs(30),
                async || {
                    let publication = serve
                        .child_segment_before(&parent, &child, deadline())
                        .await
                        .expect("primary parent");
                    match publication.result {
                        Ok(Some(_)) => {
                            assert!(
                                serve
                                    .commit_resolved_media(&parent, &publication.owner, Some(index))
                                    .await
                            );
                            true
                        }
                        Err(VodError::Pending { .. }) => false,
                        other => panic!("primary fragment {index}: {:?}", other.map(|_| ())),
                    }
                },
            )
            .await;
        }
        wait_until(
            "the complete primary retires to retained video",
            Duration::from_secs(30),
            async || producer.retained_without_producer(),
        )
        .await;
        assert!(
            companion_is_parked().await,
            "completion alone leaves the companion parked"
        );
    }
    transition.sequence += 1;
    transition.operation = QualityOperation::Presented {
        artifact_id: intervals[0].artifact_id.clone(),
        film_tick: intervals[0].from_tick,
        observed_at_ms: crate::media_sessions::unix_ms(),
    };
    request.transition = Some(transition);
    // A media request may own the companion's build gate while it queues.
    // The optional first-frame admission is one attempt: the acknowledgement
    // neither waits for that gate nor fails, and the companion stays deferred.
    let gate = serve
        .shared
        .rendition_build_gate(&companion_key)
        .expect("companion gate")
        .lock_owned()
        .await;
    tokio::time::timeout(
        Duration::from_secs(1),
        serve.quality_schedule_before(&parent, &owner, &request, deadline()),
    )
    .await
    .expect("the acknowledgement does not wait for optional admission")
    .expect("first-frame acknowledgement");
    assert!(companion_is_parked().await, "a busy attempt stays deferred");
    drop(gate);
    request.transition = None;
    // Each schedule makes one attempt. Another rendition's build can hold a
    // gate for a moment, so a player's later schedules carry the retry.
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            serve
                .quality_schedule_before(&parent, &owner, &request, deadline())
                .await
                .expect("a later schedule succeeds whether or not it admits");
            let admitted = serve.shared.sessions.lock().await[&parent]
                .children
                .iter()
                .any(|child| {
                    child.candidate_id == Some(companion_id) && child._reservation.is_some()
                });
            if admitted {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a later schedule admits the companion");
    let optional_rendition = {
        let sessions = serve.shared.sessions.lock().await;
        let session = &sessions[&parent];
        assert!(
            session.parked_children.is_empty(),
            "presentation installs it"
        );
        let child = session
            .children
            .iter()
            .find(|child| child.candidate_id == Some(companion_id))
            .expect("installed companion");
        assert_eq!(child.rendition.key, companion_key);
        assert!(child.companion_bootstrap);
        assert!(child._reservation.is_some());
        assert!(!child.rendition.readers.lock().await[&child.reader_id].authority_only);
        #[cfg(target_os = "linux")]
        {
            let installed = charged_slot_bytes(
                session
                    .finite_session_slot
                    .as_ref()
                    .expect("the installed record stays charged"),
            );
            assert!(
                installed < create_charge,
                "installing the companion drops its parked intent from the charge"
            );
        }
        Arc::clone(&child.rendition)
    };
    // Verified means published and observed: the init and its identity.
    wait_until(
        "companion verified init",
        Duration::from_secs(15),
        async || {
            optional_rendition.dir.has_init().await
                && optional_rendition.identity.lock().await.identity.is_some()
        },
    )
    .await;
    let second = serve
        .continuous_family_description_before(&parent, deadline())
        .await
        .expect("same family")
        .result
        .expect("verified extension")
        .expect("bytes");
    let second: serde_json::Value = serde_json::from_slice(&second).expect("descriptor");
    assert_eq!(second["family_id"], first["family_id"]);
    assert_eq!(second["family_revision"], 2);
    assert!(second["video"]
        .as_array()
        .expect("video")
        .contains(&first["video"][0]));
    assert_eq!(second["audio"], first["audio"]);
    assert!(serve.end(&parent, Terminal::Deleted).await);
}

/// The held-subtitle digest reads through a heap buffer. Inline, its 64 KiB
/// lived in this future's state and in every unoptimized poll frame that
/// built it, the VOD encoding planner's included.
#[test]
fn the_subtitle_digest_future_does_not_carry_its_read_buffer() {
    let file = tempfile::tempfile().expect("subtitle fixture");
    let future = crate::vodencode::digest_subtitle(&file);
    let bytes = std::mem::size_of_val(&future);
    assert!(bytes < 8 * 1024, "digest future holds {bytes} bytes");
}

/// A finite rendition holds its own admitted claim from its build, so a
/// permit wait on the shared Encoding belongs to another rendition of the
/// recipe. Its expired verdict reads only its own producer state and names
/// what that state knows: admitted, not started before the deadline.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_expired_finite_verdict_reads_its_own_producer_not_a_sibling_permit_wait() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("finite verdict");
    let (file, encoding) = encoded_fixture(base.path()).await;
    encoding
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
        .await
        .expect("one recipe exactly fills the pool");
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.path().join("renditions")).await;
    let rendition = serve
        .shared
        .build_rendition(
            "finite-verdict",
            None,
            Recipe {
                audio_excluded: false,
                source_telemetry: false,
                retained_logical: None,
                measured_candidate: None,
                file,
                audio_index: None,
                aac: true,
                audio_delivery: None,
                video: CopyVideoOptions::new(false, false),
                dv_refit_gain: None,
                source_object_version: Some(encoding.source_object_version.clone()),
                cluster_cache_key: None,
                copy_index_init_contract: None,
                split_video_index_artifact: None,
                encoding: Some(Arc::clone(&encoding)),
            },
            encoding.grid.plan(96_000, 0),
            &settings(),
        )
        .await
        .expect("a finite rendition admitted at build");
    assert!(rendition.dir.is_finite());
    // The finite claim fills the pool, so a sibling's permit request on the
    // same recipe is refused and left waiting.
    assert!(encoding.try_permit().await.is_none());
    assert!(encoding.is_waiting() && encoding.last_refusal().is_some());
    let belief = rendition.producer_belief().await;
    assert!(matches!(belief, Producer::Absent { .. }), "{belief:?}");
    match rendition
        .finite_materialize_verdict_bounded(1, belief)
        .expect("bounded verdict")
    {
        MaterializeVerdict::Producer(cause) => assert!(
            cause.contains("its admitted producer had not started before the deadline"),
            "{cause}"
        ),
        other => panic!("a sibling's permit wait is not this rendition's capacity: {other:?}"),
    }
    encoding.cancel_wait();
    let key = rendition.key.clone();
    drop(rendition);
    serve.shared.purge_if_dormant(&key, Duration::ZERO).await;
    wait_until(
        "the finite rendition returns its claim",
        Duration::from_secs(30),
        async || encoding.admissions.software_in_use() == 0,
    )
    .await;
}

/// A finite rendition is never a legacy candidate-cache source: its output is
/// read only under its finite custody, and a completed finite output is
/// offered through the retained registry's measured proof instead.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_finite_rendition_is_never_read_as_a_legacy_candidate_cache() {
    let _campaign = encoded_integration_campaign().await;
    let base = crate::test_tempdir().expect("finite candidate cache");
    let (file, mut encoding) = encoded_fixture(base.path()).await;
    let candidate = [11; 32];
    Arc::get_mut(&mut encoding)
        .expect("unique recipe")
        .candidate_recipe = Some(candidate);
    let file_id = file.id;
    let plan_digest = encoding.plan.plan_digest();
    let (serve, _serve_runtime) = bare_serve_with_runtime(&base.path().join("renditions")).await;
    let mut req = request("finite-candidate", 0.0);
    req.kind = SessionKind::Transcode { height: 144 };
    serve
        .try_create(
            VodRecipeRequest {
                admission_priority: crate::admission::Priority::Live,
                encoding: Some(Arc::clone(&encoding)),
                ..(&req).into()
            },
            &file,
            &settings(),
            VodAttribution {
                user_name: "test",
                item_title: "finite candidate",
                supersession_user: "test",
            },
            "finite-candidate".into(),
        )
        .await
        .expect("finite attachment");
    let rendition = rendition_of(&serve, "finite-candidate").await;
    assert!(rendition.dir.is_finite());
    assert!(!fetched_bytes(&serve, "finite-candidate", INIT_NAME)
        .await
        .is_empty());
    for index in 0..rendition.plan.len() {
        assert!(
            !fetched_bytes(&serve, "finite-candidate", &segment_name(index as u64))
                .await
                .is_empty()
        );
    }
    assert!(
        !serve
            .complete_candidate_cache(file_id, candidate, &plan_digest)
            .await,
        "a finite output is not read through its directory as a legacy cache"
    );
    serve.end("finite-candidate", Terminal::Deleted).await;
}
