/// The prune must be able to tell the two shapes apart, or it evicts the
/// expensive sidecars to make room for the cheap ones.
#[test]
fn a_window_name_is_distinguishable_from_a_whole_track_name() {
    assert!(super::is_window_name("f7-s0-11-13-w200-200.vtt"));
    assert!(super::is_window_name("f7-s0-11-13-w0-30.vtt"));
    // The whole-track shape ends in the source mtime: no `w`, one fewer
    // separator. Misreading one as a window would put it on the small
    // budget and evict it early.
    assert!(!super::is_window_name("f7-s0-11-13.vtt"));
    assert!(!super::is_window_name("f7-s0-12345-678.vtt"));
    assert!(!super::is_window_name("f7-s0-11-13-w200-200.txt"));
    assert!(!super::is_window_name(".tmp-abc.vtt"));
    assert!(!super::is_window_name("nonsense"));
    // And the real names agree with the predicate.
    let dir = std::path::Path::new("/tmp/subs");
    let file = media_file(PathBuf::from("/tmp/source.mkv"));
    let window = super::vtt_window_path(dir, &file, 0, 200, 200);
    let whole = super::vtt_path(dir, &file, 0);
    assert!(super::is_window_name(
        &window
            .file_name()
            .expect("window path has a file name")
            .to_string_lossy()
    ));
    assert!(!super::is_window_name(
        &whole
            .file_name()
            .expect("whole-track path has a file name")
            .to_string_lossy()
    ));
}

/// Two spans of the same track are two answers, not one answer to
/// overwrite — the configured length can change under a running server.
#[test]
fn a_window_sidecar_is_keyed_by_its_span() {
    let dir = std::path::Path::new("/tmp/subs");
    let file = media_file(PathBuf::from("/tmp/source.mkv"));
    let at = |anchor, window| super::vtt_window_path(dir, &file, 0, anchor, window);
    assert_ne!(at(0, 200), at(200, 200));
    assert_ne!(at(0, 200), at(0, 400));
    assert_eq!(at(200, 200), at(200, 200));
    // And never collides with the whole-track key for the same source.
    assert_ne!(at(0, 200), super::vtt_path(dir, &file, 0));
}

use super::*;

#[tokio::test]
async fn ready_window_to_whole_track_changes_revision_without_a_warming_edge() {
    let dir = crate::test_tempdir().expect("readiness identity fixture");
    let file = media_file(dir.path().join("source.mkv"));
    let access = crate::subtitle_source::StoreAccess::off();
    let observe =
        |position| readiness_revision_with_store(dir.path(), &file, 0, position, 200, &access);
    assert_eq!(observe(0).await, (SidecarState::Absent, None));
    let vtt = b"WEBVTT\n\n00:00:01.000 --> 00:00:03.000\ncaption\n\n";
    tokio::fs::write(vtt_window_path(dir.path(), &file, 0, 0, 200), vtt)
        .await
        .expect("window");
    let first = observe(0).await;
    assert_eq!(first.0, SidecarState::Ready);
    assert_eq!(
        first,
        observe(100).await,
        "cadence in the same window is stable"
    );
    tokio::fs::write(vtt_window_path(dir.path(), &file, 0, 200, 200), vtt)
        .await
        .expect("next window");
    let next = observe(200).await;
    assert_eq!(next.0, SidecarState::Ready);
    assert_ne!(first.1, next.1);
    tokio::fs::write(vtt_path(dir.path(), &file, 0), vtt)
        .await
        .expect("whole track");
    let whole = observe(200).await;
    assert_eq!(whole.0, SidecarState::Ready);
    assert_ne!(
        next.1, whole.1,
        "a full track can repair previously empty buffered ranges"
    );
    assert_eq!(
        whole,
        observe(600).await,
        "a whole track does not retry on every window"
    );
}

#[tokio::test]
async fn cached_readiness_revision_delivers_exact_window_without_whole_extraction() {
    let dir = crate::test_tempdir().expect("revision fixture");
    let file = media_file(dir.path().join("absent-source.mkv"));
    let vtt = b"WEBVTT\n\n00:03:21.000 --> 00:03:23.000\nwindow caption\n\n";
    let window = vtt_window_name(file.id, 0, file.size, file.mtime, 200, 200);
    tokio::fs::write(vtt_window_path(dir.path(), &file, 0, 200, 200), vtt)
        .await
        .expect("window");
    assert_eq!(
        read_cached_revision(dir.path(), &file, 0, &window, None)
            .await
            .expect("read"),
        Some((vtt.to_vec(), false))
    );
    let whole = vtt_name(file.id, 0, file.size, file.mtime);
    assert!(read_cached_revision(dir.path(), &file, 0, &whole, None)
        .await
        .expect("read")
        .is_none());
    assert!(
        !vtt_path(dir.path(), &file, 0).exists(),
        "delivery never starts whole extraction"
    );
    for invalid in [
        "../outside.vtt".to_owned(),
        window.replace("-w200-", "-w201-"),
        window.replace("-w200-", "-w0200-"),
        vtt_window_name(file.id, 0, file.size, file.mtime, 200, 0),
    ] {
        assert!(read_cached_revision(dir.path(), &file, 0, &invalid, None)
            .await
            .expect("read")
            .is_none());
    }
    assert!(read_cached_revision(dir.path(), &file, 1, &window, None)
        .await
        .expect("other track")
        .is_none());
    let mut replaced = file.clone();
    replaced.mtime += 1;
    assert!(
        read_cached_revision(dir.path(), &replaced, 0, &window, None)
            .await
            .expect("other source")
            .is_none()
    );
    tokio::fs::write(vtt_path(dir.path(), &file, 0), vtt)
        .await
        .expect("whole");
    assert_eq!(
        read_cached_revision(dir.path(), &file, 0, &whole, None)
            .await
            .expect("whole read"),
        Some((vtt.to_vec(), true))
    );
}

