/// Restarted generations of a muxed TrueHD copy: before its evidence exists
/// the create refuses as pending and prepares it; afterwards a generation
/// started at any video entry serves exactly the continuous generation's
/// bytes for every entry it publishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_truehd_restarts_at_every_entry_serve_the_continuous_bytes() {
    use super::copied_audio::tests::{truehd_copy, truehd_file};
    copied_audio_restarts_serve_the_continuous_bytes(truehd_file(), truehd_copy()).await;
}

/// The same laid out as a disc remux: ffmpeg guesses the decode time of the
/// keyframe a restart lands on, and guesses late.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_truehd_of_a_disc_remux_restarts_serve_the_continuous_bytes() {
    use super::copied_audio::tests::{remux_truehd_file, truehd_copy};
    copied_audio_restarts_serve_the_continuous_bytes(remux_truehd_file(), truehd_copy()).await;
}

/// The same for copied Opus whose frames change duration.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_variable_opus_restarts_at_every_entry_serve_the_continuous_bytes() {
    use super::copied_audio::tests::{copy_of, variable_opus_file};
    copied_audio_restarts_serve_the_continuous_bytes(variable_opus_file(), copy_of("opus")).await;
}

/// The same for copied Opus that starts before the first picture of video
/// with no B-frames: every generation, entry 0's included, drops the units
/// that end before the film and starts the one spanning film zero at zero,
/// and keeps the video on the index's clock.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_audio_leading_the_picture_serves_the_continuous_bytes() {
    use super::copied_audio::tests::{copy_of, leading_opus_file};
    copied_audio_restarts_serve_the_continuous_bytes(leading_opus_file(), copy_of("opus")).await;
}

/// The second soundtrack sets the container duration. Neither copying the
/// first nor converting it to AAC can produce that extra segment.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reordered_video_with_short_selected_audio_serves_every_planned_entry() {
    use super::copied_audio::tests::{truehd_copy, truehd_file};
    testfixtures::require_ffmpeg();
    let base = crate::test_tempdir().expect("base");
    let file = truehd_file();
    let path = base.path().join("two-tracks.mkv");
    testfixtures::run(
        std::process::Command::new(testfixtures::ffmpeg())
            .args(["-y", "-v", "error", "-i"])
            .arg(&file.path)
            .args(["-t", "10", "-i"])
            .arg(&file.path)
            .args([
                "-f",
                "lavfi",
                "-i",
                "sine=sample_rate=48000:duration=15",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-map",
                "2:a:0",
                "-t",
                "15",
                "-c",
                "copy",
                "-c:a:1",
                "aac",
            ])
            .arg(&path),
    );
    let mut file = MediaFile {
        audio_streams: file.audio_streams,
        ..media_file_at(path, 12_000)
    };
    file.audio_streams.push(plurx_core::domain::AudioStream {
        index: 1,
        codec: "aac".into(),
        channels: Some(1),
        ..Default::default()
    });
    let (store, index) = store_with_index(&file).await;
    assert!(index.rows[0].first_cto.is_some_and(|offset| offset > 0));
    file.duration_ms = Some(15_000);
    for (copy, ordinal) in [(true, 0), (false, 0), (false, 1)] {
        let cache = crate::test_tempdir().expect("cache");
        let serve = local_serve(cache.path().to_path_buf(), Arc::clone(&store));
        if copy {
            create_once_prepared(&serve, cache.path(), &file, &truehd_copy(), "film").await;
        } else {
            let mut selected = request("film", 0.0);
            selected.audio_index = Some(ordinal);
            serve
                .try_create(
                    &selected,
                    &file,
                    &settings(),
                    copied_audio_attribution(),
                    "film".into(),
                )
                .await
                .expect("AAC delivery");
        }
        let rendition = rendition_of(&serve, "film").await;
        assert_eq!(
            rendition
                .plan
                .entries
                .iter()
                .any(|entry| entry.kind == PlanEntryKind::AudioTail),
            ordinal == 1,
            "selected tail (copy={copy}, track={ordinal}): {:?}",
            rendition.plan.entries.last()
        );
        for entry in 0..rendition.plan.len() {
            assert!(fetch(&serve, "film", &segment_name(entry as u64)).await.len > 0);
        }
    }
}

