// Included in transcode::tests: production normalization, public create,
// immutable serving, and the native HLS wrapper must agree about one recipe.

#[cfg(target_os = "linux")]
#[tokio::test]
#[ignore = "requires actual HDR source, deployed renderer, real GPU and measured FEL receipt for Profile81"]
async fn actual_processed_hdr_windows_verify_audio_cadence_native_shapes_and_seek() {
    let profile = std::env::var("PLURX_DV_WINDOW_PROFILE").is_ok_and(|value| value == "1");
    let _ = tracing_subscriber::fmt()
        .with_test_writer()
        .with_env_filter(if profile {
            "warn,plurxd::dv=debug"
        } else {
            "warn"
        })
        .try_init();
    use plurx_core::store::SqliteStore;
    use plurx_core::transcode::dv_processing::{
        DvDisplayTarget, DvDisplayTargetChoice, DvOperation, DvProcessingMode, DvSelection,
        DISPLAY_TARGET_METHOD,
    };
    // Test-only policy injection. Malformed/unsupported requests must not
    // silently run master and then be reported as target qualification.
    let target_nits = match std::env::var("PLURX_DV_WINDOW_TARGET_NITS") {
        Ok(value) => {
            let nits = value.parse::<u32>().expect("integer target nits");
            assert!(
                matches!(nits, 1000 | 1600),
                "physical target matrix is 1000/1600"
            );
            Some(nits)
        }
        Err(std::env::VarError::NotPresent) => None,
        Err(error) => panic!("invalid target environment: {error}"),
    };
    let destination = match std::env::var("PLURX_DV_WINDOW_DESTINATION") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => "hdr10".into(),
        Err(error) => panic!("invalid destination environment: {error}"),
    };
    assert!(matches!(
        destination.as_str(),
        "hdr10" | "profile81" | "sdr"
    ));
    let profile81 = destination == "profile81";
    let sdr = destination == "sdr";
    assert!(
        !sdr || target_nits.is_none(),
        "SDR always uses its frozen 100-nit policy"
    );
    assert!(
        !(profile81 && target_nits.is_some()),
        "native Profile 8.1 is never display targeted"
    );
    let source = PathBuf::from(std::env::var("PLURX_DV_WINDOW_SOURCE").expect("actual source"));
    let base = crate::test_tempdir().expect("isolated runtime");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("actual source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("isolated store"));
    let id = seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let file = store.get_file(id).await.expect("file").expect("seeded");
    store
        .upsert_file(
            file.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("epoch")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("held source identity");
    let encoder_preference =
        std::env::var("PLURX_DV_QUALIFY_ENCODER").unwrap_or_else(|_| "vaapi".into());
    for (key, value) in [
        (keys::DV_HDR_PROCESSING, "1"),
        (keys::DV_FEL_REENCODE, "1"),
        (keys::HWACCEL, encoder_preference.as_str()),
        (keys::SW_POOL_THREADS, "16"),
    ] {
        store
            .put_setting(key, value)
            .await
            .expect("isolated preference");
    }
    let file = store.get_file(id).await.expect("file").expect("attested");
    // An explicit read-only cache root makes the ordinary reservation part of
    // this physical control. No owner is registered, so this control cannot
    // evict production media. Its only writer grant is settled at zero.
    let cache_budget = std::env::var("PLURX_DV_WINDOW_CACHE_ROOT")
        .ok()
        .map(|root| {
            let root = PathBuf::from(root);
            assert!(root.is_dir(), "physical inventory root must exist");
            crate::playback_cache::authority_budget_fixture(
                Arc::clone(&store),
                vec![root, base.path().to_owned()],
            )
        });
    if let Some(budget) = &cache_budget {
        budget
            .used_bytes()
            .await
            .expect("registered cache inventory");
    }
    let compare_cache =
        std::env::var("PLURX_DV_WINDOW_CACHE_COMPARE").is_ok_and(|value| value == "1");
    assert!(
        !compare_cache || cache_budget.is_some(),
        "cache comparison requires its real inventory root"
    );
    let detected = plurx_core::transcode::detect_encoders(&crate::ffmpeg::ffmpeg_bin()).await;
    let preferred = detected.choose(&encoder_preference);
    assert!(
        matches!(preferred, Encoder::Qsv | Encoder::Vaapi | Encoder::Nvenc),
        "physical control requires the selected hardware encoder"
    );
    println!(
        "{}",
        serde_json::json!({
            "vaapi_hdr_policy":detected.vaapi_hdr_policy.map(|policy| policy.recipe_value()),
        "vaapi_driver":detected.vaapi_driver.as_deref(),
        })
    );
    let mut manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("runtime"),
        detected,
        Pipeline::Cpu,
    )
    .with_source_identity("node".into(), uuid::Uuid::new_v4())
    .with_decode_probe(Some(
        crate::decode_facts::DecodeProbeIdentity::discover(&crate::ffmpeg::bound_ffprobe_bin())
            .await
            .expect("actual sealed source probe"),
    ));
    if sdr {
        manager = manager.with_cache(
            base.path().join("cache"),
            crate::ffmpeg::ffmpeg_build().await,
            "node".into(),
        );
        store
            .put_setting(keys::DV_DISPLAY_TARGET, "1")
            .await
            .expect("SDR targeting enabled");
    }
    manager.dovi_reshape = crate::ffmpeg::has_dovi_reshape().await;
    manager.decoders =
        plurx_core::transcode::detect_video_decoders(&crate::ffmpeg::ffmpeg_bin()).await;
    // As at daemon start: the renderer's CPU debit follows the device's
    // proved HEVC Main10 decode.
    println!(
        "{}",
        serde_json::json!({"hevc_main10_vaapi_decode": crate::ffmpeg::has_hevc_main10_vaapi_decode().await})
    );
    manager.dovi_passthrough = crate::ffmpeg::has_dovi_passthrough().await;
    manager.hdr10_passthrough = crate::ffmpeg::has_hdr10_passthrough().await;
    let vaapi_proved =
        crate::ffmpeg::has_hdr10_passthrough_vaapi(manager.caps.vaapi_hdr_policy).await;
    manager = manager.with_hdr10_passthrough_vaapi(vaapi_proved);
    let actual_encoder = manager
        .fel_qualification_encoder()
        .await
        .expect("actual completed-picture hardware encoder");
    let display_target = if target_nits.is_some() || sdr {
        let stats = crate::source_probe::publish_title_for_control(&manager, &store, &file)
            .await
            .expect("admitted complete-title job publication for the held source");
        assert_eq!(
            stats.eligibility(),
            plurx_core::scan::dv_title::TitleEligibility::Eligible
        );
        let DvDisplayTargetChoice::Target(target) = (if sdr {
            DvDisplayTarget::for_sdr_title(Some(stats))
        } else {
            DvDisplayTarget::for_title(target_nits.expect("HDR bucket"), Some(stats))
        })
        .expect("supported physical bucket") else {
            panic!("physical target fixture must exceed its bucket; elision is a separate control");
        };
        println!(
            "{}",
            serde_json::json!({"title_stats":stats,"requested_target":target})
        );
        Some(target)
    } else {
        None
    };
    let file = store
        .get_file(id)
        .await
        .expect("current file")
        .expect("stored probe");
    // PLURX_DV_WINDOW_DESTINATION=profile81 takes the Dolby Vision client's
    // route instead: the P7 conversion copy, which FEL re-encode turns into a
    // reconstructed Profile 8.1 rendition at the source raster.
    let mut request = SessionRequest {
        request_id: Some("actual-processed-hdr-window".into()),
        automatic: false,
        // Any resolution: PLURX_DV_WINDOW_HEIGHT selects the rung (720 by default).
        kind: if profile81 {
            SessionKind::Copy {
                convert_dolby_vision: true,
                dual_layer_as_copied: false,
                aac: true,
                // Conversion preserves Dolby Vision; validation rejects otherwise.
                preserve_dolby_vision: true,
            }
        } else {
            SessionKind::Transcode {
                height: std::env::var("PLURX_DV_WINDOW_HEIGHT")
                    .ok()
                    .and_then(|height| height.parse().ok())
                    .unwrap_or(720),
            }
        },
        hdr10: !profile81,
        audio_index: Some(0),
        start_seconds: 0.0,
        presentation: Presentation::Vod,
        block_budget_secs: Some(10.0),
        ..reopen_request(id, "actual-hdr-probe", "unused", "unused")
    };
    if std::env::var("PLURX_DV_WINDOW_SURROUND").is_ok_and(|value| value == "1") {
        use plurx_core::playback::audio::{resolve_audio, AudioClaim, AudioRoute};
        // Retained incident claim, reconstructed through the ordinary resolver.
        // Eight source channels resolve to AAC 5.1/320k, not legacy stereo160k.
        let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
            "v":2,"audio":["aac","flac","mp3"],"audio_sinks":[
                {"codec":"aac","max_channels":8,"passthrough":false,"sample_rates_hz":[44100,48000]},
                {"codec":"flac","max_channels":8,"passthrough":false,"sample_rates_hz":[44100,48000]},
                {"codec":"mp3","max_channels":8,"passthrough":false,"sample_rates_hz":[44100,48000]}]
        })).expect("retained audio capabilities");
        let claim = AudioClaim::from_caps(&caps)
            .expect("canonical claim")
            .expect("audio claim");
        let track = file
            .audio_streams
            .iter()
            .find(|track| Some(track.index) == request.audio_index)
            .expect("selected source audio");
        let audio = resolve_audio(
            Some(track),
            &claim.profile(),
            AudioRoute::EncodedVod,
            request.audio_offset_ms,
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&audio.byte_identity())
                .expect("audio identity"),
            serde_json::json!([{"kind":"encode","codec":"aac","channels":6,"layout":"5.1","bitrate_kbps":320,"sample_rate":48000},
                {"kind":"requires_layout_measurement","source_channels":8}])
        );
        request.audio_claim = Some(claim);
        request.audio_delivery = Some(audio);
    }
    let mut measured_receipt = None;
    if profile81 {
        // A current production trial with no receipt must retain conversion.
        let missing =
            admit_native_processed_window_control(&manager, &store, request.clone(), &file, true)
                .await;
        let reason = match missing {
            Err(reason) => reason,
            Ok(_) => panic!("unmeasured title reconstructed"),
        };
        // Internally a deferred upgrade receives its exact pending
        // continuation; ordinary delivery projects it to the explanation.
        assert!(
            crate::transcode::errors::pending_fel_qualification(&reason).is_some(),
            "missing measurement must leave an exact pending continuation: {reason}"
        );
        let reason = crate::transcode::errors::pending_fel_qualification(&reason)
            .expect("pending continuation")
            .reason()
            .to_owned();
        assert!(
            reason.contains("quality measurement"),
            "missing measurement must be named: {reason}"
        );
        let path = std::env::var_os("PLURX_DV_FEL_VERDICT_IN").expect("Profile81 serving requires a real receipt from actual_vendor_fel_qualification_measures_and_stores_its_own_recipe");
        let raw = std::fs::read(path).expect("real measured receipt file");
        assert!(raw.len() <= 1 << 20, "bounded measured receipt");
        let receipt: plurx_core::transcode::dv_fel_qualification::FelRecipeVerdict =
            serde_json::from_slice(&raw).expect("real exact-recipe measurement");
        assert!(receipt.request.valid());
        assert_eq!(receipt.request.source_size, file.size);
        assert_eq!(receipt.request.source_mtime, file.mtime);
        assert_eq!(receipt.verdict.source_size, file.size);
        assert_eq!(receipt.verdict.source_mtime, file.mtime);
        assert_eq!(receipt.verdict.identity, receipt.request.identity);
        assert!(
            !receipt.verdict.windows.is_empty(),
            "a manufactured admission is not physical evidence"
        );
        let tools = crate::vodencode::dv_runtime::ToolSet::capture()
            .await
            .expect("helper")
            .expect("helper");
        assert_eq!(
            receipt.request.backend_identity,
            manager
                .fel_identity_for_encoder(&tools.fel_reconstruction_identity(), actual_encoder)
                .await
                .expect("actual hardware identity"),
            "another vendor/device/driver cannot supply the receipt"
        );
        assert_eq!(
            i64::from(receipt.request.output.width),
            file.width.expect("native width")
        );
        assert_eq!(
            i64::from(receipt.request.output.height),
            file.height.expect("native height")
        );
        assert!(store
            .put_dv_fel_verdict(
                file.id,
                file.size,
                file.mtime,
                &serde_json::to_value(&receipt).expect("measured receipt")
            )
            .await
            .expect("store measured receipt"));
        if !receipt.verdict.admitted {
            let refused = admit_native_processed_window_control(
                &manager,
                &store,
                request.clone(),
                &file,
                true,
            )
            .await;
            let reason = match refused {
                Err(reason) => reason,
                Ok(_) => panic!("a measured quality refusal reconstructed"),
            };
            assert!(
                reason.contains(&receipt.verdict.refusal()),
                "the current exact quality refusal must be the reason: {reason}"
            );
            println!(
                "{}",
                serde_json::json!({"serving_proved":false,"measured_quality_refused":true,"reason":receipt.verdict.refusal(),"encoder":format!("{actual_encoder:?}")})
            );
            return;
        }
        assert!(
            receipt.verdict.windows.len()
                >= plurx_core::transcode::dv_fel_qualification::MIN_WINDOWS,
            "admitted physical evidence needs the full minimum of lit windows"
        );
        measured_receipt = Some(receipt);
    }
    let file = store
        .get_file(id)
        .await
        .expect("current file")
        .expect("stored verdict");
    let started = Instant::now();
    let (encoding, prepared_root) = if sdr || profile81 {
        // Fresh durable admission, canonical catalog restoration and normal
        // one-shot lease/source validation precede genuine SDR rendering.
        let root = admit_native_processed_window_control(
            &manager,
            &store,
            request.clone(),
            &file,
            profile81,
        )
        .await
        .expect("fresh actual processed owner qualification");
        (Arc::clone(&root.encoding), Some(root))
    } else {
        (
            manager
                .prepare_vod_encoding(&request, &file)
                .await
                .expect("actual native preparation")
                .expect("encoded route"),
            None,
        )
    };
    let DvSelection::Selected(selected) = &encoding.dv_processing else {
        panic!(
            "actual processing preparation refused: {:?}",
            encoding.dv_processing
        );
    };
    assert_eq!(
        selected.destination(),
        if profile81 {
            plurx_core::transcode::dv_processing::DvDestination::Profile81
        } else if sdr {
            plurx_core::transcode::dv_processing::DvDestination::Sdr
        } else {
            plurx_core::transcode::dv_processing::DvDestination::Hdr10
        }
    );
    assert_eq!(
        encoding.delivered_output_grade(),
        if sdr {
            OutputGrade::Sdr
        } else {
            OutputGrade::Hdr10
        }
    );
    assert_eq!(encoding.preserves_processed_dv(), profile81);
    let runtime = encoding
        .dv_runtime
        .as_ref()
        .expect("owned processing runtime");
    let display_target = if sdr {
        let frozen = runtime.display_target.expect("admitted SDR policy");
        assert!(frozen.is_sdr());
        assert_eq!(frozen.nits(), 100);
        frozen
            .resolved_sdr_floor()
            .expect("admission froze the source floor");
        Some(frozen)
    } else if let Some(target) = display_target {
        Some(
            runtime
                .resolve_display_target(target, None)
                .await
                .expect("single effective held source/mastering policy before targeted windows"),
        )
    } else {
        None
    };
    assert_eq!(runtime.encoder, actual_encoder);
    // The plan is resolved with the software source decoder; the windows
    // are encoded by the graph's admitted encoder, and every report says so.
    assert_eq!(encoding.plan.output_contract().output_encoder(), "libx265");
    assert_eq!(encoding.processed_window_encoder(), Some(actual_encoder));
    assert_eq!(
        encoding.delivered_output_encoder(),
        if actual_encoder == Encoder::Nvenc {
            "hevc_nvenc"
        } else {
            "hevc_vaapi"
        }
    );
    assert_eq!(encoding.delivered_encoder_label(), actual_encoder.label());
    if let Some(receipt) = measured_receipt.as_ref() {
        assert_eq!(
            encoding.plan.enhancement_rate_envelope(),
            Some(receipt.request.envelope),
            "the served bitrate/peak/CPB are the measured recipe"
        );
        assert_eq!(encoding.grid.numerator, receipt.request.output.rate.0);
        assert_eq!(encoding.grid.denominator, receipt.request.output.rate.1);
        println!(
            "{}",
            serde_json::json!({"serving_proved":true,"measured_recipe":receipt.request.identity,"encoder":format!("{actual_encoder:?}")})
        );
    }
    let (index, verified) = runtime
        .prepared
        .lock()
        .expect("first-window owner")
        .take()
        .expect("actual prepared window");
    assert_eq!(index, 0);
    assert!(verified.receipt.is_some());
    assert_eq!(
        verified.observed.pictures.len(),
        usize::try_from(encoding.grid.frames_per_segment).expect("bounded frame count")
    );
    let raster = (
        encoding
            .plan
            .output_contract()
            .effective_width()
            .expect("raster width"),
        encoding
            .plan
            .output_contract()
            .effective_height()
            .expect("raster height"),
    );
    let elapsed = started.elapsed();
    if sdr {
        assert_native_sdr_window(&verified.bytes, raster, encoding.grid).await;
    }
    // PLURX_DV_WINDOW_DUMP=<dir> keeps the served first window (and its source
    // interval) for the offline composition proof and ffprobe checks.
    if let Ok(dir) = std::env::var("PLURX_DV_WINDOW_DUMP") {
        let dir = PathBuf::from(dir);
        std::fs::write(dir.join("window-000.mp4"), &verified.bytes).expect("dump served window");
        let first = &encoding
            .grid
            .plan(file.duration_ms.expect("duration"), 0)
            .entries[0];
        std::fs::write(
            dir.join("window-000.json"),
            serde_json::json!({"start_ticks":first.start_ticks,"duration_ticks":first.duration_ticks,
                "numerator":encoding.grid.numerator,"denominator":encoding.grid.denominator,
                "decoder":format!("{:?}", verified.observed.decoder),
                "renderer_decode":format!("{:?}", runtime.decode),
                "graph_cpu_threads":encoding.resources.cpu_threads})
            .to_string(),
        )
        .expect("dump window interval");
    }
    if profile81 {
        // One live reconstruction per worker: this graph holds the slot, and
        // a second play is not given another graph (it keeps its ordinary
        // converted copy, or an unprocessed recipe), never a second slot.
        assert!(runtime.reconstruction_slot.is_some());
        assert_eq!(
            manager.processed_reconstruction_slots.available_permits(),
            0
        );
        let second = admit_native_processed_window_control(
            &manager,
            &store,
            SessionRequest {
                request_id: Some("second-live-reconstruction".into()),
                playback_id: "second-live-reconstruction".into(),
                ..request.clone()
            },
            &file,
            true,
        )
        .await;
        let reason = match second {
            Err(reason) => reason,
            Ok(_) => panic!("second live reconstruction admitted"),
        };
        assert!(
            reason.contains("slot") || reason.contains("reconstruction"),
            "capacity refusal must be explicit: {reason}"
        );
        assert_eq!(
            manager.processed_reconstruction_slots.available_permits(),
            0
        );
    }
    // Keep throughput controls free of the standalone raw-video/luma
    // diagnostics. Normal session creation below still executes every private
    // window publication check; joined output checks run after its owner stops.
    if std::env::var("PLURX_DV_WINDOW_PUBLICATION_ONLY").is_ok_and(|value| value == "1") {
        assert!(
            std::env::var("PLURX_DV_WINDOW_PUBLICATION_PROFILE").is_ok_and(|value| value == "1")
        );
        assert!(!sdr && !profile81 && display_target.is_none());
        let first: usize = std::env::var("PLURX_DV_WINDOW_ENTRIES")
            .expect("one explicit publication entry")
            .parse()
            .expect("one integer publication entry");
        let grid = encoding.grid;
        let count = publication_control_count();
        let segment_plan = grid.plan(file.duration_ms.expect("duration"), 0);
        assert!(first
            .checked_add(count)
            .is_some_and(|end| end <= segment_plan.entries.len()));
        assert!(segment_plan.entries[first..first + count]
            .iter()
            .all(
                |entry| entry.kind == plurx_core::segplan::PlanEntryKind::Video
                    && entry.duration_ticks == grid.segment_ticks()
            ));
        drop(verified);
        drop(prepared_root);
        drop(encoding);
        assert_eq!(
            manager.processed_reconstruction_slots.available_permits(),
            1
        );
        manager = manager.with_cache(
            base.path().join("publication-cache"),
            crate::ffmpeg::ffmpeg_build().await,
            "control".into(),
        );
        profile_actual_processed_publication(&manager, request, first, grid, raster).await;
        return;
    }
    let luma = processed_window_luma(&verified.bytes, raster, false);
    println!(
        "{}",
        serde_json::json!({"entry":0,"policy":if sdr { "fresh-owner-sdr100" } else { "master-preparation" },"elapsed_ms":elapsed.as_millis(),
        "decoder":format!("{:?}", verified.observed.decoder),"luma":luma,
        "bytes":verified.bytes.len(),"plan":selected.semantic_digest(),"receipt_frames":verified.receipt.as_ref().map(|receipt| receipt.served_frames().len()),
        "fel_frames":verified.receipt.as_ref().map(|receipt| receipt.counts().el_accepted)})
    );
    // HDR controls prepare master and then inject their explicit test policy;
    // SDR prepares its actual frozen 100-nit destination through fresh admission.
    // Release the first physical owner before independently admitting each window.
    drop(verified);
    drop(prepared_root);
    let segment_plan = encoding.grid.plan(file.duration_ms.expect("duration"), 0);
    let entries: &[usize] = if display_target.is_some() {
        &[0, 1, 2, 360]
    } else {
        &[1, 2, 360]
    };
    // A short excerpt has no twelve-minute window; it checks the ones it has.
    let requested_entries = std::env::var("PLURX_DV_WINDOW_ENTRIES").ok().map(|value| {
        let entries: Vec<usize> = value
            .split(',')
            .map(|entry| entry.parse().expect("integer entry"))
            .collect();
        assert!(
            !entries.is_empty() && entries.len() <= 32,
            "bounded physical window sample"
        );
        entries
    });
    let entries: Vec<usize> = if let Some(requested) = requested_entries {
        assert!(
            requested.iter().all(|at| *at < segment_plan.entries.len()),
            "explicit physical window is outside the source timeline"
        );
        requested
    } else {
        entries
            .iter()
            .copied()
            .filter(|at| *at < segment_plan.entries.len())
            .collect()
    };
    let entries = entries.as_slice();
    if compare_cache {
        assert!(
            entries.len() >= 4
                && entries.len().is_multiple_of(4)
                && entries
                    .chunks(4)
                    .all(|block| block.iter().all(|at| *at == block[0])),
            "ABBA requires complete four-sample blocks of the same source entry"
        );
    }
    let mut target_digest = None;
    for (sample, &at) in entries.iter().enumerate() {
        let entry = &segment_plan.entries[at];
        let bundle = crate::vodencode::admit_frozen_preparation(
            &manager.admissions,
            manager.max_hw_sessions().await,
            manager.software_budget().await,
            &encoding.resources,
            Some(1),
            Instant::now() + Duration::from_secs(10),
        )
        .await
        .expect("actual graph resources");
        let input_request = manager
            .foreground_source_request(
                &file,
                "processed-window-qualification",
                uuid::Uuid::new_v4(),
                plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
            )
            .expect("actual original-media fixture has source identity");
        let input = crate::source_input::SourceInput::open_foreground_held(
            input_request,
            crate::fragment_index_cluster::SourceFence::clone_held(
                &runtime.source.handle,
                runtime.source.object_version(),
            )
            .expect("same held original source"),
            format!("qualified-window-{at}"),
        )
        .await
        .expect("owned source input");
        // Balanced ABBA control: holding the operation makes optional warming
        // skip immediately. Release it before the mandatory reservation; all
        // rendering, validation and publication-capacity checks still run.
        let warm = !compare_cache || matches!(sample % 4, 1 | 2);
        let operation = if warm {
            None
        } else {
            Some(
                cache_budget
                    .as_ref()
                    .expect("cache comparison")
                    .inventory_operation_for_control()
                    .await,
            )
        };
        let started = Instant::now();
        let (verified, plan) = match runtime
            .execute_policy_until(
                &file,
                &encoding.plan,
                &encoding.options,
                encoding.grid,
                entry,
                &encoding.executable.path,
                crate::dv_segment::SegmentAdmission::Owned(bundle),
                Arc::new(crate::prodrun::ProducerSlot::new()),
                tokio_util::sync::CancellationToken::new(),
                None,
                None,
                display_target,
                input,
            )
            .await
            .expect("actual verified window")
        {
            crate::vodencode::dv_runtime::WindowOutcome::Completed(window) => window,
            crate::vodencode::dv_runtime::WindowOutcome::Cancelled => {
                panic!("actual graph was cancelled instead of verifying its window")
            }
        };
        let inventory_completed = cache_budget
            .as_ref()
            .is_some_and(|budget| budget.inventory_warmed_since_for_control(started));
        drop(operation);
        let reservation_started = Instant::now();
        if cache_budget.is_some() {
            crate::playback_cache::reserve(
                &base.path().join("reservation-control"),
                verified.bytes.len() as u64,
            )
            .await
            .expect("ordinary publication capacity")
            .expect("registered budget")
            .commit(0);
        }
        let reservation_ms = reservation_started.elapsed().as_millis();
        if let Some(target) = display_target {
            if sdr {
                assert_eq!(
                    plan.semantic_digest(),
                    selected.semantic_digest(),
                    "frozen SDR admission identity"
                );
                assert_native_sdr_window(&verified.bytes, raster, encoding.grid).await;
            } else {
                assert_ne!(
                    plan.semantic_digest(),
                    selected.semantic_digest(),
                    "target is not master identity"
                );
            }
            let digest = plan.semantic_digest();
            assert_eq!(
                target_digest.get_or_insert_with(|| digest.clone()),
                &digest,
                "target identity is stable across adjacent/seek windows"
            );
            assert_eq!(
                plan.destination(),
                if sdr {
                    plurx_core::transcode::dv_processing::DvDestination::Sdr
                } else {
                    plurx_core::transcode::dv_processing::DvDestination::Hdr10
                }
            );
            let rows = &verified.observed.display_target_rows;
            assert_eq!(rows.len(), verified.observed.pictures.len());
            for (index, (row, picture)) in rows.iter().zip(&verified.observed.pictures).enumerate()
            {
                assert_eq!(row["frame"], index);
                assert_eq!(row["nits"], target.nits());
                assert_eq!(row["method"], DISPLAY_TARGET_METHOD);
                assert_eq!(row["title_min_1e4"], target.mastering().min_1e4_nits);
                assert_eq!(row["title_peak"], target.mastering().max_nits);
                let (max, avg) = target.validate_rpu(&picture.rpu).expect("raw picture L1");
                assert_eq!(row["max_pq"], max);
                assert_eq!(row["avg_pq"], avg);
                assert_eq!(row["max0_fallback"], max == 0);
                assert!(
                    matches!(picture.profile, 7 | 8),
                    "P7 FEL/P8 physical matrix"
                );
                if picture.profile == 7 {
                    assert_eq!(runtime.mode, DvProcessingMode::Fel);
                }
            }
            let receipt = verified.receipt.as_ref().expect("target receipt");
            assert_eq!(
                receipt
                    .counts()
                    .operations_applied
                    .get(&DvOperation::DisplayTargetMapping {
                        nits: target.nits()
                    }),
                Some(&(verified.observed.pictures.len() as u64))
            );
            if sdr {
                assert_eq!(
                    receipt
                        .counts()
                        .operations_applied
                        .get(&DvOperation::Bt709Gamma24Conversion),
                    Some(&(verified.observed.pictures.len() as u64))
                );
            }
        } else {
            assert_eq!(
                plan.semantic_digest(),
                selected.semantic_digest(),
                "adjacent/seek recipe identity"
            );
            assert!(verified.observed.display_target_rows.is_empty());
        }

        assert_eq!(
            verified.observed.pictures.len(),
            usize::try_from(encoding.grid.frames_per_segment).expect("bounded frame count")
        );
        assert!(verified.receipt.is_some());
        assert!(verified
            .observed
            .pictures
            .iter()
            .all(|picture| picture.bl_shape == runtime.native_bl));
        if runtime.mode == DvProcessingMode::Fel {
            assert!(verified
                .observed
                .pictures
                .iter()
                .all(|picture| picture.el_shape.0 > 0));
        }
        // Twelve minutes in is picture, not an opening fade.
        let elapsed = started.elapsed();
        let luma = processed_window_luma(&verified.bytes, raster, at == 360);
        println!(
            "{}",
            serde_json::json!({"entry":at,"inventory_warm_allowed":warm,"inventory_completed":inventory_completed,"reservation_ms":reservation_ms,"target_nits":display_target.map(|target| target.nits()),
            "target_rows":verified.observed.display_target_rows,"elapsed_ms":elapsed.as_millis(),
            "decoder":format!("{:?}", verified.observed.decoder),"luma":luma,
            "bytes":verified.bytes.len(),"plan":plan.semantic_digest(),"receipt_frames":verified.receipt.as_ref().map(|receipt| receipt.served_frames().len()),
        "fel_frames":verified.receipt.as_ref().map(|receipt| receipt.counts().el_accepted)})
        );
    }
    if std::env::var("PLURX_DV_WINDOW_PUBLICATION_PROFILE").is_ok_and(|value| value == "1") {
        assert!(
            !sdr && !profile81 && display_target.is_none(),
            "publication timing control currently covers master HDR10-E"
        );
        let first = *entries.first().expect("explicit publication entry");
        let count = publication_control_count();
        assert!(
            first
                .checked_add(count)
                .is_some_and(|end| end <= segment_plan.entries.len()),
            "requested publication windows exist"
        );
        let grid = encoding.grid;
        assert!(
            segment_plan.entries[first..first + count]
                .iter()
                .all(
                    |entry| entry.kind == plurx_core::segplan::PlanEntryKind::Video
                        && entry.duration_ticks == grid.segment_ticks()
                ),
            "complete video publication windows exist"
        );
        drop(encoding);
        assert_eq!(
            manager.processed_reconstruction_slots.available_permits(),
            1,
            "standalone control must release its reconstruction owner"
        );
        manager = manager.with_cache(
            base.path().join("publication-cache"),
            crate::ffmpeg::ffmpeg_build().await,
            "control".into(),
        );
        profile_actual_processed_publication(&manager, request, first, grid, raster).await;
    }
}