#[tokio::test]
async fn same_window_new_track_or_source_does_not_join_obsolete_extraction() {
    let dir = crate::test_tempdir().expect("subtitle identity fixture");
    let mut file = media_file(dir.path().join("source.mkv"));
    file.container = Some("mkv".into());
    file.duration_ms = Some(3_600_000);
    file.subtitle_streams = vec![
        plurx_core::domain::SubtitleStream {
            codec: "subrip".into(),
            ..Default::default()
        },
        plurx_core::domain::SubtitleStream {
            codec: "subrip".into(),
            ..Default::default()
        },
    ];
    for replace_source in [false, true] {
        let session = uuid::Uuid::new_v4().to_string();
        assert!(
            warm_vtt_window_with(
                &session,
                Some(1),
                dir.path(),
                &file,
                0,
                0,
                200,
                None,
                |_, _, _, _, _| std::future::pending::<Result<(), String>>()
            )
            .await
        );
        let old = vtt_window_path(dir.path(), &file, 0, 0, 200);
        let index = if replace_source {
            file.mtime += 1;
            0
        } else {
            1
        };
        let new = vtt_window_path(dir.path(), &file, index, 0, 200);
        assert!(
            warm_vtt_window_with(
                &session,
                Some(2),
                dir.path(),
                &file,
                index,
                0,
                200,
                None,
                |tmp, _, _, _, _| async move {
                    tokio::fs::write(
                        tmp,
                        b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nselected track\n\n",
                    )
                    .await
                    .map_err(|e| e.to_string())
                }
            )
            .await
        );
        let published = tokio::time::timeout(Duration::from_secs(2), async {
            while !new.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        release_session_window(&session).await;
        assert!(
            published.is_ok(),
            "a changed track/source was incorrectly joined to the old window"
        );
        assert!(!old.exists(), "superseded extraction must not publish");
        assert!(peak_window_flights_for_test(&session) <= 1);
        tokio::fs::remove_file(new)
            .await
            .expect("remove fixture window");
    }
}

#[tokio::test]
async fn downloaded_captions_rebuild_cache_without_embedded_streams_or_provider() {
    let dir = crate::test_tempdir().expect("downloaded caption fixture");
    let mut file = media_file(dir.path().join("not-an-embedded-subtitle.mkv"));
    let vtt =
        "WEBVTT\n\n00:00:01.000 --> 00:00:03.000\nFirst\n\n00:02:00.000 --> 00:02:05.000\nLater\n";
    file.subtitle_streams = vec![plurx_core::domain::SubtitleStream {
        index: 0,
        codec: "webvtt".into(),
        ..Default::default()
    }];
    file.downloaded_subtitles = vec![plurx_core::domain::DownloadedSubtitle {
        text_translation: None,
        source_size: file.size,
        source_mtime: file.mtime,
        provider_file_id: 1,
        transcription: None,
        language: "en".into(),
        title: "Example".into(),
        hearing_impaired: false,
        forced: false,
        vtt: vtt.into(),
    }];
    assert_eq!(
        read_cached_vtt(dir.path(), &file, 0)
            .await
            .expect("downloaded caption fixture")
            .expect("downloaded caption fixture"),
        vtt.as_bytes()
    );
    assert!(matches!(
        sidecar_state(dir.path(), &file, 0).await,
        SidecarState::Ready
    ));
    assert_eq!(
        ensure_vtt_bytes(dir.path(), &file, 0, crate::subtitles::TEST_TRACK)
            .await
            .expect("downloaded caption fixture"),
        vtt.as_bytes()
    );
    tokio::fs::remove_file(vtt_path(dir.path(), &file, 0))
        .await
        .expect("downloaded caption fixture");
    assert_eq!(
        ensure_vtt_bytes(dir.path(), &file, 0, crate::subtitles::TEST_TRACK)
            .await
            .expect("downloaded caption fixture"),
        vtt.as_bytes()
    );
    let window = dir.path().join("window.vtt");
    extract_vtt_window(&window, &file, 0, 200, 200)
        .await
        .expect("downloaded caption fixture");
    assert_eq!(
        tokio::fs::read(window)
            .await
            .expect("downloaded caption fixture"),
        vtt.as_bytes(),
        "absolute cues are never shifted to a later seek window"
    );

    // Keep the old sidecar on disk while a different saved track reuses its
    // ordinal. The path API is what burn-in and offline production consume.
    let previous_path = vtt_path(dir.path(), &file, 0);
    let previous_revision = vtt_filename(&file, 0);
    let new_vtt = vtt.replace("First", "Replacement");
    file.downloaded_subtitles[0].provider_file_id = 2;
    file.downloaded_subtitles[0].vtt.clone_from(&new_vtt);
    let mut current = ensure_vtt_file_with_store(
        dir.path(),
        &file,
        0,
        &crate::subtitle_source::StoreAccess::off(),
        TEST_TRACK,
    )
    .await
    .expect("selected stored subtitle");
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut current, &mut bytes).expect("read selected stored subtitle");
    assert_eq!(bytes, new_vtt.as_bytes());
    assert_eq!(
        tokio::fs::read(previous_path)
            .await
            .expect("read previous revision from disk"),
        vtt.as_bytes()
    );
    assert!(
        read_cached_revision(dir.path(), &file, 0, &previous_revision, None)
            .await
            .expect("look up stale subtitle revision")
            .is_none()
    );
    let revision = vtt_filename(&file, 0);
    assert_eq!(
        read_cached_revision(dir.path(), &file, 0, &revision, None)
            .await
            .expect("read current subtitle revision"),
        Some((new_vtt.into_bytes(), true)),
    );
}

fn media_file(path: PathBuf) -> MediaFile {
    MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 77,
        item_id: 1,
        path,
        size: 12_345,
        mtime: 678,
        duration_ms: Some(60_000),
        container: Some("mkv".into()),
        video_codec: Some("h264".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: None,
        width: Some(1920),
        height: Some(1080),
        bit_depth: Some(8),
        hdr: None,
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(8_000_000),
        audio_streams: vec![],
        subtitle_streams: vec![],
        scanned_at: 0,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

#[test]
fn production_window_future_keeps_copy_buffers_off_the_poll_stack() {
    // Construct the real decoder and range-preparing owner futures without
    // polling them: this checks their production state layout without IO.
    // The inline 64 KiB copy buffer made nested debug poll frames exceed a
    // 2 MiB worker stack. Leave ample room for bounded metadata and handles,
    // while refusing even one such buffer embedded in future state.
    const FUTURE_BUDGET: usize = 64 * 1024;
    let dir = Path::new("unpolled-window-cache");
    let tmp = dir.join("unpolled-window.vtt");
    let file = media_file(PathBuf::from("unpolled-source.mkv"));
    let extraction = extract_vtt_window(&tmp, &file, 0, 0, 200);
    let access = crate::subtitle_source::StoreAccess::off();
    let dir_owned = dir.to_owned();
    let (_sender, cancel) = tokio::sync::oneshot::channel();
    let owned = ensure_window_owned(
        tmp.clone(),
        dir,
        &file,
        0,
        ExtractionLimits::default(),
        None,
        cancel,
        move |tmp, file, ordinal| async move {
            crate::subtitle_ranges::prepare(&access, &dir_owned, &tmp, &file, ordinal, 0, 200).await
        },
    );
    let extraction_bytes = std::mem::size_of_val(&extraction);
    let owned_bytes = std::mem::size_of_val(&owned);
    println!("production window future bytes: extraction={extraction_bytes}, owner={owned_bytes}");
    assert!(
        extraction_bytes < FUTURE_BUDGET,
        "decoder future holds {extraction_bytes} bytes, budget {FUTURE_BUDGET}"
    );
    assert!(
        owned_bytes < FUTURE_BUDGET,
        "range-preparing window owner holds {owned_bytes} bytes, budget {FUTURE_BUDGET}"
    );
}

/// The midpoint rule declines a window because the whole-track warm reads
/// the same bytes and publishes the authoritative answer instead. That
/// reason is about the warm being alive: once it has failed there is
/// nothing left to be redundant with, and declining meant the back half
/// of the film had no subtitles for good.
///
/// Driven through `warm_vtt_window_with`, which is where the rule is
/// actually consulted — the HTTP boundary only forwards the anchor.
#[tokio::test]
async fn a_failed_whole_track_lets_a_window_past_the_midpoint_start() {
    let dir = crate::test_tempdir().expect("cache dir");
    let mut file = media_file(dir.path().join("past-midpoint.mkv"));
    // An hour, so the midpoint is well clear of the window span below.
    file.duration_ms = Some(3_600_000);
    let session = &format!("past-midpoint-{}", uuid::Uuid::new_v4());
    let anchor = 3_000; // past 1,800 s
    let window = 200;

    let never = |_tmp: PathBuf, _f: MediaFile, _i: i64, _a: i64, _w: i64| async move {
        std::future::pending::<()>().await;
        Ok(())
    };

    assert!(
        !warm_vtt_window_with(
            session,
            None,
            dir.path(),
            &file,
            0,
            anchor,
            window,
            None,
            never
        )
        .await,
        "a healthy whole-track warm keeps the midpoint rule"
    );
    assert_eq!(
        peak_window_flights_for_test(session),
        0,
        "and starts nothing at all"
    );

    remember_whole_track_failure_for_test(
        dir.path(),
        &file,
        0,
        "the source could not be read",
        Duration::from_secs(90),
    )
    .await;

    assert!(
        warm_vtt_window_with(
            session,
            None,
            dir.path(),
            &file,
            0,
            anchor,
            window,
            None,
            never
        )
        .await,
        "a dead whole-track warm is not a reason to leave the second half blank"
    );
    // The flight is owned the moment `warm_vtt_window_with` returns true;
    // the producer itself starts one poll later, which is what this yield
    // is for. The count is the contract — one per playback, never two.
    tokio::task::yield_now().await;
    assert_eq!(
        peak_window_flights_for_test(session),
        1,
        "and it is still one flight per playback"
    );

    release_session_window(session).await;
    forget_failure(&vtt_path(dir.path(), &file, 0)).await;
}

#[tokio::test]
async fn subtitle_readiness_names_only_the_window_that_can_serve_it() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let whole = vtt_path(dir.path(), &file, 0);
    let wanted = vtt_window_path(dir.path(), &file, 0, 0, 200);
    let unrelated = vtt_window_path(dir.path(), &file, 0, 200, 200);

    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Absent
    );

    tokio::fs::write(&unrelated, b"WEBVTT\n\nunrelated\n")
        .await
        .expect("unrelated window");
    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Absent,
        "a neighbouring window cannot make this demand ready"
    );

    warmups().lock().await.insert(whole.clone());
    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Warming
    );
    warmups().lock().await.remove(&whole);

    extractions()
        .lock()
        .await
        .insert(wanted.clone(), Arc::new(Extraction::new(false)));
    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Warming
    );
    extractions().lock().await.remove(&wanted);

    remember_failure(&whole, "failed", Duration::from_secs(60)).await;
    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Failed
    );
    forget_failure(&whole).await;

    tokio::fs::write(&wanted, b"WEBVTT\n\n00:00:12.000 --> 00:00:13.000\nready\n")
        .await
        .expect("wanted window");
    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Ready
    );
    tokio::fs::remove_file(&wanted)
        .await
        .expect("remove window");

    tokio::fs::write(&whole, b"WEBVTT\n\nwhole\n")
        .await
        .expect("whole track");
    assert_eq!(
        sidecar_state_for_demand(dir.path(), &file, 0, 12, 200).await,
        SidecarState::Ready
    );
}

#[tokio::test]
async fn whole_track_publication_prunes_only_its_fingerprint_windows() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let mut other = file.clone();
    other.mtime += 1;
    let first = vtt_window_path(dir.path(), &file, 0, 0, 200);
    let second = vtt_window_path(dir.path(), &file, 0, 200, 200);
    let other_window = vtt_window_path(dir.path(), &other, 0, 0, 200);
    for path in [&first, &second, &other_window] {
        tokio::fs::write(path, b"WEBVTT\n\nwindow\n")
            .await
            .expect("window sidecar");
    }

    ensure_vtt_with(dir.path(), &file, 0, None, |tmp, _, _| async move {
        tokio::fs::write(tmp, b"WEBVTT\n\nwhole\n")
            .await
            .map_err(|error| error.to_string())
    })
    .await
    .expect("publish whole track");

    assert!(tokio::fs::metadata(&first).await.is_err());
    assert!(tokio::fs::metadata(&second).await.is_err());
    assert!(
        tokio::fs::metadata(&other_window).await.is_ok(),
        "another source fingerprint keeps its windows"
    );
}

