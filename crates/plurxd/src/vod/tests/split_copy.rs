// The shared video of a split copy presentation: one key per source and
// video recipe, whatever soundtrack, offset or audio conversion a viewer has.

#[tokio::test]
async fn split_copy_video_key_ignores_every_audio_choice_but_muxed_copy_still_forks() {
    let base = crate::test_tempdir().expect("split key fixture");
    let rendition = synthetic_rendition(base.path()).await;
    let mut muxed = rendition.recipe.clone();
    let identity = crate::fragindex::identity_for(&muxed.file, muxed.video);
    muxed.audio_excluded = false;
    muxed.audio_index = Some(1);
    let english = rendition_key(&muxed, &identity);
    muxed.audio_index = Some(2);
    let french = rendition_key(&muxed, &identity);
    assert_ne!(english, french, "a muxed copy is still one rendition per soundtrack");

    let mut video = muxed.clone();
    video.audio_excluded = true;
    let shared = rendition_key(&video, &identity);
    for (audio_index, aac, offset) in [(Some(1), false, 0), (Some(2), true, 0), (None, false, 250), (Some(2), false, -120)] {
        video.audio_index = audio_index;
        video.aac = aac;
        video.file.audio_offset_ms = offset;
        assert_eq!(rendition_key(&video, &identity), shared, "{audio_index:?} {aac} {offset}");
    }
    assert_ne!(shared, english);
    assert_ne!(shared, french);
    // The video recipe itself still forks the shared video.
    video.video = video.video.with_dolby_vision_conversion(true);
    assert_ne!(rendition_key(&video, &identity), shared);
}

#[tokio::test]
async fn split_copy_video_plan_has_no_audio_tail_or_audio_bytes() {
    let base = crate::test_tempdir().expect("split plan fixture");
    let rendition = synthetic_rendition(base.path()).await;
    let mut recipe = rendition.recipe.clone();
    let index = synthetic_index(24);
    let video_ms = index_video_ms(&index);
    recipe.audio_excluded = true;
    let tracks = track_durations(&index, &recipe, video_ms + 3_000);
    assert_eq!(tracks.audio_ms, tracks.video_ms);
    assert_eq!(tracks.audio_bits_per_second, 0);
    // A muxed copy that maps real audio plans the container's audio tail; a
    // silent source would end with indexed video either way.
    recipe.audio_excluded = false;
    recipe.file.audio_streams.push(plurx_core::domain::AudioStream {
        codec: "aac".into(),
        channels: Some(2),
        ..Default::default()
    });
    assert_eq!(track_durations(&index, &recipe, video_ms + 3_000).audio_ms, video_ms + 3_000);
}

#[test]
fn split_copy_producer_maps_video_only() {
    let mut recipe_file = media_file_at(PathBuf::from("/media/film.mkv"), 0);
    recipe_file.video_codec = Some("h264".into());
    recipe_file.audio_offset_ms = 400;
    recipe_file.audio_streams = vec![
        plurx_core::domain::AudioStream { codec: "aac".into(), index: 1, ..Default::default() },
        plurx_core::domain::AudioStream { codec: "aac".into(), index: 2, ..Default::default() },
    ];
    let args = plurx_core::transcode::copy_video_only_pipe_args(
        &recipe_file,
        0.0,
        plurx_core::transcode::Pacing::unpaced(),
        plurx_core::transcode::CopyVideoOptions::new(false, false),
    );
    assert!(args.iter().any(|arg| arg == "-an"));
    assert_eq!(args.iter().filter(|arg| *arg == "-i").count(), 1);
}

// P49 AC-5: stale identity. Its soundtracks are bound to the exact source
// object; the shared video must be too, or a same-path replacement that keeps
// size and mtime would adopt the old file's pictures.
#[tokio::test]
async fn split_copy_video_key_binds_the_exact_source_object() {
    let base = crate::test_tempdir().expect("split identity fixture");
    let rendition = synthetic_rendition(base.path()).await;
    let mut video = rendition.recipe.clone();
    video.audio_excluded = true;
    video.file.video_codec = Some("h264".into());
    video.source_object_version = Some("object:1:10:4096:100:0:100:0".into());
    let key = |recipe: &Recipe| {
        rendition_key(recipe, &crate::fragindex::identity_for(&recipe.file, recipe.video))
    };
    let shared = key(&video);

    let mut replaced = video.clone();
    replaced.source_object_version = Some("object:1:11:4096:100:0:200:0".into());
    assert_ne!(key(&replaced), shared, "a replaced object with the same size and mtime");
    let mut resized = video.clone();
    resized.file.size += 1;
    assert_ne!(key(&resized), shared, "a resized source");
    let mut touched = video.clone();
    touched.file.mtime += 1;
    assert_ne!(key(&touched), shared, "a rewritten source");
    let mut other = video.clone();
    other.file.id += 1;
    assert_ne!(key(&other), shared, "another catalogue file");

    // Language never forks it.
    let mut french = video.clone();
    french.audio_index = Some(2);
    assert_eq!(key(&french), shared);
}