#[cfg(target_os = "linux")]
fn publication_control_count() -> usize {
    let count = match std::env::var("PLURX_DV_WINDOW_PUBLICATION_COUNT") {
        Ok(value) => value.parse().expect("integer publication window count"),
        Err(std::env::VarError::NotPresent) => 4,
        Err(error) => panic!("invalid publication count: {error}"),
    };
    assert!(
        (4..=32).contains(&count),
        "bounded publication window count"
    );
    count
}

/// Normal registry/driver/publication path, without a browser or real account.
/// Its isolated Store does not measure replicated writes or HTTP transport.
#[cfg(target_os = "linux")]
async fn profile_actual_processed_publication(
    manager: &TranscodeManager,
    mut request: SessionRequest,
    first: usize,
    grid: plurx_core::transcode::VodFrameGrid,
    raster: (u32, u32),
) {
    use futures_util::{FutureExt, StreamExt};
    let count = publication_control_count();
    let audio_channels = request
        .audio_delivery
        .as_ref()
        .and_then(|audio| audio.presentation_identity())
        .map_or(2, |(_, channels)| channels);
    request.request_id = Some("actual-processed-publication-control".into());
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.start_seconds = first as f64 * grid.frames_per_segment as f64 * grid.denominator as f64
        / grid.numerator as f64;
    let created = Instant::now();
    let opening = std::panic::AssertUnwindSafe(tokio::time::timeout(
        Duration::from_secs(30),
        create_local_vod(manager, &request, "publication-control"),
    ))
    .catch_unwind()
    .await;
    let start = match opening {
        Ok(Ok(Ok(start))) => start,
        failure => {
            // The create may have attached a reader before an error or timeout.
            // This manager belongs solely to the control, so stop every survivor.
            settle_publication_control(manager).await;
            match failure {
                Err(panic) => std::panic::resume_unwind(panic),
                Ok(Ok(Err(cause))) => panic!("public processed create refused: {cause}"),
                Ok(Err(_)) => panic!("public processed create exceeded its deadline"),
                Ok(Ok(Ok(_))) => unreachable!("successful create was handled"),
            }
        }
    };
    println!(
        "{}",
        serde_json::json!({"publication_create_ms":created.elapsed().as_millis()})
    );
    // Catch assertion failures as well as ordinary errors so every successfully
    // opened session is stopped before an error can unwind its temporary base.
    let result = std::panic::AssertUnwindSafe(async {
        assert_eq!(
            start.processed_fel,
            Some(true),
            "no ordinary-route fallback"
        );
        assert_eq!(start.grade, OutputGrade::Hdr10);
        assert!(start.vod, "normal VOD registry");
        let mut init = Vec::new();
        let mut segments = Vec::new();
        for entry in std::iter::once(None).chain((first..first + count).map(Some)) {
            let name = entry.map_or_else(|| "init.mp4".to_owned(), |at| format!("seg{at:05}.m4s"));
            let started = Instant::now();
            let response = tokio::time::timeout(
                Duration::from_secs(20),
                manager.vod_segment(&start.session_id, &name),
            )
            .await
            .expect("bounded segment wait")
            .expect("normal segment route");
            let owner = response.owner;
            let ready = response
                .result
                .expect("published segment")
                .expect("planned resource");
            let wait_ms = started.elapsed().as_millis();
            let body_started = Instant::now();
            let length = ready.len;
            const LIMIT: u64 = 64 * 1024 * 1024;
            assert!(length <= LIMIT, "bounded served object");
            let deadline = body_started + Duration::from_secs(10);
            let bytes = tokio::time::timeout_at(deadline.into(), async {
                assert_eq!(ready.file.length().await?, length);
                let mut stream = ready
                    .file
                    .into_range_stream(
                        0,
                        length,
                        crate::media_sessions::MEDIA_BODY_READ_BUFFER,
                        deadline,
                    )
                    .await?;
                let mut bytes = Vec::new();
                while let Some(chunk) = stream.next().await {
                    bytes.extend_from_slice(&chunk?);
                }
                Ok::<_, std::io::Error>(bytes)
            })
            .await
            .expect("bounded body read")
            .expect("served bytes");
            assert_eq!(bytes.len() as u64, length);
            assert!(!bytes.is_empty());
            println!(
                "{}",
                serde_json::json!({"publication_entry":entry,"wait_ms":wait_ms,
                    "body_ms":body_started.elapsed().as_millis(),"bytes":bytes.len()})
            );
            // Keep the original publication ownership through stream EOF.
            drop((ready.retained_lease, ready.cache_pin, owner));
            if entry.is_some() {
                segments.push(bytes);
            } else {
                init = bytes;
            }
        }
        (init, segments)
    })
    .catch_unwind()
    .await;
    let stopped = tokio::time::timeout(
        Duration::from_secs(5),
        manager.stop_session(&start.session_id, "test"),
    )
    .await;
    settle_publication_control(manager).await;
    assert!(
        matches!(stopped, Ok(true)),
        "public control session stopped"
    );
    let (init, segments) = result.unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    let directory = crate::test_tempdir().expect("served publication verification");
    let mut joined = init.clone();
    let mut segment_bounds = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        let bytes: Vec<_> = init.iter().chain(segment).copied().collect();
        let path = directory.path().join(format!("window-{index}.mp4"));
        tokio::fs::write(&path, &bytes)
            .await
            .expect("served window");
        let decoded = tokio::time::timeout(
            Duration::from_secs(20),
            tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
                .args(["-nostdin", "-v", "error", "-xerror", "-i"])
                .arg(&path)
                .args(["-f", "null", "-"])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .expect("bounded served decode")
        .expect("decode served window");
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        let start = joined.len() as u64;
        joined.extend_from_slice(segment);
        segment_bounds.push((start, joined.len() as u64));
    }
    let path = directory.path().join("joined.mp4");
    tokio::fs::write(&path, joined)
        .await
        .expect("joined served windows");
    let probe = tokio::time::timeout(Duration::from_secs(20), tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args([
            "-v",
            "error",
            "-show_streams",
            "-show_packets",
            "-show_entries",
            "stream=codec_type,codec_name,profile,width,height,pix_fmt,color_range,color_space,color_transfer,color_primaries,channels,sample_rate:packet=codec_type,pts_time,pos",
            "-of",
            "json",
        ])
        .arg(&path)
        .kill_on_drop(true)
        .output())
        .await.expect("bounded joined probe")
        .expect("joined packet probe");
    assert!(
        probe.status.success(),
        "{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let document: serde_json::Value = serde_json::from_slice(&probe.stdout).expect("packet timing");
    let streams = document["streams"].as_array().expect("served streams");
    let video = streams
        .iter()
        .find(|stream| stream["codec_type"] == "video")
        .expect("served video");
    assert_eq!(video["width"], raster.0);
    assert_eq!(video["height"], raster.1);
    assert_eq!(video["codec_name"], "hevc");
    assert_eq!(video["profile"], "Main 10");
    assert_eq!(video["pix_fmt"], "yuv420p10le");
    assert_eq!(video["color_primaries"], "bt2020");
    assert_eq!(video["color_transfer"], "smpte2084");
    assert_eq!(video["color_space"], "bt2020nc");
    assert_eq!(video["color_range"], "tv");
    let audio = streams
        .iter()
        .find(|stream| stream["codec_type"] == "audio")
        .expect("served audio");
    assert_eq!(audio["codec_name"], "aac");
    assert_eq!(audio["channels"], audio_channels);
    assert_eq!(audio["sample_rate"], "48000");
    let packets = document["packets"].as_array().expect("served packets");
    let mut times = Vec::new();
    for (from, through) in segment_bounds {
        let mut window: Vec<f64> = packets
            .iter()
            .filter(|packet| {
                let position: u64 = packet["pos"]
                    .as_str()
                    .expect("packet position")
                    .parse()
                    .expect("numeric position");
                packet["codec_type"] == "video" && position >= from && position < through
            })
            .map(|packet| {
                packet["pts_time"]
                    .as_str()
                    .expect("PTS")
                    .parse()
                    .expect("numeric PTS")
            })
            .collect();
        assert_eq!(window.len(), grid.frames_per_segment as usize);
        // B-frame decoding may reorder packets within one fragment. Preserve
        // requested fragment order while comparing their presentation clocks.
        window.sort_by(f64::total_cmp);
        times.extend(window);
    }
    assert_eq!(times.len(), count * grid.frames_per_segment as usize);
    let period = grid.denominator as f64 / grid.numerator as f64;
    assert!(
        times
            .windows(2)
            .all(|pair| ((pair[1] - pair[0]) - period).abs() < 0.001),
        "consecutive served windows retain presentation cadence at every boundary"
    );
    let audio_times: Vec<f64> = document["packets"]
        .as_array()
        .expect("served packets")
        .iter()
        .filter(|packet| packet["codec_type"] == "audio")
        .map(|packet| {
            packet["pts_time"]
                .as_str()
                .expect("audio PTS")
                .parse()
                .expect("numeric audio PTS")
        })
        .collect();
    assert!(
        audio_times.len() >= count * 90,
        "AAC audio for every window"
    );
    let audio_period = 1024.0 / 48000.0;
    assert!(
        audio_times
            .windows(2)
            .all(|pair| ((pair[1] - pair[0]) - audio_period).abs() < 0.001),
        "served AAC cadence spans every window boundary without a gap or overlap"
    );
    // AAC packet rounding and its encoder priming can each span one packet.
    let audio_tolerance = 2.0 * audio_period + 0.001;
    assert!((audio_times[0] - times[0]).abs() <= audio_tolerance);
    assert!(
        (audio_times.last().expect("last audio") + audio_period
            - (times.last().expect("last video") + period))
            .abs()
            <= audio_tolerance
    );
    println!(
        "{}",
        serde_json::json!({"publication_joined_frames":times.len(),
        "publication_span_seconds":times.last().expect("last frame")-times[0]+period})
    );
}

#[cfg(target_os = "linux")]
async fn settle_publication_control(manager: &TranscodeManager) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let mut ids = manager.vod.live_or_preparing_session_ids().await;
            ids.extend(manager.active_session_ids().await);
            if ids.is_empty() && manager.processed_reconstruction_slots.available_permits() == 1 {
                break;
            }
            for id in ids {
                let _ = tokio::time::timeout(
                    Duration::from_millis(500),
                    manager.stop_session(&id, "test"),
                )
                .await;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("isolated sessions and producer ownership settled before offline checks");
}

/// Bounded physical coverage, not HTTP playback or full-app EOF: the shared
/// processed-root regression separately verifies registry, HLS and replay facts.
#[cfg(target_os = "linux")]
async fn admit_native_processed_window_control(
    manager: &TranscodeManager,
    store: &Arc<dyn Store>,
    mut request: SessionRequest,
    file: &plurx_core::domain::MediaFile,
    profile81: bool,
) -> Result<crate::vodserve::PreparedRootAdmission, String> {
    use plurx_core::playback::{
        audio::{resolve_audio, AudioClaim, AudioRoute},
        candidate::CandidateRoute,
    };
    let planning = store
        .playback_planning_snapshot(file.id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("atomic planning snapshot")
        .expect("source");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(if profile81 { serde_json::json!({
        "v":2,"video":[{"codec":"hevc","profiles":["main10"],"dv_profiles":[8],"present":["pq"]}],
        "display":{"hdr":true,"dolby_vision":true},
        "containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],
        "audio":["aac"],"audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]
    }) } else { serde_json::json!({
        "v":2,"video":[
            {"codec":"h264","profiles":["high"],"present":["sdr"]},
            {"codec":"hevc","profiles":["main10"],"present":["sdr"]}],
        "display":{"hdr":false,"dolby_vision":false},
        "containers":["mp4"],"transports":["hls"],"hls_hevc_sample_entries":["hvc1"],
        "audio":["aac"],"audio_sinks":[{"codec":"aac","max_channels":2,"sample_rates_hz":[48000]}]
    }) })
    .expect("explicit SDR display and Main10 decoder");
    request.hdr10 = false;
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.audio_index = TranscodeManager::candidate_audio_from_snapshot(&planning, None);
    request.audio_claim = AudioClaim::from_caps(&caps).expect("canonical audio claim");
    let track = request.audio_index.and_then(|index| {
        planning
            .file
            .audio_streams
            .iter()
            .find(|track| track.index == index)
    });
    request.audio_delivery = Some(resolve_audio(
        track,
        &request.audio_claim.as_ref().expect("claim").profile(),
        AudioRoute::EncodedVod,
        request.audio_offset_ms,
    ));
    // (aac, preserve, convert): Profile 8.1 conversion preserves Dolby Vision.
    let copy_contract = profile81.then_some((true, true, true));
    let query = crate::media_pool::QualityCatalogRequest {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
        caps: caps.clone(),
        audio_index: request.audio_index,
        audio_offset_ms: request.audio_offset_ms,
        audio_claim: request.audio_claim.clone(),
        audio_delivery: request.audio_delivery.clone(),
        subtitle_burn: None,
        presentation: Presentation::Vod,
        copy_contract,
    };
    let catalog = manager
        .quality_catalog_from_snapshot_progress(
            &planning,
            &caps,
            request.audio_index,
            request.audio_offset_ms,
            None,
            Presentation::Vod,
            copy_contract,
            request.audio_delivery.as_ref(),
            request.audio_claim.as_ref(),
            None,
            None,
        )
        .await;
    let height = if profile81 {
        file.height.expect("native DV height")
    } else {
        let SessionKind::Transcode { height } = request.kind else {
            panic!("SDR encoded height")
        };
        height
    };
    let candidate = catalog
        .candidates
        .iter()
        .find(|candidate| {
            !candidate.processed_dv
                && candidate.decoder_compatible
                && (if profile81 {
                    matches!(
                        candidate.route,
                        CandidateRoute::Original | CandidateRoute::Remux
                    )
                } else {
                    candidate.route == CandidateRoute::Encode && candidate.grade == OutputGrade::Sdr
                })
                && i64::from(candidate.target_height) == height
        })
        .unwrap_or_else(|| {
            panic!(
                "ordinary SDR candidate at {height}: {:?}",
                catalog.candidates
            )
        })
        .clone();
    let bound = crate::media_sessions::CandidateCatalogContext {
        caps,
        candidate: candidate.clone(),
        binding: crate::media_pool::PlanningBinding::from_snapshot(&planning),
        catalog_query: None,
    };
    let mut context = manager
        .restore_catalog_context(
            &request,
            &bound,
            candidate.id,
            file.size,
            file.mtime,
            None,
            tokio::time::Instant::now() + Duration::from_secs(30),
        )
        .await
        .expect("canonical candidate restoration");
    context.catalog_query = Some(query);
    request.candidate_context = Some(Box::new(context));
    let user = store
        .create_user(
            &format!("native-processed-control-{}", uuid::Uuid::new_v4()),
            "hash",
            false,
        )
        .await
        .expect("real principal");
    let principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id };
    let incarnation_id = uuid::Uuid::new_v4().to_string();
    request.request_id = Some(incarnation_id.clone());
    let now = crate::media_sessions::unix_ms();
    let claim = store
        .claim_media_session_request(
            &principal,
            &incarnation_id,
            &request.durable_intent_fingerprint(&principal),
            &request.playback_id,
            &incarnation_id,
            now,
            now + 60_000,
        )
        .await
        .expect("durable create admission");
    assert!(matches!(
        claim,
        plurx_core::domain::MediaSessionRequestClaim::Acquired { .. }
    ));
    let recovery = SessionRecoveryIdentity {
        principal,
        incarnation_id,
        recovery_epoch: uuid::Uuid::new_v4().to_string(),
    };
    let crate::transcode::ProcessedUpgradeTrial {
        request: processed,
        candidate,
        root,
        ..
    } = manager
        .prepare_processed_upgrade("native-sdr-control", &request, &recovery, false, false)
        .await
        .map_err(|error| error.to_string())?
        .ok_or("no processed candidate for this actual source and destination")?;
    assert!(candidate.processed_dv);
    assert_eq!(
        candidate.grade,
        if profile81 {
            OutputGrade::Hdr10
        } else {
            OutputGrade::Sdr
        }
    );
    assert_eq!(
        processed.request_id.as_deref(),
        Some(recovery.incarnation_id.as_str())
    );
    // Staged and committed by the viewer's control stream, the upgrade
    // declares film demand whatever the client's own request promised, so
    // its windows' source owners register as rolling, not finite transfer.
    assert_eq!(
        processed.source_telemetry,
        Some(crate::transcode::SourceTelemetry::FilmV1)
    );
    // The verified root is held for exactly one successor, once.
    let context = processed
        .candidate_context
        .as_deref()
        .cloned()
        .expect("processed context");
    let _lease = manager.hold_processed_upgrade_root(&recovery.incarnation_id, context, root);
    let held = manager
        .take_processed_upgrade_root(&recovery.incarnation_id)
        .expect("the trial's root is held for its successor");
    assert!(
        manager
            .take_processed_upgrade_root(&recovery.incarnation_id)
            .is_none(),
        "the same upgrade root cannot be taken twice"
    );
    Ok(held.into_root())
}

#[cfg(target_os = "linux")]
async fn assert_native_sdr_window(
    bytes: &[u8],
    raster: (u32, u32),
    grid: plurx_core::transcode::VodFrameGrid,
) {
    let temporary = crate::test_tempdir().expect("SDR verification");
    let path = temporary.path().join("window.mp4");
    std::fs::write(&path, bytes).expect("actual completed SDR window");
    let output = tokio::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args(["-v", "error", "-show_streams", "-of", "json"])
        .arg(&path)
        .kill_on_drop(true)
        .output()
        .await
        .expect("probe actual SDR window");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let document: serde_json::Value = serde_json::from_slice(&output.stdout).expect("SDR probe");
    let streams = document["streams"].as_array().expect("streams");
    let video = streams
        .iter()
        .find(|stream| stream["codec_type"] == "video")
        .expect("video");
    assert_eq!(video["codec_name"], "hevc");
    assert_eq!(video["profile"], "Main 10");
    assert_eq!(video["width"], raster.0);
    assert_eq!(video["height"], raster.1);
    assert_eq!(video["pix_fmt"], "yuv420p10le");
    assert_eq!(video["color_range"], "tv");
    for field in ["color_transfer", "color_primaries", "color_space"] {
        assert_eq!(video[field], "bt709");
    }
    let (num, den) = video["r_frame_rate"]
        .as_str()
        .expect("cadence")
        .split_once('/')
        .expect("rational cadence");
    assert_eq!(
        num.parse::<u64>().expect("numerator") * u64::from(grid.denominator),
        den.parse::<u64>().expect("denominator") * u64::from(grid.numerator)
    );
    for side in video["side_data_list"].as_array().into_iter().flatten() {
        let kind = side["side_data_type"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        assert!(
            !kind.contains("dovi")
                && !kind.contains("mastering")
                && !kind.contains("content light"),
            "{side}"
        );
    }
    let audio = streams
        .iter()
        .find(|stream| stream["codec_type"] == "audio")
        .expect("canonical encoded audio");
    assert_eq!(audio["codec_name"], "aac");
    assert_eq!(audio["channels"], 2);
    assert_eq!(audio["sample_rate"], "48000");
}

/// Decode a processed window and check its luma is a limited-range picture:
/// legal codes only, nominally 64..=940, and, where the film has picture, not
/// flat. A wrong range or bit shift in the export fails these.
#[cfg(target_os = "linux")]
fn processed_window_luma(
    window: &[u8],
    (width, height): (u32, u32),
    expect_picture: bool,
) -> serde_json::Value {
    let directory = crate::test_tempdir().expect("window decode directory");
    let path = directory.path().join("window.mp4");
    std::fs::write(&path, window).expect("window bytes");
    if let Some(dump) = std::env::var_os("PLURX_DV_WINDOW_DUMP") {
        let _ = std::fs::copy(
            &path,
            std::path::Path::new(&dump).join(format!("{expect_picture}-{}.mp4", window.len())),
        );
    }
    // The decoder's own yuv420p10le, so no conversion touches the codes.
    let output = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(&path)
        .args(["-pix_fmt", "yuv420p10le", "-f", "rawvideo", "pipe:1"])
        .output()
        .expect("decode the processed window");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let luma_bytes = width as usize * height as usize * 2;
    let frame_bytes = luma_bytes * 3 / 2;
    assert!(
        !output.stdout.is_empty() && output.stdout.len().is_multiple_of(frame_bytes),
        "{} decoded bytes for a {width}x{height} window",
        output.stdout.len()
    );
    let codes: Vec<u16> = output
        .stdout
        .chunks_exact(frame_bytes)
        .flat_map(|frame| frame[..luma_bytes].chunks_exact(2))
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    assert!(!codes.is_empty(), "the window decodes to a picture");
    let (low, high) = codes.iter().fold((u16::MAX, 0), |(low, high), code| {
        (low.min(*code), high.max(*code))
    });
    let mean = codes.iter().map(|code| u64::from(*code)).sum::<u64>() / codes.len() as u64;
    // Encoded pictures may ring into the footroom near black, so the hard
    // bound is the legal 10-bit range; the picture itself must sit in the
    // nominal 64..=940 range. A full-range or bit-shifted export fails both.
    let nominal = codes
        .iter()
        .filter(|code| (64..=940).contains(*code))
        .count();
    assert!(
        (4..=1019).contains(&low) && (4..=1019).contains(&high),
        "luma {low}..{high} uses reserved codes"
    );
    assert!(
        nominal * 100 >= codes.len() * 98,
        "only {nominal} of {} luma codes are in the nominal range ({low}..{high})",
        codes.len()
    );
    assert!(
        !expect_picture || high - low >= 64,
        "luma {low}..{high} is a flat picture"
    );
    serde_json::json!({"min":low,"max":high,"mean":mean})
}

#[tokio::test]
async fn encoded_vod_copies_a_native_44100_soundtrack_on_its_own_clock() {
    check_encoded_companion("aac", 44100, "mp4a.40.2", false).await;
}

#[test]
fn a_fresh_start_proves_its_soundtrack_in_a_short_window() {
    use crate::transcode::VodCopyLayout;
    let window = |layout: Option<&VodCopyLayout>| {
        crate::vodencode::source_audio_probe_window(layout)
    };
    let fresh = std::time::Duration::from_secs(2);
    assert_eq!(window(None), fresh);
    assert_eq!(window(Some(&VodCopyLayout::PendingV1)), fresh);
    assert_eq!(window(Some(&VodCopyLayout::PendingEncodedV1)), fresh);
}

#[tokio::test]
async fn encoded_companion_preserves_48khz_aac() {
    check_encoded_companion("aac", 48000, "mp4a.40.2", false).await;
}

#[tokio::test]
async fn encoded_companion_preserves_48khz_ac3() {
    check_encoded_companion("ac3", 48000, "ac-3", false).await;
}

#[tokio::test]
async fn encoded_companion_preserves_48khz_eac3() {
    check_encoded_companion("eac3", 48000, "ec-3", false).await;
}

#[tokio::test]
async fn encoded_companion_rechecks_measured_sibling_on_replay() {
    check_encoded_companion("eac3", 48000, "ec-3", true).await;
}

async fn companion_object(
    manager: &TranscodeManager,
    session_id: &str,
    request: &crate::vodserve::ChildMediaRequest,
) -> Vec<u8> {
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut ready = manager
        .vod_child_segment_before(session_id, request, deadline)
        .await
        .expect("child owner")
        .result
        .expect("media result")
        .expect("published object");
    ready
        .file
        .read_all_bounded(ready.len, deadline)
        .await
        .expect("read child bytes")
        .to_vec()
}

async fn assert_companion_seek(
    manager: &TranscodeManager,
    session_id: &str,
    reference: &[(crate::vodserve::ChildMediaRequest, Vec<u8>)],
) {
    // Compare complete fragments, including tfdt, sample durations and payloads.
    // Visit the middle again after both a forward and a backward seek.
    assert!(reference.len() >= 3, "need init and at least two segments");
    let last = reference.len() - 1;
    let middle = 1 + last / 2;
    for index in [0, middle, last, 1, middle] {
        let (request, expected) = &reference[index];
        let actual = companion_object(manager, session_id, request).await;
        assert!(
            actual == *expected,
            "changed audio object {}",
            request.object
        );
    }
}

async fn muxed_object(manager: &TranscodeManager, session: &str, name: &str) -> Vec<u8> {
    let mut ready = manager
        .vod_segment(session, name)
        .await
        .expect("VOD route")
        .result
        .expect("materialized")
        .expect("planned muxed object");
    ready
        .file
        .read_all_bounded(ready.len, Instant::now() + Duration::from_secs(30))
        .await
        .expect("muxed file")
        .to_vec()
}

fn muxed_audio_clock(init: &[u8], segment: &[u8]) -> Vec<(u64, u32, [u8; 32])> {
    use plurx_core::fmp4::{FragmentReader, TrackKind, Unit};
    use sha2::{Digest, Sha256};
    let mut reader = FragmentReader::new();
    reader.push(init);
    let Some(Unit::Init(header)) = reader.next_unit().expect("muxed header") else {
        panic!("missing muxed init");
    };
    let audio = header
        .tracks
        .iter()
        .find(|track| track.kind == TrackKind::Audio)
        .expect("audio track");
    assert_eq!(audio.timescale, 48_000);
    reader.push(segment);
    let Some(Unit::Fragment(fragment)) = reader.next_unit().expect("muxed fragment") else {
        panic!("missing final muxed fragment");
    };
    let mut dts = fragment
        .track(audio.id)
        .expect("final audio")
        .base_decode_time;
    let mut packets = Vec::new();
    for (sample, data) in fragment.samples_with_bytes(audio.id) {
        packets.push((
            dts,
            sample.duration,
            Sha256::digest(data.expect("audio sample")).into(),
        ));
        dts += u64::from(sample.duration);
    }
    assert!(!packets.is_empty());
    packets
}

// Progressive and ordinary muxed copy use the same decision route. Also
// exercise the muxed writer so a wrong track map cannot hide behind that.
async fn assert_muxed_audio_packets(
    manager: &TranscodeManager,
    cold: Option<TranscodeManager>,
    request: &SessionRequest,
    file: &plurx_core::domain::MediaFile,
    delivered: &plurx_core::playback::audio::AudioDelivery,
    expected: &[u8],
    path: &std::path::Path,
) {
    let mut copy = request.clone();
    copy.request_id = Some("muxed-copy".into());
    copy.vod_only = true;
    copy.subtitle_burn = None;
    copy.split_audio = false;
    copy.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    copy.vod_copy_layout = Some(crate::transcode::VodCopyLayout::Muxed);
    let claim = copy.audio_claim.as_ref().expect("receiver");
    copy.audio_delivery = Some(plurx_core::playback::audio::resolve_program_audio(
        &file.audio_streams,
        &file.audio_equivalence,
        file.audio_streams
            .iter()
            .find(|stream| Some(stream.index) == copy.audio_index),
        &claim.profile(),
        claim.muxed_copy_route(),
        copy.audio_offset_ms,
    ));
    let started = Box::pin(create_local_vod(manager, &copy, "muxed"))
        .await
        .expect("muxed copy");
    assert_eq!(started.vod_copy_layout, copy.vod_copy_layout);
    let actual = started.audio_delivery.as_ref().expect("muxed delivery");
    assert!(actual.same_bytes(delivered));
    assert_eq!(actual.delivered_index(copy.audio_index), copy.audio_index);
    let playlist = manager
        .vod_playlist(&started.session_id)
        .await
        .expect("muxed route")
        .result
        .expect("muxed playlist");
    let playlist = std::str::from_utf8(&playlist).expect("playlist text");
    let segments = playlist
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| line.rsplit('/').next().expect("segment name"));
    let mut output = muxed_object(manager, &started.session_id, "init.mp4").await;
    let init_len = output.len();
    let mut last = None;
    for name in segments {
        last = Some((name, output.len()));
        output.extend(muxed_object(manager, &started.session_id, name).await);
    }
    manager.stop_session(&started.session_id, "muxed").await;
    if let Some(cold) = cold {
        let (name, offset) = last.expect("at least one muxed segment");
        assert_ne!(offset, init_len, "seek must skip earlier segments");
        let linear = muxed_audio_clock(&output[..init_len], &output[offset..]);
        copy.request_id = Some("muxed-cold".into());
        copy.start_seconds = 10.125;
        let resumed = Box::pin(create_local_vod(&cold, &copy, "muxed-cold"))
            .await
            .expect("cold copy");
        assert_eq!(resumed.vod_copy_layout, copy.vod_copy_layout);
        let init = muxed_object(&cold, &resumed.session_id, "init.mp4").await;
        let tail = muxed_object(&cold, &resumed.session_id, name).await;
        cold.stop_session(&resumed.session_id, "muxed-cold").await;
        let sought = muxed_audio_clock(&init, &tail);
        assert!(linear == sought, "muxed seek changed the final audio clock or payload: {} vs {} packets, first {:?} vs {:?}, last {:?} vs {:?}",
            linear.len(), sought.len(), linear.first(), sought.first(), linear.last(), sought.last());
    }
    tokio::fs::write(path, output)
        .await
        .expect("save muxed media");
    let demux = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-c", "copy", "-f", "data", "pipe:1"])
        .kill_on_drop(true)
        .output()
        .await
        .expect("demux muxed output");
    assert!(
        demux.status.success(),
        "{}",
        String::from_utf8_lossy(&demux.stderr)
    );
    assert!(
        demux.stdout == expected,
        "muxed and companion audio packets differ"
    );
}

async fn assert_split_copy_reports_eac3(manager: &TranscodeManager, request: &SessionRequest) {
    use plurx_core::playback::audio::AudioAction;

    let selected = request.audio_index.expect("requested E-AC-3");
    for (requested, expected, id) in [
        (Some(selected), selected, "indexed-split-eac3"),
        (None, 0, "indexed-split-default"),
    ] {
        let mut split = request.clone();
        split.playback_id = id.into();
        split.request_id = Some(id.into());
        split.audio_index = requested;
        split.subtitle_burn = None;
        split.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        split.prepare_vod_copy_layout();

        let started = create_local_vod(manager, &split, id)
            .await
            .expect("indexed split starts");
        let Some(crate::transcode::VodCopyLayout::SplitV1 { soundtracks, .. }) =
            started.vod_copy_layout.as_ref()
        else {
            panic!("expected indexed split, got {:?}", started.vod_copy_layout);
        };
        assert!(soundtracks
            .iter()
            .any(|track| track.source_index == selected && track.source_copy));
        assert!(soundtracks
            .iter()
            .any(|track| track.source_index == 0 && !track.source_copy));

        let master = manager
            .vod_continuous_master_before(
                &started.session_id,
                Instant::now() + Duration::from_secs(30),
            )
            .await
            .expect("attached HLS master")
            .result
            .expect("verified HLS master")
            .expect("split HLS presentation");
        let default = master
            .audio
            .iter()
            .find(|track| track.default)
            .expect("default audio");
        assert_eq!(default.source_index, expected);
        let delivery = started.audio_delivery.expect("delivered audio").action;
        if requested.is_some() {
            assert_eq!(default.codec, "ec-3");
            assert_eq!(
                delivery,
                AudioAction::Copy {
                    codec: "eac3".into(),
                    channels: 6
                }
            );
        } else {
            assert_eq!(default.codec, "mp4a.40.2");
            assert!(matches!(delivery, AudioAction::Encode { ref codec, .. } if codec == "aac"));
        }
        manager.stop_session(&started.session_id, id).await;
    }
}

/// An index build on another node reads `file_id`, on a root that allows one
/// background reader.
#[cfg(unix)]
async fn hold_the_only_reader(
    store: &Arc<dyn Store>,
    file_id: i64,
) -> plurx_core::store::background_jobs::JobToken {
    use plurx_core::store::background_jobs::{
        ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload, JobRequest,
    };
    store
        .put_setting(
            plurx_core::store::keys::JOB_SOURCE_READERS_PER_ROOT,
            "1",
        )
        .await
        .expect("one reader");
    let id = uuid::Uuid::new_v4().to_string();
    let now_ms = crate::clock::clock_ms();
    store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::FragmentIndexBuild {
                file_id,
                source_generation: format!("source:{id}"),
                source_size: 10_000,
                source_mtime: 1,
                source_sha256: "d".repeat(64),
                cache_key: "c".repeat(64),
                pipeline_digest: "a".repeat(64),
            },
            dedupe_key: id.clone(),
            priority: 1,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "reader-turns".into(),
                request_id: id.clone(),
                request_digest: "b".repeat(64),
                consumer_kind: "analysis".into(),
                consumer_ref: id.clone(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("enqueue");
    let job = store
        .background_job(&id)
        .await
        .expect("lookup")
        .expect("job");
    match store
        .claim_job(ClaimJob {
            job_id: id,
            expected_revision: job.revision,
            node_id: "other-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::FragmentIndexBuild,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        })
        .await
        .expect("claim")
    {
        ClaimOutcome::Claimed { job } => job.token.expect("token"),
        other => panic!("the build did not start: {other:?}"),
    }
}

#[cfg(unix)]
#[tokio::test]
async fn audio_packet_preparation_reuses_only_the_complete_held_soundtrack() {
    use crate::copy_analysis::{
        packet_peers,
        packet_work::{foreground, Contract},
        truehd_work::{want_soundtrack_reader, work_one},
    };
    use plurx_core::{cluster::coordination::UnclusteredJobAuthority, store::SqliteStore};
    let base = crate::test_tempdir().expect("packet preparation fixture");
    let raw = base.path().join("complete.eac3");
    let source = base.path().join("packet.mkv");
    assert!(std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:sample_rate=48000:duration=2",
            "-c:a",
            "eac3",
            "-ac",
            "6"
        ])
        .arg(&raw)
        .status()
        .expect("packet preparation fixture")
        .success());
    assert!(std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x96:rate=24:duration=2",
            "-i"
        ])
        .arg(&raw)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-c:a",
            "copy"
        ])
        .arg(&source)
        .status()
        .expect("packet preparation fixture")
        .success());
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let db = base.path().join("test.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&db).expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            file.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("attested source metadata");

    let file = store
        .get_file(file_id)
        .await
        .expect("packet preparation fixture")
        .expect("packet preparation fixture");
    // A root of its own, so other work can hold the readers of its disk.
    let library = store
        .get_item(file.item_id)
        .await
        .expect("item")
        .expect("item")
        .library_id;
    store
        .update_library(
            library,
            &plurx_core::domain::NewLibrary {
                name: "L".into(),
                kind: plurx_core::domain::LibraryKind::Movies,
                paths: vec![base.path().to_str().expect("path").into()],
                anime: false,
            },
        )
        .await
        .expect("library root");
    let version = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .expect("packet preparation fixture");
    let engine = crate::ffmpeg::ffmpeg_build().await;
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_cache(base.path().join("cache"), engine.clone(), "packet-node".into());
    let mut contract = Contract {
        stream: 1,
        ordinal: 0,
        codec: "eac3".into(),
        channels: 6,
        rate: 48000,
        time_base: "1/1000".into(),
        origin: 0,
        ticks: 1536,
        clock_reporter: "dedicated-local-only-clock-tool".into(),
        scanner: String::new(),
    };
    let window = std::time::Duration::from_secs(2);
    // The job is queued under another device number than its worker will see,
    // as after a reboot between the two.
    let fields: Vec<_> = version.split(':').collect();
    let remounted = format!("s1:{}:{}", u64::MAX, fields[2..].join(":"));
    assert_ne!(remounted, version);
    // The caller's deadline expires before the two-second foreground probe.
    // Its durable request must survive.
    let slow = |_| std::future::pending();
    assert!(tokio::time::timeout(
        std::time::Duration::from_millis(1500),
        foreground(
            &manager,
            store.as_ref(),
            &file,
            &remounted,
            contract.clone(),
            window,
            slow
        )
    )
    .await
    .is_err());
    // A queued job never replaces the bounded probe: a census the probe can
    // finish still answers, so an issued layout is not refused meanwhile.
    let polled = std::sync::atomic::AtomicBool::new(false);
    let bounded = |_| async {
        polled.store(true, std::sync::atomic::Ordering::SeqCst);
        Err(crate::ffmpeg::HeldPacketProbeError::Process(
            "bounded".into(),
        ))
    };
    assert!(foreground(
        &manager,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        window,
        bounded
    )
    .await
    .is_none());
    assert!(polled.load(std::sync::atomic::Ordering::SeqCst));
    let forbidden = |_| async { panic!("verified prepared evidence must not start another packet census") };
    // Other background work holds the disk's only reader, and this node's slot
    // is taken, as when one job holds both. The worker asks for the next turn
    // while it queues for the slot.
    let reader = hold_the_only_reader(&store, file_id).await;
    let turns = || rusqlite::Connection::open(&db).expect("open fixture");
    let asked = || {
        turns()
            .query_row(
                "SELECT count(*) FROM reader_turn_wants WHERE grp='soundtracks'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("wants")
            > 0
    };
    let busy = manager.admit_fragment(1).await.expect("idle heavy slot");
    assert!(!manager.soundtrack_may_start());
    let (worked, ()) = tokio::join!(
        work_one(
            Arc::clone(&store),
            Arc::new(UnclusteredJobAuthority),
            &manager,
            "packet-node",
        ),
        async {
            let asked_in_time = tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while !asked() {
                    tokio::task::yield_now().await;
                }
            });
            asked_in_time.await.expect("a check on a busy node asks");
            drop(busy);
        }
    );
    worked.expect("a full disk is not an error");
    assert!(manager.soundtrack_may_start(), "the slot is given back");
    turns()
        .execute("DELETE FROM reader_turn_wants", [])
        .expect("forget the want");
    let look = |node| want_soundtrack_reader(store.as_ref(), &UnclusteredJobAuthority, node);
    assert!(!look("other-node").await.expect("look for checks"));
    assert!(!asked(), "the check is meant for another node");
    assert!(look("packet-node").await.expect("look for checks"));
    assert!(asked());
    let settled = store
        .settle_job(plurx_core::store::background_jobs::SettleJob {
            token: reader,
            settlement: plurx_core::store::background_jobs::JobSettlement::Fail {
                error_code: "fixture_done".into(),
            },
            now_ms: crate::clock::clock_ms(),
        })
        .await;
    settled.expect("the reader frees");
    // Another producer holds the heavy slot; the preparation waits for it.
    let holder = manager.admit_fragment(1).await.expect("idle heavy slot");
    let (worked, ()) = tokio::join!(
        work_one(
            Arc::clone(&store),
            Arc::new(UnclusteredJobAuthority),
            &manager,
            "packet-node",
        ),
        async {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
            drop(holder);
        }
    );
    worked.expect("packet preparation fixture");
    let found = foreground(
        &manager,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        window,
        forbidden,
    )
    .await
    .expect("published source packets");
    // The queue drops settled jobs within hours when its table is full, and a
    // remount or reboot renumbers the device. Neither changes the file, so a
    // restarted server still copies from the proof it prepared.
    rusqlite::Connection::open(&db)
        .expect("open fixture")
        .execute("DELETE FROM background_jobs", [])
        .expect("settled history is evicted");
    for source in [&version, &remounted] {
        let restarted = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join("manager"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_cache(
            base.path().join("cache"),
            engine.clone(),
            "packet-node".into(),
        );
        let kept = foreground(
            &restarted,
            store.as_ref(),
            &file,
            source,
            contract.clone(),
            window,
            forbidden,
        )
        .await
        .expect("the prepared proof outlives its job and its mount");
        assert_eq!(kept.packets, found.packets);
    }
    // Another member asks for the proof by the same key and gets these packets.
    let runtime = manager.runtime_cache_dir();
    let demand = std::fs::read_dir(runtime.join("split-truehd/receipts"))
        .expect("receipts")
        .map(|entry| entry.expect("receipt").file_name())
        .next()
        .expect("one receipt")
        .into_string()
        .expect("receipt name");
    let answer = packet_peers::answer(runtime, &demand)
        .await
        .expect("a held proof is served");
    let proof = packet_peers::accept(&demand, &answer).expect("a whole answer");
    let served: Vec<_> = proof[4..]
        .chunks_exact(36)
        .map(|packet| {
            (
                <[u8; 32]>::try_from(&packet[..32]).expect("packet hash"),
                u32::from_le_bytes(packet[32..].try_into().expect("packet size")),
            )
        })
        .collect();
    assert_eq!(served, found.packets);
    assert!(packet_peers::answer(runtime, &"0".repeat(64)).await.is_none());
    let raw = std::fs::read(raw).expect("packet preparation fixture");
    let mut cursor = 0;
    for (hash, len) in &found.packets {
        use sha2::Digest;
        let next = cursor + *len as usize;
        assert_eq!(
            *hash,
            <[u8; 32]>::from(sha2::Sha256::digest(&raw[cursor..next]))
        );
        cursor = next;
    }
    assert_eq!(cursor, raw.len());
    let refused = |_| async { Err(crate::ffmpeg::HeldPacketProbeError::Process("miss".into())) };
    contract.origin += 32000;
    assert!(foreground(
        &manager,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        window,
        refused
    )
    .await
    .is_none());
    contract.origin = 0;
    assert!(foreground(
        &manager,
        store.as_ref(),
        &file,
        "different-version",
        contract.clone(),
        window,
        refused
    )
    .await
    .is_none());
    let mut other = contract.clone();
    other.clock_reporter = "different clock".into();
    assert!(
        foreground(&manager, store.as_ref(), &file, &version, other, window, refused)
            .await
            .is_none()
    );
    let directory = manager.runtime_cache_dir().join("split-truehd/packets");
    let files = std::fs::read_dir(directory)
        .expect("packet preparation fixture")
        .collect::<Vec<_>>();
    assert_eq!(files.len(), 1);
    std::fs::write(
        files[0]
            .as_ref()
            .expect("packet preparation fixture")
            .path(),
        b"truncated",
    )
    .expect("packet preparation fixture");
    assert!(
        packet_peers::answer(manager.runtime_cache_dir(), &demand)
            .await
            .is_none(),
        "a damaged proof is never handed to another member"
    );
    // The running process still holds the proof it verified. One that has only
    // the damaged file cannot use it.
    let restarted = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_cache(base.path().join("cache"), engine, "packet-node".into());
    assert!(foreground(
        &restarted,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        window,
        refused
    )
    .await
    .is_none());

    // A proof this process made while starting answers every replay of the
    // layout it sealed. Without it each replay raced the probe window again,
    // and a loaded server refused a stream it had already issued.
    let starter = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("starter"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let census = crate::ffmpeg::held_source_audio_packets(
        &std::fs::File::open(&source).expect("packet preparation fixture"),
        1,
        std::time::Duration::from_secs(60),
        64 * 1024 * 1024,
    )
    .await
    .expect("whole soundtrack census");
    // A source that breaks part way leaves a contiguous prefix and a clean
    // exit. It proves nothing, and must not poison the next attempt.
    let broken = base.path().join("broken.mkv");
    let whole = std::fs::read(&source).expect("packet preparation fixture");
    std::fs::write(&broken, &whole[..whole.len() / 2]).expect("packet preparation fixture");
    assert!(foreground(
        &starter,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        crate::media_sessions::START_DEADLINE,
        |remaining| async move {
            let result = crate::ffmpeg::held_source_audio_packets(
                &std::fs::File::open(&broken).expect("packet preparation fixture"),
                1,
                remaining,
                64 * 1024 * 1024,
            )
            .await;
            assert!(
                matches!(result, Err(crate::ffmpeg::HeldPacketProbeError::Source(_))),
                "a broken read cannot be a census: {:?}",
                result.map(|bytes| bytes.len())
            );
            result
        },
    )
    .await
    .is_none());
    let started = foreground(
        &starter,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        crate::media_sessions::START_DEADLINE,
        |remaining| async move {
            assert!(remaining > std::time::Duration::from_secs(40));
            Ok(census)
        },
    )
    .await
    .expect("foreground proof");
    let replayed = foreground(
        &starter,
        store.as_ref(),
        &file,
        &version,
        contract.clone(),
        window,
        forbidden,
    )
    .await
    .expect("retained foreground proof");
    assert_eq!(replayed.packets, started.packets);
    assert_eq!(replayed.packets, found.packets);
    // Another revision of the source proves itself.
    assert!(foreground(
        &starter,
        store.as_ref(),
        &file,
        "different-version",
        contract.clone(),
        window,
        refused,
    )
    .await
    .is_none());

    // Requests that arrive together read the source once.
    let together = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("together"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let reads = std::sync::atomic::AtomicUsize::new(0);
    let attach = || {
        foreground(
            &together,
            store.as_ref(),
            &file,
            &version,
            contract.clone(),
            crate::media_sessions::START_DEADLINE,
            |remaining| {
                reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let source = std::fs::File::open(&source).expect("packet preparation fixture");
                async move {
                    crate::ffmpeg::held_source_audio_packets(
                        &source,
                        1,
                        remaining,
                        64 * 1024 * 1024,
                    )
                    .await
                }
            },
        )
    };
    let (a, b, c) = tokio::join!(attach(), attach(), attach());
    assert!(a.is_some() && b.is_some() && c.is_some());
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 1);
}

async fn check_encoded_companion(codec: &str, rate: u32, entry: &str, sibling: bool) {
    use crate::transcode::VodCopyLayout;
    use plurx_core::fmp4::{FragmentReader, Unit};
    use plurx_core::store::SqliteStore;
    // Competing FFmpeg fixtures can exhaust the companion budget and select paired AAC.
    let _campaign = crate::vodserve::encoded_integration_campaign().await;
    // Exercise a non-default selected stream independently of substitution.
    // Both E-AC-3 fixtures put FLAC first, but only one asks for FLAC.
    let two_tracks = codec == "eac3";
    let selected = Some(i64::from(two_tracks && !sibling));
    let base = crate::test_tempdir().expect("manager fixture");
    let raw = base.path().join("raw.mkv");
    let source = base.path().join("companion.mkv");
    let output = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=24:duration=12",
            "-f",
            "lavfi",
            "-i",
            &format!("sine=frequency=660:sample_rate={rate}:duration=12"),
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "48",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            codec,
            "-ac",
            if codec == "aac" { "2" } else { "6" },
        ])
        .arg(&raw)
        .output()
        .expect("launch source encoder");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let authored = base.path().join("captions.sup");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/mkpgs");
    assert!(std::process::Command::new(script)
        .args(["1280", "720"])
        .arg(&authored)
        .status()
        .expect("author PGS")
        .success());
    // Remux complete elementary access units. The direct MKV may
    // carry encoder delay and a partial final sample on recent FFmpeg.
    let elementary = base.path().join(format!("complete.{codec}"));
    let muxer = if codec == "aac" { "adts" } else { codec };
    assert!(std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(&raw)
        .args(["-map", "0:a", "-c", "copy", "-f", muxer])
        .arg(&elementary)
        .status()
        .expect("extract complete packets")
        .success());
    assert!(std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(&raw)
        .arg("-i")
        .arg(&elementary)
        .args(["-t", "8", "-i"])
        .arg(&authored)
        .args(["-map", "0:v"])
        .args(if two_tracks {
            vec!["-map", "1:a"]
        } else {
            vec![]
        })
        .args(["-map", "1:a", "-map", "2:s", "-c", "copy"])
        .args(if two_tracks {
            vec![
                "-c:a:0",
                "flac",
                "-metadata:s:a:1",
                "title=Verified companion",
            ]
        } else {
            vec![]
        })
        .arg(&source)
        .status()
        .expect("mux subtitle fixture")
        .success());
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let db = base.path().join("test.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&db).expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            file.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("attested source metadata");
    if sibling {
        record_same_program(&db, &file);
        assert_eq!(
            store
                .get_file(file_id)
                .await
                .expect("read measured file")
                .expect("measured file")
                .audio_equivalence
                .len(),
            1
        );
    }
    // The video encoder and the independent copy worker run together.
    // A small runner's automatic two-thread pool can admit only the
    // video. Use the split admission fixture's budget for both roles.
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
        .await
        .expect("video and soundtrack budget");
    let runtime = crate::test_runtime::for_finite_serving().await;
    let new_manager = |root: &str| {
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            base.path().join(root),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_copy_test_vod(crate::vodserve::VodServe::new_with_runtime(
            base.path().join(root).join("renditions"),
            Arc::clone(&store),
            runtime
                .as_ref()
                .map(crate::test_runtime::RealRuntime::handle),
        ));
        // The daemon's global playback budget over the renditions it serves.
        if let Some(runtime) = &runtime {
            manager
                .vod
                .register_playback_cache(&runtime.playback_budget(
                    Arc::clone(&store),
                    vec![base.path().join(root).join("renditions")],
                ));
        }
        manager
    };
    let manager = new_manager("manager");
    let mut req = SessionRequest {
        split_audio: true,
        subtitle_burn: Some(0),
        audio_index: selected,
        audio_claim: Some(plurx_core::playback::audio::canonical_producer_claim()),
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("qualification-vod".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        ..reopen_request(file_id, "encoded-manager", "unused", "unused")
    };

    let claim = req.audio_claim.as_mut().expect("canonical claim");
    if rate == 44100 {
        claim.sinks[0].sample_rates_hz.insert(0, 44100);
    }
    if codec != "aac" {
        claim.decoders.push(codec.into());
        let mut sink = claim.sinks[0].clone();
        sink.codec = codec.into();
        sink.max_channels = 6;
        claim.sinks.push(sink);
    }
    if sibling {
        for sink in &mut claim.sinks {
            sink.evidence = Some(plurx_core::playback::audio::AudioSinkEvidence {
                decode: true,
                ..Default::default()
            });
        }
    }
    assert!(claim.valid_snapshot());
    req.prepare_vod_copy_layout();
    let start = create_local_vod(&manager, &req, "test")
        .await
        .expect("create companion");
    let Some(VodCopyLayout::EncodedCompanionV1 {
        soundtrack,
        video_rendition_id,
        ..
    }) = &start.vod_copy_layout
    else {
        panic!(
            "expected a verified companion, got {:?} {:?}",
            start.vod_copy_layout, start.audio_delivery
        )
    };
    assert!(soundtrack.source_copy);
    assert_eq!(soundtrack.source_index, i64::from(two_tracks));
    // The issued layout has no other form, so its replay may use a start's
    // whole deadline to prove the track again.
    assert_eq!(
        crate::vodencode::source_audio_probe_window(start.vod_copy_layout.as_ref()),
        crate::media_sessions::START_DEADLINE
    );
    let facts = manager
        .vod
        .hls_facts(&start.session_id)
        .await
        .expect("attached child");
    let reserved = req.prepared_audio_delivery(&facts.file);
    assert!(
        facts.matches_prepared_audio(&serde_json::json!({"delivered_audio": reserved}).to_string())
    );
    assert!(!facts.matches_prepared_audio("{}"));
    let fallback = plurx_core::playback::audio::resolve_audio(
        facts.file.audio_streams.first(),
        &req.audio_claim.as_ref().expect("claim").profile(),
        plurx_core::playback::audio::AudioRoute::EncodedVod,
        0,
    );
    assert!(fallback.transcodes());
    assert!(!facts
        .matches_prepared_audio(&serde_json::json!({"delivered_audio": fallback}).to_string()));
    assert_eq!(
        start
            .audio_delivery
            .as_ref()
            .expect("verified audio")
            .source_index,
        sibling.then_some(1)
    );
    assert!(!start
        .audio_delivery
        .as_ref()
        .expect("published delivery")
        .transcodes());
    if !sibling {
        use plurx_core::playback::audio::{direct_play_audio, resolve_program_audio, AudioRoute};
        let source = file
            .audio_streams
            .iter()
            .find(|track| Some(track.index) == selected)
            .expect("selected track");
        let direct = direct_play_audio(Some(source));
        let published = start.audio_delivery.as_ref().expect("encoded delivery");
        let claim = req.audio_claim.as_ref().expect("current receiver");
        let identity = direct
            .presentation_identity_in(&file.audio_streams, selected)
            .expect("direct identity");
        assert!(published.same_bytes(&direct));
        assert_eq!(published.delivered_index(selected), selected);
        assert_eq!(
            published.presentation_identity_in(&file.audio_streams, selected),
            Some(identity)
        );
        // Ordinary muxed audio uses the progressive remux packager. Use
        // the production claim projection even when both resolve alike.
        for (name, route) in [
            ("progressive", AudioRoute::Progressive),
            ("muxed HLS", claim.muxed_copy_route()),
            ("split HLS", AudioRoute::SplitAudio),
            ("rolling HLS", AudioRoute::RollingHls),
        ] {
            let delivery = resolve_program_audio(
                &file.audio_streams,
                &file.audio_equivalence,
                Some(source),
                &claim.profile(),
                route,
                0,
            );
            assert!(
                published.same_bytes(&delivery),
                "{name}: {delivery:?} vs {published:?}"
            );
            assert_eq!(delivery.delivered_index(selected), selected, "{name}");
            assert_eq!(
                delivery.presentation_identity_in(&file.audio_streams, selected),
                Some(identity),
                "{name}"
            );
        }
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    let master = manager
        .vod_continuous_master_before(&start.session_id, deadline)
        .await
        .expect("master owner")
        .result
        .expect("master result")
        .expect("split master")
        .master_text()
        .expect("master text");
    assert!(master.contains(entry), "{master}");
    if codec != "aac" {
        assert!(master.contains("CHANNELS=\"6\""), "{master}");
    }
    assert!(master.contains(&format!("audio/{}/index.m3u8", soundtrack.rendition_id)));
    assert!(master.contains(&format!("video/{video_rendition_id}/index.m3u8")));
    let playlist = manager
        .vod_child_playlist_before(
            &start.session_id,
            "audio",
            &soundtrack.rendition_id,
            deadline,
        )
        .await
        .expect("playlist owner")
        .result
        .expect("playlist result")
        .expect("audio playlist");
    let playlist = String::from_utf8(playlist).expect("playlist UTF-8");
    assert!(playlist.contains(&format!("init/{}.mp4", soundtrack.init_id)));
    let mut reader = FragmentReader::new();
    let mut reference = Vec::new();
    let mut packets = Vec::new();
    let mut next = 0;
    for object in std::iter::once(format!("{}.mp4", soundtrack.init_id)).chain(
        playlist
            .lines()
            .filter(|l| l.ends_with(".m4s"))
            .map(|line| line.rsplit('/').next().expect("media object").to_owned()),
    ) {
        let request = crate::vodserve::ChildMediaRequest {
            role: "audio".into(),
            rendition: soundtrack.rendition_id.clone(),
            kind: if object.ends_with(".mp4") {
                "init"
            } else {
                "segment"
            }
            .into(),
            object,
        };
        let bytes = companion_object(&manager, &start.session_id, &request).await;
        reader.push(&bytes);
        reference.push((request, bytes));
        match reader
            .next_unit()
            .expect("parse media")
            .expect("one media unit")
        {
            Unit::Init(init) => assert_eq!(init.tracks[0].timescale, rate),
            Unit::Trailer => panic!("unexpected trailer"),
            Unit::Fragment(fragment) => {
                let track = &fragment.tracks[0];
                assert_eq!(track.base_decode_time, next);
                next += track.duration();
                for (_, packet) in fragment.samples_with_bytes(track.track_id) {
                    packets.extend_from_slice(packet.expect("packet payload"))
                }
            }
        }
    }
    assert_private_runway_fills(&manager, &start.session_id).await;
    manager.stop_session(&start.session_id, "test").await;
    let original = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(&source)
        .args([
            "-map",
            if two_tracks { "0:a:1" } else { "0:a:0" },
            "-c",
            "copy",
            "-f",
            "data",
            "pipe:1",
        ])
        .output()
        .expect("demux source");
    assert!(original.status.success() && !packets.is_empty());
    assert!(
        packets == original.stdout,
        "copied packet payloads must survive the encoded video path"
    );
    assert!(next.abs_diff(u64::from(rate) * 12) <= 2048);

    if !sibling {
        // Copy VOD needs the attested source index. Without one the normal
        // create path may switch to rolling playback before the first GET.
        let file = store
            .get_file(file_id)
            .await
            .expect("read source")
            .expect("attested file");
        let crate::fragindex::IndexOutcome::Built(index) = crate::fragindex::build(
            &file,
            plurx_core::transcode::CopyVideoOptions::new(
                crate::ffmpeg::has_dovi_rpu().await,
                false,
            ),
            base.path(),
            Duration::from_secs(30),
        )
        .await
        else {
            panic!("muxed parity requires an indexed AVC source");
        };
        store
            .put_fragment_index(file_id, &index)
            .await
            .expect("copy index");
        manager.vod.prepare_copied_audio_fixture(&file).await;
        let cold = (codec == "aac" && rate == 48_000).then(|| new_manager("muxed-cold"));
        if let Some(cold) = &cold {
            cold.vod.prepare_copied_audio_fixture(&file).await;
        }
        Box::pin(assert_muxed_audio_packets(
            &manager,
            cold,
            &req,
            &file,
            start.audio_delivery.as_ref().expect("published delivery"),
            &packets,
            &base.path().join("muxed.mp4"),
        ))
        .await;
        if codec == "eac3" {
            Box::pin(assert_split_copy_reports_eac3(&manager, &req)).await;
        }
    }

    // A fresh viewer on a warm cache still has to reproduce the same
    // sealed objects. A changed init must not silently select paired AAC.
    let mut replay = req.clone();
    replay.request_id = Some("replay-native".into());
    replay.vod_copy_layout = start.vod_copy_layout.clone();
    if sibling {
        // Exercise the index fence in isolation with the actual sealed
        // layout. Vary the selected clock while holding programme proof
        // fixed in memory. Never publish these synthetic probe facts.
        let mut program = store
            .get_file(file_id)
            .await
            .expect("read measured file")
            .expect("measured file");
        let mut selected_track = program.audio_streams[1].clone();
        selected_track.index = 0;
        selected_track.sample_rate = Some(44100);
        program.audio_streams[0] = selected_track;
        assert_eq!(req.encoded_copy_index(&program), Some(1));
        assert_eq!(replay.encoded_copy_index(&program), Some(1));
        program.audio_streams[0].sample_rate = Some(48000);
        assert_eq!(req.encoded_copy_index(&program), Some(0));
        assert_eq!(replay.encoded_copy_index(&program), None);
    }
    let warm = Box::pin(create_local_vod(&manager, &replay, "warm"))
        .await
        .expect("warm recovery");
    assert_eq!(warm.vod_copy_layout, start.vod_copy_layout);
    assert_eq!(warm.audio_delivery, start.audio_delivery);
    assert_companion_seek(&manager, &warm.session_id, &reference).await;
    manager.stop_session(&warm.session_id, "warm").await;

    // Another producer has the same immutable source and store but no
    // process state or local cache. Its first media request skips the head.
    let cold = new_manager("cold");
    let mut seek = replay.clone();
    seek.request_id = Some("cold-seek".into());
    seek.start_seconds = 6.125;
    let resumed = Box::pin(create_local_vod(&cold, &seek, "cold"))
        .await
        .expect("recreate from sealed recipe on a fresh producer");
    assert_eq!(resumed.vod_copy_layout, start.vod_copy_layout);
    assert_eq!(resumed.audio_delivery, start.audio_delivery);
    assert_companion_seek(&cold, &resumed.session_id, &reference).await;
    cold.stop_session(&resumed.session_id, "cold").await;
    replay.request_id = Some("changed-native".into());
    if let Some(VodCopyLayout::EncodedCompanionV1 { soundtrack, .. }) = &mut replay.vod_copy_layout
    {
        soundtrack.init_id = "0".repeat(64);
    }
    assert!(Box::pin(create_local_vod(&manager, &replay, "changed"))
        .await
        .is_err());

    if sibling {
        rusqlite::Connection::open(&db).expect("open fixture")
            .execute(
                "UPDATE files SET probe_json=json_remove(probe_json,'$.plurx_audio_equivalence_v1') WHERE id=?1",
                [file_id]).expect("invalidate measurement");
        replay.vod_copy_layout = start.vod_copy_layout.clone();
        replay.request_id = Some("lost-proof".into());
        assert!(Box::pin(create_local_vod(&manager, &replay, "stale"))
            .await
            .is_err());
    }
    req.request_id = Some("canonical".into());
    if !sibling {
        req.audio_offset_ms = 100;
    }
    let fallback = Box::pin(create_local_vod(&manager, &req, "fallback"))
        .await
        .expect("canonical fallback");
    assert!(matches!(
        fallback.vod_copy_layout,
        Some(VodCopyLayout::EncodedSplitV1 { .. } | VodCopyLayout::EncodedMuxed)
    ));
    assert!(fallback
        .audio_delivery
        .as_ref()
        .expect("fallback delivery")
        .transcodes());
    assert!(manager
        .vod_child_playlist_before(
            &fallback.session_id,
            "audio",
            &soundtrack.rendition_id,
            Instant::now() + Duration::from_secs(10)
        )
        .await
        .is_none_or(|p| matches!(p.result, Ok(None))));
    manager.stop_session(&fallback.session_id, "fallback").await;

    if codec == "aac" {
        store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "2")
            .await
            .expect("small software pool");
        req.audio_offset_ms = 0;
        req.request_id = Some("small-pool".into());
        let small = Box::pin(create_local_vod(&manager, &req, "small"))
            .await
            .expect("the video still fits");
        assert!(matches!(
            small.vod_copy_layout,
            Some(VodCopyLayout::EncodedSplitV1 { .. } | VodCopyLayout::EncodedMuxed)
        ));
        assert!(small
            .audio_delivery
            .as_ref()
            .expect("small pool AAC")
            .transcodes());
        let paired = manager
            .vod
            .hls_facts(&small.session_id)
            .await
            .expect("paired attachment");
        let mut reservation = serde_json::json!({"delivered_audio":reserved});
        assert!(!paired.matches_prepared_audio(&reservation.to_string()));
        if rate == 48000 {
            reservation["prepared_paired_audio"] = serde_json::json!(small.audio_delivery);
            assert!(paired.matches_prepared_audio(&reservation.to_string()));
            assert!(facts.matches_prepared_audio(&reservation.to_string()));
        }
        manager.stop_session(&small.session_id, "small").await;
        req.vod_copy_layout = start.vod_copy_layout.clone();
        req.request_id = Some("small-pool-recovery".into());
        assert!(Box::pin(create_local_vod(&manager, &req, "small-replay"))
            .await
            .is_err());
    }
}

#[tokio::test]
async fn encoded_vod_manager_create_resolves_real_recipe_and_served_codecs() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            file.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("attested source metadata");
    let runtime = crate::test_runtime::for_finite_serving().await;
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_copy_test_vod(crate::vodserve::VodServe::new_with_runtime(
        base.path().join("manager").join("renditions"),
        Arc::clone(&store),
        runtime
            .as_ref()
            .map(crate::test_runtime::RealRuntime::handle),
    ));
    // The daemon's global playback budget over the renditions it serves.
    if let Some(runtime) = &runtime {
        manager.vod.register_playback_cache(
            &runtime.playback_budget(store, vec![base.path().join("manager").join("renditions")]),
        );
    }
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("qualification-vod".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        ..reopen_request(file_id, "encoded-manager", "unused", "unused")
    };
    let missing = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        file_id: i64::MAX,
        request_id: Some("qualification-vod-missing".into()),
        ..req.clone()
    };
    assert!(create_local_vod(&manager, &missing, "test").await.is_err());
    assert_eq!(
        manager.codec_qualification_encoder_count(Encoder::Software, OutputGrade::Sdr),
        0,
        "a VOD create that failed before reader attachment was counted"
    );
    assert_eq!(manager.codec_qualification_pipeline_count(Pipeline::Cpu), 0);
    let start = create_local_vod(&manager, &req, "test")
        .await
        .expect("public encoded create");
    assert_eq!(
        manager.codec_qualification_encoder_count(Encoder::Software, OutputGrade::Sdr),
        1,
        "one attached encoded-VOD reader must count once"
    );
    assert_eq!(manager.codec_qualification_pipeline_count(Pipeline::Cpu), 1);
    let replay = create_local_vod(&manager, &req, "test")
        .await
        .expect("idempotent encoded create");
    assert_eq!(replay.session_id, start.session_id);
    assert_eq!(replay.encoder, start.encoder);
    assert_eq!(replay.grade, start.grade);
    assert_eq!(replay.processed_dv_profile, start.processed_dv_profile);
    assert_eq!(
        manager.codec_qualification_encoder_count(Encoder::Software, OutputGrade::Sdr),
        1,
        "an idempotent VOD replay must not count a second start"
    );
    assert_eq!(manager.codec_qualification_pipeline_count(Pipeline::Cpu), 1);
    assert_eq!(start.target_height, 240);
    assert_eq!(start.kind, SessionKind::Transcode { height: 240 });
    assert_eq!(start.encoder, Encoder::Software.label());
    assert!(start.vod);
    let mut bytes = Vec::new();
    let mut init_len = None;
    for name in ["init.mp4", "seg00000.m4s"] {
        let response = manager
            .vod_segment(&start.session_id, name)
            .await
            .expect("VOD route");
        let mut ready = response
            .result
            .expect("materialized")
            .expect("planned resource");
        let object_bytes = ready
            .file
            .read_all_bounded(
                ready.len,
                Instant::now() + std::time::Duration::from_secs(30),
            )
            .await
            .expect("actual GET file");
        bytes.extend_from_slice(&object_bytes);
        if init_len.is_none() {
            init_len = Some(bytes.len());
        }
    }
    let served_init = {
        let mut reader = plurx_core::fmp4::FragmentReader::new();
        reader.push(&bytes[..init_len.expect("init served")]);
        match reader.next_unit() {
            Ok(Some(plurx_core::fmp4::Unit::Init(init))) => init,
            other => panic!("the served init.mp4 is one init unit: {other:?}"),
        }
    };
    let served_video = plurx_core::fmp4::avc_rfc6381_codec(&served_init)
        .expect("valid served AVC sample entry")
        .expect("the served init carries AVC");
    let output = base.path().join("manager-get.mp4");
    tokio::fs::write(&output, bytes)
        .await
        .expect("served bytes");
    let decoded = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-xerror", "-i"])
        .arg(output)
        .args(["-f", "null", "-"])
        .kill_on_drop(true)
        .output()
        .await
        .expect("decode actual GET");
    assert!(
        decoded.status.success(),
        "{}",
        String::from_utf8_lossy(&decoded.stderr)
    );
    let HlsPresentationResolution::Ready(context, file, _) = manager
        .hls_presentation_before(&start.session_id, Instant::now() + Duration::from_secs(5))
        .await
    else {
        panic!("frozen HLS presentation");
    };
    // No node-local SDR AVC experiment qualifies this manager (default caps,
    // and no qualification cell is 240p), so the frozen context defers the
    // profile and level to the init it serves: it names the bare sample
    // entry, which the HLS wrapper replaces with the served init's
    // `avc1.PPCCLL` (`http::hls` reads the same init object). The served
    // half is checked on the bytes this manager actually returned.
    assert_eq!(
        context.codecs.split(',').next(),
        Some("avc1"),
        "an unqualified SDR encode defers its AVC profile to the served init: {}",
        context.codecs
    );
    assert!(
        served_video.starts_with("avc1."),
        "the served init names its RFC 6381 AVC profile: {served_video}"
    );
    assert_eq!(file.height, Some(240));
    assert_eq!(file.hdr, None);
    assert_eq!(context.frame_rate, Some(24.0));
    manager.stop_session(&start.session_id, "test").await;

    let mut split = SessionRequest {
        playback_id: "encoded-manager-split".to_owned(),
        request_id: Some("qualification-vod-split".into()),
        split_audio: true,
        start_seconds: 3.0,
        ..req
    };
    split.prepare_vod_copy_layout();
    let timed = SessionRequest {
        request_id: Some("qualification-vod-split-deadline".into()),
        block_budget_secs: Some(0.000_001),
        ..split.clone()
    };
    let fallback = create_local_vod(&manager, &timed, "test")
        .await
        .expect("the split deadline still allows a muxed start");
    assert_eq!(
        fallback.vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::EncodedMuxed)
    );
    assert!(fallback.playlist_url.ends_with("/index.m3u8"));
    manager.stop_session(&fallback.session_id, "test").await;

    let start = create_local_vod(&manager, &split, "test")
        .await
        .expect("encoded split create");
    let Some(crate::transcode::VodCopyLayout::EncodedSplitV1 {
        video_rendition_id,
        video_init_id,
        soundtrack,
        ..
    }) = start.vod_copy_layout
    else {
        panic!("expected verified split, got {:?}", start.vod_copy_layout);
    };
    assert!(start.playlist_url.ends_with("/master.m3u8"));
    let deadline = Instant::now() + Duration::from_secs(30);
    let master = manager
        .vod_continuous_master_before(&start.session_id, deadline)
        .await
        .expect("VOD projection")
        .result
        .expect("verified manifest")
        .expect("split presentation")
        .master_text()
        .expect("rendered manifest");
    // One long-lived encoder writes this rendition, so nothing here proves
    // where its closed pictures fall.
    assert!(!master.contains("INDEPENDENT-SEGMENTS"), "{master}");
    assert!(master.contains(&format!("video/{video_rendition_id}/index.m3u8")));
    assert!(master.contains(&format!("audio/{}/index.m3u8", soundtrack.rendition_id)));
    for (role, rendition, init_id) in [
        ("video", video_rendition_id, video_init_id),
        ("audio", soundtrack.rendition_id, soundtrack.init_id),
    ] {
        let playlist = manager
            .vod_child_playlist_before(&start.session_id, role, &rendition, deadline)
            .await
            .expect("VOD child")
            .result
            .expect("child playlist")
            .expect("owned child");
        let playlist = String::from_utf8(playlist).expect("UTF-8 playlist");
        assert!(playlist.contains(&format!("init/{init_id}.mp4")));
        let mut reader = plurx_core::fmp4::FragmentReader::new();
        for (kind, object) in [
            ("init", format!("{init_id}.mp4")),
            ("segment", "0.m4s".into()),
        ] {
            let request = crate::vodserve::ChildMediaRequest {
                role: role.into(),
                rendition: rendition.clone(),
                kind: kind.into(),
                object,
            };
            let mut ready = manager
                .vod_child_segment_before(&start.session_id, &request, deadline)
                .await
                .expect("VOD child")
                .result
                .expect("projected object")
                .expect("authorized child");
            let body = ready
                .file
                .read_all_bounded(ready.len, deadline)
                .await
                .expect("served projection");
            reader.push(&body);
        }
        let Some(plurx_core::fmp4::Unit::Init(init)) = reader.next_unit().expect("child init")
        else {
            panic!("missing child init");
        };
        assert_eq!(init.tracks.len(), 1);
        assert_eq!(init.video().is_some(), role == "video");
        let Some(plurx_core::fmp4::Unit::Fragment(fragment)) =
            reader.next_unit().expect("child fragment")
        else {
            panic!("missing child segment");
        };
        assert_eq!(fragment.tracks.len(), 1);
        assert_eq!(fragment.tracks[0].track_id, init.tracks[0].id);
    }
    assert_private_runway_fills(&manager, &start.session_id).await;
    manager.stop_session(&start.session_id, "test").await;
}