fn copied_audio_request(
    playback: &str,
    start: f64,
    delivery: &plurx_core::playback::audio::AudioDelivery,
) -> SessionRequest {
    let mut request = request(playback, start);
    request.kind = SessionKind::Copy {
        aac: false,
        preserve_dolby_vision: false,
        convert_dolby_vision: false,
        dual_layer_as_copied: false,
    };
    request.audio_index = Some(0);
    request.audio_delivery = Some(delivery.clone());
    request
}

fn copied_audio_attribution() -> VodAttribution<'static> {
    VodAttribution {
        user_name: "paul",
        item_title: "Fixture",
        supersession_user: "[\"user_id\",1]",
    }
}

/// The evidence file under `base`, once prepared.
fn prepared_evidence(base: &std::path::Path) -> Option<PathBuf> {
    std::fs::read_dir(super::copied_audio::evidence_root(base))
        .ok()?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().len() == 64)
        .map(|entry| entry.path())
}

/// Create `session` on `serve`, refused as pending until the evidence pass
/// it starts has prepared the evidence under `base`.
async fn create_once_prepared(
    serve: &Arc<VodServe>,
    base: &std::path::Path,
    file: &MediaFile,
    delivery: &plurx_core::playback::audio::AudioDelivery,
    session: &str,
) -> PathBuf {
    let pending = format!("pending-{session}");
    let refused = serve
        .try_create(
            &copied_audio_request(&pending, 0.0, delivery),
            file,
            &settings(),
            copied_audio_attribution(),
            pending.clone(),
        )
        .await
        .expect_err("no evidence is prepared yet");
    assert!(refused.contains("vod_index_pending"), "{refused}");
    let started = Instant::now();
    while prepared_evidence(base).is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the evidence pass finishes"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    serve
        .try_create(
            &copied_audio_request(session, 0.0, delivery),
            file,
            &settings(),
            copied_audio_attribution(),
            session.into(),
        )
        .await
        .expect("prepared evidence admits the copy");
    prepared_evidence(base).expect("prepared")
}

async fn copied_audio_restarts_serve_the_continuous_bytes(
    file: MediaFile,
    delivery: plurx_core::playback::audio::AudioDelivery,
) {
    testfixtures::require_ffmpeg();
    let (store, _) = store_with_index(&file).await;
    let base = crate::test_tempdir().expect("base");
    let serve = local_serve(base.path().to_path_buf(), Arc::clone(&store));
    let evidence = create_once_prepared(&serve, base.path(), &file, &delivery, "continuous").await;
    let plan = rendition_of(&serve, "continuous").await.plan.clone();
    let mut continuous = Vec::new();
    for entry in 0..plan.len() {
        let name = segment_name(entry as u64);
        continuous.push(read_ready(fetch(&serve, "continuous", &name).await).await);
    }

    let targets: Vec<_> = plan
        .entries
        .iter()
        .filter(|entry| entry.kind == PlanEntryKind::Video)
        .collect();
    assert!(targets.len() > 1, "the fixture has entries to restart at");
    for target in targets {
        // Entry 0 too: a second generation from the start. A fresh node-local cache holding only the evidence: nothing the
        // continuous generation published can answer for the restart.
        let base = crate::test_tempdir().expect("restart base");
        let root = super::copied_audio::evidence_root(base.path());
        std::fs::create_dir_all(&root).expect("evidence root");
        let copy = root.join(evidence.file_name().expect("name"));
        std::fs::copy(&evidence, &copy).expect("evidence copy");
        let serve = local_serve(base.path().to_path_buf(), Arc::clone(&store));
        let session = format!("restart-{}", target.index);
        let start = target.start_ticks as f64 / f64::from(plan.timescale);
        serve
            .try_create(
                &copied_audio_request(&session, start, &delivery),
                &file,
                &settings(),
                copied_audio_attribution(),
                session.clone(),
            )
            .await
            .expect("a restart is admitted");
        // Evicted once admitted: the rendition holds the evidence it was
        // admitted with, so its generations still verify.
        std::fs::remove_file(&copy).expect("evict the evidence");
        for (entry, expected) in continuous.iter().enumerate().skip(target.index as usize) {
            let name = segment_name(entry as u64);
            let bytes = read_ready(fetch(&serve, &session, &name).await).await;
            assert!(
                bytes == *expected,
                "entry {entry} restarted at {} differs from the continuous generation",
                target.index
            );
        }
    }
}