#[test]
fn issued_split_copy_keeps_its_plain_video_when_generated_hdr10plus_becomes_available() {
    use super::vod_serve_create::issued_split_allows_generated_video;
    use crate::transcode::VodSplitVideoIdentity;

    let mut file = media_file_at(PathBuf::from("/media/film.mkv"), 0);
    file.video_codec = Some("hevc".into());
    let plain = CopyVideoOptions::new(true, false);
    let generated = plain.with_hdr10plus_generated(Some([1; 32]));
    assert!(generated.hdr10plus_generated().is_some());
    let source = Some("object:1:10:4096:100:0:100:0");
    let issued = |video, index_key: Option<&str>| VodSplitVideoIdentity {
        rendition_id: split_copy_rendition_key(
            &file,
            video,
            &crate::fragindex::identity_for(&file, video),
            source,
            index_key,
        ),
        index_key: index_key.map(str::to_owned),
    };
    for index_key in [None, Some("cluster-index"), Some("copy-index-v3:sealed")] {
        assert!(!issued_split_allows_generated_video(
            Some(&issued(plain, index_key)),
            &file,
            plain,
            source,
        ));
    }
    assert!(issued_split_allows_generated_video(
        Some(&issued(generated, None)),
        &file,
        plain,
        source,
    ));
    assert!(issued_split_allows_generated_video(None, &file, plain, None));
}

#[test]
fn split_family_requires_one_source_object() {
    use super::vod_serve_split::split_family_shares_source;
    assert!(split_family_shares_source(Some("v"), ["v", "v"]));
    assert!(!split_family_shares_source(Some("v"), ["v", "w"]), "a soundtrack from another revision");
    assert!(!split_family_shares_source(None, ["v"]), "a video with no proven source");
}

// P49 AC-5: disk-full. A full cache refuses the shared video's segment before
// any byte lands, and the retry after room converges to one committed object.
#[tokio::test]
async fn split_copy_video_refuses_a_full_cache_without_residue_then_converges() {
    use crate::vodgen::Sink;
    let base = crate::test_tempdir().expect("disk-full fixture");
    let serve = bare_serve(base.path());
    let budget = crate::playback_cache::PlaybackCacheBudget::new(
        Arc::clone(&serve.shared.store),
        vec![base.path().to_path_buf()],
    );
    budget.configure_for_test(64 << 10);
    let mut rendition = synthetic_rendition(base.path()).await;
    Arc::get_mut(&mut rendition).expect("unshared fixture").recipe.audio_excluded = true;
    let sink = RenditionSink {
        retirement: tokio_util::sync::CancellationToken::new(),
        shared: Arc::clone(&serve.shared),
        rendition: Arc::clone(&rendition),
        epoch: 0,
    };
    let segment = rendition.dir.path().join(segment_name(0));
    let temporary = rendition.dir.path().join(format!("{}.tmp", segment_name(0)));
    let refused = sink.materialize(0, vec![7; 128 << 10]).await.expect_err("over the cache");
    assert_eq!(refused.kind(), io::ErrorKind::StorageFull, "{refused}");
    assert!(!segment.exists() && !temporary.exists(), "nothing partial after a full cache");
    assert!(!rendition.manifest.lock().await.state(0).is_some_and(|state| state.is_materialized()));

    budget.configure_for_test(1 << 20);
    sink.materialize(0, vec![7; 128 << 10]).await.expect("retry with room");
    assert_eq!(std::fs::read(&segment).expect("committed").len(), 128 << 10);
    assert!(!temporary.exists());
    assert!(rendition.manifest.lock().await.state(0).is_some_and(|state| state.is_materialized()));
}