/// Drive a really published attachment as a staged successor and prove that
/// its private runway can become ready.
async fn assert_private_runway_fills(manager: &TranscodeManager, session_id: &str) {
    let incarnation = "private-runway-test";
    let owner = manager
        .vod
        .hls_facts(session_id)
        .await
        .expect("published attachment")
        .response_owner;
    assert!(!owner.is_scalar_playlist(), "the soundtrack is separate");
    assert!(
        manager
            .vod
            .mark_prepared_incarnation_for_owner(session_id, &owner, incarnation, false)
            .await
    );
    let runway = crate::vodserve::PreparedVodRunway {
        serve: &manager.vod,
        session_id,
        incarnation,
        owner,
    };
    let filled = tokio::time::timeout(Duration::from_secs(30), async {
        while !runway.prepare(0..500).await {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(
        filled.is_ok(),
        "a published {} layout never became ready",
        runway.layout_name().await
    );
}

/// A catalog row that reports the derived E-AC-3 Atmos profile, read on a node
/// whose FFprobe does not report it, must still start an encoded session. The
/// comparator regression proves the verdict; this proves the session path that
/// turned the verdict into an HTTP 409 on the tablet.
///
/// The fixture carries real E-AC-3 audio rather than an edited JSON document,
/// because the whole class exists where one reporter derives a property from a
/// bitstream flag and another does not.
#[tokio::test]
async fn encoded_vod_manager_admits_a_reported_eac3_atmos_profile_the_node_omits() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let source = plurx_core::testfixtures::source_with_eac3_audio();

    let held = plurx_core::scan::probe::probe(&source)
        .await
        .expect("held source probe");
    let mut document: serde_json::Value =
        serde_json::from_str(held.raw_json.as_deref().expect("raw probe")).expect("probe JSON");
    {
        let stream = document["streams"]
            .as_array_mut()
            .expect("streams")
            .iter_mut()
            .find(|stream| stream["codec_name"] == "eac3")
            .expect("E-AC-3 stream");
        assert!(
            stream.get("profile").is_none(),
            "this FFprobe already derives the profile, so the fixture cannot pose as a legacy \
             report: {stream}"
        );
        stream["profile"] = serde_json::json!("Dolby Digital Plus + Dolby Atmos");
    }
    let reported = plurx_core::domain::ProbeResult {
        raw_json: Some(document.to_string()),
        ..held.clone()
    };
    let changed_channels = {
        let mut document: serde_json::Value =
            serde_json::from_str(held.raw_json.as_deref().expect("raw probe")).expect("probe JSON");
        let stream = document["streams"]
            .as_array_mut()
            .expect("streams")
            .iter_mut()
            .find(|stream| stream["codec_name"] == "eac3")
            .expect("E-AC-3 stream");
        stream["channels"] = serde_json::json!(8);
        plurx_core::domain::ProbeResult {
            raw_json: Some(document.to_string()),
            ..held.clone()
        }
    };

    let metadata = std::fs::metadata(&source).expect("source metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    for (probe, admitted) in [(reported, true), (changed_channels, false)] {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let file_id =
            seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
        let file = store
            .get_file(file_id)
            .await
            .expect("file")
            .expect("seeded");
        store
            .upsert_file(
                file.item_id,
                source.to_str().expect("path"),
                metadata.len() as i64,
                mtime,
                &probe,
            )
            .await
            .expect("stored catalog probe");
        let runtime = crate::test_runtime::for_finite_serving().await;
        let work = base.path().join(if admitted { "admit" } else { "refuse" });
        let manager = TranscodeManager::new(
            Arc::clone(&store),
            work.clone(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_copy_test_vod(crate::vodserve::VodServe::new_with_runtime(
            work.join("renditions"),
            Arc::clone(&store),
            runtime
                .as_ref()
                .map(crate::test_runtime::RealRuntime::handle),
        ));
        // The daemon's global playback budget over the renditions it serves.
        if let Some(runtime) = &runtime {
            manager.vod.register_playback_cache(
                &runtime.playback_budget(store, vec![work.join("renditions")]),
            );
        }
        let request = SessionRequest {
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            request_id: None,
            previous_session_id: None,
            reopen_reason: None,
            presentation: Presentation::Vod,
            automatic: false,
            start_seconds: 0.0,
            kind: SessionKind::Transcode { height: 240 },
            ..reopen_request(file_id, "eac3-atmos", "unused", "unused")
        };
        match (create_local_vod(&manager, &request, "test").await, admitted) {
            (Ok(start), true) => {
                assert_eq!(start.kind, SessionKind::Transcode { height: 240 });
                manager.stop_session(&start.session_id, "test").await;
            }
            (Err(error), true) => {
                panic!("a reporting-only profile difference must not refuse playback: {error}")
            }
            (Ok(_), false) => panic!("a changed channel count must still refuse playback"),
            (Err(error), false) => {
                assert!(error.contains("vod_source_rescan_required"), "{error}");
                // The refusal has to say what disagreed and what repairs it.
                // "rescan" was the old advice and could not work: the scanner
                // skips a file whose size and mtime are unchanged.
                assert!(error.contains("/channels"), "{error}");
                assert!(error.contains("reanalyze this item"), "{error}");
                assert!(!error.contains(source.to_str().expect("path")), "{error}");
            }
        }
    }
}

#[tokio::test]
async fn encoded_vod_manager_refuses_replaced_source_with_stale_probe() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("stale source fixture");
    let source = base.path().join("source.nut");
    let replacement = base.path().join("replacement.nut");
    for (path, geometry) in [(&source, "64x64"), (&replacement, "128x32")] {
        let output = tokio::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                &format!("color=c=black:s={geometry}:r=24"),
                "-t",
                "2",
                "-c:v",
                "rawvideo",
                "-pix_fmt",
                "rgb24",
                "-threads",
                "1",
                "-f",
                "nut",
            ])
            .arg(path)
            .kill_on_drop(true)
            .output()
            .await
            .expect("generate source");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let source_len = std::fs::metadata(&source).expect("source size").len();
    let replacement_len = std::fs::metadata(&replacement)
        .expect("replacement size")
        .len();
    if source_len != replacement_len {
        use std::io::Write;
        let (shorter, difference) = if source_len < replacement_len {
            (&source, replacement_len - source_len)
        } else {
            (&replacement, source_len - replacement_len)
        };
        std::fs::OpenOptions::new()
            .append(true)
            .open(shorter)
            .expect("shorter fixture")
            .write_all(&vec![0; difference as usize])
            .expect("equalize fixture length");
    }
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("original probe");
    let metadata = std::fs::metadata(&source).expect("original metadata");
    assert_eq!(
        metadata.len(),
        std::fs::metadata(&replacement)
            .expect("replacement metadata")
            .len(),
        "fixture must evade the scanner's size field"
    );
    let modified = metadata.modified().expect("original mtime");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            file.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            modified
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("stored original probe");
    std::fs::rename(replacement, &source).expect("replace source");
    std::fs::File::options()
        .write(true)
        .open(&source)
        .expect("replacement handle")
        .set_times(std::fs::FileTimes::new().set_modified(modified))
        .expect("preserve scanner mtime");

    let manager = TranscodeManager::new(
        store,
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let request = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: None,
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 32 },
        ..reopen_request(file_id, "stale-probe", "unused", "unused")
    };
    let error = match create_local_vod(&manager, &request, "test").await {
        Ok(_) => panic!("stale scan facts must not create a recipe"),
        Err(error) => error,
    };
    assert!(error.contains("vod_source_rescan_required"), "{error}");
    assert!(manager.vod.session_ids().await.is_empty());
}

/// A stored track that is `empty` means there is nothing to burn: the session
/// start builds its pipeline without the subtitle overlay, and the recipe is
/// the one a session that never asked for a burn gets. With no store the same
/// request reads the source and burns, which is the control.
#[cfg(unix)]
#[tokio::test]
async fn an_empty_stored_track_starts_an_encoded_session_without_the_overlay() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let video = plurx_core::testfixtures::source("h264");
    let authored = base.path().join("authored.sup");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/mkpgs");
    let status = std::process::Command::new(script)
        .args(["1920", "1080"])
        .arg(&authored)
        .output()
        .expect("author the PGS track");
    assert!(status.status.success());
    let source = base.path().join("with-pgs.mkv");
    let muxed = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(&video)
        .args(["-itsoffset", "1", "-i"])
        .arg(&authored)
        .args(["-map", "0", "-map", "1:s:0", "-c", "copy"])
        .arg(&source)
        .output()
        .expect("mux the fixture");
    assert!(
        muxed.status.success(),
        "{}",
        String::from_utf8_lossy(&muxed.stderr)
    );
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            crate::fragment_index_cluster::source_stamp(&metadata).mtime,
            &probe,
        )
        .await
        .expect("attested source metadata");
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("attested");
    assert!(
        file.subtitle_streams
            .first()
            .is_some_and(|stream| plurx_core::tracks::is_bitmap_subtitle(&stream.codec)),
        "the fixture carries a PGS track: {:?}",
        file.subtitle_streams
    );
    let manager = TranscodeManager::new(
        store,
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("stored-empty-burn".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        subtitle_burn: Some(0),
        ..reopen_request(file_id, "stored-empty", "unused", "unused")
    };

    // First, while the burn cache is cold: a published sidecar is served as
    // it always was, so the store is only asked when there is a read to save.
    let root = crate::subtitle_source::store_root(manager.runtime_cache_dir());
    let dir = crate::subtitle_source::testing::write_manifest(
        &root,
        file_id,
        crate::subtitle_source::testing::stamp_of(&source),
        vec![crate::subtitle_source::testing::settled(
            0,
            crate::subtitle_source::Verdict::Empty,
        )],
    );
    let bare = manager
        .prepare_vod_encoding(&req, &file)
        .await
        .expect("an empty track starts")
        .expect("still an encoded recipe");
    assert!(bare.options.subtitle_burn.is_none(), "nothing is burned");
    assert!(bare.options.subtitle_file.is_none());
    assert!(bare.subtitle.is_none() && bare.subtitle_digest.is_none());
    let bare_args = bare.args(&file, 0.0, 2.0);
    assert!(
        !bare_args
            .iter()
            .any(|arg| arg == "/dev/fd/5" || arg.contains("overlay")),
        "no subtitle input and no overlay filter: {bare_args:?}"
    );
    let plain = manager
        .prepare_vod_encoding(
            &SessionRequest {
                dv_processing_destination: None,
                retain_output: None,
                dv_refit_digest: None,
                continuous_media: None,
                quality_catalog: None,
                candidate_context: None,
                accepted_processed_ask: None,
                hdr10plus_known_peak: false,
                vod_only: false,
                passive_vod: false,
                finite_bitrate_limit_bps: None,
                request_id: Some("stored-empty-plain".into()),
                subtitle_burn: None,
                ..req.clone()
            },
            &file,
        )
        .await
        .expect("a plain start")
        .expect("an encoded recipe");
    assert_eq!(
        bare_args,
        plain.args(&file, 0.0, 2.0),
        "nothing to burn is exactly a session without a burn"
    );

    // The control: the store taken away, the same request burns.
    std::fs::remove_dir_all(&dir).expect("empty the store");
    // Every child this start waits on runs at the realtime class (plan P-02
    // §3.2.2, review of #518 finding 1): the held source probe under its
    // five-second bound, and the burn extraction it joins for
    // `SIDECAR_JOIN_BUDGET`.
    let spawns_of = crate::process_control::priority::spawns_of;
    let realtime_burn =
        crate::process_control::ChildWork::realtime("burned-subtitle track extraction");
    let held_before = spawns_of(super::VOD_START_HELD_PROBE);
    let burn_before = spawns_of(realtime_burn);
    assert_eq!(
        super::VOD_START_HELD_PROBE.class,
        crate::process_control::ChildClass::Realtime
    );
    let burned = manager
        .prepare_vod_encoding(
            &SessionRequest {
                dv_processing_destination: None,
                retain_output: None,
                dv_refit_digest: None,
                continuous_media: None,
                quality_catalog: None,
                candidate_context: None,
                accepted_processed_ask: None,
                hdr10plus_known_peak: false,
                vod_only: false,
                passive_vod: false,
                finite_bitrate_limit_bps: None,
                request_id: Some("stored-empty-control".into()),
                ..req.clone()
            },
            &file,
        )
        .await
        .expect("the control burns")
        .expect("an encoded recipe");
    assert!(burned.options.subtitle_burn.is_some());
    assert!(burned.subtitle.is_some());
    assert!(
        spawns_of(super::VOD_START_HELD_PROBE) > held_before,
        "the start's held source probe was not started at the realtime class"
    );
    assert!(
        spawns_of(realtime_burn) > burn_before,
        "the burn extraction the start joined was not started at the realtime class"
    );
    let burned_args = burned.args(&file, 0.0, 2.0);
    assert!(
        burned_args.iter().any(|arg| arg == "/dev/fd/5"),
        "the control reads its sidecar: {burned_args:?}"
    );
    assert!(
        burned_args.iter().any(|arg| arg.contains("overlay")),
        "and overlays it: {burned_args:?}"
    );
}