/// A rendition resurrected from disk without its evidence is held to the
/// rule a create is: refused as pending while the pass prepares it, never
/// admitted to fail at its first restart. Once prepared it serves the bytes
/// it served before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resurrected_copied_audio_rendition_waits_for_its_evidence() {
    use super::copied_audio::tests::{copy_of, variable_opus_file};
    testfixtures::require_ffmpeg();
    let file = variable_opus_file();
    let delivery = copy_of("opus");
    let (store, _) = store_with_index(&file).await;
    let base = crate::test_tempdir().expect("base");
    let first = local_serve(base.path().to_path_buf(), Arc::clone(&store));
    let evidence = create_once_prepared(&first, base.path(), &file, &delivery, "sess-a").await;
    let len = plan_len(&first, "sess-a").await;
    let mut served = Vec::new();
    for entry in 0..len {
        let name = segment_name(entry as u64);
        served.push(read_ready(fetch(&first, "sess-a", &name).await).await);
    }
    let rendition = rendition_of(&first, "sess-a").await;
    wait_until("the first producer ended", Duration::from_secs(30), || {
        let rendition = Arc::clone(&rendition);
        async move { matches!(rendition.slot.belief().await, Producer::Absent { .. }) }
    })
    .await;
    drop(rendition);
    drop(first);
    // Playback cache pressure took the evidence while the node was down.
    std::fs::remove_file(&evidence).expect("evict the evidence");

    let second = local_serve(base.path().to_path_buf(), store);
    create_once_prepared(&second, base.path(), &file, &delivery, "sess-b").await;
    let resurrected = rendition_of(&second, "sess-b").await;
    assert!(
        resurrected.copied_audio_evidence.get().is_some(),
        "the resurrected rendition holds its evidence"
    );
    for (entry, expected) in served.iter().enumerate() {
        let name = segment_name(entry as u64);
        let bytes = read_ready(fetch(&second, "sess-b", &name).await).await;
        assert!(bytes == *expected, "resurrected entry {entry} differs");
    }
}

/// A second session of a live rendition is admitted on the evidence that
/// rendition holds, even once the file was evicted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_rendition_admits_another_session_on_its_held_evidence() {
    use super::copied_audio::tests::{truehd_copy, truehd_file};
    testfixtures::require_ffmpeg();
    let file = truehd_file();
    let delivery = truehd_copy();
    let (store, _) = store_with_index(&file).await;
    let base = crate::test_tempdir().expect("base");
    let serve = local_serve(base.path().to_path_buf(), store);
    let evidence = create_once_prepared(&serve, base.path(), &file, &delivery, "sess-a").await;
    std::fs::remove_file(&evidence).expect("evict the evidence");
    serve
        .try_create(
            &copied_audio_request("sess-b", 0.0, &delivery),
            &file,
            &settings(),
            copied_audio_attribution(),
            "sess-b".into(),
        )
        .await
        .expect("the live rendition's evidence admits the session");
    let rendition = rendition_of(&serve, "sess-a").await;
    assert!(Arc::ptr_eq(&rendition, &rendition_of(&serve, "sess-b").await));
    // Evidence a generation disagreed with admits no one.
    rendition
        .copied_audio_evidence
        .get()
        .expect("held evidence")
        .mark_disagreed();
    let refused = serve
        .try_create(
            &copied_audio_request("sess-c", 0.0, &delivery),
            &file,
            &settings(),
            copied_audio_attribution(),
            "sess-c".into(),
        )
        .await
        .expect_err("disagreeing evidence is not reused");
    assert!(format!("{refused:?}").contains("vod_index_pending"), "{refused:?}");
}

