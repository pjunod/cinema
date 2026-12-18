/// Restarted generations of a muxed TrueHD copy: before its evidence exists
/// the create refuses as pending and prepares it; afterwards a generation
/// started at any video entry serves exactly the continuous generation's
/// bytes for every entry it publishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_truehd_restarts_at_every_entry_serve_the_continuous_bytes() {
    use super::copied_audio::tests::{truehd_copy, truehd_file};
    copied_audio_restarts_serve_the_continuous_bytes(truehd_file(), truehd_copy()).await;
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