/// The burn sidecar is fetched only after the encoder and grade are chosen,
/// because that choice can refuse the source outright. A refusal must be
/// immediate and final — not a detached full-source extraction answered
/// "pending" for as long as it takes, followed by the same refusal. Here the
/// source is labelled Dolby Vision with no profile, which encoder selection
/// refuses; the subtitle cache must still be untouched afterwards.
#[cfg(unix)]
#[tokio::test]
async fn a_source_encoder_selection_refuses_is_refused_before_any_burn_extraction() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let video = plurx_core::testfixtures::source("h264");
    let authored = base.path().join("authored.sup");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../scripts/mkpgs");
    let status = std::process::Command::new(script)
        .args(["1920", "1080"])
        .arg(&authored)
        .output()
        .expect("author the PGS track");
    assert!(status.status.success());
    let source = base.path().join("with-pgs.mkv");
    let muxed = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y", "-i"])
        .arg(&video)
        .args(["-itsoffset", "1", "-i"])
        .arg(&authored)
        .args(["-map", "0", "-map", "1:s:0", "-c", "copy"])
        .arg(&source)
        .output()
        .expect("mux the fixture");
    assert!(
        muxed.status.success(),
        "{}",
        String::from_utf8_lossy(&muxed.stderr)
    );
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            crate::fragment_index_cluster::source_stamp(&metadata).mtime,
            &probe,
        )
        .await
        .expect("attested source metadata");
    let mut file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("attested");
    // What encoder selection refuses: Dolby Vision whose profile is unknown.
    file.hdr = Some("dolby_vision".into());
    file.hdr_format = None;
    file.dolby_vision = Default::default();
    let manager = TranscodeManager::new(
        store,
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("refused-before-burn".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        subtitle_burn: Some(0),
        ..reopen_request(file_id, "refused-before-burn", "unused", "unused")
    };
    let refusal = match manager.prepare_vod_encoding(&req, &file).await {
        Err(refusal) => refusal,
        Ok(_) => panic!("encoder selection refuses an unknown Dolby Vision profile"),
    };
    assert!(refusal.contains("Dolby Vision"), "{refusal}");
    // Had the fetch run first, the fixture's tiny track would have been
    // extracted and published inside the call, before the refusal returned.
    let cache = manager.subtitle_cache_dir();
    let touched = std::fs::read_dir(cache)
        .map(|entries| entries.count())
        .unwrap_or(0);
    assert_eq!(
        touched,
        0,
        "a refused start must not have started a burn extraction in {}",
        cache.display()
    );
}