/// Evidence a generation disagrees with is removed, so the next rendition
/// prepares it again instead of failing on it forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn evidence_a_generation_disagrees_with_is_prepared_again() {
    use super::copied_audio::tests::{truehd_copy, truehd_file};
    testfixtures::require_ffmpeg();
    let file = truehd_file();
    let delivery = truehd_copy();
    let (store, _) = store_with_index(&file).await;
    let prepared = crate::test_tempdir().expect("prepared base");
    let first = local_serve(prepared.path().to_path_buf(), Arc::clone(&store));
    let evidence = create_once_prepared(&first, prepared.path(), &file, &delivery, "sess-a").await;

    // The same evidence with unit 0's hash changed; its header still holds.
    let base = crate::test_tempdir().expect("base");
    let root = super::copied_audio::evidence_root(base.path());
    std::fs::create_dir_all(&root).expect("evidence root");
    let damaged = root.join(evidence.file_name().expect("name"));
    let mut bytes = std::fs::read(&evidence).expect("evidence bytes");
    bytes[plurx_core::fmp4::EVIDENCE_HEADER_BYTES as usize + 2] ^= 0xff;
    std::fs::write(&damaged, bytes).expect("damaged evidence");
    let serve = local_serve(base.path().to_path_buf(), store);
    serve
        .try_create(
            &copied_audio_request("sess-b", 0.0, &delivery),
            &file,
            &settings(),
            copied_audio_attribution(),
            "sess-b".into(),
        )
        .await
        .expect("the damage is inside the records");
    let name = segment_name(0);
    let failed = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < failed, "the generation fails");
        match serve.segment("sess-b", &name).await {
            Some(VodPublication {
                result: Err(VodError::Pending { .. }),
                ..
            }) => tokio::time::sleep(Duration::from_millis(100)).await,
            Some(VodPublication { result: Err(_), .. }) => break,
            other => panic!("damaged evidence served: {}", describe(other)),
        }
    }
    wait_until(
        "the disagreeing evidence is removed",
        Duration::from_secs(10),
        || {
            let damaged = damaged.clone();
            async move { !damaged.exists() }
        },
    )
    .await;
}

/// A Source start has no rolling first play: it waits for its evidence, and
/// one whose deadline comes first leaves the pass running for the next.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_source_start_waits_for_its_copied_audio_evidence() {
    use super::copied_audio::{
        tests::{truehd_copy, truehd_file},
        EvidenceWait,
    };
    testfixtures::require_ffmpeg();
    let file = truehd_file();
    let (store, _) = store_with_index(&file).await;
    let base = crate::test_tempdir().expect("base");
    let serve = local_serve(base.path().to_path_buf(), store);
    let request = copied_audio_request("source", 0.0, &truehd_copy());

    let late = serve
        .prepare_source_copied_audio(&request, &file, Instant::now())
        .await;
    assert_eq!(late, Err(EvidenceWait::Deadline));

    let deadline = Instant::now() + Duration::from_secs(60);
    let (first, joined) = tokio::join!(
        serve.prepare_source_copied_audio(&request, &file, deadline),
        serve.prepare_source_copied_audio(&request, &file, deadline),
    );
    assert_eq!((first, joined), (Ok(()), Ok(())));
    assert!(prepared_evidence(base.path()).is_some());

    // What the source holds is refused as the source's, at once.
    let mut mislabelled = file.clone();
    mislabelled.audio_streams[0].codec = "flac".into();
    let request = copied_audio_request(
        "mislabelled",
        0.0,
        &super::copied_audio::tests::copy_of("flac"),
    );
    assert!(matches!(
        serve
            .prepare_source_copied_audio(&request, &mislabelled, deadline)
            .await,
        Err(EvidenceWait::Source(_))
    ));
}