#[tokio::test]
async fn cold_extraction_is_deduplicated_and_survives_waiter_cancellation() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();

    let first = {
        let dir = dir.path().to_owned();
        let file = file.clone();
        let runs = Arc::clone(&runs);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            ensure_vtt_with(&dir, &file, 0, None, move |tmp, _, _| async move {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = started_tx.send(());
                let _permit = release.acquire().await.expect("release");
                tokio::fs::write(tmp, "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nhello\n")
                    .await
                    .map_err(|e| e.to_string())
            })
            .await
        })
    };
    started_rx.await.expect("extraction started");

    // A second cold request joins the same extraction. Dropping the first
    // simulates AVPlayer timing out while ffmpeg is still reading the MKV.
    let second = {
        let dir = dir.path().to_owned();
        let file = file.clone();
        let runs = Arc::clone(&runs);
        tokio::spawn(async move {
            ensure_vtt_with(&dir, &file, 0, None, move |_, _, _| async move {
                runs.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
                Err("a deduplicated runner must never execute".into())
            })
            .await
        })
    };
    first.abort();
    release.add_permits(1);

    // A LIVENESS bound, not a latency one: the assertion is that an
    // aborted waiter does not strand the extraction, and any finite
    // deadline proves that. Two seconds did not — this suite runs on
    // 2-core CI runners, and a loaded box missed it while the code was
    // perfectly correct. Generous enough to never lie, short enough that
    // a genuine hang still fails the run instead of hanging it.
    let published = tokio::time::timeout(std::time::Duration::from_secs(30), second)
        .await
        .expect("an aborted waiter must not strand the extraction")
        .expect("waiter task")
        .expect("published VTT");
    assert_eq!(
        runs.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "only the owner runs extraction"
    );
    assert_eq!(published, vtt_path(dir.path(), &file, 0));
    assert!(tokio::fs::metadata(&published).await.is_ok());

    let mut entries = tokio::fs::read_dir(dir.path()).await.expect("read cache");
    while let Some(entry) = entries.next_entry().await.expect("entry") {
        assert!(
            !entry.file_name().to_string_lossy().starts_with(".tmp-"),
            "a completed extraction must not remain unpublished"
        );
    }
}

#[tokio::test]
async fn concurrent_invalid_sidecar_repair_cannot_remove_the_replacement() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    tokio::fs::write(&cached, vec![b'x'; 65])
        .await
        .expect("oversized stale sidecar");
    let limits = ExtractionLimits {
        max_sidecar_bytes: 64,
        ..ExtractionLimits::default()
    };
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let first = {
        let dir = dir.path().to_owned();
        let file = file.clone();
        let runs = Arc::clone(&runs);
        let release = Arc::clone(&release);
        tokio::spawn(async move {
            ensure_vtt_bounded(&dir, &file, 0, limits, move |tmp, _, _| async move {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = started_tx.send(());
                let _permit = release.acquire().await.expect("release repair");
                tokio::fs::write(tmp, b"WEBVTT\n")
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
        })
    };
    started_rx.await.expect("repair started");
    let second = {
        let dir = dir.path().to_owned();
        let file = file.clone();
        let runs = Arc::clone(&runs);
        tokio::spawn(async move {
            ensure_vtt_bounded(&dir, &file, 0, limits, move |_, _, _| async move {
                runs.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
                Err("concurrent repair must join the owner".to_owned())
            })
            .await
        })
    };
    tokio::task::yield_now().await;
    release.add_permits(1);
    assert_eq!(
        first.await.expect("first waiter").expect("first repair"),
        cached
    );
    assert_eq!(
        second.await.expect("second waiter").expect("joined repair"),
        cached
    );
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        tokio::fs::read(&cached).await.expect("published sidecar"),
        b"WEBVTT\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn http_sidecar_reads_reject_a_symlink_replacement() {
    let dir = crate::test_tempdir().expect("cache");
    let outside = tempfile::NamedTempFile::new().expect("outside file");
    std::fs::write(outside.path(), b"outside subtitle bytes").expect("outside bytes");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    tokio::fs::write(&cached, b"WEBVTT\n\noriginal\n")
        .await
        .expect("warm sidecar");
    tokio::fs::remove_file(&cached)
        .await
        .expect("remove warm path");
    std::os::unix::fs::symlink(outside.path(), &cached).expect("replace with symlink");

    let observed = read_cached_vtt(dir.path(), &file, 0).await;
    assert!(
        !matches!(observed, Ok(Some(bytes)) if bytes == b"outside subtitle bytes"),
        "the HTTP path must never follow a replacement sidecar symlink"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn burn_in_keeps_the_exact_bounded_sidecar_handle() {
    use std::io::{Read, Seek};

    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let original = b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\noriginal\n";
    tokio::fs::write(&cached, original)
        .await
        .expect("warm sidecar");
    let mut held = ensure_vtt_file(dir.path(), &file, 0, crate::subtitles::TEST_TRACK)
        .await
        .expect("held subtitle handle");
    let replacement = dir.path().join("replacement.vtt");
    tokio::fs::write(&replacement, b"WEBVTT\n\nreplacement\n")
        .await
        .expect("replacement bytes");
    tokio::fs::rename(&replacement, &cached)
        .await
        .expect("replace sidecar path");

    held.rewind().expect("rewind held sidecar");
    let mut bytes = Vec::new();
    held.read_to_end(&mut bytes).expect("read held sidecar");
    assert_eq!(bytes, original);
    assert_ne!(
        tokio::fs::read(&cached).await.expect("replacement"),
        original
    );
}

#[cfg(unix)]
#[tokio::test]
async fn extraction_never_publishes_a_symlink_swapped_temp_file() {
    let dir = crate::test_tempdir().expect("cache");
    let outside = tempfile::NamedTempFile::new().expect("outside file");
    std::fs::write(outside.path(), b"WEBVTT\n\noutside\n").expect("outside bytes");
    let file = media_file(dir.path().join("source.mkv"));
    let outside_path = outside.path().to_owned();
    let result = ensure_vtt_bounded(
        dir.path(),
        &file,
        0,
        ExtractionLimits::default(),
        move |tmp, _, _| async move {
            std::os::unix::fs::symlink(outside_path, tmp).map_err(|error| error.to_string())
        },
    )
    .await;

    assert!(result.is_err());
    assert!(tokio::fs::symlink_metadata(vtt_path(dir.path(), &file, 0))
        .await
        .is_err());
    assert_eq!(
        std::fs::read(outside.path()).expect("outside survives"),
        b"WEBVTT\n\noutside\n"
    );
}

/// Real time, deliberately: the bounds under test are injected small, so
/// the suite proves them in milliseconds without a paused clock — which
/// here would be a trap, since every task in this test parks in file IO
/// and the runtime would leap straight to the extraction deadline.
fn wedged_limits() -> ExtractionLimits {
    ExtractionLimits {
        timeout: Duration::from_millis(150),
        negative_ttl: Duration::from_secs(60),
        ..ExtractionLimits::default()
    }
}

/// A cold sidecar on a large source is not a failure and must not be paid
/// for by whoever asked first.
///
/// The extraction reads the whole container — 79.5 GB for file 5208, 402 s
/// measured, to produce 18,866 bytes — so a caller that waits for it
/// inherits a runtime no start budget can contain. The wait is bounded and
/// the *extraction* is not: it must still finish, publish, and be there
/// for the next caller.
#[tokio::test]
async fn a_cold_sidecar_gives_the_caller_its_budget_back_and_keeps_extracting() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let limits = || ExtractionLimits {
        join_budget: Duration::from_millis(50),
        ..ExtractionLimits::default()
    };
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let finished = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    let finished_for_run = Arc::clone(&finished);
    let slow = ensure_vtt_bounded(
        dir.path(),
        &file,
        0,
        limits(),
        move |tmp, _, _| async move {
            // Longer than the join budget, shorter than the extraction's own.
            let _ = release_rx.await;
            tokio::fs::write(&tmp, b"WEBVTT\n\ncold\n")
                .await
                .map_err(|error| error.to_string())?;
            finished_for_run.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        },
    )
    .await;

    let why = slow.expect_err("a caller must not inherit a full-source read");
    assert!(
        is_sidecar_pending_error(&why),
        "the refusal names a pending artifact rather than a failure, got {why}"
    );

    // Nothing was cancelled: releasing the extraction still publishes.
    release_tx.send(()).expect("release the extraction");
    for _ in 0..200 {
        if finished.load(std::sync::atomic::Ordering::SeqCst) == 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        finished.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "bounding the wait must not abandon the extraction"
    );

    // And the next caller finds it warm, which is the whole point of
    // letting the detached extraction run on. This one waits on the
    // unbounded budget on purpose: it is asserting that the work was not
    // abandoned, not racing the publish that proves it.
    let warm = ensure_vtt_bounded(
        dir.path(),
        &file,
        0,
        ExtractionLimits::default(),
        move |_, _, _| async move { Err("a published sidecar must not be re-extracted".into()) },
    )
    .await
    .expect("the published sidecar is served to the next caller");
    assert_eq!(
        tokio::fs::read(&warm).await.expect("published sidecar"),
        b"WEBVTT\n\ncold\n"
    );
}

/// P1-4: a stalled NAS read used to park every waiter forever on
/// `notified()`, and each following segment request relaunched the same
/// doomed multi-GB scan. Both waiters must come back with a bounded error,
/// and the request after them must be answered from the memo.
#[tokio::test]
async fn a_wedged_extraction_times_out_and_the_failure_is_memoized() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();

    let first = {
        let dir = dir.path().to_owned();
        let file = file.clone();
        let runs = Arc::clone(&runs);
        tokio::spawn(async move {
            ensure_vtt_bounded(&dir, &file, 0, wedged_limits(), move |_, _, _| async move {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = started_tx.send(());
                // The wedge: an ffmpeg that never returns and never errors.
                tokio::time::sleep(Duration::from_secs(3_600)).await;
                Ok(())
            })
            .await
        })
    };
    started_rx.await.expect("extraction started");

    // Joins the same flight, the way a second segment request would.
    let second = {
        let dir = dir.path().to_owned();
        let file = file.clone();
        let runs = Arc::clone(&runs);
        tokio::spawn(async move {
            ensure_vtt_bounded(&dir, &file, 0, wedged_limits(), move |_, _, _| async move {
                runs.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
                Err("a deduplicated runner must never execute".into())
            })
            .await
        })
    };

    for waiter in [first, second] {
        let observed = tokio::time::timeout(Duration::from_secs(10), waiter)
            .await
            .expect("a wedged producer must not park its waiters")
            .expect("waiter task");
        let why = observed.expect_err("a wedged extraction cannot publish");
        assert!(
            why.contains("timed out"),
            "waiters observe the bounded error, got {why}"
        );
    }

    // The memo is written before the flight is dropped, so by the time a
    // waiter has its answer a fresh request is already covered.
    let runs_for_repeat = Arc::clone(&runs);
    let repeat = ensure_vtt_bounded(
        dir.path(),
        &file,
        0,
        wedged_limits(),
        move |_, _, _| async move {
            runs_for_repeat.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
            Err("a memoized failure must not relaunch the scan".into())
        },
    )
    .await;
    assert!(repeat.is_err(), "the memo answers with the same failure");
    assert_eq!(
        runs.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "one scan per memo window, not one per request"
    );
    forget_failure(&vtt_path(dir.path(), &file, 0)).await;
}

/// The other side of the TTL comparison: an expired memo must not become a
/// permanent tomb for a track whose cause has since been fixed, and the
/// success that follows must clear it outright rather than leave a corpse
/// in the map.
#[tokio::test]
async fn an_expired_memo_relaunches_and_success_clears_it() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let key = vtt_path(dir.path(), &file, 0);
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // A zero TTL is a memo that is written and already expired: the
    // deterministic version of "the window has passed", with no wall clock
    // in the test.
    let expired = ExtractionLimits {
        negative_ttl: Duration::ZERO,
        ..ExtractionLimits::default()
    };

    let runs_for_failure = Arc::clone(&runs);
    let failed = ensure_vtt_bounded(dir.path(), &file, 0, expired, move |_, _, _| async move {
        runs_for_failure.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err("no such stream".into())
    })
    .await;
    assert!(failed.is_err(), "the first attempt fails");
    assert!(
        negative_memos().lock().await.contains_key(&key),
        "the failure was memoized, expired or not"
    );

    let runs_for_success = Arc::clone(&runs);
    let published =
        ensure_vtt_bounded(dir.path(), &file, 0, expired, move |tmp, _, _| async move {
            runs_for_success.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::fs::write(tmp, "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nhello\n")
                .await
                .map_err(|e| e.to_string())
        })
        .await
        .expect("an expired memo cannot block a working extraction");

    assert_eq!(published, key);
    assert_eq!(
        runs.load(std::sync::atomic::Ordering::SeqCst),
        2,
        "the expired memo let the second attempt run"
    );
    assert!(
        !negative_memos().lock().await.contains_key(&key),
        "a published sidecar invalidates the memo"
    );
}