/// A Profile 5 VOD start waits on the per-source Dolby Vision pixel proof
/// (two FFmpeg probes, 30 s each, whose answer is memoized), so the proof runs
/// at the realtime class; the same proof asked for by an offline package,
/// which nobody watches start, runs at the background class (plan P-02
/// §3.2.2, review of #518 finding 1). The fixture is not Dolby Vision, so the
/// proof fails and the start is refused; the class is read from the spawns.
#[cfg(unix)]
#[tokio::test]
async fn the_profile5_pixel_proof_takes_the_class_of_the_caller_waiting_on_it() {
    use crate::process_control::{priority::spawns_of, ChildClass, ChildWork};
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            crate::fragment_index_cluster::source_stamp(&metadata).mtime,
            &probe,
        )
        .await
        .expect("attested source metadata");
    let mut file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("attested");
    file.hdr = Some("dolby_vision".into());
    file.hdr_format = Some("Dolby Vision · Profile 5".into());
    file.dolby_vision = plurx_core::domain::DolbyVisionFacts {
        profile: Some(5),
        ..Default::default()
    };

    let realtime = ChildWork::realtime("Dolby Vision pixel probe");
    let background = ChildWork::background("Dolby Vision pixel probe");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("start"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_source_identity("node".into(), uuid::Uuid::new_v4())
    .with_dovi_reshape(true);
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("profile5-proof-class".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        subtitle_burn: None,
        ..reopen_request(file_id, "profile5-proof-class", "unused", "unused")
    };
    let before = spawns_of(realtime);
    let refusal = match manager.prepare_vod_encoding(&req, &file).await {
        Err(refusal) => refusal,
        Ok(_) => panic!("a source that is not Dolby Vision cannot prove the Profile 5 renderer"),
    };
    assert!(refusal.contains("Dolby Vision"), "{refusal}");
    assert!(
        spawns_of(realtime) >= before + 2,
        "the start's pixel proof did not run at the realtime class"
    );
    assert_eq!(realtime.class, ChildClass::Realtime);

    let offline = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("offline"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_cache(
        base.path().join("offline-cache"),
        crate::ffmpeg::ffmpeg_build().await,
        "node".into(),
    )
    .with_source_identity("node".into(), uuid::Uuid::new_v4())
    .with_dovi_reshape(true);
    let before = spawns_of(background);
    let captured = offline
        .effective_rate_control_for_new_offline_package(&file, 1080, false)
        .await
        .expect("queue configuration is an advisory, source-free capture");
    assert_eq!(
        spawns_of(background),
        before,
        "enqueue must not start a source proof"
    );
    use plurx_core::domain::{NewOfflinePackage, OfflineCreateOutcome};
    let user = store
        .create_user("offline-proof-owner", "hash", true)
        .await
        .expect("offline user");
    let package = NewOfflinePackage {
        audio_recipe: None,
        id: "2079fce0-e3b6-4ed1-a2cd-aa2b7f1025af".into(),
        request_id: "owned-background-pixel-proof-request".into(),
        user_id: user.id,
        file_id,
        node_id: "node".into(),
        source_path: file.path.to_string_lossy().into_owned(),
        source_size: file.size,
        source_mtime: file.mtime,
        effective_rate_control: captured.snapshot_value(),
        target_height: 1080,
        output_width: Some(1920),
        output_height: Some(1080),
        audio_index: None,
        audio_offset_ms: 0,
        subtitle_index: None,
        subtitle_language: None,
        subtitle_cache_identity: None,
        subtitle_mode: "none".into(),
        estimated_bytes: 1_000_000,
        reserved_bytes: 1_100_000,
        expires_at: crate::clock::clock_ms() / 1_000 + 600,
    };
    assert!(matches!(
        store
            .create_offline_package(&package, 10, 10_000_000, 20_000_000)
            .await
            .expect("queue package"),
        OfflineCreateOutcome::Created(_)
    ));
    let claimed = store
        .claim_next_offline_package("node")
        .await
        .expect("claim package")
        .expect("queued package");
    let spec = OfflineSpec {
        audio_delivery: None,
        target_height: 1080,
        audio_index: None,
        subtitle: OfflineSubtitle::None,
        effective_rate_control: captured,
    };
    let refused = offline
        .ensure_offline(
            &claimed,
            &file,
            &spec,
            Instant::now() + Duration::from_secs(60),
            &tokio_util::sync::CancellationToken::new(),
        )
        .await;
    assert!(
        refused.is_err()
            || matches!(
                &refused,
                Ok(OfflineProduceOutcome::Yielded("source_proof_pending"))
            ),
        "the non-Dolby fixture cannot produce a proved Dolby package"
    );
    assert!(
        spawns_of(background) >= before + 2,
        "the offline package's pixel proof did not run at the background class: {refused:?}"
    );
}

/// `Encoding`'s admission through its production constructor
/// (`TranscodeManager::prepare_vod_encoding`, TRANSCODE-DECOMPOSITION-PLAN
/// §5.9): the no-op hook is ready at once, so asking for a permit reads the
/// pool policy and admits. The race tests that pause this point
/// (`encoded_vod_held_capacity_keeps_cached_gets_open_and_rechecks_seek_after_reap`
/// and the `vod::tests` handoff tests) build their own encodings.
#[tokio::test]
async fn encoding_shipped_shape() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("attested source metadata");
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("attested");
    let manager = TranscodeManager::new(
        store,
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("encoding-shipped-shape".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        ..reopen_request(file_id, "encoding-shipped-shape", "unused", "unused")
    };
    let encoding = manager
        .prepare_vod_encoding(&req, &file)
        .await
        .expect("the production recipe freezes")
        .expect("a transcode freezes an encoding");
    let permit = tokio::time::timeout(Duration::from_secs(5), encoding.try_permit())
        .await
        .expect("the production hook does not hold admission")
        .expect("an idle pool admits the encoding");
    assert!(
        encoding.admissions.software_in_use() > 0,
        "the permit holds software capacity"
    );
    drop(permit);
    assert_eq!(encoding.admissions.software_in_use(), 0);
}

/// S-02: a frozen plan this node's software budget can never admit is
/// refused at create, typed, instead of parking a viewer on the 30 s
/// materialize deadline for a permit no release can grant.
#[tokio::test]
async fn an_encode_the_software_budget_can_never_admit_is_refused_at_create() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("manager fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("attested source metadata");
    // No software encoder budget at all: every software encode needs at
    // least one thread, so no release can ever admit one.
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "0")
        .await
        .expect("software budget");
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("attested");
    let manager = TranscodeManager::new(
        store,
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("unadmittable-encode".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        ..reopen_request(file_id, "unadmittable-encode", "unused", "unused")
    };
    let refused = manager
        .prepare_vod_encoding(&req, &file)
        .await
        .expect_err("an unadmittable plan is refused before any rendition exists");
    let (code, reason) = crate::transcode::vod_refusal(&refused).expect("typed VOD refusal");
    assert_eq!(code, "vod_transcode_unavailable", "{refused}");
    assert!(reason.contains("software encoder budget is 0"), "{reason}");
    // The public create answers that refusal the way it answers every
    // `vod_transcode_unavailable`: a VOD-only request is refused typed, and an
    // ordinary one is served by the retained live engine at once. Neither
    // parks a VOD rendition on a permit that can never be granted.
    let vod_only = SessionRequest {
        vod_only: true,
        request_id: Some("unadmittable-encode-vod-only".into()),
        ..req.clone()
    };
    let Err(refused) = create_local_vod(&manager, &vod_only, "test").await else {
        panic!("a VOD-only create cannot fall back");
    };
    assert_eq!(
        crate::transcode::vod_refusal(&refused).map(|(code, _)| code),
        Some("vod_transcode_unavailable"),
        "{refused}"
    );
    assert!(manager.vod.session_ids().await.is_empty());
    let recovered = create_local_vod(&manager, &req, "test")
        .await
        .expect("an ordinary create uses the live-HLS recovery");
    assert!(!recovered.vod, "no VOD session was parked");
    assert!(manager.vod.session_ids().await.is_empty());
    manager.stop_session(&recovered.session_id, "test").await;
}

#[tokio::test]
async fn continuous_worker_roles_resolve_video_only_and_one_cpu_soundtrack() {
    // An unoptimized test frame keeps a stack slot for every future it awaits.
    // Build each production entry point in its own short frame and await it
    // boxed, so this walk of every role fits the default 2 MiB test stack.
    type Boxed<'a, T> =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<T, String>> + 'a>>;
    fn create<'a>(
        manager: &'a TranscodeManager,
        request: &'a SessionRequest,
    ) -> Boxed<'a, StartInfo> {
        Box::pin(create_local_vod(manager, request, "test"))
    }
    fn prepare<'a>(
        manager: &'a TranscodeManager,
        request: &'a SessionRequest,
        file: &'a plurx_core::domain::MediaFile,
    ) -> Boxed<'a, Option<Arc<crate::vodencode::Encoding>>> {
        Box::pin(manager.prepare_vod_encoding(request, file))
    }
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("continuous worker fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("source probe");
    let metadata = std::fs::metadata(&source).expect("metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(
        &store,
        source.to_str().expect("fixture path"),
        probe.clone(),
    )
    .await;
    store
        .upsert_file(
            store
                .get_file(file_id)
                .await
                .expect("read file")
                .expect("seeded file")
                .item_id,
            source.to_str().expect("fixture path"),
            metadata.len() as i64,
            metadata
                .modified()
                .expect("fixture mtime")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("unix mtime")
                .as_secs() as i64,
            &probe,
        )
        .await
        .expect("attested file");
    let file = store
        .get_file(file_id)
        .await
        .expect("read file")
        .expect("seeded file");
    // Admission compares each frozen role with the node budget, which
    // otherwise derives from this host's available parallelism: a 3-CPU unit
    // runner derives 2, under the soundtrack's frozen 3-thread floor. Pin a
    // budget that admits both roles so the walk proves role resolution only.
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
        .await
        .expect("software budget");
    // Production planning always has a cache identity and the startup-bound
    // FFprobe; normalized continuous geometry is refused without either.
    let decode_probe = crate::decode_facts::DecodeProbeIdentity::discover_fixture(
        &crate::ffmpeg::bound_ffprobe_bin(),
    )
    .await
    .expect("bound FFprobe identity");
    let runtime = crate::test_runtime::for_finite_serving().await;
    // `with_cache`'s layout, holding the runtime the daemon's manager holds.
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_cache_layout(
        base.path().join("cache"),
        base.path().join("runtime"),
        base.path().join("subs"),
        base.path().join("renditions"),
        "test-ffmpeg".into(),
        "test-node".into(),
        None,
        None,
        runtime
            .as_ref()
            .map(crate::test_runtime::RealRuntime::handle),
    )
    .with_decode_probe(Some(decode_probe));
    // The global playback budget `AppState` registers over these namespaces.
    if let Some(runtime) = &runtime {
        manager.vod.register_playback_cache(
            &runtime.playback_budget(
                store,
                ["cache", "runtime", "subs", "renditions", "manager"]
                    .into_iter()
                    .map(|namespace| base.path().join(namespace))
                    .collect(),
            ),
        );
    }
    let mut request = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: Some(Box::new(ContinuousMediaRequest {
            controlled: false,
            autonomous_companion: None,
            companion_catalog: None,
            family_descriptor: None,
            companion_context: None,
            version: 1,
            family_generation: uuid::Uuid::new_v4().to_string(),
            role: ContinuousMediaRole::Video,
        })),
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        request_id: Some(uuid::Uuid::new_v4().to_string()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        kind: SessionKind::Transcode { height: 240 },
        ..reopen_request(file_id, "continuous-worker", "unused", "unused")
    };
    let planning = manager
        .store
        .playback_planning_snapshot(file.id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning snapshot")
        .expect("source");
    // HLS create resolves the concrete soundtrack before it asks for the
    // catalog and carries that same index in the session request.
    request.audio_index =
        TranscodeManager::candidate_audio_from_snapshot(&planning, request.audio_index);
    // A browser declares an audio sink, so the catalog and HLS create both
    // carry an audio claim; the muxed catalog recipe includes its delivery.
    let caps = plurx_core::playback::DeviceCaps {
        v: 2,
        audio: vec!["aac".into()],
        audio_sinks: vec![plurx_core::playback::AudioSink {
            limits: None,
            evidence: None,
            codec: "aac".into(),
            max_channels: 2,
            passthrough: false,
            sample_rates_hz: vec![48_000],
        }],
        ..Default::default()
    };
    request.audio_claim =
        plurx_core::playback::audio::AudioClaim::from_caps(&caps).expect("valid audio sinks");
    assert!(request.audio_claim.is_some());
    let catalog = manager
        .quality_candidates_from_snapshot_progress(
            &planning,
            &caps,
            request.audio_index,
            0,
            None,
            Presentation::Vod,
            None,
            None,
            None,
        )
        .await;
    // A real create binds every selected row to the planning inputs it was
    // built from (`PlanningBinding`); the worker refuses an unbound row.
    let bound = |candidate: &plurx_core::playback::candidate::QualityCandidate| {
        let mut context = TranscodeManager::candidate_context(candidate);
        context.planning_binding =
            Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
        context
    };
    let candidate = catalog
        .iter()
        .find(|candidate| {
            candidate.normalized_geometry
                && candidate.grade == OutputGrade::Sdr
                && candidate.route == plurx_core::playback::candidate::CandidateRoute::Encode
        })
        .expect("normalized SDR catalog candidate");
    request.kind = SessionKind::Transcode {
        height: i64::from(candidate.target_height),
    };
    request.candidate_context = Some(Box::new(bound(candidate)));
    let video = prepare(&manager, &request, &file)
        .await
        .expect("video planning from catalog")
        .expect("video recipe");
    assert!(
        video.candidate_recipe.is_none(),
        "video-only work is not a muxed candidate speed proof"
    );
    assert!(!video.plan.options().input_has_audio);
    assert!(video.shared_audio.is_none());
    assert_eq!(
        video.plan.options().video_sample_envelope,
        plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50
    );
    let video_args = video.args(
        &file,
        0.0,
        file.duration_ms.expect("fixture duration") as f64 / 1000.0,
    );
    assert!(video_args.iter().any(|arg| arg == "-an"));
    assert!(!video_args.iter().any(|arg| arg == "aac"));
    request
        .continuous_media
        .as_mut()
        .expect("continuous role")
        .role = ContinuousMediaRole::SharedAudio;
    let audio = prepare(&manager, &request, &file)
        .await
        .expect("audio planning")
        .expect("audio recipe");
    assert!(audio.shared_audio.is_some());
    assert!(
        audio.candidate_recipe.is_none(),
        "shared AAC is not a muxed candidate speed proof"
    );
    assert!(!audio.resources().hardware_slot);
    assert_eq!(audio.resources().cpu_threads, 3);
    assert_eq!(
        audio
            .media_plan(file.duration_ms.expect("fixture duration"))
            .timescale,
        48_000
    );
    let audio_args = audio.args(
        &file,
        0.0,
        file.duration_ms.expect("fixture duration") as f64 / 1000.0,
    );
    assert!(audio_args.iter().any(|arg| arg == "-vn"));
    assert!(audio_args.iter().any(|arg| arg == "aac"));
    for encoding in [&video, &audio] {
        let plan = encoding.media_plan(file.duration_ms.expect("source duration"));
        let peak = encoding
            .continuous_peak_bps(&plan)
            .expect("container-inclusive ceiling");
        assert!(peak > 0);
        let sustained = encoding
            .continuous_sustained_bps()
            .expect("the rate a link must carry");
        assert!(
            sustained > 0 && sustained < peak,
            "a declared link rate never exceeds the publication ceiling"
        );
        for (index, entry) in plan.entries.iter().enumerate() {
            let bound = u64::try_from(
                u128::from(peak) * u128::from(entry.duration_ticks)
                    / (8 * u128::from(plan.timescale)),
            )
            .expect("entry bytes");
            assert_eq!(
                encoding.continuous_object_fits(&plan, index as u32, bound),
                Some(true)
            );
            assert_eq!(
                encoding.continuous_object_fits(&plan, index as u32, bound + 1),
                Some(false)
            );
        }
    }
    assert_eq!(
        video.continuous_sustained_bps(),
        Some(plurx_core::transcode::vbv_maxrate_bps(
            video.options.video_bitrate_kbps
        )),
        "video costs its VBV cap, as the catalog advertises the encode route"
    );
    assert_eq!(
        audio.continuous_sustained_bps(),
        Some(u64::from(audio.options.audio_bitrate_kbps) * 1000)
    );
    request
        .continuous_media
        .as_mut()
        .expect("continuous role")
        .role = ContinuousMediaRole::Video;
    request.candidate_context = None;
    let mut incumbent_request = request.clone();
    incumbent_request.continuous_media = None;
    incumbent_request.request_id = Some(uuid::Uuid::new_v4().to_string());
    let incumbent = create(&manager, &incumbent_request)
        .await
        .expect("healthy incumbent");
    manager
        .store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "3")
        .await
        .expect("audio-only capacity");
    // An oversized family may own an idle pool exclusively. Make this
    // refusal phase genuinely non-idle without changing the family budget.
    let unrelated_live = video
        .admissions
        .try_admit_software(3, 1, crate::admission::Priority::Live)
        .expect("unrelated live CPU credit");
    let refused = create(&manager, &request)
        .await
        .err()
        .expect("the whole video/audio group does not fit");
    assert!(refused.contains("vod_family_capacity"), "{refused}");
    assert!(
        manager
            .vod
            .playlist(&incumbent.session_id)
            .await
            .expect("incumbent remains registered")
            .result
            .is_ok(),
        "failed family admission must not run the legacy supersession sweep"
    );
    let companion = catalog
        .iter()
        .find(|row| {
            row.id != candidate.id
                && row.normalized_geometry
                && row.target_height != candidate.target_height
                && row.grade == OutputGrade::Sdr
                && row.route == plurx_core::playback::candidate::CandidateRoute::Encode
        })
        .expect("second canonical video recipe");
    // The capacity setting above is a planning input, so the family is
    // bound to the snapshot taken after it, as a real create would be.
    let planning = manager
        .store
        .playback_planning_snapshot(file.id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning snapshot")
        .expect("source");
    let bound = |candidate: &plurx_core::playback::candidate::QualityCandidate| {
        let mut context = TranscodeManager::candidate_context(candidate);
        context.planning_binding =
            Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
        context
    };
    let mut family = request.clone();
    family.request_id = Some(uuid::Uuid::new_v4().to_string());
    family.candidate_context = Some(Box::new(bound(candidate)));
    let media = family.continuous_media.as_mut().expect("family role");
    media.autonomous_companion = Some(companion.id);
    media.companion_catalog = Some(Box::new(companion.clone()));
    media.companion_context = Some(Box::new(ContinuousCompanionContext {
        height: i64::from(companion.target_height),
        candidate: bound(companion),
    }));
    let refused = create(&manager, &family)
        .await
        .err()
        .expect("three-role capacity denial");
    assert!(
        refused.contains("vod_family_capacity"),
        "both derived video and AAC roles validate before admission: {refused}"
    );
    assert!(manager
        .vod
        .playlist(&incumbent.session_id)
        .await
        .expect("incumbent survives family denial")
        .result
        .is_ok());
    drop(unrelated_live);
    manager
        .vod
        .end(&incumbent.session_id, crate::vodserve::Terminal::Deleted)
        .await;
    request
        .continuous_media
        .as_mut()
        .expect("continuous role")
        .version = 2;
    assert!(prepare(&manager, &request, &file).await.is_err());
}

#[tokio::test]
async fn service_vod_only_refuses_unindexed_copy_before_rolling_allocation() {
    use super::manager_create::SPLIT_PLANS;
    use plurx_core::store::{keys, SqliteStore};
    use std::cell::Cell;
    let base = crate::test_tempdir().expect("policy fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("probe");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(&store, source.to_str().expect("path"), probe).await;
    store
        .put_setting(keys::VOD_LIVE_RECOVERY, "true")
        .await
        .expect("recovery on");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let mut request = reopen_request(file_id, "service-policy", "unused", "unused");
    request.request_id = Some("service-vod-only".into());
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.presentation = Presentation::Vod;
    request.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    request.vod_only = true;
    let error = create_local_vod(&manager, &request, "test")
        .await
        .err()
        .expect("unindexed VOD refusal");
    assert_eq!(
        vod_refusal(&error).map(|(code, _)| code),
        Some("vod_index_pending"),
        "{error}"
    );

    let file = store
        .get_file(file_id)
        .await
        .expect("read fixture")
        .expect("catalogued source");
    for start_seconds in [0.0, 5.4] {
        let split = SessionRequest {
            start_seconds,
            split_audio: true,
            vod_copy_layout: Some(crate::transcode::VodCopyLayout::PendingV1),
            request_id: Some(format!("service-unindexed-split-{start_seconds}")),
            ..request.clone()
        };
        assert!(crate::transcode::split_copy_eligible(&split, &file));
        SPLIT_PLANS
            .scope(Cell::new(0), async {
                let error = create_local_vod(&manager, &split, "test")
                    .await
                    .err()
                    .expect("unindexed split VOD refusal");
                assert_eq!(
                    vod_refusal(&error).map(|(code, _)| code),
                    Some("vod_index_pending"),
                    "start at {start_seconds}s: {error}"
                );
                assert_eq!(
                    SPLIT_PLANS.with(Cell::get),
                    0,
                    "start at {start_seconds}s must resolve the missing index before soundtrack planning"
                );
            })
            .await;
    }

    assert!(
        manager.active_session_ids().await.is_empty(),
        "no rolling worker was allocated"
    );
    assert!(
        manager.vod.session_ids().await.is_empty(),
        "no VOD reader was attached"
    );
    assert!(
        manager.live_hls_recovery_enabled().await.expect("setting"),
        "service policy must not alter native recovery"
    );
    request.presentation = Presentation::Live;
    request.request_id = Some("service-forbidden-live".into());
    let error = create_local_vod(&manager, &request, "test")
        .await
        .err()
        .expect("explicit live also refused");
    assert_eq!(
        vod_refusal(&error).map(|(code, _)| code),
        Some("vod_source_unsupported")
    );
    assert!(manager.active_session_ids().await.is_empty());
}

/// The interval the dispatch revalidation does not cover (startup and
/// tone-map handoff §5.4, B-M2): the source is replaced after the worker's
/// VOD attempt has read it and refused (no index), and before the rolling
/// fallback starts. The fallback must start from the replaced row's facts.
/// On this legacy route the rolling start's own source read is the only
/// thing that sees the change, so a build that hands it the VOD attempt's
/// row fails here. (A candidate route re-validates its carried snapshot at
/// the fallback instead, and refuses a changed source.)
#[tokio::test]
async fn rolling_fallback_starts_from_a_source_replaced_after_the_vod_attempt() {
    use plurx_core::store::{keys, SqliteStore};
    use plurx_core::testfixtures::{ffmpeg, run};
    let base = crate::test_tempdir().expect("fallback fixture");
    let path = base.path().join("replaced.mkv");
    std::fs::copy(plurx_core::testfixtures::source("h264"), &path).expect("source copy");
    let path_text = path.to_str().expect("path").to_owned();
    let probe = plurx_core::scan::probe::probe(&path).await.expect("probe");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(&store, &path_text, probe).await;
    store
        .put_setting(keys::VOD_LIVE_RECOVERY, "true")
        .await
        .expect("recovery on");
    let before = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let mut request = reopen_request(file_id, "fallback-interval", "unused", "unused");
    request.request_id = Some("fallback-interval".into());
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.start_seconds = 0.0;
    request.presentation = Presentation::Vod;
    request.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let pause = manager
        .test_hooks()
        .vod_fallback_start
        .arm("before the rolling fallback start");
    let mut creating = {
        let manager = Arc::clone(&manager);
        let request = request.clone();
        tokio::spawn(async move { create_local_vod(&manager, &request, "test").await })
    };
    // A create that ends before the fallback (served as VOD, or refused
    // outright) never reaches the pause; say which instead of timing out.
    let held = tokio::select! {
        held = pause.reached() => held,
        ended = &mut creating => panic!(
            "the create ended before the rolling fallback: {:?}",
            ended.map(|result| result.map(|info| info.vod))
        ),
    };
    // The VOD attempt read the original row and refused for want of an
    // index. Replace the file on disk and rescan it, as the scanner would.
    let replacement = base.path().join("replacement.mkv");
    run(std::process::Command::new(ffmpeg())
        .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=320x180:rate=24:duration=6")
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:sample_rate=48000:duration=6",
        ])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac"])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-ac",
            "2",
            "-shortest",
            "-f",
            "matroska",
        ])
        .arg(&replacement));
    std::fs::rename(&replacement, &path).expect("replace the source");
    let metadata = std::fs::metadata(&path).expect("replaced metadata");
    let replaced_probe = plurx_core::scan::probe::probe(&path)
        .await
        .expect("replaced probe");
    store
        .upsert_file(
            before.item_id,
            &path_text,
            i64::try_from(metadata.len()).expect("size"),
            before.mtime + 60,
            &replaced_probe,
        )
        .await
        .expect("rescan");
    let after = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("rescanned");
    assert_ne!(
        after.size, before.size,
        "the replacement is a different file"
    );
    assert_ne!(after.duration_ms, before.duration_ms);
    assert_ne!(after.height, before.height);
    held.release();
    let started = creating
        .await
        .expect("create task")
        .expect("the index miss falls back to a rolling start");
    assert!(
        !started.vod,
        "the VOD attempt refused and the rolling engine served"
    );
    assert_eq!(
        started.duration_ms, after.duration_ms,
        "the rolling start took the replaced row's probe facts, not the ones the VOD attempt read"
    );
    assert_eq!(
        Some(started.target_height),
        after.height,
        "a copy reports the replaced source's own height"
    );
    assert!(manager.stop_session(&started.session_id, "test").await);
}