// P49 AC-5: crash-before-rename. Recovery ignores the prior writer's
// temporary. The retry publishes through its own temporary, leaving both the
// abandoned file and the segment a viewer is reading untouched.
#[tokio::test]
async fn split_copy_video_converges_after_a_crash_before_rename_without_touching_a_reader() {
    use crate::vodgen::Sink;
    let base = crate::test_tempdir().expect("crash fixture");
    let serve = bare_serve(base.path());
    let mut rendition = synthetic_rendition(base.path()).await;
    Arc::get_mut(&mut rendition).expect("unshared fixture").recipe.audio_excluded = true;
    let sink = RenditionSink {
        retirement: tokio_util::sync::CancellationToken::new(),
        shared: Arc::clone(&serve.shared),
        rendition: Arc::clone(&rendition),
        epoch: 0,
    };
    sink.materialize(0, vec![1; 4096]).await.expect("committed segment");
    rendition.attach_reader("english", 0).await;
    let segment = segment_name(1);
    let crashed = rendition
        .dir
        .path()
        .join(format!(".{segment}.{}.tmp", uuid::Uuid::new_v4()));
    let crash_bytes = [9; 100];
    std::fs::write(&crashed, crash_bytes).expect("bytes that never reached their name");
    let legacy = rendition.dir.path().join(format!("{segment}.tmp"));
    std::fs::write(&legacy, crash_bytes).expect("residue from the legacy writer");

    {
        let mut manifest = rendition.manifest.lock().await;
        rendition.dir.reconcile(&mut manifest, 0).await.expect("restart recovery");
        assert!(manifest.state(0).is_some_and(|state| state.is_materialized()));
        assert!(
            !manifest.state(1).is_some_and(|state| state.is_materialized()),
            "a temporary is never adopted"
        );
    }
    assert!(!legacy.exists(), "adoption reclaims the fixed legacy temporary");
    sink.materialize(1, vec![2; 4096]).await.expect("retry after the crash");
    assert_eq!(
        std::fs::read(&crashed).expect("prior writer's temporary"),
        crash_bytes,
        "a retry owns only its own temporary"
    );
    assert_eq!(
        std::fs::read(rendition.dir.path().join(segment)).expect("seg 1"),
        vec![2; 4096]
    );
    assert_eq!(std::fs::read(rendition.dir.path().join(segment_name(0))).expect("seg 0"), vec![1; 4096]);
    rendition.detach_media_reader(&serve.shared.pool, "english").await;
}

/// P49 AC-5, found by the live failover canary: a split copy serves its shared
/// video through a private child reader, never under the public session id.
/// The lease frontier, and with it the film position a lost owner hands the
/// player in `media_owner_lost`, must follow that reader, or a viewer whose
/// node is lost is reopened at the start of the film.
#[tokio::test]
async fn a_split_family_frontier_follows_its_private_video_reader() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let video = synthetic_rendition(base.path()).await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let child_id = uuid::Uuid::new_v4().to_string();
    insert_control_session(&serve, &session_id, Arc::clone(&video), Instant::now()).await;
    video.attach_reader(&child_id, 0).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&session_id)
        .expect("session")
        .children
        .push(ParentMediaReader {
            versioned_family: true,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: child_id.clone(),
            rendition: Arc::clone(&video),
            _reservation: None,
        });
    assert_eq!(serve.frontier_ms(&session_id).await, Some(0), "0 before the first served segment");

    video
        .readers
        .lock()
        .await
        .get_mut(&child_id)
        .expect("private video reader")
        .served(3);
    let expected = ticks_to_ms(
        video.plan.entry(3).expect("entry 3").end_ticks(),
        video.timescale,
    );
    assert!(expected > 0);
    assert_eq!(
        serve.frontier_ms(&session_id).await,
        Some(expected),
        "the frontier is the film-time end of the picture the family was served"
    );
    // The child is the reader production advances for a family; once it has
    // served, an older public-route position never overrides it.
    video
        .readers
        .lock()
        .await
        .get_mut(&session_id)
        .expect("public reader")
        .served(5);
    assert_eq!(
        serve.frontier_ms(&session_id).await,
        Some(expected),
        "the child's served picture wins over the public route"
    );
    assert!(serve.end(&session_id, Terminal::Deleted).await);
    assert_eq!(serve.frontier_ms(&session_id).await, None);
}

/// A family whose primary was fetched only through the session's own segment
/// route still reports that position: the child has served nothing.
#[tokio::test]
async fn a_family_frontier_falls_back_to_the_public_reader() {
    let base = crate::test_tempdir().expect("base");
    let serve = bare_serve(base.path());
    let video = synthetic_rendition(base.path()).await;
    let session_id = uuid::Uuid::new_v4().to_string();
    let child_id = uuid::Uuid::new_v4().to_string();
    insert_control_session(&serve, &session_id, Arc::clone(&video), Instant::now()).await;
    video.attach_reader(&child_id, 0).await;
    serve
        .shared
        .sessions
        .lock()
        .await
        .get_mut(&session_id)
        .expect("session")
        .children
        .push(ParentMediaReader {
            versioned_family: true,
            companion_bootstrap: false,
            controlled: false,
            candidate_id: None,
            reader_id: child_id.clone(),
            rendition: Arc::clone(&video),
            _reservation: None,
        });
    video
        .readers
        .lock()
        .await
        .get_mut(&session_id)
        .expect("public reader")
        .served(2);
    let expected = ticks_to_ms(
        video.plan.entry(2).expect("entry 2").end_ticks(),
        video.timescale,
    );
    assert_eq!(serve.frontier_ms(&session_id).await, Some(expected));
    assert!(serve.end(&session_id, Terminal::Deleted).await);
}