#[tokio::test]
async fn an_empty_sidecar_is_rejected_and_negative_memoized() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let limits = ExtractionLimits {
        negative_ttl: Duration::from_secs(60),
        ..ExtractionLimits::default()
    };

    let runs_for_first = Arc::clone(&runs);
    let why = ensure_vtt_bounded(dir.path(), &file, 0, limits, move |tmp, _, _| async move {
        runs_for_first.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        tokio::fs::write(tmp, b"")
            .await
            .map_err(|error| error.to_string())
    })
    .await
    .expect_err("an empty sidecar is not publishable");
    assert!(why.contains("empty"), "the error identifies empty output");
    assert!(!cached.exists(), "empty output must not be published");

    let runs_for_repeat = Arc::clone(&runs);
    let repeated = ensure_vtt_bounded(dir.path(), &file, 0, limits, move |_, _, _| async move {
        runs_for_repeat.fetch_add(100, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    })
    .await;
    assert!(repeated.is_err(), "the negative memo suppresses a rescan");
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    forget_failure(&cached).await;
}

/// P2-4: the sidecar is re-read whole for every segment request, so a
/// pathological track must be refused at publish — and refused the way any
/// other failure is, leaving neither a cache entry nor a temp file.
#[tokio::test]
async fn an_oversized_sidecar_is_rejected_and_leaves_no_file() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let limits = ExtractionLimits {
        max_sidecar_bytes: 64,
        negative_ttl: Duration::ZERO,
        ..ExtractionLimits::default()
    };

    let why = ensure_vtt_bounded(dir.path(), &file, 0, limits, |tmp, _, _| async move {
        tokio::fs::write(tmp, "WEBVTT\n".to_string() + &"x".repeat(4_096))
            .await
            .map_err(|e| e.to_string())
    })
    .await
    .expect_err("an oversized sidecar is not publishable");
    assert!(why.contains("cap"), "the error names the cap, got {why}");

    assert!(
        tokio::fs::metadata(vtt_path(dir.path(), &file, 0))
            .await
            .is_err(),
        "a rejected sidecar must never appear under its cache name"
    );
    let mut entries = tokio::fs::read_dir(dir.path()).await.expect("read cache");
    while let Some(entry) = entries.next_entry().await.expect("entry") {
        assert!(
            !entry.file_name().to_string_lossy().starts_with(".tmp-"),
            "and its temp file must be gone too"
        );
    }
}

/// The interleaving the test above only hits by luck, stated directly.
///
/// A request reads the cache, misses, and reaches the registry a moment
/// later — by which time the owner has renamed its sidecar into place and
/// retired its entry. There is no flight left to join, and the stale miss
/// says nothing is there. Owning a second extraction at that point is the
/// bug; [`enlist`] must read the cache again under the lock and hand back
/// the published answer.
#[tokio::test]
async fn a_sidecar_published_after_the_cache_read_is_joined_not_re_extracted() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    tokio::fs::write(&cached, "WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nhello\n")
        .await
        .expect("publish");

    // Exactly the state a request finds in that window: sidecar on disk,
    // registry empty for this key.
    assert!(
        !extractions().lock().await.contains_key(&cached),
        "no flight is registered for a retired extraction"
    );
    assert!(
        matches!(
            enlist(&cached, MAX_SIDECAR_BYTES, false).await,
            Flight::Published
        ),
        "a published sidecar must never be re-owned"
    );
    assert!(
        !extractions().lock().await.contains_key(&cached),
        "and deciding must not leave a flight behind"
    );

    // The other two arms still work: an unpublished key is owned once and
    // joined thereafter.
    let missing = vtt_path(dir.path(), &file, 1);
    assert!(matches!(
        enlist(&missing, MAX_SIDECAR_BYTES, false).await,
        Flight::Own(_)
    ));
    assert!(matches!(
        enlist(&missing, MAX_SIDECAR_BYTES, false).await,
        Flight::Join(_)
    ));
    extractions().lock().await.remove(&missing);
}

async fn ffmpeg_and_ffprobe_present() -> bool {
    for tool in [ffmpeg_bin(), crate::ffmpeg::ffprobe_bin()] {
        let present = tokio::process::Command::new(tool)
            .arg("-version")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success());
        if !present {
            return false;
        }
    }
    true
}

fn subtitle(index: i64, codec: &str) -> plurx_core::domain::SubtitleStream {
    plurx_core::domain::SubtitleStream {
        index,
        codec: codec.into(),
        language: Some("eng".into()),
        title: None,
        default: false,
        forced: false,
        hearing_impaired: false,
    }
}

/// A Matroska file whose picture blocks are 20 KB of filler and whose two
/// subtitle tracks are cued block by block, written to disk.
fn cue_indexed_file(
    dir: &Path,
    id: i64,
    fixture: crate::mkv_sparse::fixture::Fixture,
) -> MediaFile {
    let bytes = fixture.build();
    let path = dir.join(format!("cue-indexed-{id}.mkv"));
    std::fs::write(&path, &bytes).expect("fixture file");
    let mut file = media_file(path);
    file.id = id;
    file.size = bytes.len() as i64;
    file.mtime = modified_seconds(&file.path);
    file.subtitle_streams = vec![subtitle(0, "subrip"), subtitle(1, "hdmv_pgs_subtitle")];
    file
}

/// The scanner identity a source fence checks a reopened file against.
fn modified_seconds(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_secs() as i64)
}

const TEST_WORK: crate::process_control::ChildWork =
    crate::process_control::ChildWork::realtime("subtitle cue-index test");