/// The same interval on a candidate route. Its rolling start reuses the
/// snapshot its plan was accepted from, so the fallback re-validates that
/// binding first: a source replaced after the VOD attempt refuses the
/// fallback as stale execution instead of starting it from the old facts.
#[tokio::test]
async fn a_candidate_rolling_fallback_refuses_a_source_replaced_after_the_vod_attempt() {
    use plurx_core::store::{keys, SqliteStore};
    use plurx_core::testfixtures::{ffmpeg, run};
    let base = crate::test_tempdir().expect("fallback fixture");
    let path = base.path().join("replaced.mkv");
    std::fs::copy(plurx_core::testfixtures::source("h264"), &path).expect("source copy");
    let path_text = path.to_str().expect("path").to_owned();
    let probe = plurx_core::scan::probe::probe(&path).await.expect("probe");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(&store, &path_text, probe).await;
    store
        .put_setting(keys::VOD_LIVE_RECOVERY, "true")
        .await
        .expect("recovery on");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let planning = store
        .playback_planning_snapshot(file_id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning")
        .expect("seeded");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
        "v": 2,
        "video": [{"codec": "h264", "decode": true, "present": ["sdr"]}],
        "audio": ["aac"],
        "transports": ["hls"]
    }))
    .expect("caps");
    let rows = manager
        .quality_candidates_from_snapshot_progress(
            &planning,
            &caps,
            None,
            0,
            None,
            Presentation::Vod,
            // The copy flags the request below carries, so the candidate's
            // recipe is the one its dispatch will rebuild.
            Some((false, false, false)),
            None,
            None,
        )
        .await;
    // The copy candidate (Remux for this h264 source), so the request is
    // the copy that has no VOD index and falls back.
    let copy = rows
        .iter()
        .find(|row| {
            matches!(
                row.route,
                plurx_core::playback::candidate::CandidateRoute::Remux
                    | plurx_core::playback::candidate::CandidateRoute::Original
            )
        })
        .unwrap_or_else(|| panic!("a copy candidate: {rows:?}"));
    let mut context = TranscodeManager::candidate_context(copy);
    // Bind the context to the exact copy recipe the dispatch rebuilds from
    // this source, executable and engine (the equality the VOD attempt
    // checks), so the attempt reaches its index refusal and falls back.
    let source = crate::fragment_index_cluster::open_source_fence(&planning.file, None)
        .await
        .expect("source fence");
    let executable = crate::ffmpeg::EncodedExecutable::capture()
        .await
        .expect("executable");
    let engine = crate::ffmpeg::EncodedEngine::capture(None)
        .await
        .expect("engine");
    let raster = (
        u32::try_from(planning.file.width.expect("width")).expect("width"),
        u32::try_from(planning.file.height.expect("height")).expect("height"),
    );
    context.recipe_digest = super::manager_candidates::copy_candidate_recipe_digest(
        &planning.file,
        None,
        0,
        None,
        (false, false, false),
        Some(source.object_version()),
        Some(&executable.digest),
        Some(&engine.digest),
        raster,
        None,
    );
    context.candidate_id =
        plurx_core::playback::candidate::CandidateId::for_recipe_digest(context.recipe_digest);
    context.canonical_caps = Some(caps);
    context.planning_binding = Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
    context.planning_snapshot = Some(Arc::new(planning.clone()));
    let mut request = reopen_request(file_id, "candidate-fallback", "unused", "unused");
    request.request_id = Some("candidate-fallback".into());
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.start_seconds = 0.0;
    request.presentation = Presentation::Vod;
    request.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    request.candidate_context = Some(Box::new(context));
    let pause = manager
        .test_hooks()
        .vod_fallback_start
        .arm("before the rolling fallback start");
    let mut creating = {
        let manager = Arc::clone(&manager);
        let request = request.clone();
        tokio::spawn(async move { create_local_vod(&manager, &request, "test").await })
    };
    let held = tokio::select! {
        held = pause.reached() => held,
        ended = &mut creating => panic!(
            "the create ended before the rolling fallback: {:?}",
            ended.map(|result| result.map(|info| info.vod))
        ),
    };
    let replacement = base.path().join("replacement.mkv");
    run(std::process::Command::new(ffmpeg())
        .args(["-y", "-v", "error", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=320x180:rate=24:duration=6")
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=330:sample_rate=48000:duration=6",
        ])
        .args(["-c:v", "libx264", "-preset", "ultrafast", "-c:a", "aac"])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-ac",
            "2",
            "-shortest",
            "-f",
            "matroska",
        ])
        .arg(&replacement));
    std::fs::rename(&replacement, &path).expect("replace the source");
    let metadata = std::fs::metadata(&path).expect("replaced metadata");
    let replaced_probe = plurx_core::scan::probe::probe(&path)
        .await
        .expect("replaced probe");
    store
        .upsert_file(
            planning.file.item_id,
            &path_text,
            i64::try_from(metadata.len()).expect("size"),
            planning.file.mtime + 60,
            &replaced_probe,
        )
        .await
        .expect("rescan");
    held.release();
    let error = creating
        .await
        .expect("create task")
        .err()
        .expect("a changed source refuses the fallback");
    assert!(
        error.contains("candidate source or settings changed"),
        "the fallback refused as stale execution: {error}"
    );
    assert!(
        manager.active_session_ids().await.is_empty(),
        "no rolling producer started from the old facts"
    );
}

/// A processed Auto candidate is an enhancement of the ordinary request the
/// create already resolved. A create holds no prepared processing graph since
/// processed Dolby Vision became an upgrade after the first frame, so it
/// serves that ordinary request and says why, on both engines the create may
/// end on; only a processed candidate the client named itself is refused, and
/// the rolling engine refuses one whatever path hands it over.
#[tokio::test]
async fn a_processed_auto_candidate_that_cannot_be_consumed_degrades_to_its_ordinary_request() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    use plurx_core::store::{keys, SqliteStore};
    let base = crate::test_tempdir().expect("degrade fixture");
    let path = base.path().join("ordinary.mkv");
    std::fs::copy(plurx_core::testfixtures::source("h264"), &path).expect("source copy");
    let path_text = path.to_str().expect("path").to_owned();
    let probe = plurx_core::scan::probe::probe(&path).await.expect("probe");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id = seed_file_with_probe_at(&store, &path_text, probe).await;
    store
        .put_setting(keys::VOD_LIVE_RECOVERY, "true")
        .await
        .expect("recovery on");
    let manager = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let planning = store
        .playback_planning_snapshot(file_id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
        .expect("planning")
        .expect("seeded");
    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
        "v": 2,
        "video": [{"codec": "h264", "decode": true, "present": ["sdr"]}],
        "audio": ["aac"],
        "transports": ["hls"]
    }))
    .expect("caps");
    let rows = manager
        .quality_candidates_from_snapshot_progress(
            &planning,
            &caps,
            None,
            0,
            None,
            Presentation::Vod,
            Some((false, false, false)),
            None,
            None,
        )
        .await;
    let copy = rows
        .iter()
        .find(|row| matches!(row.route, CandidateRoute::Remux | CandidateRoute::Original))
        .unwrap_or_else(|| panic!("a copy candidate: {rows:?}"));
    // The ordinary request: the bound copy candidate, exactly as the
    // candidate fallback test above dispatches it.
    let mut ordinary_context = TranscodeManager::candidate_context(copy);
    let source = crate::fragment_index_cluster::open_source_fence(&planning.file, None)
        .await
        .expect("source fence");
    let executable = crate::ffmpeg::EncodedExecutable::capture()
        .await
        .expect("executable");
    let engine = crate::ffmpeg::EncodedEngine::capture(None)
        .await
        .expect("engine");
    let raster = (
        u32::try_from(planning.file.width.expect("width")).expect("width"),
        u32::try_from(planning.file.height.expect("height")).expect("height"),
    );
    ordinary_context.recipe_digest = super::manager_candidates::copy_candidate_recipe_digest(
        &planning.file,
        None,
        0,
        None,
        (false, false, false),
        Some(source.object_version()),
        Some(&executable.digest),
        Some(&engine.digest),
        raster,
        None,
    );
    ordinary_context.candidate_id = CandidateId::for_recipe_digest(ordinary_context.recipe_digest);
    ordinary_context.canonical_caps = Some(caps.clone());
    ordinary_context.planning_binding =
        Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
    ordinary_context.planning_snapshot = Some(Arc::new(planning.clone()));
    let mut ordinary = reopen_request(file_id, "processed-degrade", "unused", "unused");
    ordinary.request_id = Some("processed-degrade".into());
    ordinary.previous_session_id = None;
    ordinary.reopen_reason = None;
    ordinary.start_seconds = 0.0;
    ordinary.automatic = true;
    ordinary.presentation = Presentation::Vod;
    ordinary.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    ordinary.candidate_context = Some(Box::new(ordinary_context));
    // The processed trial qualification would hand on: a Transcode HDR10
    // request bound to a processed candidate, carrying the ordinary request
    // it enhances but no prepared graph to consume.
    let processed_candidate = QualityCandidate {
        id: CandidateId::for_recipe_digest([7; 32]),
        recipe_digest: [7; 32],
        route: CandidateRoute::Encode,
        planned_codec: Some("hevc".into()),
        processed_dv: true,
        normalized_geometry: false,
        width: raster.0,
        height: raster.1,
        target_height: raster.1,
        average_bps: Some(4_000_000),
        peak_bps: Some(6_000_000),
        grade: OutputGrade::Hdr10,
        decoder_compatible: true,
        complete_cache: false,
        sustainable: true,
    };
    let mut processed_context = TranscodeManager::candidate_context(&processed_candidate);
    processed_context.canonical_caps = Some(caps);
    processed_context.planning_binding =
        Some(crate::media_pool::PlanningBinding::from_snapshot(&planning));
    processed_context.planning_snapshot = Some(Arc::new(planning.clone()));
    processed_context.owner_node_id = manager.cache_location().map(|(_, node)| node.to_owned());
    processed_context.ordinary_request = Some(Box::new(ordinary.clone()));
    let mut processed = ordinary.clone();
    processed.kind = SessionKind::Transcode {
        height: i64::from(raster.1),
    };
    processed.hdr10 = true;
    processed.dv_processing_destination =
        Some(plurx_core::transcode::dv_processing::DvDestination::Profile81);
    processed.candidate_context = Some(Box::new(processed_context.clone()));

    // The rolling engine never serves a processed candidate, whoever hands
    // it one: the same refusal the catalog restore path gives.
    let refused = manager
        .rolling_start_inputs(file_id, Some(&processed_context), None)
        .await
        .err()
        .expect("the rolling engine refuses a processed candidate context");
    assert_eq!(
        vod_refusal(&refused).map(|(code, _)| code),
        Some("candidate_recipe_unavailable"),
        "{refused}"
    );

    // Dispatch: the VOD attempt cannot consume the processed graph and
    // degrades to the ordinary copy, which has no index and falls back to
    // the rolling engine; that engine degrades the same way. The viewer gets
    // the ordinary start, with the reason, instead of a terminal refusal.
    let started = create_local_vod(&manager, &processed, "test")
        .await
        .expect("the ordinary request the processed candidate enhanced is served");
    assert!(
        !started.vod,
        "the copy has no VOD index; the rolling engine served it"
    );
    assert!(
        matches!(started.kind, SessionKind::Copy { .. }),
        "the ordinary copy, not the processed transcode: {:?}",
        started.kind
    );
    assert_eq!(started.grade, OutputGrade::Sdr);
    assert_eq!(
        started.degraded_processing.as_deref(),
        Some("the rolling engine cannot serve a processed candidate")
    );
    assert!(manager.stop_session(&started.session_id, "test").await);

    // A client that named the processed candidate itself has no ordinary
    // request to fall back to and is refused, as before.
    let mut named = processed.clone();
    named.request_id = Some("processed-named".into());
    named
        .candidate_context
        .as_mut()
        .expect("processed context")
        .ordinary_request = None;
    let error = create_local_vod(&manager, &named, "test")
        .await
        .err()
        .expect("a client-named processed candidate without its graph is refused");
    assert_eq!(
        vod_refusal(&error).map(|(code, _)| code),
        Some("candidate_recipe_unavailable"),
        "{error}"
    );
    assert!(
        manager.active_session_ids().await.is_empty(),
        "no engine served the refused processed candidate"
    );
}

