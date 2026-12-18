/// Restarted generations of a muxed TrueHD copy: before its evidence exists
/// the create refuses as pending and prepares it; afterwards a generation
/// started at any video entry serves exactly the continuous generation's
/// bytes for every entry it publishes.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn copied_truehd_restarts_at_every_entry_serve_the_continuous_bytes() {
    use super::copied_audio::tests::{truehd_copy, truehd_file};
    testfixtures::require_ffmpeg();
    let file = truehd_file();
    let (store, _) = store_with_index(&file).await;
    let truehd = |playback: &str, start: f64| {
        let mut request = request(playback, start);
        request.kind = SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        };
        request.audio_index = Some(0);
        request.audio_delivery = Some(truehd_copy());
        request
    };
    let attribution = || VodAttribution {
        user_name: "paul",
        item_title: "Fixture",
        supersession_user: "[\"user_id\",1]",
    };
    let base = crate::test_tempdir().expect("base");
    let serve = local_serve(base.path().to_path_buf(), Arc::clone(&store));
    let refused = serve
        .try_create(
            &truehd("pending", 0.0),
            &file,
            &settings(),
            attribution(),
            "pending".into(),
        )
        .await
        .expect_err("no evidence is prepared yet");
    assert!(refused.contains("vod_index_pending"), "{refused}");
    let evidence_root = super::copied_audio::evidence_root(base.path());
    let evidence = || {
        std::fs::read_dir(&evidence_root).ok().and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .find(|entry| entry.file_name().len() == 64)
                .map(|entry| entry.path())
        })
    };
    let started = Instant::now();
    while evidence().is_none() {
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "the evidence pass finishes"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let evidence = evidence().expect("prepared");

    serve
        .try_create(
            &truehd("continuous", 0.0),
            &file,
            &settings(),
            attribution(),
            "continuous".into(),
        )
        .await
        .expect("prepared evidence admits the copy");
    let plan = rendition_of(&serve, "continuous").await.plan.clone();
    let mut continuous = Vec::new();
    for entry in 0..plan.len() {
        let name = segment_name(entry as u64);
        continuous.push(read_ready(fetch(&serve, "continuous", &name).await).await);
    }

    let targets: Vec<_> = plan
        .entries
        .iter()
        .filter(|entry| entry.kind == PlanEntryKind::Video && entry.index > 0)
        .collect();
    assert!(!targets.is_empty(), "the fixture has entries to restart at");
    for target in targets {
        // A fresh node-local cache holding only the evidence: nothing the
        // continuous generation published can answer for the restart.
        let base = crate::test_tempdir().expect("restart base");
        let root = super::copied_audio::evidence_root(base.path());
        std::fs::create_dir_all(&root).expect("evidence root");
        std::fs::copy(&evidence, root.join(evidence.file_name().expect("name")))
            .expect("evidence copy");
        let serve = local_serve(base.path().to_path_buf(), Arc::clone(&store));
        let session = format!("restart-{}", target.index);
        let start = target.start_ticks as f64 / f64::from(plan.timescale);
        serve
            .try_create(
                &truehd(&session, start),
                &file,
                &settings(),
                attribution(),
                session.clone(),
            )
            .await
            .expect("a restart is admitted");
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