/// The defect: every embedded-subtitle reader demuxed the picture to find
/// the subtitle packets, so a 4K remux's whole track ran for the length of
/// a source pass. A track whose cues provably name every block is read
/// through them, and the answer is the one the demux gives.
#[tokio::test]
async fn a_cue_indexed_track_is_extracted_without_demuxing_the_source() {
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let dir = crate::test_tempdir().expect("dir");
    let indexed = cue_indexed_file(dir.path(), 9_101, Default::default());
    let sparse = dir.path().join("sparse.vtt");
    extract_vtt(&sparse, &indexed, 0, TEST_WORK)
        .await
        .expect("cue-indexed extraction");
    assert_eq!(vtt_routes_for_test(indexed.id), ["cue-index"]);
    let sparse = std::fs::read_to_string(&sparse).expect("sparse vtt");
    for cue in ["first line", "second line", "third line"] {
        assert!(sparse.contains(cue), "missing {cue:?} in {sparse}");
    }
    // Use the provisioned demuxer's timeline as the reference: its treatment
    // of a container's codec delay can differ across supported FFmpeg builds.
    // The same bytes without the proof take the demux, and agree.
    let unproven = cue_indexed_file(
        dir.path(),
        9_102,
        crate::mkv_sparse::fixture::Fixture {
            frames: Vec::new(),
            ..Default::default()
        },
    );
    let demuxed = dir.path().join("demuxed.vtt");
    extract_vtt(&demuxed, &unproven, 0, TEST_WORK)
        .await
        .expect("demux extraction");
    assert_eq!(vtt_routes_for_test(unproven.id), ["demux"]);
    assert_eq!(
        std::fs::read_to_string(&demuxed).expect("demuxed vtt"),
        sparse,
        "the cue index changes how the track is read, not what it says"
    );
}

/// Burn a track from a cold cache; the sidecar's bytes and its cue times.
async fn cold_burn(dir: &Path, file: &MediaFile, index: i64) -> (Vec<u8>, Vec<String>) {
    let off = crate::subtitle_source::StoreAccess::off();
    cold_burn_with(dir, file, index, &off).await
}

async fn cold_burn_with(
    dir: &Path,
    file: &MediaFile,
    index: i64,
    stored: &crate::subtitle_source::StoreAccess,
) -> (Vec<u8>, Vec<String>) {
    let BurnSource::File(mut handle) = ensure_burn_source(
        &dir.join(format!("burn-{}", file.id)),
        file,
        index,
        None,
        SIDECAR_JOIN_UNBOUNDED,
        stored,
        crate::process_control::ChildClass::Background,
    )
    .await
    .expect("burn sidecar") else {
        panic!("the track has cues to burn");
    };
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut handle, &mut bytes).expect("sidecar bytes");
    let copy = dir.join(format!("burn-{}.mks", file.id));
    std::fs::write(&copy, &bytes).expect("sidecar copy");
    let probed = std::process::Command::new(crate::ffmpeg::ffprobe_bin())
        .args(["-v", "error", "-select_streams", "s:0"])
        .args(["-show_entries", "packet=pts_time,duration_time"])
        .args(["-of", "csv=p=0"])
        .arg(&copy)
        .output()
        .expect("ffprobe");
    assert!(probed.status.success(), "{probed:?}");
    let cues = String::from_utf8(probed.stdout)
        .expect("utf8")
        .lines()
        .map(str::to_owned)
        .collect();
    (bytes, cues)
}

/// The defect: a cold burn read the whole film to find one subtitle track —
/// 402 s for a 79.5 GB remux — while the start waits 5 s for it. The track's
/// own blocks give the same cues, at the same times, with the same fonts.
#[tokio::test]
async fn a_cue_indexed_burn_track_is_extracted_without_demuxing_the_source() {
    use crate::mkv_sparse::fixture::{Block, Fixture};
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let dir = crate::test_tempdir().expect("dir");
    let font = b"plurx-embedded-font".repeat(64);
    // `start` puts the container's first timestamp away from zero, which is
    // what the two routes rebase differently.
    let styled = |id, start: u64, frames: Vec<(u64, u64)>| {
        let mut file = cue_indexed_file(
            dir.path(),
            id,
            Fixture {
                tracks: vec![
                    (1, 2, "A_PCM/INT/LIT"),
                    (2, 17, "S_TEXT/ASS"),
                    (3, 17, "S_HDMV/PGS"),
                ],
                clusters: vec![
                    (
                        start,
                        vec![Block::media(0), Block::text(2, 100, "first line", 900)],
                    ),
                    (
                        start + 5000,
                        vec![
                            Block::media(0),
                            Block::text(2, 250, "second line", 1200),
                            Block::text(3, 300, "bitmap", 500),
                        ],
                    ),
                    (
                        start + 10_000,
                        vec![Block::media(0), Block::text(2, 10, "third line", 800)],
                    ),
                ],
                frames,
                font: Some(("Embedded.ttf", font.clone())),
                ..Default::default()
            },
        );
        file.subtitle_streams = vec![subtitle(0, "ass"), subtitle(1, "hdmv_pgs_subtitle")];
        file
    };
    let carries_font = |bytes: &[u8]| bytes.windows(font.len()).any(|part| part == font);

    for (id, start) in [(9_120, 0), (9_130, 7_500)] {
        // Ordinal 0 is the styled track, 1 the picture track.
        for (index, expected) in [(0, 3), (1, 1)] {
            let indexed = styled(id + index, start, vec![(2, 3), (3, 1)]);
            let (bytes, cues) = cold_burn(dir.path(), &indexed, index).await;
            assert_eq!(burn_routes_for_test(indexed.id), ["cue-index"]);
            assert_eq!(cues.len(), expected, "every cue of the track: {cues:?}");
            assert_eq!(
                carries_font(&bytes),
                index == 0,
                "libass draws the styled track with its fonts; a picture needs none"
            );

            // The same bytes without the proof take the demux, and agree.
            let unproven = styled(id + 5 + index, start, Vec::new());
            let (demuxed, demuxed_cues) = cold_burn(dir.path(), &unproven, index).await;
            assert_eq!(burn_routes_for_test(unproven.id), ["source"]);
            assert!(carries_font(&demuxed));
            assert_eq!(cues, demuxed_cues, "track {index}, start {start} ms");
        }
    }
}

/// The store keeps a styled track alone, so a burn from it was drawn in a
/// substituted font. The source's fonts join it without a demux, and the cues
/// stay where the demux puts them; a source without fonts is copied as it was.
#[tokio::test]
async fn a_stored_styled_track_is_burned_with_the_sources_fonts() {
    use crate::mkv_sparse::fixture::{Block, Fixture};
    use crate::subtitle_source::{
        self as store, testing, RepresentationFormat, TrackKind, Verdict,
    };
    use sha2::Digest;
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let _counters = testing::counter_lock().lock().await;
    let dir = crate::test_tempdir().expect("dir");
    let font = b"plurx-embedded-font".repeat(64);
    for (id, font) in [(9_140, Some(font)), (9_141, None)] {
        let mut file = cue_indexed_file(
            dir.path(),
            id,
            Fixture {
                tracks: vec![(1, 2, "A_PCM/INT/LIT"), (2, 17, "S_TEXT/ASS")],
                clusters: vec![
                    (
                        7_500,
                        vec![Block::media(0), Block::text(2, 100, "one", 900)],
                    ),
                    (
                        12_500,
                        vec![Block::media(0), Block::text(2, 250, "two", 1200)],
                    ),
                ],
                // Unproven, so the reference below is the full demux.
                frames: Vec::new(),
                font: font.clone().map(|font| ("Embedded.ttf", font)),
                ..Default::default()
            },
        );
        file.subtitle_streams = vec![subtitle(0, "ass")];
        let (demuxed, demuxed_cues) = cold_burn(dir.path(), &file, 0).await;
        assert_eq!(burn_routes_for_test(id), ["source"]);

        // What the producer stores: the track, and nothing beside it.
        let track = dir.path().join(format!("stored-{id}.mks"));
        let made = std::process::Command::new(ffmpeg_bin())
            .args(["-v", "error", "-nostdin", "-y", "-i"])
            .arg(&file.path)
            .args(["-map", "0:s:0", "-c:s", "copy", "-f", "matroska"])
            .args(["-fflags", "+bitexact"])
            .arg(&track)
            .output()
            .expect("ffmpeg");
        assert!(made.status.success(), "{made:?}");
        let bytes = std::fs::read(&track).expect("stored track");
        let root = dir.path().join("runtime").join(store::STORE_DIR);
        let sha256 = hex::encode(sha2::Sha256::digest(&bytes));
        let name = store::representation_file_name(0, RepresentationFormat::Matroska, &sha256)
            .expect("name");
        let local = store::file_dir(&root, id);
        std::fs::create_dir_all(&local).expect("local store");
        std::fs::write(local.join(&name), &bytes).expect("stored Matroska");
        testing::write_manifest(
            &root,
            id,
            testing::stamp_of(&file.path),
            vec![store::TrackEntry {
                ordinal: 0,
                kind: TrackKind::TextStyled,
                representations: vec![store::RepresentationEntry {
                    format: RepresentationFormat::Matroska,
                    origin: store::RepresentationOrigin::Extracted,
                    verdict: Verdict::Kept,
                    attempts: 1,
                    file: Some(name),
                    sha256: Some(sha256),
                    bytes: bytes.len() as u64,
                }],
                verdict: Verdict::Kept,
                attempts: 1,
                file: None,
                sha256: None,
            }],
        );
        let cold = dir.path().join("from-store");
        std::fs::create_dir_all(&cold).expect("cold cache");
        let access = store::StoreAccess::new(root.clone(), true);
        // A source whose fonts cannot be read right now — here, one that
        // disagrees with its scan — still starts, and is asked again.
        let mut unreadable = file.clone();
        unreadable.subtitle_streams.push(subtitle(1, "subrip"));
        let (plain, _) = cold_burn_with(&cold, &unreadable, 0, &access).await;
        assert_eq!(plain, bytes, "the stored track, as it is");
        assert_eq!(burn_routes_for_test(id), ["source", "store"]);
        let (burned, cues) = cold_burn_with(&cold, &file, 0, &access).await;
        assert_eq!(cues, demuxed_cues, "the fonts do not move a cue");
        assert_eq!(cues.len(), 2);
        let route = burn_routes_for_test(id).last().cloned();
        match font {
            Some(font) => {
                let carries = |bytes: &[u8]| bytes.windows(font.len()).any(|part| part == font);
                assert_eq!(route, Some("store+fonts"));
                assert!(!carries(&bytes), "the store has the track alone");
                assert!(carries(&burned) && carries(&demuxed));
            }
            None => {
                assert_eq!(route, Some("store"));
                assert_eq!(burned, bytes, "nothing to add, so nothing is rewritten");
            }
        }
    }
}