#[tokio::test]
async fn finite_vod_bitrate_ceiling_is_shared_by_native_recipe_and_worker_identity() {
    let store: Arc<dyn Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    let id = seed_file_with_probe_at(
        &store,
        "/finite-budget-fixture.mp4",
        plurx_core::domain::ProbeResult {
            audio_streams: vec![plurx_core::domain::AudioStream {
                stream_id: None,
                sample_entry: None,
                commentary: false,
                descriptions: false,
                profile: None,
                index: 0,
                codec: "aac".into(),
                channel_layout: None,
                channels: Some(2),
                sample_rate: Some(48_000),
                language: None,
                title: None,
                default: true,
            }],
            ..Default::default()
        },
    )
    .await;
    let file = store.get_file(id).await.expect("file").expect("source");
    let mut request = reopen_request(id, "finite-player", "unused", "unused");
    request.kind = SessionKind::Transcode { height: 720 };
    request.previous_session_id = None;
    request.reopen_reason = None;
    request.request_id = Some("finite-attempt".into());
    request.presentation = Presentation::Vod;
    let mut options = plurx_core::transcode::TranscodeOptions::default();
    let native_rate = options.video_bitrate_kbps;
    super::manager_create::constrain_finite_vod_rate(&request, &file, &mut options)
        .expect("native unchanged");
    assert_eq!(options.video_bitrate_kbps, native_rate);
    let native_fingerprint = request.durable_intent_fingerprint(
        &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
    );
    request.finite_bitrate_limit_bps = Some(750_000);
    assert!(
        super::manager_create::constrain_finite_vod_rate(&request, &file, &mut options).is_err()
    );
    assert_eq!(options.video_bitrate_kbps, native_rate);
    request.vod_only = true;
    request.passive_vod = true;
    super::manager_create::constrain_finite_vod_rate(&request, &file, &mut options)
        .expect("bounded native recipe");
    assert!(
        u64::from(options.video_bitrate_kbps) * 1500 + u64::from(options.audio_bitrate_kbps) * 1000
            <= 750_000
    );
    assert_ne!(
        native_fingerprint,
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
        )
    );
    let round_trip: SessionRequest =
        serde_json::from_str(&serde_json::to_string(&request).expect("worker serialization"))
            .expect("worker request");
    assert_eq!(round_trip.finite_bitrate_limit_bps, Some(750_000));
    assert_eq!(
        round_trip.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
        ),
        request.durable_intent_fingerprint(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 }
        )
    );
    assert!(crate::media_sessions::worker_session_request_is_valid(
        &round_trip
    ));
    request.finite_bitrate_limit_bps = Some(64_000);
    let error = super::manager_create::constrain_finite_vod_rate(&request, &file, &mut options)
        .expect_err("audio alone exceeds this ceiling");
    assert_eq!(
        vod_refusal(&error).expect("typed").0,
        "vod_output_budget_refused"
    );
    let mut copy = request.clone();
    copy.kind = SessionKind::Copy {
        aac: true,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    copy.finite_bitrate_limit_bps = Some(750_000);
    let mut copy_file = file.clone();
    copy_file.bitrate = Some(400_000);
    super::manager_create::validate_finite_copy_rate(&copy, &copy_file)
        .expect("source plus conservative audio fits");
    copy_file.bitrate = Some(500_000);
    assert!(super::manager_create::validate_finite_copy_rate(&copy, &copy_file).is_err());
    copy.subtitle_burn = Some(0);
    assert!(
        super::manager_create::validate_finite_copy_rate(&copy, &copy_file).is_err(),
        "a known empty burn track still needs the copy bitrate proof"
    );
    copy_file.bitrate = None;
    assert!(super::manager_create::validate_finite_copy_rate(&copy, &copy_file).is_err());
    request.passive_vod = false;
    assert!(!crate::media_sessions::worker_session_request_is_valid(
        &request
    ));
}

// Local VOD now requires a typed viewer demand even in process-local tests.
async fn create_local_vod(
    manager: &TranscodeManager,
    request: &SessionRequest,
    user_name: &str,
) -> Result<StartInfo, String> {
    let identity = SessionRecoveryIdentity {
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
        incarnation_id: uuid::Uuid::new_v4().to_string(),
        recovery_epoch: String::new(),
    };
    let scope = serde_json::json!(["username", user_name]).to_string();
    Box::pin(manager.create_session_inner(
        request,
        user_name,
        &scope,
        Some(&identity),
        None,
        None,
        None,
        (Priority::Live, crate::vodserve::RetainedOutputCapture::New),
        None,
    ))
    .await
    .map(|creation| creation.info)
}

/// A fresh start reads a soundtrack's packets only while it can still finish
/// in time. The stopped read ends as a timeout, with its child reaped and its
/// source input joined, and one on course returns the same document as ever.
#[tokio::test]
async fn a_soundtrack_read_that_cannot_finish_in_time_is_stopped_early() {
    use crate::ffmpeg::{
        held_source_audio_packets, held_source_audio_packets_in_time, HeldPacketProbeError,
    };
    use plurx_core::store::SqliteStore;

    const MAX_BYTES: usize = 256 * 1024 * 1024;
    let base = crate::test_tempdir().expect("long soundtrack fixture");
    let run = |args: &[&str], output: &std::path::Path| {
        let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
            .args(["-v", "error", "-nostdin", "-y"])
            .args(args)
            .arg(output)
            .output()
            .expect("long soundtrack fixture");
        assert!(
            made.status.success(),
            "{}",
            String::from_utf8_lossy(&made.stderr)
        );
    };
    let short = base.path().join("short.mka");
    let tone = "sine=frequency=440:sample_rate=48000:duration=60";
    run(
        &["-f", "lavfi", "-i", tone, "-c:a", "aac", "-b:a", "32k"],
        &short,
    );
    // Two hours of packets, copied in a moment: long enough that reading
    // them all takes well over the time a pace needs to settle.
    let source = base.path().join("long.mka");
    let short = short.to_str().expect("path");
    run(
        &["-stream_loop", "119", "-i", short, "-c", "copy"],
        &source,
    );
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let path = source.to_str().expect("path");
    let file_id = seed_file_with_probe_at(&store, path, probe.clone()).await;
    let item = store.get_file(file_id).await.expect("file").expect("seeded");
    let mtime = crate::fragment_index_cluster::source_stamp(&metadata).mtime;
    store
        .upsert_file(item.item_id, path, metadata.len() as i64, mtime, &probe)
        .await
        .expect("attested source metadata");
    let file = store.get_file(file_id).await.expect("file").expect("file");
    let identity = crate::source_custody::SourceIdentity {
        node_id: "timely-packet-read".into(),
        boot_id: uuid::Uuid::new_v4(),
    };
    // Rolling, so the whole read is not paced: at this bitrate the transfer
    // class would hand out two mebibytes every five seconds.
    let request = || {
        identity.request(
            Arc::clone(&store),
            &file,
            "timely-packet-read",
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Rolling,
        )
    };
    let held = std::fs::File::open(&source).expect("held soundtrack");
    let window = Duration::from_secs(60);

    // Through the server's own source input, and straight from the handle.
    for input in [true, false] {
        let scope = || input.then(&request);
        let whole = crate::source_custody::with_request(
            scope(),
            held_source_audio_packets(&held, 0, window, MAX_BYTES as u64),
        )
        .await
        .expect("whole census");
        let packets = whole.iter().filter(|byte| **byte == b'{').count() as u64 - 1;
        assert!(packets > 300_000, "{packets} packets");
        let timely = crate::source_custody::with_request(
            scope(),
            held_source_audio_packets_in_time(&held, 0, window, MAX_BYTES, packets),
        )
        .await
        .expect("a read on course is kept");
        assert!(timely == whole, "the kept document is the whole one");

        let started = std::time::Instant::now();
        let stopped = crate::source_custody::with_request(
            scope(),
            held_source_audio_packets_in_time(&held, 0, window, MAX_BYTES, u64::MAX / 2),
        )
        .await;
        assert!(
            matches!(stopped, Err(HeldPacketProbeError::Timeout)),
            "input {input}: {:?}",
            stopped.map(|bytes| bytes.len())
        );
        assert!(
            started.elapsed() < window / 4,
            "input {input}: stopped after {:?}",
            started.elapsed()
        );
    }
}

/// A split copy admits only what its family can serve: an AVC copy with two
/// or three soundtracks prepares one shared AAC soundtrack per stream, in
/// source order. Every other request keeps the muxed copy (no soundtracks).
#[tokio::test]
async fn split_copy_admission_prepares_every_soundtrack_only_for_an_eligible_copy() {
    use plurx_core::store::SqliteStore;
    let base = crate::test_tempdir().expect("split admission fixture");
    let source = base.path().join("four-soundtracks.mkv");
    let made = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-y"])
        .args([
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=640x360:rate=24:duration=6",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
        ])
        .args([
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=660:sample_rate=48000:duration=6",
        ])
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:a", "-map", "1:a", "-map", "2:a", "-c:v",
            "libx264", "-g", "48",
        ])
        .args([
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-shortest",
        ])
        .args([
            "-metadata:s:a:0",
            "language=eng",
            "-metadata:s:a:1",
            "language=fre",
        ])
        .arg(&source)
        .output()
        .expect("soundtrack fixture");
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            crate::fragment_index_cluster::source_stamp(&metadata).mtime,
            &probe,
        )
        .await
        .expect("attested source metadata");
    // Each shared AAC soundtrack reserves VOD_SHARED_AUDIO_CPU_THREADS; pin a
    // budget that admits it rather than inheriting this machine's core count.
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
        .await
        .expect("software pool budget");
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("attested");
    assert_eq!(file.audio_streams.len(), 4, "{:?}", file.audio_streams);
    let actual_file = file.clone();
    let identity = crate::source_custody::SourceIdentity {
        node_id: "split-packet-probe".into(),
        boot_id: uuid::Uuid::new_v4(),
    };
    let held = std::fs::File::open(&source).expect("held soundtrack source");
    let probe_packets = |file: &plurx_core::domain::MediaFile| {
        let request = identity.request(
            Arc::clone(&store),
            file,
            "split-packet-probe",
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
        );
        crate::source_custody::with_request(
            Some(request),
            crate::ffmpeg::held_source_audio_packets(
                &held,
                1,
                Duration::from_secs(10),
                1024 * 1024,
            ),
        )
    };
    let mut stale = actual_file.clone();
    stale.mtime += 1;
    assert!(
        matches!(
            probe_packets(&stale).await,
            Err(crate::ffmpeg::HeldPacketProbeError::Source(reason))
                if reason.contains("registration lost authority")
        ),
        "audio packet evidence requires live source registration"
    );
    let packets = probe_packets(&actual_file)
        .await
        .expect("authorized audio packets");
    let packets: serde_json::Value = serde_json::from_slice(&packets).expect("packet JSON");
    assert!(packets["packets"][0]["data_hash"].is_string());
    let mut file = file;
    file.audio_streams.truncate(2);
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let copy = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    let req = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some("split-admission".into()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: copy,
        split_audio: true,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        audio_index: Some(0),
        ..reopen_request(file_id, "split-admission", "unused", "unused")
    };

    // An independently prepared AAC track would lose either the lossless
    // bed or the surround format negotiated for the current output.
    let mut encode = req.clone();
    encode.prepare_vod_copy_layout();
    if let SessionKind::Copy { aac, .. } = &mut encode.kind {
        *aac = true;
    }
    let delivery = |codec: &str, channels, layout: Option<&str>, bitrate_kbps| {
        plurx_core::playback::audio::AudioDelivery {
            action: plurx_core::playback::audio::AudioAction::Encode {
                codec: codec.into(),
                channels,
                layout: layout.map(String::from),
                bitrate_kbps,
                sample_rate: 48000,
            },
            downmix: None,
            reason: format!("negotiated muxed {codec}"),
            source_index: None,
        }
    };
    encode.audio_delivery = Some(delivery("aac", 6, Some("5.1"), 320));
    assert!(crate::transcode::split_copy_eligible(&encode, &file));
    for audio in [
        delivery("flac", 8, Some("7.1"), 9216),
        delivery("eac3", 6, Some("5.1"), 640),
        delivery("ac3", 6, Some("5.1"), 640),
    ] {
        encode.audio_delivery = Some(audio);
        assert!(
            !crate::transcode::split_copy_eligible(&encode, &file),
            "split AAC would replace {:?}",
            encode.audio_delivery
        );
        assert!(manager
            .prepare_vod_split_soundtracks(&encode, &file, None)
            .await
            .expect("keep the muxed encode")
            .is_empty());
    }

    let soundtracks = manager
        .prepare_vod_split_soundtracks(&req, &file, None)
        .await
        .expect("an eligible split copy prepares its soundtracks");
    assert_eq!(soundtracks.len(), 2, "one soundtrack per source stream");
    for (index, (request, soundtrack)) in soundtracks.iter().enumerate() {
        assert_eq!(request.audio_index, Some(index as i64), "source order");
        assert!(
            !request.split_audio,
            "a soundtrack is not itself a split request"
        );
        assert!(soundtrack.shared_audio.is_some(), "a shared AAC soundtrack");
        assert_eq!(soundtrack.options.audio_index, Some(index as i64));
    }

    // Recovery reproduces a session's issued soundtrack identities, and the
    // FFprobe image is part of them. A split start made while discovery is
    // still running therefore waits, and is issued the same identities as any
    // later one.
    let (binding, discoverer) = crate::system_info::DecodeProbeBinding::discovering();
    let late = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("late-manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_decode_probe_binding(binding);
    let issued = |soundtracks: &[(SessionRequest, Arc<crate::vodencode::Encoding>)]| {
        soundtracks
            .iter()
            .map(|(_, soundtrack)| soundtrack.identity(&file, 6.0))
            .collect::<Vec<_>>()
    };
    {
        let start = Box::pin(late.prepare_vod_split_soundtracks(&req, &file, None));
        tokio::pin!(start);
        assert!(
            tokio::time::timeout(Duration::from_secs(2), &mut start)
                .await
                .is_err(),
            "a split start was keyed before FFprobe discovery settled"
        );
        discoverer.complete(Ok(
            crate::decode_facts::DecodeProbeIdentity::discover_fixture(
                &crate::ffmpeg::bound_ffprobe_bin(),
            )
            .await
            .expect("bound FFprobe identity"),
        ));
        let first = start.await.expect("the waiting start prepares");
        assert_eq!(first.len(), 2);
        let later = late
            .prepare_vod_split_soundtracks(&req, &file, None)
            .await
            .expect("a later start prepares");
        assert_eq!(issued(&first), issued(&later));
    }

    let refused = |label: &str, req: &SessionRequest, file: &plurx_core::domain::MediaFile| {
        let label = label.to_owned();
        let req = req.clone();
        let file = file.clone();
        let manager = &manager;
        async move {
            assert!(
                manager
                    .prepare_vod_split_soundtracks(&req, &file, None)
                    .await
                    .expect("an ineligible request is not a refusal")
                    .is_empty(),
                "{label} keeps the muxed copy"
            );
        }
    };
    refused(
        "an unnegotiated copy",
        &SessionRequest {
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            ..req.clone()
        },
        &file,
    )
    .await;
    refused(
        "a transcode",
        &SessionRequest {
            kind: SessionKind::Transcode { height: 240 },
            ..req.clone()
        },
        &file,
    )
    .await;
    refused(
        "a subtitle burn",
        &SessionRequest {
            subtitle_burn: Some(0),
            ..req.clone()
        },
        &file,
    )
    .await;
    refused(
        "a Dolby Vision copy",
        &SessionRequest {
            kind: SessionKind::Copy {
                aac: false,
                preserve_dolby_vision: true,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            },
            ..req.clone()
        },
        &file,
    )
    .await;
    let mut hevc = file.clone();
    hevc.video_codec = Some("hevc".into());
    refused("an HEVC copy", &req, &hevc).await;
    let mut single = file.clone();
    single.audio_streams.truncate(1);
    refused("one soundtrack", &req, &single).await;
    let mut many = file.clone();
    for index in 2..4 {
        let mut stream = many.audio_streams[0].clone();
        stream.index = index;
        many.audio_streams.push(stream);
    }
    refused("four soundtracks", &req, &many).await;
    refused(
        "a continuous family role",
        &SessionRequest {
            continuous_media: Some(Box::new(crate::transcode::ContinuousMediaRequest {
                version: 1,
                controlled: false,
                family_generation: uuid::Uuid::new_v4().to_string(),
                role: crate::transcode::ContinuousMediaRole::Video,
                autonomous_companion: None,
                companion_catalog: None,
                family_descriptor: None,
                companion_context: None,
            })),
            ..req.clone()
        },
        &file,
    )
    .await;
    refused(
        "a rolling presentation",
        &SessionRequest {
            presentation: Presentation::Live,
            ..req.clone()
        },
        &file,
    )
    .await;
    // The upper bound is admitted: three soundtracks is the family's limit.
    let mut three = file.clone();
    let mut stream = three.audio_streams[0].clone();
    stream.index = 2;
    three.audio_streams.push(stream);
    let soundtracks = manager
        .prepare_vod_split_soundtracks(&req, &three, None)
        .await
        .expect("three soundtracks prepare");
    assert_eq!(soundtracks.len(), 3, "three soundtracks still split");

    let crate::fragindex::IndexOutcome::Built(index) = crate::fragindex::build(
        &actual_file,
        plurx_core::transcode::CopyVideoOptions::new(crate::ffmpeg::has_dovi_rpu().await, false),
        base.path(),
        Duration::from_secs(20),
    )
    .await
    else {
        panic!("four-soundtrack fixture must have a usable copy index");
    };
    store
        .put_fragment_index(file_id, &index)
        .await
        .expect("copy index");
    manager.vod.prepare_copied_audio_fixture(&actual_file).await;
    let mut current = SessionRequest {
        vod_copy_layout: Some(crate::transcode::VodCopyLayout::PendingV1),
        rolling_hls_layout: None,
        ..req.clone()
    };
    let four = manager
        .prepare_vod_split_soundtracks(&current, &actual_file, None)
        .await
        .expect("four soundtracks prepare");
    assert_eq!(four.len(), 4);

    // The group needs twelve AAC threads. No split child is published when
    // only eight are available, and the same create starts muxed instead.
    let fallback = create_local_vod(&manager, &current, "test")
        .await
        .expect("muxed fallback");
    assert!(fallback.playlist_url.ends_with("/index.m3u8"));
    assert_eq!(
        fallback.vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::Muxed)
    );
    assert_eq!(
        manager
            .vod
            .hls_facts(&fallback.session_id)
            .await
            .expect("attached fallback")
            .vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::Muxed),
    );

    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "16")
        .await
        .expect("larger budget");
    let timed = SessionRequest {
        block_budget_secs: Some(0.000_001),
        request_id: Some("split-deadline".into()),
        ..current.clone()
    };
    let timed_fallback = create_local_vod(&manager, &timed, "test")
        .await
        .expect("the private split deadline leaves a muxed start");
    assert!(timed_fallback.playlist_url.ends_with("/index.m3u8"));
    assert_eq!(
        timed_fallback.vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::Muxed)
    );

    current.request_id = Some("split-large-group".into());
    let split = create_local_vod(&manager, &current, "test")
        .await
        .expect("split start");
    assert!(split.playlist_url.ends_with("/master.m3u8"));
    let Some(crate::transcode::VodCopyLayout::SplitV1 { soundtracks, .. }) =
        split.vod_copy_layout.clone()
    else {
        panic!("expected issued split layout: {:?}", split.vod_copy_layout);
    };
    assert_eq!(soundtracks.len(), 4);
    current.request_id = Some("split-rebuild".into());
    current.vod_copy_layout = split.vod_copy_layout;
    let rebuilt = create_local_vod(&manager, &current, "test")
        .await
        .expect("rebuild frozen group");
    assert_eq!(rebuilt.vod_copy_layout, current.vod_copy_layout);

    let mut conflicting = SessionRequest {
        playback_id: "split-rebuild-conflict".into(),
        request_id: Some("split-rebuild-conflict".into()),
        ..current
    };
    let Some(crate::transcode::VodCopyLayout::SplitV1 { video, .. }) =
        conflicting.vod_copy_layout.as_mut()
    else {
        panic!("issued split video");
    };
    video.index_key = Some("a".repeat(64));
    assert!(create_local_vod(&manager, &conflicting, "test")
        .await
        .is_err());
}

/// A started AVC title that asked for the indexed split, and the audio its
/// muxed copy would deliver.
struct IndexedSplitStart {
    base: tempfile::TempDir,
    manager: TranscodeManager,
    started: StartInfo,
    delivery: plurx_core::playback::audio::AudioDelivery,
}

/// Record the file's first and last soundtracks as measured one programme.
fn record_same_program(db: &std::path::Path, file: &plurx_core::domain::MediaFile) {
    use plurx_core::scan::audio_equivalence::{
        AudioEquivalenceRecord, PairVerdict, TrackIdentity, Verdict,
    };
    let identity = |stream: Option<&plurx_core::domain::AudioStream>| {
        TrackIdentity::of(stream.expect("a soundtrack")).expect("soundtrack identity")
    };
    let proof = AudioEquivalenceRecord::measured(
        "fixture",
        vec![PairVerdict {
            a: identity(file.audio_streams.first()),
            b: identity(file.audio_streams.last()),
            verdict: Verdict::Equivalent,
            lag_us: 5000,
            lag_spread_us: 10,
            min_score_milli: 990,
            max_residual_decibel_tenths: -180,
            windows: 12,
            voiced: 12,
            misses: None,
        }],
    );
    let updated = rusqlite::Connection::open(db)
        .expect("open fixture")
        .execute(
            "UPDATE files SET probe_json=json_set(probe_json,'$.plurx_audio_equivalence_v1',json(?1)) WHERE id=?2",
            rusqlite::params![
                serde_json::to_string(&proof).expect("serialize measurement"),
                file.id
            ],
        )
        .expect("publish fixture measurement");
    assert_eq!(updated, 1);
}

/// Soundtracks that all begin 120 ms late, so the split's packet census
/// cannot prove any of them as a source copy.
async fn start_delayed_split(codec: &str, channels: u8, tracks: usize) -> IndexedSplitStart {
    start_indexed_split(&vec![codec; tracks], channels, "0.120").await
}