/// A track the statistics prove empty burns nothing, and the film is not read
/// to learn it.
#[tokio::test]
async fn a_cue_indexed_empty_track_burns_nothing_without_a_demux() {
    use crate::mkv_sparse::fixture::{Block, Fixture};
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let dir = crate::test_tempdir().expect("dir");
    let file = cue_indexed_file(
        dir.path(),
        9_113,
        Fixture {
            clusters: vec![(0, vec![Block::media(0), Block::text(3, 300, "bitmap", 500)])],
            frames: vec![(2, 0), (3, 1)],
            ..Default::default()
        },
    );
    let answer = ensure_burn_source(
        &dir.path().join("burn"),
        &file,
        0,
        None,
        SIDECAR_JOIN_UNBOUNDED,
        &crate::subtitle_source::StoreAccess::off(),
        crate::process_control::ChildClass::Background,
    )
    .await
    .expect("an empty track is an answer");
    assert!(matches!(answer, BurnSource::Nothing));
    assert!(burn_routes_for_test(file.id).is_empty());
}

/// The subset is staged in the sidecar's own cache directory. It used the
/// system temporary directory, which the shipped unit makes read-only, so
/// every indexed track fell back to demuxing the whole source there.
#[cfg(unix)]
#[tokio::test]
async fn a_cue_indexed_track_needs_no_system_temp_directory() {
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let Some(root) = crate::without_system_temp(
        "subtitles::tests::a_cue_indexed_track_needs_no_system_temp_directory",
    ) else {
        return;
    };
    let indexed = cue_indexed_file(&root, 9_103, Default::default());
    let whole = root.join("whole.vtt");
    extract_vtt(&whole, &indexed, 0, TEST_WORK)
        .await
        .expect("cue-indexed extraction");
    let window = root.join("window.vtt");
    extract_vtt_window(&window, &indexed, 0, 0, 60)
        .await
        .expect("cue-indexed window");
    assert_eq!(
        vtt_routes_for_test(indexed.id),
        ["cue-index", "cue-index-window"]
    );
}

/// A window costs the reads for its own cues wherever it sits in the file;
/// the demuxed window read the container up to the span's end.
#[tokio::test]
async fn a_cue_indexed_window_reads_only_its_span() {
    use crate::mkv_sparse::fixture::{Block, Fixture};
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let dir = crate::test_tempdir().expect("dir");
    let fixture = || Fixture {
        clusters: vec![
            (0, vec![Block::media(0), Block::text(2, 100, "before", 900)]),
            (
                250_000,
                vec![Block::media(0), Block::text(2, 10, "inside", 1_500)],
            ),
            (
                520_000,
                vec![Block::media(0), Block::text(2, 20, "after", 700)],
            ),
        ],
        frames: vec![(2, 3), (3, 0)],
        ..Default::default()
    };
    let file = cue_indexed_file(dir.path(), 9_103, fixture());
    let window = dir.path().join("window.vtt");
    extract_vtt_window(&window, &file, 0, 200, 200)
        .await
        .expect("cue-indexed window");
    assert_eq!(vtt_routes_for_test(file.id), ["cue-index-window"]);
    let window = std::fs::read_to_string(&window).expect("window vtt");
    let unproven = cue_indexed_file(
        dir.path(),
        9_104,
        Fixture {
            frames: Vec::new(),
            ..fixture()
        },
    );
    let reference = dir.path().join("demux-window.vtt");
    extract_vtt_window(&reference, &unproven, 0, 200, 200)
        .await
        .expect("reference demux window");
    assert_eq!(
        std::fs::read_to_string(&reference).expect("reference VTT"),
        window,
        "the indexed window must retain the provisioned demuxer's source timeline"
    );
    assert!(
        !window.contains("before") && !window.contains("after"),
        "{window}"
    );
}

#[tokio::test]
async fn a_cold_window_recovers_cues_older_than_its_preroll() {
    use crate::mkv_sparse::fixture::{Block, Fixture};
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let dir = crate::test_tempdir().expect("dir");
    // Keep the first subtitle beyond the header probe. The 130 s seek
    // prerolls to 70 s, after the starts of both still-visible cues.
    let fixture = || Fixture {
        clusters: vec![
            (0, vec![Block::media(0), Block::media(40)]),
            (10_000, vec![Block::media(0), Block::media(40)]),
            (20_000, vec![Block::text(2, 0, "first sign", 116_000)]),
            (40_000, vec![Block::text(2, 0, "second sign", 92_000)]),
            (55_000, vec![Block::text(2, 0, "expired", 40_000)]),
            (128_000, vec![Block::media(0)]),
        ],
        frames: vec![(2, 3), (3, 0)],
        ..Default::default()
    };
    let file = cue_indexed_file(dir.path(), 9_105, fixture());
    let path = dir.path().join("window.vtt");
    extract_vtt_window(&path, &file, 0, 130, 200)
        .await
        .expect("cold window");
    assert_eq!(vtt_routes_for_test(file.id), ["cue-index-window"]);
    let window = std::fs::read_to_string(path).expect("window VTT");
    assert!(window.contains("first sign") && window.contains("second sign"));
    assert!(!window.contains("expired"));

    let reference = cue_indexed_file(
        dir.path(),
        9_106,
        Fixture {
            frames: Vec::new(),
            ..fixture()
        },
    );
    let path = dir.path().join("full.vtt");
    extract_vtt(&path, &reference, 0, TEST_WORK)
        .await
        .expect("full track");
    assert_eq!(vtt_routes_for_test(reference.id), ["demux"]);
    let full = std::fs::read(path).expect("full VTT");
    let expected =
        crate::subtitle_ranges::filter_absolute_window(&full, 130, 390).expect("absolute range");
    assert_eq!(window.as_bytes(), expected);
}

#[tokio::test]
async fn canceled_sparse_attempt_cannot_turn_into_full_source_demux() {
    let directory = crate::test_tempdir().expect("subtitle fixture");
    let file = media_file(directory.path().join("must-not-open-source.mkv"));
    let output = directory.path().join("must-not-publish.vtt");
    let cancellation = tokio_util::sync::CancellationToken::new();
    cancellation.cancel();
    let result = plurx_core::process::bounded::cancellable(
        cancellation,
        super::extract_vtt(&output, &file, 0, super::TEST_TRACK),
    )
    .await;
    assert!(result
        .expect_err("cancellation must stop rather than demux")
        .contains("cancelled"));
    assert!(!output.exists());
}

/// A flight admission over a fresh store whose software budget is `threads`.
async fn flight_admission(
    threads: usize,
) -> (
    crate::admission::Admissions,
    crate::subtitle_source::FlightAdmission,
) {
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
    store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &threads.to_string(),
        )
        .await
        .expect("budget");
    let admissions = crate::admission::Admissions::new();
    let port = crate::subtitle_source::FlightAdmission::new(admissions.clone(), store);
    (admissions, port)
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !done() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting until {what}"));
}

/// The boxed future a test extractor returns.
type ExtractionFuture = std::pin::Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// An extractor whose one child step (standing in for ffmpeg) runs on the
/// flight's thread: it counts itself, waits for `release`, then publishes.
fn child_step_extractor(
    runs: Arc<std::sync::atomic::AtomicUsize>,
    release: Arc<tokio::sync::Semaphore>,
) -> impl FnOnce(PathBuf, MediaFile, i64) -> ExtractionFuture + Send + 'static {
    move |tmp, _, _| {
        Box::pin(async move {
            on_flight_thread(async {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _go = release.acquire().await.expect("release");
                tokio::fs::write(&tmp, b"WEBVTT\n")
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
        })
    }
}

fn admitted_limits(admission_wait: std::time::Duration) -> ExtractionLimits {
    ExtractionLimits {
        admission_wait,
        ..ExtractionLimits::default()
    }
}

#[tokio::test]
async fn a_published_sidecar_takes_no_thread_even_when_none_is_free() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    tokio::fs::write(&cached, b"WEBVTT\n")
        .await
        .expect("sidecar");
    let (admissions, port) = flight_admission(1).await;
    let full = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Background)
        .expect("maintenance fills the budget");
    let answer = ensure_vtt_at(
        cached.clone(),
        dir.path(),
        &file,
        0,
        ExtractionLimits::default(),
        Some(FlightClaim::for_test(port, true)),
        |_, _, _| async { Err("a published sidecar must not extract".to_owned()) },
    )
    .await;
    assert_eq!(answer.expect("served from the cache"), cached);
    assert_eq!(
        admissions.software_in_use(),
        1,
        "no helper thread was taken"
    );
    drop(full);
}

#[tokio::test]
async fn only_the_child_step_holds_the_thread_not_the_rest_of_the_flight() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let (admissions, port) = flight_admission(4).await;
    let waiting = Arc::new(tokio::sync::Semaphore::new(0));
    let in_child = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let flight = {
        let (dir, file, cached) = (dir.path().to_owned(), file.clone(), cached.clone());
        let (waiting, in_child, release) = (
            Arc::clone(&waiting),
            Arc::clone(&in_child),
            Arc::clone(&release),
        );
        let claim = Some(FlightClaim::for_test(port, false));
        tokio::spawn(async move {
            ensure_vtt_at(
                cached,
                &dir,
                &file,
                0,
                ExtractionLimits::default(),
                claim,
                move |tmp, _, _| async move {
                    // A cluster wait or store read: no child, no thread.
                    let _ = waiting.acquire().await.expect("leave the wait");
                    on_flight_thread(async {
                        in_child.store(true, std::sync::atomic::Ordering::SeqCst);
                        let _go = release.acquire().await.expect("release");
                        tokio::fs::write(&tmp, b"WEBVTT\n")
                            .await
                            .map_err(|error| error.to_string())
                    })
                    .await
                },
            )
            .await
        })
    };
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(admissions.software_in_use(), 0, "waiting takes no thread");
    waiting.add_permits(1);
    until("the child step runs", || {
        in_child.load(std::sync::atomic::Ordering::SeqCst)
    })
    .await;
    assert_eq!(admissions.software_in_use(), 1);
    release.add_permits(1);
    assert_eq!(flight.await.expect("flight").expect("published"), cached);
    until("the thread comes back", || {
        admissions.software_in_use() == 0
    })
    .await;
}

#[tokio::test]
async fn waiters_share_one_thread_that_outlives_them_until_the_step_ends() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let (admissions, port) = flight_admission(4).await;
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let mut waiters = Vec::new();
    for _ in 0..3 {
        let (dir, file, cached) = (dir.path().to_owned(), file.clone(), cached.clone());
        let extract = child_step_extractor(Arc::clone(&runs), Arc::clone(&release));
        let claim = Some(FlightClaim::for_test(port.clone(), false));
        waiters.push(tokio::spawn(async move {
            ensure_vtt_at(
                cached,
                &dir,
                &file,
                0,
                ExtractionLimits::default(),
                claim,
                extract,
            )
            .await
        }));
    }
    until("the child step runs", || {
        runs.load(std::sync::atomic::Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(
        admissions.software_in_use(),
        1,
        "one thread for every waiter"
    );
    for waiter in waiters {
        waiter.abort();
        let _ = waiter.await;
    }
    assert_eq!(
        admissions.software_in_use(),
        1,
        "every waiter left, but the running step still holds its thread"
    );
    release.add_permits(1);
    until("the thread comes back", || {
        admissions.software_in_use() == 0
    })
    .await;
    // The thread comes back when the child step ends; the detached flight
    // validates and renames the sidecar into place after that.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !valid_sidecar(&cached, MAX_SIDECAR_BYTES).await {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the detached flight publishes its sidecar");
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_refused_step_answers_pending_and_the_next_request_extracts() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let (admissions, port) = flight_admission(1).await;
    let maintenance = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Background)
        .expect("maintenance holds the whole budget");
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(
        tokio::sync::Semaphore::MAX_PERMITS,
    ));
    let limits = admitted_limits(std::time::Duration::from_millis(300));
    let refused = ensure_vtt_at(
        cached.clone(),
        dir.path(),
        &file,
        0,
        limits,
        Some(FlightClaim::for_test(port.clone(), false)),
        child_step_extractor(Arc::clone(&runs), Arc::clone(&release)),
    )
    .await
    .expect_err("no thread is free");
    assert!(
        is_sidecar_pending_error(&refused),
        "a refusal is pending, not a failure: {refused}"
    );
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(
        remembered_failure(&cached).await.is_none(),
        "a busy moment must not suppress the track"
    );
    drop(maintenance);
    let admitted = ensure_vtt_at(
        cached.clone(),
        dir.path(),
        &file,
        0,
        limits,
        Some(FlightClaim::for_test(port, false)),
        child_step_extractor(Arc::clone(&runs), release),
    )
    .await;
    assert_eq!(admitted.expect("admitted"), cached);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    until("the thread comes back", || {
        admissions.software_in_use() == 0
    })
    .await;
}

#[tokio::test]
async fn a_viewer_joining_a_background_flight_raises_its_wait_to_foreground() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let (admissions, port) = flight_admission(1).await;
    let maintenance = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Background)
        .expect("maintenance holds the whole budget");
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(
        tokio::sync::Semaphore::MAX_PERMITS,
    ));
    let limits = admitted_limits(std::time::Duration::from_secs(30));
    let start = |foreground: bool| {
        let (dir, file, cached) = (dir.path().to_owned(), file.clone(), cached.clone());
        let extract = child_step_extractor(Arc::clone(&runs), Arc::clone(&release));
        let claim = Some(FlightClaim::for_test(port.clone(), foreground));
        tokio::spawn(
            async move { ensure_vtt_at(cached, &dir, &file, 0, limits, claim, extract).await },
        )
    };
    let warm = start(false);
    until("the warm-up owns the flight", || {
        extractions()
            .try_lock()
            .is_ok_and(|active| active.contains_key(&cached))
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    assert!(
        !admissions.live_is_waiting(),
        "a background flight waits without registering viewer demand"
    );
    let viewer = start(true);
    until("the flight waits as foreground", || {
        admissions.live_is_waiting()
    })
    .await;
    drop(maintenance);
    assert_eq!(viewer.await.expect("viewer").expect("joined"), cached);
    assert_eq!(warm.await.expect("warm-up").expect("owned"), cached);
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    until("the thread comes back", || {
        admissions.software_in_use() == 0
    })
    .await;
}

#[tokio::test]
async fn a_viewers_track_is_extracted_while_their_own_transcode_fills_the_budget() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let (admissions, port) = flight_admission(2).await;
    let playing = admissions
        .try_admit_software(2, 2, crate::admission::Priority::Live)
        .expect("the viewer's software transcode holds the budget");
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let flight = {
        let (dir, file, cached) = (dir.path().to_owned(), file.clone(), cached.clone());
        let extract = child_step_extractor(Arc::clone(&runs), Arc::clone(&release));
        let claim = Some(FlightClaim::for_test(port, true));
        tokio::spawn(async move {
            ensure_vtt_at(
                cached,
                &dir,
                &file,
                0,
                ExtractionLimits::default(),
                claim,
                extract,
            )
            .await
        })
    };
    until("the child step runs", || {
        runs.load(std::sync::atomic::Ordering::SeqCst) == 1
    })
    .await;
    assert_eq!(
        admissions.snapshot().helper_headroom,
        1,
        "recorded headroom"
    );
    assert_eq!(admissions.software_in_use(), 3);
    release.add_permits(1);
    assert_eq!(flight.await.expect("flight").expect("published"), cached);
    until("the headroom comes back", || {
        admissions.snapshot().helper_headroom == 0
    })
    .await;
    drop(playing);
}

#[tokio::test]
async fn a_panicking_extraction_settles_its_flight_and_the_next_request_extracts() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_path(dir.path(), &file, 0);
    let first = ensure_vtt_at(
        cached.clone(),
        dir.path(),
        &file,
        0,
        ExtractionLimits::default(),
        None,
        |_, _, _| async { panic!("extractor bug") },
    )
    .await
    .expect_err("a panicked flight has no sidecar");
    assert!(is_sidecar_pending_error(&first), "{first}");
    assert!(
        !extractions().lock().await.contains_key(&cached),
        "the flight is settled, not left registered"
    );
    let second = ensure_vtt_at(
        cached.clone(),
        dir.path(),
        &file,
        0,
        ExtractionLimits::default(),
        None,
        |tmp, _, _| async move {
            tokio::fs::write(&tmp, b"WEBVTT\n\n00:00.000 --> 00:01.000\nhi\n")
                .await
                .map_err(|e| e.to_string())
        },
    )
    .await
    .expect("the panic was not remembered as the track's failure");
    assert_eq!(second, cached);
}