/// Starts the first of `codecs` for a client that takes only the last one.
/// Where the two differ, a recorded measurement proves the first and last
/// soundtracks one programme.
async fn start_indexed_split(codecs: &[&str], channels: u8, delay: &str) -> IndexedSplitStart {
    use plurx_core::playback::audio::{resolve_program_audio, AudioAction, AudioSinkEvidence};
    use plurx_core::store::SqliteStore;

    let codec = *codecs.last().expect("a soundtrack");
    let sibling = codecs[0] != codec;

    let base = crate::test_tempdir().expect("indexed split fixture");
    let source = base.path().join("delayed-audio.mp4");
    let output = std::process::Command::new(crate::ffmpeg::ffmpeg_bin())
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=24:duration=6",
            "-itsoffset",
            delay,
            "-f",
            "lavfi",
            "-i",
            // With the encoder's 256-sample delay this fills whole 1536-sample
            // packets: a partial last one could not be proved for a copy.
            "sine=frequency=440:sample_rate=48000:duration=5.8,atrim=end_sample=277760",
            "-map",
            "0:v",
        ])
        .args(std::iter::repeat_n(["-map", "1:a"], codecs.len()).flatten())
        .args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "48",
            "-pix_fmt",
            "yuv420p",
            "-ac",
            &channels.to_string(),
        ])
        .args(
            codecs
                .iter()
                .enumerate()
                .flat_map(|(track, codec)| [format!("-c:a:{track}"), (*codec).to_owned()]),
        )
        .arg(&source)
        .output()
        .expect("make delayed audio fixture");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let db = base.path().join("test.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&db).expect("store"));
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("source probe");
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let seeded = store
        .get_file(file_id)
        .await
        .expect("catalog read")
        .expect("seeded");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    store
        .upsert_file(
            seeded.item_id,
            source.to_str().expect("path"),
            metadata.len() as i64,
            crate::fragment_index_cluster::source_stamp(&metadata).mtime,
            &probe,
        )
        .await
        .expect("attested source metadata");
    store
        .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "8")
        .await
        .expect("software pool");
    if sibling {
        record_same_program(&db, &seeded);
    }
    let file = store
        .get_file(file_id)
        .await
        .expect("catalog read")
        .expect("attested file");
    let crate::fragindex::IndexOutcome::Built(index) = crate::fragindex::build(
        &file,
        plurx_core::transcode::CopyVideoOptions::new(crate::ffmpeg::has_dovi_rpu().await, false),
        base.path(),
        Duration::from_secs(20),
    )
    .await
    else {
        panic!("delayed fixture must have an AVC index");
    };
    store
        .put_fragment_index(file_id, &index)
        .await
        .expect("copy index");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );

    let mut claim = plurx_core::playback::audio::canonical_producer_claim();
    if codec != "aac" {
        claim.decoders.push(codec.into());
        let mut sink = claim.sinks[0].clone();
        sink.codec = codec.into();
        sink.max_channels = channels;
        claim.sinks.push(sink);
    }
    if sibling {
        for sink in &mut claim.sinks {
            sink.evidence = Some(AudioSinkEvidence {
                decode: true,
                ..AudioSinkEvidence::default()
            });
        }
    }
    let delivery = resolve_program_audio(
        &file.audio_streams,
        &file.audio_equivalence,
        file.audio_streams.first(),
        &claim.profile(),
        claim.muxed_copy_route(),
        0,
    );
    assert_eq!(
        delivery.action,
        AudioAction::Copy {
            codec: codec.into(),
            channels,
        }
    );
    assert_eq!(
        delivery.delivered_index(Some(0)),
        Some(if sibling { codecs.len() as i64 - 1 } else { 0 })
    );
    let mut request = SessionRequest {
        kind: SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
        split_audio: true,
        audio_index: Some(0),
        audio_claim: Some(claim),
        audio_delivery: Some(delivery.clone()),
        presentation: Presentation::Vod,
        vod_only: true,
        request_id: Some("delayed-split-start".into()),
        previous_session_id: None,
        reopen_reason: None,
        automatic: false,
        start_seconds: 0.0,
        ..reopen_request(file_id, "delayed-split-start", "unused", "unused")
    };
    request.prepare_vod_copy_layout();
    // The split itself prepares: only the selected track's copy is missing.
    let soundtracks = manager
        .prepare_vod_split_soundtracks(&request, &file, None)
        .await
        .expect("split soundtracks prepare");
    assert_eq!(soundtracks.len(), codecs.len());
    // The sibling's own proof has a two-second window and is not at stake.
    let selected = if sibling { 1 } else { codecs.len() };
    assert!(soundtracks[..selected]
        .iter()
        .all(|(_, track)| !track.is_source_copy()));
    if sibling {
        // Before the muxed copy's evidence exists the split still gives way,
        // with the refusal the rolling recovery answers.
        let cold = create_local_vod(&manager, &request, "test")
            .await
            .err()
            .expect("no copied-audio evidence yet");
        assert_eq!(
            crate::transcode::vod_refusal(&cold).map(|(code, _)| code),
            Some("vod_index_pending"),
            "{cold}"
        );
    }
    // A muxed copy publishes only once its copied-audio evidence exists. Run
    // the real pass, so a late soundtrack it could not prove fails the start.
    manager.vod.prepare_copied_audio_fixture(&file).await;
    let started = create_local_vod(&manager, &request, "test")
        .await
        .expect("VOD start");
    IndexedSplitStart {
        base,
        manager,
        started,
        delivery,
    }
}

/// The served muxed init holds one soundtrack, a copied E-AC-3 5.1.
async fn assert_served_muxed_eac3(
    base: &tempfile::TempDir,
    manager: &TranscodeManager,
    started: &StartInfo,
) {
    let init = base.path().join("delivered-init.mp4");
    std::fs::write(
        &init,
        muxed_object(manager, &started.session_id, "init.mp4").await,
    )
    .expect("save the served muxed init");
    let report = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=codec_name,codec_tag_string,channels",
            "-of",
            "json",
        ])
        .arg(init)
        .output()
        .expect("probe muxed audio");
    assert!(
        report.status.success(),
        "{}",
        String::from_utf8_lossy(&report.stderr)
    );
    let report: serde_json::Value = serde_json::from_slice(&report.stdout).expect("probe JSON");
    let streams = report["streams"].as_array().expect("audio streams");
    assert_eq!(streams.len(), 1);
    assert_eq!(streams[0]["codec_name"], "eac3");
    assert_eq!(streams[0]["codec_tag_string"], "ec-3");
    assert_eq!(streams[0]["channels"], 6);
}

#[tokio::test]
async fn indexed_split_falls_back_to_muxed_copy_for_delayed_eac3() {
    let IndexedSplitStart {
        base,
        manager,
        started,
        delivery,
    } = start_delayed_split("eac3", 6, 1).await;
    assert_eq!(
        started.vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::Muxed)
    );
    assert!(started.playlist_url.ends_with("/index.m3u8"));
    assert_eq!(started.audio_delivery, Some(delivery));

    assert_served_muxed_eac3(&base, &manager, &started).await;
    manager.stop_session(&started.session_id, "test").await;
}

/// Nothing but a same-codec, same-layout encode is at stake here, so the
/// title keeps its split and the viewer keeps in-place language switching.
#[tokio::test]
async fn indexed_split_keeps_unproven_stereo_aac_soundtracks_switchable() {
    let IndexedSplitStart {
        base: _base,
        manager,
        started,
        ..
    } = start_delayed_split("aac", 2, 2).await;
    let Some(crate::transcode::VodCopyLayout::SplitV1 { soundtracks, .. }) =
        started.vod_copy_layout.as_ref()
    else {
        panic!("expected indexed split, got {:?}", started.vod_copy_layout);
    };
    assert_eq!(soundtracks.len(), 2);
    assert!(soundtracks.iter().all(|track| !track.source_copy));
    manager.stop_session(&started.session_id, "test").await;
}

/// The same title in a codec the split would have to replace goes muxed.
#[tokio::test]
async fn indexed_split_with_two_unproven_eac3_soundtracks_keeps_the_selected_copy() {
    let start = start_delayed_split("eac3", 6, 2).await;
    assert_eq!(
        start.started.vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::Muxed)
    );
    assert_eq!(start.started.audio_delivery, Some(start.delivery));
    start
        .manager
        .stop_session(&start.started.session_id, "test")
        .await;
}

/// A selected soundtrack the client cannot take has a measured sibling it can.
/// The muxed copy delivers that sibling, so a split that would encode the
/// selected soundtrack must not replace it, although it carries the sibling
/// as an alternate.
#[tokio::test]
async fn indexed_split_keeps_the_same_program_sibling_the_muxed_copy_delivers() {
    // The offset cancels the encoder's delay, so both soundtracks start at
    // zero and the split can prove the sibling's packets.
    let start = start_indexed_split(&["ac3", "eac3"], 6, "0.005333").await;
    assert_eq!(
        start.started.vod_copy_layout,
        Some(crate::transcode::VodCopyLayout::Muxed)
    );
    assert_eq!(start.delivery.source_index, Some(1));
    assert_eq!(start.started.audio_delivery, Some(start.delivery));
    assert_served_muxed_eac3(&start.base, &start.manager, &start.started).await;
    start
        .manager
        .stop_session(&start.started.session_id, "test")
        .await;
}

/// A staged, ordinary (uncaptured) VOD successor on a node whose encoded
/// rendition is a finite producer: a real file, a confirmed predecessor and
/// the reserved successor route `vod_prepare_first_before` recovers.
#[cfg(target_os = "linux")]
struct PreparedEncodedSuccessor {
    _base: tempfile::TempDir,
    _runtime: Option<crate::test_runtime::RealRuntime>,
    manager: Arc<TranscodeManager>,
    session_id: String,
    user_id: i64,
    recipe_json: String,
    request: SessionRequest,
}

#[cfg(target_os = "linux")]
async fn prepared_encoded_successor(capture_audio: bool) -> PreparedEncodedSuccessor {
    use plurx_core::store::{MediaSessionStore, SqliteStore, UserStore};
    let base = crate::test_tempdir().expect("prepared successor fixture");
    let source = plurx_core::testfixtures::source("h264");
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("real source probe");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    let source_size = metadata.len() as i64;
    let source_mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("unix mtime")
        .as_secs() as i64;
    let sqlite = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let store: Arc<dyn Store> = sqlite.clone();
    let file_id =
        seed_file_with_probe_at(&store, source.to_str().expect("path"), probe.clone()).await;
    let file = store
        .get_file(file_id)
        .await
        .expect("file")
        .expect("seeded");
    store
        .upsert_file(
            file.item_id,
            source.to_str().expect("path"),
            source_size,
            source_mtime,
            &probe,
        )
        .await
        .expect("attested source metadata");
    store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            if capture_audio { "2" } else { "64" },
        )
        .await
        .expect("software budget");
    let runtime = crate::test_runtime::for_finite_serving().await;
    let renditions = base.path().join("manager").join("renditions");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_copy_test_vod(crate::vodserve::VodServe::new_with_runtime(
        renditions.clone(),
        Arc::clone(&store),
        runtime
            .as_ref()
            .map(crate::test_runtime::RealRuntime::handle),
    ));
    if let Some(runtime) = &runtime {
        manager.vod.register_playback_cache(
            &runtime.playback_budget(Arc::clone(&store), vec![renditions]),
        );
    }
    let user = sqlite
        .create_user("prepared", "hash", false)
        .await
        .expect("user");
    let principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id };
    let now = crate::media_sessions::unix_ms();
    let predecessor = uuid::Uuid::new_v4().to_string();
    let activation = plurx_core::domain::MediaSessionActivation {
        incarnation_id: predecessor.clone(),
        session_id: uuid::Uuid::new_v4().to_string(),
        principal: principal.clone(),
        playback_id: "prepared-fallback".into(),
        recovery_epoch: "prepared-epoch".into(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: None,
        request_fingerprint: "a".repeat(64),
        owner_node_id: "node".into(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 60_000,
        expected_desired_revision: None,
    };
    assert!(sqlite
        .activate_media_session(&activation)
        .await
        .expect("predecessor")
        .is_some());
    sqlite
        .settle_media_session_activation(
            &activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            now,
        )
        .await
        .expect("confirm predecessor")
        .expect("predecessor confirmed");
    let session_id = uuid::Uuid::new_v4().to_string();
    let incarnation = uuid::Uuid::new_v4().to_string();
    let mut request = SessionRequest {
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        request_id: Some(incarnation.clone()),
        previous_session_id: None,
        reopen_reason: None,
        presentation: Presentation::Vod,
        automatic: false,
        start_seconds: 0.0,
        kind: SessionKind::Transcode { height: 240 },
        ..reopen_request(file_id, "prepared-fallback", "unused", "unused")
    };
    let response_json = if capture_audio {
        use plurx_core::playback::audio::{
            canonical_producer_claim, resolve_audio, AudioDelivery, AudioRoute,
        };
        request.audio_index = Some(0);
        request.split_audio = true;
        request.prepare_vod_copy_layout();
        let claim = canonical_producer_claim();
        request.audio_delivery = Some(resolve_audio(
            file.audio_streams.first(),
            &claim.profile(),
            AudioRoute::EncodedVod,
            0,
        ));
        request.audio_claim = Some(claim);
        let copy = request.prepared_audio_delivery(&file).expect("48 kHz AAC");
        assert!(!copy.transcodes());
        assert!(AudioDelivery::splice_compatible(
            Some(&copy),
            Some(0),
            request.audio_delivery.as_ref(),
            Some(0),
            &file.audio_streams
        ));
        serde_json::json!({
            "session_id":session_id,
            "playlist_url":format!("/api/v1/hls/{session_id}/index.m3u8"),
            "prepared_output_capture_pending":true,
            "delivered_audio":copy,
            "prepared_paired_audio":request.audio_delivery
        })
        .to_string()
    } else {
        "{}".to_owned()
    };
    let fixture = crate::media_sessions::takeover_eligible_route(&session_id, &incarnation);
    let mut recipe: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&fixture.recipe_json).expect("typed recipe");
    recipe.principal = principal.clone();
    recipe.source_size = source_size;
    recipe.source_mtime = source_mtime;
    recipe.retained_output_receiver = capture_audio.then_some(1);
    recipe.retained_output = None;
    recipe.request = request.clone();
    let recipe_json = serde_json::to_string(&recipe).expect("recipe");
    // Ordinary speculative recovery and first-capture recovery share the
    // same ownership, source and reservation fences.
    let preparation = plurx_core::domain::MediaSessionPreparation {
        quality_cancellation_key: None,
        incarnation_id: incarnation.clone(),
        session_id: session_id.clone(),
        principal,
        playback_id: "prepared-fallback".into(),
        expected_predecessor_incarnation_id: predecessor,
        expected_predecessor_owner_node_id: "node".into(),
        expected_predecessor_owner_epoch: 1,
        request_fingerprint: "b".repeat(64),
        owner_node_id: "node".into(),
        recipe_json: recipe_json.clone(),
        response_json,
        media_origin_ms: 0,
        now_ms: now,
        expected_desired_revision: None,
        deadline_ms: now + 30_000,
    };
    assert!(sqlite
        .prepare_media_session(&preparation)
        .await
        .expect("reserve")
        .is_some());
    PreparedEncodedSuccessor {
        _base: base,
        _runtime: runtime,
        manager: Arc::new(manager),
        session_id,
        user_id: user.id,
        recipe_json,
        request,
    }
}

#[cfg(target_os = "linux")]
async fn prime_prepared_successor(f: &PreparedEncodedSuccessor) -> bool {
    f.manager
        .vod_prepare_first_before(
            &f.recipe_json,
            &f.session_id,
            f.user_id,
            crate::transcode::PreparedVodOwner {
                node_id: "node".into(),
                source_authority: None,
            },
            f.manager
                .session_adoption_token(&f.session_id)
                .expect("adoption"),
            Some(1),
            std::time::Instant::now() + Duration::from_secs(20),
        )
        .await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn prepared_encoded_audio_retries_the_sealed_paired_choice_on_a_small_pool() {
    let f = prepared_encoded_successor(true).await;
    let original: crate::media_sessions::RemoteStartRequest =
        serde_json::from_str(&f.recipe_json).expect("original reservation");
    let mut sealed = None;
    for _ in 0..2 {
        assert!(prime_prepared_successor(&f).await, "prime or retry");
        let route = f
            .manager
            .store
            .media_session_route_by_incarnation(&original.incarnation_id)
            .await
            .expect("route lookup")
            .expect("sealed route");
        let response: serde_json::Value =
            serde_json::from_str(&route.response_json).expect("sealed response");
        assert_eq!(response["prepared_output_capture_complete"], true);
        assert!(response.get("prepared_paired_audio").is_none());
        assert_eq!(
            response["delivered_audio"],
            serde_json::json!(f.request.audio_delivery)
        );
        assert_eq!(response["delivered_audio"]["action"]["kind"], "encode");
        let pair = (route.recipe_json, route.response_json);
        if let Some(previous) = sealed.replace(pair.clone()) {
            assert_eq!(previous, pair);
        }
    }
    f.manager.stop_session(&f.session_id, "test complete").await;
}

/// A finite encoded rendition admits at attachment, and Speculative
/// admission uses only spare capacity. So a prepared encoded successor is not
/// created while background work holds the pool; the viewer's commit falls
/// back to an ordinary Live create, which waits for background to yield.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_prepared_encoded_successor_under_background_falls_back_to_a_live_create() {
    use crate::admission::TranscodeResourceEstimate;
    let background_estimate = TranscodeResourceEstimate {
        hardware_slot: false,
        cpu_threads: 1,
        decoder_threads: None,
    };
    // Control: the same staged successor primes when nothing contends, so a
    // refusal below is the capacity outcome, not a fixture gap.
    let control = prepared_encoded_successor(false).await;
    assert!(
        prime_prepared_successor(&control).await,
        "an uncontended prepared encoded successor primes"
    );
    let (prepared_incarnation, priority, _) = control
        .manager
        .vod
        .test_prepared_reader_state(&control.session_id)
        .await;
    assert!(prepared_incarnation.is_some());
    assert_eq!(priority, Priority::Speculative);
    drop(control);

    let f = prepared_encoded_successor(false).await;
    let background = f
        .manager
        .admissions
        .try_admit_bundle(2, 64, &background_estimate, Priority::Background)
        .expect("background owns the pool");
    assert!(
        !prime_prepared_successor(&f).await,
        "a Speculative prepared attach never takes background capacity"
    );
    assert!(
        f.manager.vod.hls_facts(&f.session_id).await.is_none(),
        "no prepared session or reader is left behind"
    );
    assert!(
        !f.manager.admissions.live_is_waiting(),
        "preparation never preempts background"
    );
    assert_eq!(
        f.manager.admissions.software_in_use(),
        1,
        "only background's own reservation remains"
    );
    assert_eq!(
        f.manager
            .codec_qualification_encoder_count(Encoder::Software, OutputGrade::Sdr),
        0,
        "no encoder child was attached"
    );

    // The commit's fresh Live create outranks background as a promotion
    // would: it registers a live wait and is admitted once background yields.
    let mut commit = f.request.clone();
    commit.request_id = Some(uuid::Uuid::new_v4().to_string());
    let create = tokio::spawn({
        let manager = Arc::clone(&f.manager);
        async move { create_local_vod(&manager, &commit, "test").await }
    });
    let waited = tokio::time::timeout(Duration::from_secs(10), async {
        while !f.manager.admissions.live_is_waiting() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(waited.is_ok(), "the Live create waits over background");
    assert!(!create.is_finished(), "background still holds the pool");
    drop(background);
    let start = tokio::time::timeout(Duration::from_secs(30), create)
        .await
        .expect("admitted after background yields")
        .expect("create task")
        .expect("the commit's Live create");
    let (prepared_incarnation, priority, _) = f
        .manager
        .vod
        .test_prepared_reader_state(&start.session_id)
        .await;
    assert_eq!(prepared_incarnation, None, "an ordinary foreground session");
    assert_eq!(priority, Priority::Live);
}

/// AC-4: one source and one client claim deliver the same audio whether the
/// title is served from its prepared copy or, before its index exists, from
/// the rolling copy. Both must carry the lossless source packets unchanged.
/// So must a client that also offers the split of an AVC title, for as long as
/// its prepared TrueHD rendition is not ready.
#[tokio::test]
async fn prepared_and_rolling_copies_deliver_the_same_lossless_source_audio() {
    use plurx_core::playback::audio::{resolve_audio, AudioClaim};
    use plurx_core::store::{keys, SqliteStore};
    use plurx_core::testfixtures::{ffmpeg, run};

    let caps: plurx_core::playback::DeviceCaps = serde_json::from_value(serde_json::json!({
        "v": 2, "audio": ["aac", "truehd", "dts"],
        "audio_sinks": [{"codec": "truehd", "max_channels": 8, "passthrough": true,
            "sample_rates_hz": [48000]}],
        "hls_audio_sample_entries": ["mlpa", "mp4a.A9"],
        "hls_truehd_sample_entry": "mlpa",
    }))
    .expect("caps");
    for (codec, encoder) in [("truehd", "truehd"), ("dts", "dca")] {
        let base = crate::test_tempdir().expect("parity fixture");
        let tool = |args: &[&str]| run(std::process::Command::new(ffmpeg()).args(args));
        let source = base.path().join("source.mkv");
        let source_text = source.to_str().expect("path");
        tool(&[
            "-v",
            "error",
            "-nostdin",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=24:duration=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=6",
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "48",
            "-pix_fmt",
            "yuv420p",
            "-strict",
            "-2",
            "-c:a",
            encoder,
            "-ac",
            "6",
            source_text,
        ]);
        let packets = |path: &str| {
            tool(&[
                "-v", "error", "-nostdin", "-i", path, "-map", "0:a:0", "-c", "copy", "-f", "data",
                "pipe:1",
            ])
        };
        let expected = packets(source_text);
        assert!(!expected.is_empty());

        // No split carries DTS, so its request never offers one.
        let offers: &[_] = if codec == "truehd" {
            &[(true, false), (false, false), (true, true), (false, true)]
        } else {
            &[(true, false), (false, false)]
        };
        for &(indexed, offers_split) in offers {
            let case = format!("{codec}, indexed={indexed}, offers_split={offers_split}");
            let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
            let probe = plurx_core::scan::probe::probe(&source)
                .await
                .expect("probe");
            let file_id = seed_file_with_probe_at(&store, source_text, probe.clone()).await;
            let seeded = store.get_file(file_id).await.expect("file").expect("row");
            let metadata = std::fs::metadata(&source).expect("source metadata");
            store
                .upsert_file(
                    seeded.item_id,
                    source_text,
                    metadata.len() as i64,
                    crate::fragment_index_cluster::source_stamp(&metadata).mtime,
                    &probe,
                )
                .await
                .expect("the source's real identity");
            for (key, value) in [(keys::VOD_LIVE_RECOVERY, "true"), (keys::HLS_READRATE, "0")] {
                store.put_setting(key, value).await.expect("setting");
            }
            let file = store
                .get_file(file_id)
                .await
                .expect("file")
                .expect("seeded");
            if indexed {
                let crate::fragindex::IndexOutcome::Built(index) = crate::fragindex::build(
                    &file,
                    plurx_core::transcode::CopyVideoOptions::new(
                        crate::ffmpeg::has_dovi_rpu().await,
                        false,
                    ),
                    base.path(),
                    Duration::from_secs(20),
                )
                .await
                else {
                    panic!("{case}: the fixture must have an AVC index");
                };
                store
                    .put_fragment_index(file_id, &index)
                    .await
                    .expect("index");
            }
            let manager = Arc::new(TranscodeManager::new(
                Arc::clone(&store),
                base.path().join(format!("manager-{indexed}-{offers_split}")),
                EncoderCaps::default(),
                Pipeline::Cpu,
            ));
            // No sampler runs in a test. Without headroom a rolling start cannot
            // reserve a split's scratch, and never attempts one.
            manager.record_retained_headroom(1 << 50);
            if indexed {
                // A prepared copy is served only once its audio evidence exists.
                manager.vod.prepare_copied_audio_fixture(&file).await;
            }
            let track = file.audio_streams.first();
            let claim = AudioClaim::for_muxed_copy(&caps, track, 0)
                .expect("valid caps")
                .expect("muxed authority");
            let delivery = resolve_audio(track, &claim.profile(), claim.muxed_copy_route(), 0);
            assert_eq!(delivery.muxed_fmp4_copy_codec(), Some(codec), "{case}");
            assert_eq!(
                track.is_some_and(|track| claim.admits_split_truehd(track, 0)),
                codec == "truehd"
            );
            let mut request = SessionRequest {
                kind: SessionKind::Copy {
                    aac: false,
                    preserve_dolby_vision: false,
                    convert_dolby_vision: false,
                    dual_layer_as_copied: false,
                },
                split_audio: offers_split,
                audio_index: track.map(|track| track.index),
                audio_claim: Some(claim),
                audio_delivery: Some(delivery.clone()),
                presentation: Presentation::Vod,
                vod_only: false,
                request_id: Some("lossless-parity".into()),
                previous_session_id: None,
                reopen_reason: None,
                automatic: false,
                start_seconds: 0.0,
                ..reopen_request(file_id, "lossless-parity", "unused", "unused")
            };
            request.prepare_vod_copy_layout();
            let started = create_local_vod(&manager, &request, "test")
                .await
                .unwrap_or_else(|error| panic!("{case}: {error}"));
            let session = &started.session_id;
            assert_eq!(
                manager.vod.session_ids().await.contains(session),
                indexed,
                "{case}: only an indexed title is served from its prepared copy"
            );
            assert_eq!(started.audio_delivery, Some(delivery), "{case}");
            assert_eq!(
                started.vod_copy_layout,
                (indexed && offers_split).then_some(crate::transcode::VodCopyLayout::Muxed),
                "{case}: an unprepared split falls back to the muxed copy"
            );
            // An attempt would give up the resume mux that keeps each track's
            // real start, for a split that cannot carry this soundtrack.
            assert_eq!(
                started.rolling_hls_layout, None,
                "{case}: the rolling copy must not attempt a split"
            );

            let mut output = Vec::new();
            if indexed {
                let playlist = manager
                    .vod_playlist(session)
                    .await
                    .expect("route")
                    .result
                    .expect("playlist");
                output.extend(muxed_object(&manager, session, "init.mp4").await);
                for line in String::from_utf8(playlist.to_vec()).expect("text").lines() {
                    if !line.is_empty() && !line.starts_with('#') {
                        let name = line.rsplit('/').next().expect("segment name");
                        output.extend(muxed_object(&manager, session, name).await);
                    }
                }
            } else {
                let playlist = tokio::time::timeout(Duration::from_secs(60), async {
                    loop {
                        if let Ok(bytes) = manager.playlist(session).await {
                            let text = String::from_utf8(bytes).expect("text");
                            if text.contains("#EXT-X-ENDLIST") {
                                break text;
                            }
                        }
                        tokio::time::sleep(Duration::from_millis(50)).await;
                    }
                })
                .await
                .unwrap_or_else(|_| panic!("{case}: the rolling copy must finish"));
                let segments = playlist
                    .lines()
                    .filter(|line| !line.is_empty() && !line.starts_with('#'));
                for name in std::iter::once("init.mp4").chain(segments) {
                    let mut object = manager
                        .segment(session, name)
                        .await
                        .expect("segment open")
                        .unwrap_or_else(|| panic!("{case}: {name} is served"));
                    output.extend_from_slice(
                        &object
                            .file
                            .read_all_bounded(object.len, Instant::now() + Duration::from_secs(30))
                            .await
                            .expect("segment body"),
                    );
                }
            }
            manager.stop_session(session, "test").await;
            let served = base.path().join(format!("served-{indexed}-{offers_split}.mp4"));
            std::fs::write(&served, output).expect("save delivered media");
            let actual = packets(served.to_str().expect("path"));
            assert!(
                actual == expected,
                "{case}: delivered {} audio bytes, source has {}",
                actual.len(),
                expected.len()
            );
        }
    }
}