#[tokio::test]
async fn a_window_step_waits_as_a_viewers_helper_and_supersession_cancels_the_wait() {
    let dir = crate::test_tempdir().expect("cache");
    let file = media_file(dir.path().join("source.mkv"));
    let cached = vtt_window_path(dir.path(), &file, 0, 0, 200);
    let (admissions, port) = flight_admission(1).await;
    let maintenance = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Background)
        .expect("maintenance holds the whole budget");
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(
        tokio::sync::Semaphore::MAX_PERMITS,
    ));

    // Superseded while waiting: the wait ends, nothing ran, nothing is held.
    let (supersede, cancel) = tokio::sync::oneshot::channel();
    let waiting = tokio::spawn({
        let (cached, dir, file, port, runs, release) = (
            cached.clone(),
            dir.path().to_owned(),
            file.clone(),
            port.clone(),
            Arc::clone(&runs),
            Arc::clone(&release),
        );
        async move {
            ensure_window_owned(
                cached,
                &dir,
                &file,
                0,
                admitted_limits(std::time::Duration::from_secs(30)),
                Some(FlightClaim::for_test(port, true)),
                cancel,
                child_step_extractor(runs, release),
            )
            .await
        }
    });
    until("the window registers viewer pressure", || {
        admissions.live_is_waiting()
    })
    .await;
    supersede.send(()).expect("still waiting");
    assert!(matches!(
        waiting.await.expect("joined"),
        WindowExtractionOutcome::Aborted
    ));
    assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(!admissions.live_is_waiting());
    assert_eq!(admissions.software_in_use(), 1);

    // Refused at its deadline: pending, and the span is not suppressed.
    let (_keep, cancel) = tokio::sync::oneshot::channel();
    let refused = ensure_window_owned(
        cached.clone(),
        dir.path(),
        &file,
        0,
        admitted_limits(std::time::Duration::from_millis(200)),
        Some(FlightClaim::for_test(port, true)),
        cancel,
        child_step_extractor(Arc::clone(&runs), release),
    )
    .await;
    let WindowExtractionOutcome::Complete(Err(why)) = refused else {
        panic!("a full budget refuses the window step");
    };
    assert!(is_sidecar_pending_error(&why), "{why}");
    assert!(remembered_failure(&cached).await.is_none());
    assert!(!extractions().lock().await.contains_key(&cached));
    drop(maintenance);
}

#[tokio::test]
async fn companion_steps_answer_pending_while_viewers_fill_the_node_and_run_after() {
    let (admissions, port) = flight_admission(1).await;
    let viewer = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Live)
        .expect("a viewer holds the budget");
    let refused = with_companion_steps(
        port.clone(),
        std::time::Duration::from_millis(200),
        on_flight_thread(async { Ok::<_, String>(()) }),
    )
    .await
    .expect_err("spare-capacity work waits for none");
    assert!(is_sidecar_pending_error(&refused), "{refused}");
    assert!(
        !admissions.live_is_waiting(),
        "a companion registers no demand"
    );
    drop(viewer);
    let in_step = with_companion_steps(
        port,
        std::time::Duration::from_millis(200),
        on_flight_thread(async { Ok::<_, String>(admissions.software_in_use()) }),
    )
    .await
    .expect("a free thread");
    assert_eq!(in_step, 1, "the step ran on its thread");
    assert_eq!(admissions.software_in_use(), 0);
}

/// Background work that fills the CPU budget makes room for the lines a viewer
/// needs now. Asked for as spare capacity only, they were refused and read
/// again for as long as that work lasted.
#[tokio::test]
async fn background_work_makes_room_for_the_lines_a_viewer_needs_now() {
    crate::transcode::require_ffmpeg();
    let dir = crate::test_tempdir().expect("dir");
    let subs = dir.path().join("subs");
    let file = cue_indexed_file(dir.path(), 9_113, Default::default());
    let (admissions, port) = flight_admission(1).await;
    let maintenance = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Background)
        .expect("maintenance holds the whole budget");
    let read = |soon| {
        let port = Some(port.clone());
        crate::subtitle_text_translation::head::read_window(&subs, port, &file, 0, 0, 60, soon)
    };
    let make_room = async {
        until("the read registers viewer pressure", || {
            admissions.live_is_waiting()
        })
        .await;
        drop(maintenance);
    };
    let (lines, ()) = tokio::join!(read(true), make_room);
    assert!(!lines.expect("the lines are read").is_empty());

    // Lines further ahead only take what is spare.
    let viewer = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Live)
        .expect("a viewer holds the budget");
    let refused = read(false).await.expect_err("nothing is spare");
    assert!(is_sidecar_pending_error(&refused), "{refused}");
    assert!(refused.contains("1 threads in use"), "{refused}");
    drop(viewer);
    assert_eq!(admissions.software_in_use(), 0);
}

#[cfg(unix)]
#[tokio::test]
async fn a_timed_out_step_returns_its_thread_only_after_the_child_is_reaped() {
    let (admissions, port) = flight_admission(2).await;
    let step = with_companion_steps(
        port,
        std::time::Duration::from_secs(5),
        on_flight_thread(async {
            let mut command = tokio::process::Command::new("/bin/sh");
            command.args(["-c", "exec sleep 30"]);
            let child = crate::ffmpeg::BoundedDiagnosticChild::spawn(
                &mut command,
                crate::process_control::ChildWork::background("test"),
            )
            .map_err(|error| error.to_string())?;
            // A real extraction awaits its child here; a timeout drops it.
            std::future::pending::<()>().await;
            drop(child);
            Ok::<(), String>(())
        }),
    );
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(300), step)
            .await
            .is_err(),
        "the step outlives its caller's budget"
    );
    // The thread travels with the killed child to its reaper and comes back
    // once ffmpeg is gone.
    until("the reaped child returns its thread", || {
        admissions.software_in_use() == 0
    })
    .await;
}

/// A refused cheap step must not fall back to the costlier route: the demux
/// would need a thread too, and only adds a second wait before the answer.
#[tokio::test]
async fn a_refused_cue_index_step_answers_pending_instead_of_demuxing() {
    if !ffmpeg_and_ffprobe_present().await {
        eprintln!("skipping: ffmpeg/ffprobe not installed");
        return;
    }
    let dir = crate::test_tempdir().expect("dir");
    let (admissions, port) = flight_admission(1).await;
    let viewer = admissions
        .try_admit_software(1, 1, crate::admission::Priority::Live)
        .expect("a viewer holds the budget");
    let wait = std::time::Duration::from_millis(200);

    let indexed = cue_indexed_file(dir.path(), 9_111, Default::default());
    let whole = dir.path().join("whole.vtt");
    let refused = with_companion_steps(
        port.clone(),
        wait,
        extract_vtt(&whole, &indexed, 0, TEST_WORK),
    )
    .await
    .expect_err("no thread for the conversion");
    assert!(is_sidecar_pending_error(&refused), "{refused}");
    assert!(
        vtt_routes_for_test(indexed.id).is_empty(),
        "no demux started"
    );

    let windowed = cue_indexed_file(dir.path(), 9_112, Default::default());
    let window = dir.path().join("window.vtt");
    let refused = with_companion_steps(
        port,
        wait,
        extract_vtt_window(&window, &windowed, 0, 0, 200),
    )
    .await
    .expect_err("no thread for the window conversion");
    assert!(is_sidecar_pending_error(&refused), "{refused}");
    assert!(vtt_routes_for_test(windowed.id).is_empty(), "no span demux");
    drop(viewer);
}

/// A burn on an HDR10 encode reads this file: every colour, the fallback style
/// and the text's own colour tags are PQ code values, and the cue times hold.
#[tokio::test]
async fn an_hdr10_text_burn_converts_the_whole_track() {
    crate::transcode::require_ffmpeg();
    let dir = crate::test_tempdir().expect("tempdir");
    let srt = dir.path().join("in.srt");
    std::fs::write(
        &srt,
        "1\n00:00:01,000 --> 00:00:02,000\nplain <font color=\"#ff0000\">red</font>\n\n",
    )
    .expect("srt");
    let sidecar = dir.path().join("in.mkv");
    let made = std::process::Command::new(ffmpeg_bin())
        .args(["-v", "error", "-i"])
        .arg(&srt)
        .args(["-c:s", "srt"])
        .arg(&sidecar)
        .status()
        .expect("mux");
    assert!(made.success());
    let mut file = media_file(sidecar.clone());
    file.subtitle_streams = vec![plurx_core::domain::SubtitleStream {
        index: 0,
        codec: "subrip".into(),
        ..Default::default()
    }];
    let cache = dir.path().join("cache");
    std::fs::create_dir(&cache).expect("cache");
    let mut converted = hdr10_text_burn(
        &cache,
        &file,
        0,
        &std::fs::File::open(&sidecar).expect("sidecar"),
        crate::process_control::ChildClass::Background,
    )
    .await
    .expect("converted");
    assert_eq!(
        std::fs::read_dir(&cache).expect("cache").count(),
        0,
        "the conversion leaves nothing in the cache"
    );
    let mut bytes = Vec::new();
    std::io::Read::read_to_end(&mut converted, &mut bytes).expect("bytes");
    let copy = dir.path().join("out.mkv");
    std::fs::write(&copy, bytes).expect("copy");
    let script = std::process::Command::new(ffmpeg_bin())
        .args(["-v", "error", "-copyts", "-i"])
        .arg(&copy)
        .args(["-c", "copy", "-f", "ass", "-"])
        .output()
        .expect("read back");
    let script = String::from_utf8(script.stdout).expect("utf8");
    assert!(script.contains("YCbCr Matrix: None"), "{script}");
    assert!(script.contains("0:00:01.00,0:00:02.00"), "{script}");
    assert!(script.contains("&H385388&"), "converted red: {script}");
    assert!(!script.to_ascii_lowercase().contains("ffffff"), "{script}");
}
