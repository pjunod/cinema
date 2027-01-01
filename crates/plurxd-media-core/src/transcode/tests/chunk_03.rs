
    /// Cumulative speed hides a slowdown behind a fast start; the recent rate
    /// is what predicts whether the viewer's reserve is about to drain. The
    /// smoothing is tested as arithmetic — a test that had to sleep to make a
    /// sample could not cover the rejection rules at all.
    #[test]
    fn recent_rate_smooths_and_rejects() {
        // First usable sample seeds the average: 2s of content in 1s = 2.00x.
        assert_eq!(recent_rate_step(-1, 1_000, 2_000), Some(2_000));
        // Subsequent samples bend it rather than replacing it: a crawl after a
        // fast start pulls down, but not all the way in one step.
        let bent = recent_rate_step(2_000, 1_000, 100).expect("a rate");
        assert!(
            bent < 2_000 && bent > 100,
            "smoothed toward the new rate: {bent}"
        );
        // Sustained crawling converges on the truth.
        let mut r = 2_000;
        for _ in 0..40 {
            r = recent_rate_step(r, 1_000, 100).expect("a rate");
        }
        assert!(r < 200, "converged on the real rate: {r}");

        // A gap longer than the cutoff spans a suspend — it must not report
        // the stopped time as slowness.
        assert_eq!(
            recent_rate_step(2_000, RECENT_SAMPLE_MAX_GAP_MS + 1, 500),
            None
        );
        // Two adjacent ffmpeg blocks are jitter, not signal.
        assert_eq!(recent_rate_step(2_000, RECENT_SAMPLE_MIN_MS - 1, 400), None);
        // Output going backwards is nonsense, not a negative rate.
        assert_eq!(recent_rate_step(2_000, 1_000, -50), None);
    }

    #[test]
    fn server_ready_uses_absolute_origin_and_does_not_cross_pruned_media() {
        let segment = |index, start_ms, end_ms, pruned| SegmentMeta {
            index,
            name: format!("seg{index:05}.ts"),
            start_ms,
            end_ms,
            bytes: if pruned { 0 } else { 1_024 },
            visibility: if pruned {
                SegmentVisibility::Deleted
            } else {
                SegmentVisibility::Advertised
            },
        };
        let index = SegmentIndex {
            segs: vec![
                segment(0, 0, 4_000, true),
                segment(1, 4_000, 8_000, false),
                segment(2, 8_000, 12_000, false),
            ],
            revision: 1,
        };

        let ready = index.server_ready(720_000, 725_500);
        assert_eq!(ready.state, "ready");
        assert_eq!(ready.anchor_ms, Some(725_500));
        assert_eq!(ready.end_ms, Some(732_000));
        assert_eq!(ready.seconds, Some(6.5));
        assert_eq!(
            ready.next_start_ms, None,
            "the anchored run is not a later island"
        );
        assert_eq!(ready.next_end_ms, None);

        let evicted = index.server_ready(720_000, 721_000);
        assert_eq!(evicted.state, "unavailable");
        assert_eq!(evicted.seconds, None, "evicted is not a measured zero");
        assert_eq!(evicted.next_start_ms, Some(724_000));
        assert_eq!(evicted.next_end_ms, Some(732_000));

        let beyond = index.server_ready(720_000, 733_000);
        assert_eq!(beyond.state, "missing");
        assert_eq!(beyond.seconds, Some(0.0));
        assert_eq!(
            beyond.next_start_ms, None,
            "media behind the anchor is not later"
        );
        assert_eq!(beyond.next_end_ms, None);
    }

    /// End to end through the atomics: the rate appears, and a gapped sample
    /// leaves it alone.
    #[test]
    fn recent_speed_survives_a_hold() {
        let p = Progress::new();
        let generation = p.begin_attempt();
        assert_eq!(p.recent_speed(), None, "nothing to average yet");
        // Baseline, then a sample far enough apart in wall clock to count.
        // (The test's own clock barely advances, so the baseline is backdated
        // rather than slept for.)
        apply_progress_line(&p, generation, "out_time_us=0");
        p.sample_wall_ms.store(-1_000, Relaxed);
        p.sample_out_ms.store(0, Relaxed);
        apply_progress_line(&p, generation, "out_time_us=4000000");
        let seen = p.recent_speed().expect("a rate once two samples exist");
        assert!(seen > 0.0);

        // Now a sample that looks like it spans a long hold: unchanged.
        p.sample_wall_ms
            .store(-RECENT_SAMPLE_MAX_GAP_MS * 2, Relaxed);
        apply_progress_line(&p, generation, "out_time_us=5000000");
        assert_eq!(
            p.recent_speed(),
            Some(seen),
            "the hold did not count as slow"
        );
    }

    /// A late progress block followed by its catch-up block is not a slow
    /// producer.
    ///
    /// ffmpeg's stdout is read by a thread that can be descheduled, so a
    /// block sometimes arrives late and the next one right behind it. The
    /// catch-up block is too close to measure; if it still moved the
    /// baseline, the content it carried would fall out of every later sample
    /// and an encoder running at exactly 1.0x would read as roughly 0.56x
    /// here -- far below the floor the rolling capacity check fails a
    /// session at. Each cycle: a block 900 ms after the last baseline that
    /// reports only 500 ms of the content (it was emitted late), then the
    /// catch-up 100 ms later reporting the rest.
    #[test]
    fn a_late_block_and_its_catch_up_do_not_bias_the_recent_rate_low() {
        let p = Progress::new();
        let _ = p.begin_attempt();
        p.note_out_time_at(0, 0);
        for cycle in 0..30_i64 {
            let t = cycle * 1_000;
            p.note_out_time_at(t + 900, t + 500);
            p.note_out_time_at(t + 1_000, t + 1_000);
        }
        let recent = p
            .recent_speed_milli()
            .expect("a rate once usable samples exist");
        assert!(
            (950..=1_050).contains(&recent),
            "a producer at exactly 1.0x read as {recent} milli-x"
        );
    }

    /// Watching a stream is not fetching from it.
    ///
    /// The stats overlay polls session status every couple of seconds while it
    /// is open. If that poll touched the idle clock, leaving the overlay up
    /// would keep an abandoned encoder alive forever — the exact leak the idle
    /// reaper exists to prevent. This is already true; the test is here so it
    /// stays true, because the natural way to write `session_status` is to
    /// reuse `touch` and nothing would visibly break.
    #[tokio::test]
    async fn polling_status_does_not_keep_a_session_alive() {
        let root = crate::test_tempdir().expect("status fixture");
        let session_id = "status-does-not-renew";
        let fixture = HlsDeliveryFixture::publish(root.path(), session_id).await;
        let mgr = Arc::clone(&fixture.state.transcode);

        // Let the idle clock advance, then poll status several times.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let before = fixture
            .session
            .control
            .snapshot()
            .await
            .expect("rolling actor");
        assert!(
            before.idle_for >= Duration::from_millis(300),
            "the fixture establishes a measurable pre-poll idle interval"
        );
        let before_status = mgr.session_status(session_id).await.expect("status");
        assert_eq!(
            before_status.hold_reason, None,
            "a running session is not held"
        );
        assert_eq!(before_status.resume_below_seconds, None);
        assert_eq!(before_status.resume_below_bytes, None);
        for _ in 0..5 {
            assert!(mgr.session_status(session_id).await.is_some());
        }
        let after = fixture
            .session
            .control
            .snapshot()
            .await
            .expect("rolling actor");
        assert_eq!(
            after.last_renewal_kind, "test-start",
            "status polling must not renew the playback lease"
        );
        assert!(
            after.idle_for >= before.idle_for,
            "idle time must keep running while status is polled"
        );

        // A successfully resolved fetch DOES reset it — the contrast that
        // keeps the assertion above from passing vacuously on a session whose
        // clock never moved. This is the shared response commit point; the
        // actual readers would long-poll for output this fixture cannot make.
        let owner = MediaResponseOwner(MediaResponseOwnerKind::Rolling {
            producer_attempt: fixture.session.control.current_producer_attempt(),
            session: Arc::clone(&fixture.session),
        });
        assert!(
            mgr.commit_resolved_media(session_id, &owner, "test-fetch", None, true)
                .await
        );
        let renewed = fixture
            .session
            .control
            .snapshot()
            .await
            .expect("rolling actor");
        assert_eq!(
            renewed.last_renewal_kind, "test-fetch",
            "the accepted response records its exact renewal source"
        );
        assert!(
            renewed.idle_for < after.idle_for,
            "fetching from a session is what keeps it alive"
        );
        assert!(mgr.stop_session(session_id, "test").await);
    }

    #[tokio::test]
    async fn rolling_status_authz_maps_to_attempt_status() {
        let root = crate::test_tempdir().expect("status fixture");
        let session_id = "status-publication";
        let fixture = HlsDeliveryFixture::publish_actor_managed(root.path(), session_id).await;
        let publication = fixture
            .state
            .transcode
            .hls_session_status_publication(session_id)
            .await
            .expect("rolling status publication");

        fixture
            .state
            .transcode
            .authorize_response_publication(
                session_id,
                &publication.owner,
                MediaResponsePublication::attempt_status("status", None),
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("session status must use a typed attempt-status object");
    }

    /// The playlist is the only place a copied segment's true duration is
    /// written down, which is the whole reason this parser exists.
    #[test]
    fn playlist_parsing_believes_extinf_not_the_index() {
        // A copy session: `hls_time` is only a floor there, and real segments
        // run to the source's GOP. Index arithmetic against a nominal 4 s
        // would call the third segment 8-12s; it is actually 14.5-24.5s.
        let copy = "#EXTM3U\n\
                    #EXT-X-VERSION:7\n\
                    #EXT-X-TARGETDURATION:11\n\
                    #EXT-X-PLAYLIST-TYPE:EVENT\n\
                    #EXT-X-MAP:URI=\"init.mp4\"\n\
                    #EXTINF:4.000,\n\
                    seg00000.m4s\n\
                    #EXTINF:10.500,\n\
                    seg00001.m4s\n\
                    #EXTINF:10.000,\n\
                    seg00002.m4s\n";
        let segs = parse_playlist(copy);
        assert_eq!(segs.len(), 3, "the EXT-X-MAP init file is not a segment");
        assert_eq!(segs[0].name, "seg00000.m4s");
        assert_eq!((segs[0].start_ms, segs[0].end_ms), (0, 4_000));
        assert_eq!((segs[1].start_ms, segs[1].end_ms), (4_000, 14_500));
        assert_eq!((segs[2].start_ms, segs[2].end_ms), (14_500, 24_500));

        let index = SegmentIndex { segs, revision: 0 };
        assert_eq!(index.produced_playable_end_ms(), Some(24_500));
        assert_eq!(index.end_ms_of(1), Some(14_500));
        assert_eq!(index.window_ms_of(1), Some((4_000, 14_500)));
        assert_eq!(index.end_ms_of(9), None);

        // A transcode playlist, where the grid is forced and even.
        let transcode = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n\
                         #EXTINF:4.000000,\n seg00000.ts\n\
                         #EXTINF:4.000000,\nseg00001.ts\n";
        let segs = parse_playlist(transcode);
        assert_eq!(segs.len(), 2);
        assert_eq!(segs[1].end_ms, 8_000);

        // Junk: a URI with no EXTINF, an EXTINF with no URI, an unparseable
        // duration. None of them may invent a segment or shift the timeline.
        let junk = "#EXTM3U\nseg00007.ts\n#EXTINF:abc,\nseg00008.ts\n#EXTINF:2.0,\n";
        assert!(parse_playlist(junk).is_empty());
        assert!(parse_playlist("").is_empty());
    }

    #[test]
    fn retained_vod_validation_rejects_every_unpaired_playlist_uri() {
        let valid = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXT-X-ENDLIST\n";
        assert!(validated_vod_part(valid).is_some());
        assert!(validated_vod_part(
            "#EXTM3U\nstray.ts\n#EXTINF:2.0,\nseg00000.ts\n#EXT-X-ENDLIST\n"
        )
        .is_none());
        assert!(validated_vod_part(
            "#EXTM3U\n#EXTINF:1.0,\n#EXTINF:2.0,\nseg00000.ts\n#EXT-X-ENDLIST\n"
        )
        .is_none());
        assert!(validated_vod_part(
            "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:1.0,\n#EXT-X-ENDLIST\n"
        )
        .is_none());
        for injected in [
            "#EXT-X-KEY:METHOD=AES-128,URI=\"https://attacker.invalid/key\"",
            "#EXT-X-MAP:URI=\"init.mp4\"",
            "#EXT-X-BYTERANGE:1024@0",
        ] {
            let playlist =
                format!("#EXTM3U\n{injected}\n#EXTINF:2.0,\nseg00000.ts\n#EXT-X-ENDLIST\n");
            assert!(
                validated_vod_part(&playlist).is_none(),
                "legacy adoption must reject {injected}"
            );
        }
        assert!(validated_vod_part(
            "#EXTM3U\n#EXTINF:2.0,\n#EXT-X-VERSION:3\nseg00000.ts\n#EXT-X-ENDLIST\n"
        )
        .is_none());
    }

    #[tokio::test]
    async fn resumable_and_assembled_publications_reject_empty_segments() {
        let directory = crate::test_tempdir().expect("generation");
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXT-X-ENDLIST\n",
        )
        .await
        .expect("playlist");
        tokio::fs::write(directory.path().join("seg00000.ts"), b"")
            .await
            .expect("empty segment");
        let capability = plurx_core::fs_secure::SecureDirectory::open(directory.path())
            .await
            .expect("generation capability");

        assert!(
            read_validated_part(&capability, MAX_PRETRANSCODE_PART_PLAYLIST_BYTES)
                .await
                .is_none(),
            "an empty resumable segment must not become a checkpoint"
        );
        assert!(
            assembled_publication(
                &capability,
                &[crate::produce::Part {
                    segments: vec!["seg00000.ts".to_owned()],
                    durations_ms: vec![2_000],
                }],
                None
            )
            .await
            .is_none(),
            "an empty assembled segment must not become a published generation"
        );
    }

    #[tokio::test]
    async fn retained_part_validation_rejects_overwritten_extinf_but_allows_killed_tail() {
        let directory = crate::test_tempdir().expect("retained part");
        tokio::fs::write(directory.path().join("seg00000.ts"), b"segment")
            .await
            .expect("segment");
        let capability = plurx_core::fs_secure::SecureDirectory::open(directory.path())
            .await
            .expect("part capability");

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            "#EXTM3U\n#EXTINF:1.0,\n#EXTINF:2.0,\nseg00000.ts\n",
        )
        .await
        .expect("ambiguous playlist");
        assert!(
            read_validated_part(&capability, MAX_PRETRANSCODE_PART_PLAYLIST_BYTES)
                .await
                .is_none(),
            "a second EXTINF must not overwrite persisted resume authority"
        );

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:3.0,\n",
        )
        .await
        .expect("killed tail playlist");
        let validated = read_validated_part(&capability, MAX_PRETRANSCODE_PART_PLAYLIST_BYTES)
            .await
            .expect("one unmatched killed tail is droppable");
        assert_eq!(validated.part.segments, ["seg00000.ts"]);
        assert_eq!(validated.part.durations_ms, [2_000]);
        // The shape measures only what the playlist lists: the truncated tail
        // the kill left behind is not part of what a receipt would be bound to.
        assert_eq!(validated.shape.len(), 1);
        assert_eq!(validated.shape[0].0, "seg00000.ts");
        assert_eq!(validated.shape[0].2, 2_000);
    }

    /// A live EVENT playlist needs both more than one segment and enough media
    /// runway before its first response. A long first segment alone still
    /// leaves hls.js at the writer edge, while a completed short title must not
    /// be held until the request timeout.
    #[test]
    fn live_transcode_publication_requires_real_cushion_or_endlist() {
        let one_short = b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                          #EXTINF:2.000,\nseg00000.ts\n";
        let one_long = b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                         #EXTINF:8.000,\nseg00000.ts\n";
        let two_short = b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                          #EXTINF:1.000,\nseg00000.ts\n\
                          #EXTINF:1.000,\nseg00001.ts\n";
        let two_ready = b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                          #EXTINF:2.000,\nseg00000.ts\n\
                          #EXTINF:2.000,\nseg00001.ts\n";
        let completed_short = b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                                #EXTINF:1.000,\nseg00000.ts\n#EXT-X-ENDLIST\n";

        assert!(!transcode_first_playlist_ready(one_short));
        assert!(!transcode_first_playlist_ready(one_long));
        assert!(!transcode_first_playlist_ready(two_short));
        assert!(transcode_first_playlist_ready(two_ready));
        assert!(transcode_first_playlist_ready(completed_short));
    }

    fn rolling_playlist(durations: &[f64], end: bool) -> String {
        let mut playlist =
            String::from("#EXTM3U\n#EXT-X-TARGETDURATION:16\n#EXT-X-PLAYLIST-TYPE:EVENT\n");
        for (index, duration) in durations.iter().enumerate() {
            playlist.push_str(&format!("#EXTINF:{duration:.6},\nseg{index:05}.ts\n"));
        }
        if end {
            playlist.push_str("#EXT-X-ENDLIST\n");
        }
        playlist
    }

    async fn accept_rolling_publication_demand(
        session: &Session,
        sequence: u64,
        position_ms: i64,
        playback_rate: f64,
        demand: crate::playback_control::PlaybackDemand,
        render_state: crate::playback_control::RenderState,
    ) {
        let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Web,
        );
        snapshot.demand = demand;
        snapshot.position_ms = position_ms;
        snapshot.buffered_from_ms = Some(position_ms);
        snapshot.buffered_through_ms = position_ms.saturating_add(5_000);
        snapshot.playback_rate = playback_rate;
        snapshot.render_state = render_state;
        let outcome = session
            .control
            .control(crate::playback_control::LocalControlRequest {
                session_id: "rolling-budget-session",
                generation: "rolling-budget-generation",
                owner_node_id: "test-node",
                owner_epoch: 1,
                client_instance_id: "00000000-0000-4000-8000-000000000001",
                sequence,
                snapshot,
                prepared_successor:
                    crate::playback_control::PreparedSuccessorObservation::NotRequested,
            })
            .await
            .expect("publication demand accepted");
        assert_eq!(
            outcome.disposition,
            crate::playback_control::ControlDisposition::Accepted
        );
    }

    async fn commit_rolling_publication_media(
        session: &Session,
        segment_index: i64,
        segment_end_ms: i64,
    ) -> bool {
        let producer_attempt = session.control.current_producer_attempt();
        let handoff = session.control.media_commit_handoff(
            producer_attempt,
            segment_index,
            Some(segment_end_ms),
            Arc::clone(&session.compatibility_attempt),
            Arc::clone(&session.high_segment),
            Arc::clone(&session.fetched_end_ms),
        );
        session
            .control
            .commit_media(
                "segment",
                producer_attempt,
                Some(segment_index),
                Some(segment_end_ms),
                Some(handoff),
                Instant::now() + Duration::from_secs(5),
            )
            .await
    }

    /// Sanitized measured resume: media before the requested position cannot
    /// pay the post-position publication reserve. This is an old-policy
    /// reproduction, not a physical browser timing claim.
    #[tokio::test]
    async fn rolling_publication_budget_incident_resume_waits_for_sixth_endpoint() {
        let directory = crate::test_tempdir().expect("incident publication replay");
        let mut session = test_session(directory.path().to_path_buf());
        session.start_seconds = 2_000.0;
        session.media_origin_seconds = 1_992.035;
        accept_rolling_publication_demand(
            &session,
            1,
            2_000_000,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Starting,
        )
        .await;
        let durations = [10.427, 12.804, 7.758, 8.675, 11.303, 7.591];
        for count in 1..=durations.len() {
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&durations[..count], false),
            )
            .await
            .expect("incident writer snapshot");
            session
                .publication_cycle("incident-startup-replay")
                .await
                .expect("incident publication cycle");
            let clock = session.publication.lock().await;
            if count < 6 {
                assert!(clock.served.is_none(), "segment {count} must remain staged");
            } else {
                let served = clock.served.as_ref().expect("sixth endpoint opens the gate");
                assert_eq!(served.last_segment, 5);
                assert_eq!(served.end_ms, 58_558);
                assert!(served.end_ms - 7_965 >= 48_000);
            }
        }
    }

    #[test]
    fn rolling_bootstrap_is_bound_to_the_consumer_contract() {
        for transport in [None, Some("native"), Some("hlsjs"), Some("mpv"), Some("unknown")] {
            let mut clock = RollingPublicationClock::default();
            clock.bind_startup_transport(transport);
            let hlsjs = transport == Some("hlsjs");
            let mpv = transport == Some("mpv");
            let policy = if mpv {
                RollingStartupPolicy::MpvReload
            } else if hlsjs {
                RollingStartupPolicy::FirstReloadWindow
            } else {
                RollingStartupPolicy::NativePresentationWindow
            };
            assert_eq!(clock.startup_policy, policy);
            assert_eq!(clock.startup_policy.uses_small_bootstrap(), hlsjs || mpv);
            // Fixed expected values keep the contract independent of the
            // production arithmetic. MPV's required floor is never capped.
            for (rate, mpv_ms, js_ms, native_ms) in [
                (0.25, 20_313, 16_000, 48_000),
                (1.0, 33_250, 16_000, 48_000),
                (4.0, 86_000, 64_000, 124_000),
            ] {
                let expected = if mpv { mpv_ms } else if hlsjs { js_ms } else { native_ms };
                assert_eq!(clock.startup_policy.bootstrap_ms(rate), expected);
                assert!(mpv_ms <= ROLLING_RESERVE_MAX_MS);
            }
            clock.reset_for_attempt(1);
            clock.initial_capacity_checked = true;
            clock.initial_capacity_pending_after_short_admission = true;
            clock.reset_for_attempt(2);
            assert!(!clock.initial_capacity_checked, "replacement must assess capacity again");
            assert!(!clock.initial_capacity_pending_after_short_admission, "replacement clears the former short admission debt");
            clock.clear_attempt();
            clock.bind_startup_transport(if hlsjs { Some("native") } else { Some("hlsjs") });
            assert_eq!(clock.startup_policy, policy, "reattachment cannot change the admitted contract");
        }
        assert!(rolling_mpv_reload_runway_ms(16.0) > ROLLING_RESERVE_MAX_MS,
            "an unsupported floor must not silently shrink into the reserve cap");
    }

    /// This replays publication, not physical playback. The seek leaves 233ms
    /// before the requested position. Writer inventory advances only after
    /// the 2x producer has had time to complete each variable GOP.
    #[tokio::test]
    async fn rolling_mpv_reload_window_rejects_first_cut_and_refills_as_produced() {
        for explicit in [false, true] {
            let directory = crate::test_tempdir().expect("MPV bootstrap");
            let mut session = test_session(directory.path().to_path_buf());
            session.start_seconds = 5_853.872;
            session.media_origin_seconds = 5_853.639;
            session.progress.recent_milli.store(2_000, Relaxed);
            session.publication.lock().await.bind_startup_transport(Some("mpv"));
            if explicit {
                accept_rolling_publication_demand(
                    &session, 1, 5_853_872, 1.0,
                    crate::playback_control::PlaybackDemand::Active,
                    crate::playback_control::RenderState::Starting,
                ).await;
            }
            let started = Instant::now();
            let durations = [2.795, 8.100, 4.200, 11.387, 8.100];
            let mut produced_ms = 0_i64;
            for count in 1..=durations.len() {
                produced_ms += (durations[count - 1] * 1_000.0_f64).round() as i64;
                tokio::fs::write(directory.path().join("index.m3u8"),
                    rolling_playlist(&durations[..count], false)).await.expect("completed writer cuts");
                session.publication_cycle_at("mpv-bootstrap",
                    started + Duration::from_micros(produced_ms as u64 * 500)).await.expect("admission assessment");
                let clock = session.publication.lock().await;
                if count < durations.len() {
                    assert!(clock.served.is_none(), "{count} cuts cannot cover MPV's reload window");
                } else {
                    let served = clock.served.as_ref().expect("complete reload window");
                    assert_eq!(served.end_ms, 34_582);
                    assert!(served.end_ms - 233 >= 33_250);
                    assert_eq!(clock.reserve_phase, RollingReservePhase::AwaitingPresentation);
                    assert!(!clock.initial_capacity_checked, "the old capacity threshold is still ahead");
                    assert!(clock.initial_capacity_pending_after_short_admission, "the short snapshot carries an unpaid assessment");
                }
            }
            let first = session.publication.lock().await.served.clone().expect("first snapshot");
            // The next 8.1s GOP needs 4.05 wall seconds at 2x. A policy
            // cycle at +2s cannot manufacture that future inventory.
            session.publication_cycle_at("mpv-before-next-cut",
                first.available_at + Duration::from_secs(2)).await.expect("unchanged inventory");
            assert_eq!(session.publication.lock().await.served.as_ref().expect("snapshot").revision, first.revision);
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[2.795, 8.100, 4.200, 11.387, 8.100, 8.100], false)).await.expect("next produced GOP");
            session.publication_cycle_at("mpv-refill",
                first.available_at + Duration::from_millis(4_300)).await.expect("poll after the completed cut");
            let clock = session.publication.lock().await;
            let served = clock.served.as_ref().expect("replenished snapshot");
            assert_eq!(served.end_ms, 42_682);
            assert!(served.available_at >= first.available_at + Duration::from_millis(4_300));
            assert_ne!(clock.reserve_phase, RollingReservePhase::Steady);
            assert_eq!(rolling_initial_runway_ms(1.0), 48_000, "steady reserve is unchanged");
        }
    }

    #[tokio::test]
    async fn rolling_mpv_unknown_capacity_keeps_native_rounding_and_slow_capacity_fails() {
        for explicit in [false, true] {
            for speed in [None, Some(900)] {
                let directory = crate::test_tempdir().expect("MPV capacity fallback");
                let mut session = test_session(directory.path().to_path_buf());
                session.start_seconds = 5_853.872;
                session.media_origin_seconds = 5_853.639;
                session.publication.lock().await.bind_startup_transport(Some("mpv"));
                if let Some(speed) = speed {
                    session.progress.recent_milli.store(speed, Relaxed);
                }
                if explicit {
                    accept_rolling_publication_demand(&session, 1, 5_853_872, 1.0,
                        crate::playback_control::PlaybackDemand::Active,
                        crate::playback_control::RenderState::Starting).await;
                }
                tokio::fs::write(directory.path().join("index.m3u8"),
                    rolling_playlist(&[2.795, 8.1, 4.2, 11.387, 8.1], false)).await.expect("short inventory");
                session.publication_cycle("mpv-capacity-short").await.expect("native fallback waits");
                assert!(session.publication.lock().await.served.is_none());
                // A 48s endpoint still lacks the 233ms seek lead. Unknown
                // capacity rounds up to a real 49s cut, including legacy.
                tokio::fs::write(directory.path().join("index.m3u8"),
                    rolling_playlist(&[2.795, 8.1, 4.2, 11.387, 8.1, 8.1, 5.318], false)).await.expect("old initial capacity boundary");
                let assessed = session.publication_cycle("mpv-capacity-boundary").await;
                if speed.is_some() {
                    assert!(assessed.expect_err("known slow producer must fail at 48s")
                        .starts_with("rolling_insufficient_capacity:"));
                    assert!(session.publication.lock().await.served.is_none());
                    continue;
                }
                assessed.expect("unknown capacity can wait for the full native window");
                assert!(session.publication.lock().await.served.is_none());
                tokio::fs::write(directory.path().join("index.m3u8"),
                    rolling_playlist(&[2.795, 8.1, 4.2, 11.387, 8.1, 8.1, 5.318, 1.0], false)).await.expect("rounded native inventory");
                session.publication_cycle("mpv-capacity-rounded").await.expect("full native fallback");
                assert_eq!(session.publication.lock().await.served.as_ref().expect("49s rounded window").end_ms, 49_000);
            }
        }
    }

    #[tokio::test]
    async fn rolling_mpv_unknown_initial_capacity_is_not_paid_before_a_slow_first_measurement() {
        for explicit in [false, true] {
            let directory = crate::test_tempdir().expect("MPV deferred first capacity measurement");
            let mut session = test_session(directory.path().to_path_buf());
            session.start_seconds = 5_853.872;
            session.media_origin_seconds = 5_853.639;
            session.publication.lock().await.bind_startup_transport(Some("mpv"));
            if explicit {
                accept_rolling_publication_demand(&session, 1, 5_853_872, 1.0,
                    crate::playback_control::PlaybackDemand::Active,
                    crate::playback_control::RenderState::Starting).await;
            }
            assert_eq!(session.progress.recent_speed(), None);
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0; 3], false)).await.expect("exact old capacity boundary");
            session.publication_cycle("mpv-unknown-at-capacity-boundary").await.expect("unknown is not a capacity failure");
            {
                let clock = session.publication.lock().await;
                assert!(clock.served.is_none(), "the 233ms seek lead still lacks native coverage");
                assert!(!clock.initial_capacity_checked,
                    "an unknown observation cannot pay the initial capacity assessment");
            }
            session.progress.recent_milli.store(900, Relaxed);
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0, 16.0, 16.0, 1.0], false)).await.expect("new complete cut after first measurement");
            let refusal = session.publication_cycle("mpv-first-capacity-measurement-is-slow").await
                .expect_err("the first measured slow rate must fail before native fallback publication");
            assert!(refusal.starts_with("rolling_insufficient_capacity:"));
            assert!(session.publication.lock().await.served.is_none());
        }
    }

    #[tokio::test]
    async fn rolling_unpublished_capacity_is_reassessed_after_an_initial_sufficient_sample() {
        for explicit in [false, true] {
            for (transport, initial_milli) in [("native", 1_100), ("mpv", 970)] {
                let directory = crate::test_tempdir().expect("unpublished capacity reassessment");
                let mut session = test_session(directory.path().to_path_buf());
                session.start_seconds = 5_853.872;
                session.media_origin_seconds = 5_853.639;
                session.publication.lock().await.bind_startup_transport(Some(transport));
                session.progress.recent_milli.store(initial_milli, Relaxed);
                if explicit {
                    accept_rolling_publication_demand(&session, 1, 5_853_872, 1.0,
                        crate::playback_control::PlaybackDemand::Active,
                        crate::playback_control::RenderState::Starting).await;
                }
                // Native 1.1x is sufficient; MPV 0.97x is inside the old
                // capacity tolerance but below the short admission envelope.
                // Both still need a complete cut beyond the 233ms seek lead.
                tokio::fs::write(directory.path().join("index.m3u8"),
                    rolling_playlist(&[16.0; 3], false)).await.expect("exact initial capacity boundary");
                session.publication_cycle("initial-sufficient-but-unpublished").await.expect("capacity initially sufficient");
                {
                    let clock = session.publication.lock().await;
                    assert!(clock.initial_capacity_checked, "{transport}: initial sample was assessed");
                    assert!(clock.served.is_none(), "{transport}: 48s does not cover the seek lead");
                }
                session.progress.recent_milli.store(900, Relaxed);
                tokio::fs::write(directory.path().join("index.m3u8"),
                    rolling_playlist(&[16.0, 16.0, 16.0, 1.0], false)).await.expect("next complete cut reaches admission floor");
                let refusal = session.publication_cycle("unpublished-capacity-became-insufficient").await
                    .expect_err("an earlier assessment cannot waive capacity before the first snapshot");
                assert!(refusal.starts_with("rolling_insufficient_capacity:"), "{transport}: {refusal}");
                assert!(session.publication.lock().await.served.is_none());
            }
        }
    }

    #[tokio::test]
    async fn rolling_mpv_global_scratch_hold_defers_short_admission_until_release() {
        for explicit in [false, true] {
            let directory = crate::test_tempdir().expect("MPV scratch-held admission");
            let mut session = test_session(directory.path().to_path_buf());
            session.start_seconds = 5_853.872;
            session.media_origin_seconds = 5_853.639;
            session.publication.lock().await.bind_startup_transport(Some("mpv"));
            session.progress.recent_milli.store(2_000, Relaxed);
            if explicit {
                accept_rolling_publication_demand(&session, 1, 5_853_872, 1.0,
                    crate::playback_control::PlaybackDemand::Active,
                    crate::playback_control::RenderState::Starting).await;
            }
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[2.795, 8.1, 4.2, 11.387, 8.1], false)).await.expect("complete MPV reload window");
            let started = Instant::now();
            scratch_hold_set(&session, Some(AheadHoldReason::Global), started).await;
            session.publication_cycle_at("mpv-global-hold-native-fallback", started).await
                .expect("scratch wait is not an insufficient-capacity reading");
            assert!(session.publication.lock().await.served.is_none(),
                "a known producer stop invalidates the short real-time service envelope");
            assert_eq!(session.progress.recent_speed(), Some(2.0),
                "the historical speed remains intact while admission uses a conservative fallback");
            let released_at = started + Duration::from_secs(30);
            scratch_hold_set(&session, None, released_at).await;
            session.publication_cycle_at("mpv-global-hold-released", released_at).await
                .expect("the same completed inventory may admit after release");
            let clock = session.publication.lock().await;
            assert_eq!(clock.served.as_ref().expect("released MPV snapshot").end_ms, 34_582);
            assert_eq!(clock.startup_policy, RollingStartupPolicy::MpvReload,
                "a temporary hold must not replace the frozen consumer contract");
            assert_eq!(session.progress.recent_speed(), Some(2.0));
        }
    }

    #[tokio::test]
    async fn rolling_mpv_unknown_capacity_at_four_x_uses_native_complete_cut() {
        for transport in ["native", "mpv"] {
            let directory = crate::test_tempdir().expect("unknown capacity four-times admission");
            let session = test_session(directory.path().to_path_buf());
            session.publication.lock().await.bind_startup_transport(Some(transport));
            accept_rolling_publication_demand(&session, 1, 0, 4.0,
                crate::playback_control::PlaybackDemand::Active,
                crate::playback_control::RenderState::Starting).await;
            assert_eq!(session.progress.recent_speed(), None);
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0; 7], false)).await.expect("112 seconds remain below native floor");
            session.publication_cycle("unknown-four-times-below-native-floor").await.expect("stage complete cuts");
            assert!(session.publication.lock().await.served.is_none());
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0; 8], false)).await.expect("first complete cut beyond native floor");
            session.publication_cycle("unknown-four-times-native-endpoint").await.expect("native fallback admission");
            let clock = session.publication.lock().await;
            assert_eq!(clock.served.as_ref().expect("native complete endpoint").end_ms, 128_000,
                "{transport}: the effective 124s native floor rounds up, not down to 112s");
            if transport == "mpv" {
                assert_eq!(clock.startup_policy, RollingStartupPolicy::MpvReload,
                    "effective fallback must not replace the frozen consumer contract");
            }
        }
    }

    #[tokio::test]
    async fn rolling_mpv_early_publication_does_not_waive_initial_capacity_assessment() {
        for explicit in [false, true] {
            let directory = crate::test_tempdir().expect("MPV later slowdown");
            let session = test_session(directory.path().to_path_buf());
            session.publication.lock().await.bind_startup_transport(Some("mpv"));
            session.progress.recent_milli.store(2_000, Relaxed);
            if explicit {
                accept_rolling_publication_demand(&session, 1, 0, 1.0,
                    crate::playback_control::PlaybackDemand::Active,
                    crate::playback_control::RenderState::Starting).await;
            }
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0, 16.0, 2.0], false)).await.expect("short sustainable start");
            session.publication_cycle("mpv-initial-fast").await.expect("early publication");
            let first = session.publication.lock().await.served.clone().expect("early snapshot");
            assert!(session.publication.lock().await.initial_capacity_pending_after_short_admission);
            session.progress.recent_milli.store(900, Relaxed);
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0, 16.0, 2.0, 3.0], false)).await.expect("progress below capacity boundary");
            session.publication_cycle_at("mpv-slow-progress",
                first.available_at + Duration::from_secs(13)).await.expect("not assessed below 48s");
            assert_eq!(session.publication.lock().await.served.as_ref().expect("progress published").end_ms, 37_000);
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(&[16.0, 16.0, 2.0, 3.0, 11.0], false)).await.expect("new cut reaches initial capacity boundary");
            let refusal = session.publication_cycle_at("mpv-initial-capacity-still-due",
                first.available_at + Duration::from_secs(26)).await.expect_err("new progress must not conceal under-capacity production");
            assert!(refusal.starts_with("rolling_insufficient_capacity:"));
            assert_eq!(session.publication.lock().await.served.as_ref().expect("last accepted snapshot").end_ms, 37_000);
        }
    }

    #[tokio::test]
    async fn rolling_mpv_short_admission_capacity_debt_is_paid_by_a_finite_sufficient_sample() {
        for explicit in [false, true] {
            let directory = crate::test_tempdir().expect("MPV initial capacity debt payment");
            let session = test_session(directory.path().to_path_buf());
            session.publication.lock().await.bind_startup_transport(Some("mpv"));
            session.progress.recent_milli.store(2_000, Relaxed);
            if explicit {
                accept_rolling_publication_demand(&session, 1, 0, 1.0,
                    crate::playback_control::PlaybackDemand::Active,
                    crate::playback_control::RenderState::Starting).await;
            }
            scratch_hold_write_playlist(&session, &[16.0, 16.0, 2.0]).await;
            session.publication_cycle("mpv-short-capacity-debt").await.expect("short admission");
            let first = session.publication.lock().await.served.clone().expect("34s first snapshot");
            assert!(session.publication.lock().await.initial_capacity_pending_after_short_admission);
            session.progress.recent_milli.store(1_100, Relaxed);
            scratch_hold_write_playlist(&session, &[16.0, 16.0, 2.0, 14.0]).await;
            session.publication_cycle_at("mpv-capacity-debt-paid",
                first.available_at + Duration::from_secs(14)).await.expect("sufficient capacity at the old bank");
            let clock = session.publication.lock().await;
            assert!(clock.initial_capacity_checked);
            assert!(!clock.initial_capacity_pending_after_short_admission,
                "a finite sufficient assessment clears the short-admission debt");
        }
    }

    #[derive(Debug)]
    struct MpvReloadReplay {
        reloads: Vec<(i64, usize)>,
        underflow_at_ms: Option<f64>,
    }

    /// Independent timed-inventory model of FFmpeg 8.1.2 hls.c's reload
    /// scheduling: last EXTINF after a changed playlist, target/2 after an
    /// unchanged one. Instant segment reads model demux read-ahead; the media
    /// clock consumes at `rate`. This is a conditional service-envelope test,
    /// not physical MPV/network acceptance or a guarantee from recent speed.
    fn replay_mpv_reload_inventory(
        durations_ms: &[i64],
        first_count: usize,
        seek_offset_ms: i64,
        rate: f64,
        producer_speed: f64,
        horizon_ms: i64,
    ) -> Result<MpvReloadReplay, &'static str> {
        replay_mpv_reload_inventory_with_poll_steps(
            durations_ms, first_count, seek_offset_ms, rate, producer_speed, horizon_ms, &[250],
        )
    }

    fn replay_mpv_reload_inventory_with_poll_steps(
        durations_ms: &[i64],
        first_count: usize,
        seek_offset_ms: i64,
        rate: f64,
        producer_speed: f64,
        horizon_ms: i64,
        poll_steps_ms: &[i64],
    ) -> Result<MpvReloadReplay, &'static str> {
        if !producer_speed.is_finite() || producer_speed < rate {
            return Err("unsupported production envelope");
        }
        assert!(!poll_steps_ms.is_empty());
        assert!(poll_steps_ms.iter().all(|step| (1..=250).contains(step)));
        assert!(durations_ms.iter().all(|duration| (1..=16_000).contains(duration)));
        let mut ends = Vec::with_capacity(durations_ms.len());
        let mut end = 0_i64;
        for duration in durations_ms {
            end += duration;
            ends.push(end);
        }
        let initial_end = ends[first_count - 1];
        let mut snapshots = vec![(0_i64, first_count)];
        let mut published_count = first_count;
        let mut last_publication_ms = 0_i64;
        // No future inventory: each complete GOP costs duration/speed. The
        // publisher polls within 250ms, spaces commits by at least 2s, and
        // delivery adds the declared 1s operating envelope. Irregular bounded
        // poll gaps also vary the spacing/poll phase without future inventory.
        let mut poll_steps = poll_steps_ms.iter().cycle();
        let mut wall_ms = *poll_steps.next().expect("nonempty poll steps");
        while wall_ms <= horizon_ms {
            let produced_count = ends.iter().take_while(|end| {
                (**end - initial_end) as f64 <= wall_ms as f64 * producer_speed
            }).count();
            if produced_count > published_count && wall_ms - last_publication_ms >= 2_000 {
                published_count = produced_count;
                last_publication_ms = wall_ms;
                snapshots.push((wall_ms + 1_000, published_count));
            }
            wall_ms += poll_steps.next().expect("cyclic nonempty poll steps");
        }
        let mut replay = MpvReloadReplay { reloads: Vec::new(), underflow_at_ms: None };
        let mut seen_count = first_count;
        let mut next_reload_ms = durations_ms[first_count - 1];
        loop {
            let exhausts_at = (ends[seen_count - 1] - seek_offset_ms) as f64 / rate;
            if exhausts_at < next_reload_ms.min(horizon_ms) as f64 {
                replay.underflow_at_ms.get_or_insert(exhausts_at);
            }
            if next_reload_ms > horizon_ms {
                return Ok(replay);
            }
            let available_count = snapshots.iter().rev().find(|(at, _)| *at <= next_reload_ms)
                .expect("initial snapshot").1;
            replay.reloads.push((next_reload_ms, available_count));
            let changed = available_count > seen_count;
            seen_count = available_count;
            next_reload_ms += if changed { durations_ms[seen_count - 1] } else { 8_000 };
        }
    }

    #[test]
    fn rolling_mpv_reload_model_reproduces_first_cut_unchanged_reload_stall() {
        let replay = replay_mpv_reload_inventory(
            &[2_795, 8_100, 4_200, 11_387, 16_000], 1, 0, 1.0, 2.0, 12_000,
        ).expect("2x producer supports 1x playback");
        assert_eq!(&replay.reloads[..2], &[(2_795, 1), (10_795, 3)]);
        assert_eq!(replay.underflow_at_ms, Some(2_795.0),
            "the 4.05s next GOP misses the first reload; the 8s retry cannot pay playback");
    }

    /// The former 68s 4x floor survives the initial reload but fails later:
    /// a changed reload sees a stale published endpoint and then waits 16s.
    /// Keep that old floor as a negative control for the steady-state bound.
    #[test]
    fn rolling_mpv_reload_model_reproduces_stale_changed_playlist_stall() {
        let durations: Vec<i64> = [2_795, 8_100, 4_200, 11_387, 16_000, 1_301]
            .into_iter().cycle().take(300).collect();
        let replay = replay_mpv_reload_inventory(
            &durations, 10, 233, 4.0, 4.0, 60_000,
        ).expect("production exactly meets playback rate");
        assert!(replay.reloads.windows(2).any(|pair| pair[0] == (38_361, 29) && pair[1] == (54_361, 39)),
            "the changed 38.361s reload waits the stale tail's 16s EXTINF: {replay:?}");
        assert_eq!(replay.underflow_at_ms, Some(54_345.25),
            "the 70.265s complete initial prefix cannot sustain the former 68s floor");
    }

    #[test]
    fn rolling_mpv_reload_model_covers_variable_gops_rates_and_seek_offset() {
        let durations: Vec<i64> = [2_795, 8_100, 4_200, 11_387, 16_000, 1_301]
            .into_iter().cycle().take(300).collect();
        for rate in [0.25, 1.0, 4.0] {
            let required_ms = RollingStartupPolicy::MpvReload.bootstrap_ms(rate);
            let mut end_ms = 0;
            let first_count = durations.iter().position(|duration| {
                end_ms += duration;
                end_ms - 233 >= required_ms
            }).expect("complete admission endpoint") + 1;
            let replay = replay_mpv_reload_inventory(
                &durations, first_count, 233, rate, rate, 300_000,
            ).expect("production at playback rate is within the declared envelope");
            assert_eq!(replay.underflow_at_ms, None, "{rate}x timed replay: {replay:?}");
            let irregular = replay_mpv_reload_inventory_with_poll_steps(
                &durations, first_count, 233, rate, rate, 300_000, &[137, 250, 83, 199],
            ).expect("bounded irregular publication polling remains in the envelope");
            assert_eq!(irregular.underflow_at_ms, None,
                "{rate}x irregular publication phases: {irregular:?}");
            if rate == 0.25 {
                assert!(replay.reloads.windows(2).any(|pair| pair[0].1 == pair[1].1),
                    "long production gaps must exercise repeated unchanged reloads");
            }
            assert_eq!(replay_mpv_reload_inventory(
                &durations, first_count, 233, rate, rate * 0.9, 300_000,
            ).expect_err("under-capacity has no finite continuity guarantee"), "unsupported production envelope");
        }
    }

    #[tokio::test]
    async fn gran_turismo_safari_startup_requires_a_native_playable_first_snapshot() {
        let case: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/playback/fixtures/gran-turismo-safari-startup.json"
        ))).expect("shared Safari acceptance case");
        let durations: Vec<f64> = case["segment_durations_ms"].as_array().expect("fixture segment durations").iter()
            .map(|ms| ms.as_i64().expect("fixture duration milliseconds") as f64 / 1_000.0).collect();
        let first_count = case["candidate_first_segment_count"].as_u64().expect("fixture first segment count") as usize;
        for transport in [None, Some("native"), Some("future-native")] {
            for explicit in [false, true] {
                let directory = crate::test_tempdir().expect("Gran Turismo native start");
                let session = test_session(directory.path().to_path_buf());
                session.publication.lock().await.bind_startup_transport(transport);
                if explicit {
                    accept_rolling_publication_demand(&session, 1, 0, 1.0,
                        crate::playback_control::PlaybackDemand::Active,
                        crate::playback_control::RenderState::Starting).await;
                }
                for count in [3, 5, 6, first_count] {
                    tokio::fs::write(directory.path().join("index.m3u8"),
                        rolling_playlist(&durations[..count], false)
                            .replace("#EXTM3U\n", "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"init.mp4\"\n")
                            .replace(".ts\n", ".m4s\n")).await.expect("publication operation");
                    session.publication_cycle("gran-turismo-safari").await.expect("publication operation");
                    let clock = session.publication.lock().await;
                    if count < first_count {
                        assert!(clock.served.is_none(),
                            "the 21.897 s Safari failure and intermediate windows must stay staged");
                    } else {
                        let served = clock.served.as_ref().expect("native admission");
                        let text = String::from_utf8_lossy(&served.raw);
                        assert_eq!(text, case["candidate_first_playlist"].as_str().expect("fixture native first playlist"),
                            "native replay consumes the exact production snapshot bytes");
                        assert!(!text.contains("PLAYLIST-TYPE"));
                        assert!(!text.contains("ENDLIST"));
                        let advertised = parse_playlist(&text);
                        assert_eq!(advertised.len(), first_count);
                        assert_eq!(advertised.last().expect("admitted final segment").end_ms, 53_220);
                        assert!(served.duration_ms >= ROLLING_INITIAL_RUNWAY_MS);
                        assert_eq!(served.first_segment, 0);
                    }
                }
                if !explicit {
                    let lease = session.control.snapshot().await;
                    let attempt = session.control.current_producer_attempt();
                    let mut clock = session.publication.lock().await;
                    let budget = clock.publication_budget_at(Instant::now(), attempt,
                        lease.as_ref(), 0, 0);
                    assert_eq!(budget.allowed_end_ms, ROLLING_INITIAL_RUNWAY_MS,
                        "after bootstrap the legacy fetch frontier owns the cap again");
                }
            }
        }
        // The qualified JS transport still owns its smaller reload bootstrap.
        let directory = crate::test_tempdir().expect("publication directory");
        let session = test_session(directory.path().to_path_buf());
        session.publication.lock().await.bind_startup_transport(Some("hlsjs"));
        tokio::fs::write(directory.path().join("index.m3u8"),
            rolling_playlist(&durations[..3], false)).await.expect("publication operation");
        session.publication_cycle("gran-turismo-hlsjs").await.expect("publication operation");
        assert_eq!(session.publication.lock().await.served.as_ref().expect("served JS snapshot").end_ms, 21_897);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn pending_fel_head_only_defers_the_first_playable_snapshot() {
        for decline_before_deadline in [false, true] {
            let directory = crate::test_tempdir().expect("native FEL publication");
            let mut session = test_session(directory.path().to_path_buf());
            let split = Arc::new(crate::copyseg::NativeSplitInventory::with_budget(100, u64::MAX)
                .compare_prepared_head());
            session.native_split = Some(split.clone());
            session.publication.lock().await.bind_startup_transport(Some("native"));
            let playlist = rolling_playlist(&[8.0; 7], false)
                .replace("#EXTM3U\n", "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-MAP:URI=\"init.mp4\"\n")
                .replace(".ts\n", ".m4s\n");
            tokio::fs::write(directory.path().join("index.m3u8"), playlist)
                .await.expect("ordinary video inventory");

            let now = Instant::now();
            session.publication_cycle_at("pending-fel-head", now)
                .await.expect("ordinary snapshot is otherwise ready");
            assert!(session.publication.lock().await.served.is_none());

            let next = if decline_before_deadline {
                split.decline_prepared_head();
                now + Duration::from_millis(100)
            } else {
                now + Duration::from_millis(601)
            };
            session.publication_cycle_at("pending-fel-head", next)
                .await.expect("ordinary startup can proceed");
            let clock = session.publication.lock().await;
            let published = clock.served.as_ref().expect("ordinary first snapshot");
            assert_eq!(published.first_segment, 0);
            assert!(published.duration_ms >= ROLLING_INITIAL_RUNWAY_MS);
            assert!(split.prepared_head_frontier(published.producer_attempt).is_none());
        }
    }

    #[tokio::test]
    async fn native_bootstrap_finishes_short_titles_without_waiting_for_a_live_window() {
        for durations in [&[1.25][..], &[4.380, 8.758, 8.759][..]] {
            let directory = crate::test_tempdir().expect("publication directory");
            let session = test_session(directory.path().to_path_buf());
            session.publication.lock().await.bind_startup_transport(Some("native"));
            tokio::fs::write(directory.path().join("index.m3u8"),
                rolling_playlist(durations, true)).await.expect("publication operation");
            session.publication_cycle("native-short-endlist").await.expect("publication operation");
            let clock = session.publication.lock().await;
            let served = clock.served.as_ref().expect("completed title is immediately playable");
            assert!(served.end_list);
            assert!(String::from_utf8_lossy(&served.raw).contains("#EXT-X-ENDLIST"));
            assert_eq!(parse_playlist(&String::from_utf8_lossy(&served.raw)).len(), durations.len());
        }
    }

    #[tokio::test]
    async fn rolling_production_bootstrap_does_not_charge_unpublished_time_or_seek_lead() {
        for explicit in [false, true] {
            let directory = crate::test_tempdir().expect("fixed first publication");
            let mut session = test_session(directory.path().to_path_buf());
            session.start_seconds = 2_000.0;
            session.media_origin_seconds = 1_999.258;
            session
                .publication
                .lock()
                .await
                .bind_startup_transport(Some("native"));
            if explicit {
                accept_rolling_publication_demand(
                    &session,
                    1,
                    2_000_000,
                    1.0,
                    crate::playback_control::PlaybackDemand::Active,
                    crate::playback_control::RenderState::Rendering,
                )
                .await;
            }
            let started = Instant::now();
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&[2.002; 24], false),
            )
            .await
            .expect("forty-eight seconds before requested position");
            session
                .publication_cycle_at("fixed-first-frontier", started)
                .await
                .expect("stage short prefix");
            assert!(
                session.publication.lock().await.served.is_none(),
                "seek pullback cannot pay the requested position's reload window"
            );
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&[2.002; 25], false),
            )
            .await
            .expect("complete post-position reload coverage");
            session
                .publication_cycle_at("fixed-first-frontier", started + Duration::from_secs(7))
                .await
                .expect("publish without fictitious consumption");
            let clock = session.publication.lock().await;
            let served = clock
                .served
                .as_ref()
                .expect("unpublished elapsed time cannot move the first frontier");
            assert_eq!(served.end_ms, 50_050);
            assert!(served.end_ms - 742 >= ROLLING_INITIAL_RUNWAY_MS);
            assert!(String::from_utf8_lossy(&served.raw).contains("#EXT-X-TARGETDURATION:16"));
            assert_eq!(
                clock.reserve_phase,
                RollingReservePhase::AwaitingPresentation
            );
        }
    }

    #[tokio::test]
    async fn rolling_explicit_publication_ages_only_after_actual_presentation() {
        let directory = crate::test_tempdir().expect("presentation clock");
        let mut session = test_session(directory.path().to_path_buf());
        session.start_seconds = 2_000.0;
        session.media_origin_seconds = 1_999.258;
        session
            .publication
            .lock()
            .await
            .bind_startup_transport(Some("native"));
        accept_rolling_publication_demand(
            &session,
            1,
            2_000_000,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Rendering,
        )
        .await;
        let mut lease = session.control.snapshot().await.expect("explicit lease");
        lease.demand_observation_age = Some(Duration::from_secs(7));
        let attempt = session.control.current_producer_attempt();
        let now = Instant::now();
        {
            let mut clock = session.publication.lock().await;
            clock.reset_for_attempt(attempt);
            let budget = clock.publication_budget_at(now, attempt, Some(&lease), 1_999_258, 2_000_000);
            assert_eq!(
                budget.consumed_end_ms, 742,
                "pre-attach Rendering cannot spend unpublished time"
            );
        }
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[2.002; 25], false),
        )
        .await
        .expect("first prefix");
        session
            .publication_cycle("presentation-clock")
            .await
            .expect("publish first prefix");
        let mut clock = session.publication.lock().await;
        assert!(clock.served.is_some());
        let budget = clock.publication_budget_at(now, attempt, Some(&lease), 1_999_258, 2_000_000);
        assert_eq!(
            budget.consumed_end_ms, 742,
            "availability alone is not presentation"
        );
        lease.startup.phase = crate::playback_control::RollingStartupPhase::Presented;
        let budget = clock.publication_budget_at(now, attempt, Some(&lease), 1_999_258, 2_000_000);
        assert_eq!(
            budget.consumed_end_ms, 7_742,
            "accepted presentation owns its subsequent observation age"
        );
    }

    #[test]
    fn rolling_web_bootstrap_policy_is_frozen_and_rate_bounded() {
        let mut clock = RollingPublicationClock::default();
        clock.bind_startup_candidate_for_test(RollingStartupPolicy::WebFixedHlsV1);
        assert_eq!(clock.startup_policy, RollingStartupPolicy::WebFixedHlsV1);
        for (rate, expected) in [(0.25, 32_000), (1.0, 32_000), (4.0, 124_000)] {
            assert_eq!(clock.startup_policy.bootstrap_ms(rate), expected);
        }
        clock.bind_startup_transport(Some("unknown"));
        clock.reset_for_attempt(1);
        clock.reset_for_attempt(2);
        clock.clear_attempt();
        assert_eq!(clock.startup_policy, RollingStartupPolicy::WebFixedHlsV1);
        clock.bind_startup_transport(None);
        assert_eq!(clock.startup_policy, RollingStartupPolicy::WebFixedHlsV1);
        let mut unknown = RollingPublicationClock::default();
        unknown.bind_startup_transport(Some("other"));
        assert_eq!(unknown.startup_policy.bootstrap_ms(1.0), ROLLING_INITIAL_RUNWAY_MS);
    }

    #[tokio::test]
    async fn rolling_web_bootstrap_covers_position_after_copy_lead() {
        let directory = crate::test_tempdir().expect("web bootstrap");
        let mut session = test_session(directory.path().to_path_buf());
        session.start_seconds = 2_000.0;
        session.media_origin_seconds = 1_992.035;
        session
            .publication
            .lock()
            .await
            .bind_startup_candidate_for_test(RollingStartupPolicy::WebFixedHlsV1);
        accept_rolling_publication_demand(
            &session,
            1,
            2_000_000,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Starting,
        )
        .await;
        for count in 1..=5 {
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&vec![8.0; count], false),
            )
            .await
            .expect("writer snapshot");
            session
                .publication_cycle("web-bootstrap-origin")
                .await
                .expect("publication cycle");
            let clock = session.publication.lock().await;
            if count < 5 {
                assert!(
                    clock.served.is_none(),
                    "pre-position bytes cannot pay reserve"
                );
            } else {
                let served = clock
                    .served
                    .as_ref()
                    .expect("40s endpoint covers 7.965s lead plus 32s");
                assert_eq!(served.end_ms, 40_000);
                assert!(served.end_ms - 7_965 >= 32_000);
                assert!(served.end_ms - 7_965 < 48_000);
            }
        }
    }

    #[tokio::test]
    async fn rolling_web_bootstrap_ceiling_selects_the_largest_bounded_cut() {
        let directory = crate::test_tempdir().expect("ceiling bootstrap");
        let session = test_session(directory.path().to_path_buf());
        session
            .publication
            .lock()
            .await
            .bind_startup_candidate_for_test(RollingStartupPolicy::WebFixedHlsV1);
        accept_rolling_publication_demand(
            &session,
            1,
            0,
            4.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Starting,
        )
        .await;
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[8.0; 16], false),
        )
        .await
        .expect("writer inventory");
        session
            .publication_cycle("ceiling-web-bootstrap")
            .await
            .expect("bounded first cut");
        let clock = session.publication.lock().await;
        let served = clock.served.as_ref().expect("first snapshot");
        assert_eq!(served.end_ms, 120_000);
        assert!(served.end_ms >= 124_000 - ROLLING_SEGMENT_MAX_MS);
        assert!(served.end_ms <= 124_000, "bootstrap endpoint is bounded");
        assert_eq!(
            clock.allowed_end_ms,
            Some(140_000),
            "the producer retains the paid steady allowance and cut envelope"
        );
    }

    #[tokio::test]
    async fn rolling_web_bootstrap_refuses_known_insufficient_production() {
        let directory = crate::test_tempdir().expect("slow web bootstrap");
        let session = test_session(directory.path().to_path_buf());
        session
            .publication
            .lock()
            .await
            .bind_startup_candidate_for_test(RollingStartupPolicy::WebFixedHlsV1);
        accept_rolling_publication_demand(
            &session,
            1,
            0,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Starting,
        )
        .await;
        // The existing capacity rule permits a 0.05x measurement margin.
        // Use a known deficit outside that margin, not its 0.95x boundary.
        session.progress.recent_milli.store(900, Relaxed);
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[8.0; 6], false),
        )
        .await
        .expect("writer inventory");
        let refusal = session
            .publication_cycle("slow-web-bootstrap")
            .await
            .expect_err("smaller bootstrap cannot bypass known insufficient capacity");
        assert!(refusal.starts_with("rolling_insufficient_capacity:"));
        assert!(session.publication.lock().await.served.is_none());
    }

    #[tokio::test]
    async fn rolling_unpaced_bootstrap_requires_fresh_verified_media_for_early_capacity_refusal() {
        use plurx_core::resource_observation::{WorkPhase, SERVICE_SAMPLE_MAX_AGE};

        let directory = crate::test_tempdir().expect("verified startup inventory");
        let mut session = test_session(directory.path().to_path_buf());
        let (control, mut executor) =
            crate::playback_control::RollingControlHandle::spawn_prepublication_transcode_for_test(
                "verified-startup-rate",
            );
        executor.register().await.expect("original executor");
        let attempt = control
            .begin_initial_producer_attempt(crate::playback_control::InitialProducerPolicy::software(
                "verified-startup-contract".into(),
                PROGRESS_STALL,
            ))
            .await
            .expect("original producer attempt");
        session.control = control;
        session.reset_compatibility_delivery(attempt).await;
        session.start_seconds = 10.0;
        session.readrate = 0.0;
        session
            .publication
            .lock()
            .await
            .bind_startup_candidate_for_test(RollingStartupPolicy::Conservative);

        const BUDGET: i64 = 1 << 20;
        let ledger = crate::scratch_ledger::ScratchLedger::new();
        let permit = ledger.reserve(BUDGET, BUDGET).expect("paid writer");
        let grants =
            crate::copyseg::WriteGrants::new(ledger, permit.key(), Arc::new(AtomicI64::new(BUDGET)), 0);
        let sink = crate::scratch_put::PutSink::bind(directory.path().to_path_buf(), Some(grants))
            .expect("original PutSink writer");
        let base = sink.base_url(0);
        session.upload = Some(sink);
        session.scratch = Some(permit);
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .expect("fixture client");
        for index in 0..24 {
            client
                .put(format!("{base}/seg{index:05}.ts"))
                .body("committed segment")
                .send()
                .await
                .expect("actual media PUT")
                .error_for_status()
                .expect("accepted media PUT");
        }
        client
            .put(format!("{base}/index.m3u8"))
            .body(rolling_playlist(&[2.0; 24], false))
            .send()
            .await
            .expect("actual playlist PUT")
            .error_for_status()
            .expect("accepted playlist PUT");

        session.progress.recent_milli.store(500, Relaxed);
        session
            .publication_cycle("verified-startup-rate")
            .await
            .expect("raw deficit without a verified rate is insufficient evidence");
        assert!(session.publication.lock().await.served.is_none());
        let verified = session.segments.lock().await.clone();
        assert_eq!(verified.segs.len(), 24);
        assert!(verified.segs.iter().all(|segment| segment.bytes > 0));

        // Replay current owner's verified prefix at separable sample instants.
        // The final accepted sample includes the whole original writer inventory.
        session.progress.begin_fenced_attempt(attempt);
        let flow = session
            .progress
            .rolling_flow_revision(attempt)
            .expect("original flow");
        let sample_at = Instant::now();
        for (seconds_ago, trim) in [(7, 2), (4, 1), (1, 0)] {
            let mut prefix = verified.clone();
            prefix.segs.truncate(verified.segs.len() - trim);
            session.progress.note_rolling_segments(
                attempt,
                flow,
                &prefix,
                false,
                false,
                sample_at - Duration::from_secs(seconds_ago),
            );
        }

        session.progress.recent_milli.store(1_200, Relaxed);
        session
            .publication_cycle("verified-startup-rate")
            .await
            .expect("delayed completed-media cadence alone cannot add a refusal");
        session.progress.recent_milli.store(500, Relaxed);
        let refusal = session
            .publication_cycle("verified-startup-rate")
            .await
            .expect_err("both current rates are below the existing startup margin");
        assert!(refusal.starts_with("rolling_insufficient_capacity:"));
        assert!(refusal.contains("0.666x"), "{refusal}");

        session
            .publication_cycle_at("verified-startup-rate", sample_at + SERVICE_SAMPLE_MAX_AGE)
            .await
            .expect("the original sample has aged out");
        session
            .progress
            .note_rolling_flow(attempt, Some(WorkPhase::Paused), Instant::now());
        session
            .publication_cycle("verified-startup-rate")
            .await
            .expect("held phase never corroborates the raw deficit");
        assert!(session.publication.lock().await.served.is_none());
        session
            .upload
            .as_ref()
            .expect("original writer")
            .drain()
            .await;
    }

    #[tokio::test(start_paused = true)]
    async fn rolling_web_low_reserve_keeps_all_completed_media_for_thirty_minutes() {
        let directory = crate::test_tempdir().expect("low reserve continuity");
        let session = test_session(directory.path().to_path_buf());
        session
            .publication
            .lock()
            .await
            .bind_startup_candidate_for_test(RollingStartupPolicy::WebFixedHlsV1);
        let started = Instant::now();
        let mut previous_end = 0;
        let mut saw_steady = false;
        for step in 0..=112_i64 {
            let position = step * 16_000;
            accept_rolling_publication_demand(
                &session,
                (step + 1) as u64,
                position,
                1.0,
                crate::playback_control::PlaybackDemand::Active,
                if step == 0 {
                    crate::playback_control::RenderState::Starting
                } else {
                    crate::playback_control::RenderState::Rendering
                },
            )
            .await;
            if step == 2 {
                // This fixture has no HTTP response commit. Supply the
                // actor's established-presentation fact after observing the
                // unproved phase; actor progress proof has its own tests.
                session.control.mark_startup_presented_for_test().await;
            }
            // Only 5% spare capacity: reaching the former 48s reserve takes
            // 320s. Include all completed 8s segments on each legal cycle.
            let produced = 32_000 + position * 105 / 100;
            let count = usize::try_from(produced / 8_000).expect("segment count");
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&vec![8.0; count], false),
            )
            .await
            .expect("writer snapshot");
            session
                .publication_cycle_at(
                    "web-low-reserve-continuity",
                    started + Duration::from_millis(position as u64),
                )
                .await
                .expect("sustainable publication");
            let clock = session.publication.lock().await;
            let served = clock.served.as_ref().expect("published media");
            if step == 1 {
                assert_eq!(
                    clock.reserve_phase,
                    RollingReservePhase::AwaitingPresentation
                );
            }
            if step == 2 {
                assert_eq!(clock.reserve_phase, RollingReservePhase::ActiveLowReserve);
            }
            if position >= 320_000 {
                assert_eq!(
                    clock.reserve_phase,
                    RollingReservePhase::Steady,
                    "the committed prefix, not its consumed predecessor, establishes reserve"
                );
            }
            saw_steady |= clock.reserve_phase == RollingReservePhase::Steady;
            assert!(served.end_ms > position, "no drain at step {step}");
            assert!(
                served.end_ms >= previous_end,
                "no revoked advertised endpoint"
            );
            if position < 320_000 {
                assert_eq!(
                    served.end_ms,
                    (produced / 8_000) * 8_000,
                    "must include all completed eligible endpoints during reserve growth"
                );
            }
            if served.first_segment > 0 {
                assert!(
                    served.duration_ms >= 48_000,
                    "prefix removal keeps three targets"
                );
            }
            previous_end = served.end_ms;
            drop(clock);
            tokio::time::advance(Duration::from_millis(251)).await;
        }
        assert!(
            saw_steady,
            "the trace must exercise actual steady publication"
        );
        assert!(
            !session.failed.load(Acquire),
            "normal low reserve is not startup expiry"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_two_x_writer_tracks_one_x_for_one_simulated_hour() {
        let directory = crate::test_tempdir().expect("publication budget");
        let session = test_session(directory.path().to_path_buf());
        let started = Instant::now();
        let mut previous_frontier = 0;

        for step in 0..=225_i64 {
            let elapsed_ms = step.saturating_mul(16_000);
            accept_rolling_publication_demand(
                &session,
                u64::try_from(step + 1).expect("sequence"),
                elapsed_ms,
                1.0,
                crate::playback_control::PlaybackDemand::Active,
                crate::playback_control::RenderState::Rendering,
            )
            .await;
            let produced_end_ms = 48_000_i64.saturating_add(elapsed_ms.saturating_mul(2));
            let segment_count =
                usize::try_from(produced_end_ms / 6_000 + 1).expect("segment count");
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&vec![6.0; segment_count], false),
            )
            .await
            .expect("writer playlist");
            session
                .publication_cycle_at(
                    "rolling_publication_budget_hour",
                    started + Duration::from_millis(u64::try_from(elapsed_ms).expect("elapsed")),
                )
                .await
                .expect("bounded publication");

            let clock = session.publication.lock().await;
            let served = clock.served.as_ref().expect("served snapshot");
            assert!(
                served.end_ms >= previous_frontier,
                "frontier regressed at step {step}"
            );
            assert!(
                served.end_ms.saturating_sub(elapsed_ms)
                    <= rolling_initial_runway_ms(1.0) + ROLLING_SEGMENT_MAX_MS,
                "writer-speed lead leaked at step {step}: F={} C={elapsed_ms}",
                served.end_ms,
            );
            let protected_ms = elapsed_ms
                .saturating_sub(ROLLING_PUBLICATION_GUARD_MS)
                .saturating_sub(ROLLING_BACK_BUFFER_MS)
                .max(0);
            let first_start_ms = served.first_segment.saturating_mul(6_000);
            assert!(
                first_start_ms <= protected_ms,
                "protected segment was pruned at step {step}: start={first_start_ms} protected={protected_ms}",
            );
            assert_eq!(clock.budget_anchor_sequence, Some((step + 1) as u64));
            previous_frontier = served.end_ms;
            drop(clock);
            tokio::time::advance(Duration::from_millis(251)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_one_point_two_x_writer_sustains_one_x_for_thirty_minutes() {
        let directory = crate::test_tempdir().expect("publication capacity");
        let session = test_session(directory.path().to_path_buf());
        let started = Instant::now();
        session.progress.begin_attempt();
        // Explicit clock readings: the exact 1.2 below must not depend on how
        // long this machine takes to reach each line.
        let resumed_ms = 0;
        let held_ms = resumed_ms - RECENT_SAMPLE_MAX_GAP_MS * 2;
        session.progress.note_out_time_at(held_ms - 1_000, 0);
        session.progress.note_out_time_at(held_ms, 1_200);
        assert_eq!(session.progress.recent_speed(), Some(1.2));
        session.progress.note_out_time_at(resumed_ms, 2_400);
        assert_eq!(
            session.progress.recent_speed(),
            Some(1.2),
            "an intentional producer hold must not invent insufficient capacity"
        );

        for step in 0..=112_i64 {
            let elapsed_ms = step.saturating_mul(16_000);
            accept_rolling_publication_demand(
                &session,
                u64::try_from(step + 1).expect("sequence"),
                elapsed_ms,
                1.0,
                crate::playback_control::PlaybackDemand::Active,
                crate::playback_control::RenderState::Rendering,
            )
            .await;
            let produced_end_ms = 48_000_i64
                .saturating_add(((elapsed_ms as f64) * 1.2).round().min(i64::MAX as f64) as i64);
            let segment_count =
                usize::try_from(produced_end_ms / 6_000 + 1).expect("segment count");
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&vec![6.0; segment_count], false),
            )
            .await
            .expect("writer playlist");
            session
                .publication_cycle_at(
                    "rolling_publication_budget_capacity",
                    started + Duration::from_millis(u64::try_from(elapsed_ms).expect("elapsed")),
                )
                .await
                .expect("sustainable producer remains live");
            let clock = session.publication.lock().await;
            let served = clock.served.as_ref().expect("served snapshot");
            assert!(
                served.end_ms.saturating_sub(elapsed_ms)
                    <= rolling_initial_runway_ms(1.0) + ROLLING_SEGMENT_MAX_MS,
                "bounded lead at step {step}"
            );
            drop(clock);
            tokio::time::advance(Duration::from_millis(251)).await;
        }
    }

    /// The 2026-10-04 incident shape: a 1x Apple TV viewer paused for about
    /// a minute on a rolling copy session and was retired two seconds after
    /// resuming. While paused the publication clock keeps walking one segment
    /// per cycle up to the reserve ceiling; at the ceiling the next segment
    /// is merely early, so the session must wait for the viewer, not end.
    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_pause_then_resume_at_one_x_is_not_retired() {
        use crate::playback_control::{PlaybackDemand, RenderState};
        const CYCLE_MS: i64 = 16_000;
        const PAUSE_AT: i64 = 6;
        // 176 s, inside the pause grace.
        const PAUSE_CYCLES: i64 = 11;
        const RESUME_CYCLES: i64 = 12;
        let directory = crate::test_tempdir().expect("pause/resume budget");
        let session = test_session(directory.path().to_path_buf());
        let started = Instant::now();
        let resume_at = PAUSE_AT + PAUSE_CYCLES;
        let mut topped_out_end_ms = None;
        for step in 0..resume_at + RESUME_CYCLES {
            let elapsed_ms = step * CYCLE_MS;
            let paused = (PAUSE_AT..resume_at).contains(&step);
            let position_ms = if step < PAUSE_AT {
                elapsed_ms
            } else if paused {
                PAUSE_AT * CYCLE_MS
            } else {
                (step - PAUSE_CYCLES) * CYCLE_MS
            };
            let (demand, rate, render) = if paused {
                (PlaybackDemand::Hold, 0.0, RenderState::Rendering)
            } else if step == 0 {
                (PlaybackDemand::Active, 1.0, RenderState::Starting)
            } else {
                (PlaybackDemand::Active, 1.0, RenderState::Rendering)
            };
            accept_rolling_publication_demand(
                &session,
                u64::try_from(step + 1).expect("sequence"),
                position_ms,
                rate,
                demand,
                render,
            )
            .await;
            // Worst case for the walk: every cut at the 16 s ceiling and a
            // producer that is always ahead.
            let produced_end_ms = 64_000 + elapsed_ms * 12 / 10;
            let count = usize::try_from(produced_end_ms / CYCLE_MS).expect("segment count");
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&vec![16.0; count], false),
            )
            .await
            .expect("writer playlist");
            session
                .publication_cycle_at(
                    "rolling_publication_budget_pause_resume",
                    started
                        + Duration::from_millis(
                            u64::try_from(elapsed_ms + 1_000).expect("elapsed"),
                        ),
                )
                .await
                .unwrap_or_else(|reason| {
                    panic!("1x viewer retired at step {step} (paused={paused}): {reason}")
                });
            let clock = session.publication.lock().await;
            let served = clock.served.as_ref().expect("served snapshot");
            let lead_ms = served.end_ms - position_ms;
            assert!(
                lead_ms <= ROLLING_RESERVE_MAX_MS,
                "reserve ceiling exceeded at step {step}: {lead_ms}"
            );
            if step > 1 {
                assert!(
                    lead_ms >= rolling_initial_runway_ms(1.0) - CYCLE_MS,
                    "runway drained at step {step}: {lead_ms}"
                );
            }
            if paused && step >= resume_at - 2 {
                let held = *topped_out_end_ms.get_or_insert(served.end_ms);
                assert_eq!(
                    served.end_ms, held,
                    "a paused walk stops at the reserve ceiling instead of retiring"
                );
            }
            drop(clock);
            tokio::time::advance(Duration::from_millis(251)).await;
        }
        assert!(
            !session.failed.load(Acquire),
            "pause and resume at 1x must not retire the session"
        );
        let clock = session.publication.lock().await;
        assert!(
            clock.served.as_ref().expect("served").end_ms
                > topped_out_end_ms.expect("the pause reached the ceiling"),
            "publication resumes once the viewer consumes again"
        );
    }

    /// The deferral is bounded. A client that reports Waiting forever with a
    /// frozen position is not consuming, so publication waits for it at the
    /// reserve ceiling, but only for the pause grace; then it is retired with
    /// the numbers that say so, rather than holding a producer indefinitely.
    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_wedged_waiting_viewer_is_retired_after_the_pause_grace() {
        use crate::playback_control::{PlaybackDemand, RenderState};
        const CYCLE_MS: i64 = 16_000;
        const WEDGE_AT: i64 = 6;
        let directory = crate::test_tempdir().expect("wedged budget");
        let session = test_session(directory.path().to_path_buf());
        let started = Instant::now();
        let limit_steps = WEDGE_AT
            + 8
            + i64::try_from(crate::playback_control::ROLLING_PAUSE_GRACE.as_millis())
                .expect("grace")
                / CYCLE_MS
            + 4;
        let mut retired = None;
        for step in 0..limit_steps {
            let elapsed_ms = step * CYCLE_MS;
            let wedged = step >= WEDGE_AT;
            let position_ms = if wedged { WEDGE_AT * CYCLE_MS } else { elapsed_ms };
            let render = if step == 0 {
                RenderState::Starting
            } else if wedged {
                RenderState::Waiting
            } else {
                RenderState::Rendering
            };
            accept_rolling_publication_demand(
                &session,
                u64::try_from(step + 1).expect("sequence"),
                position_ms,
                1.0,
                PlaybackDemand::Active,
                render,
            )
            .await;
            let produced_end_ms = 64_000 + elapsed_ms * 12 / 10;
            let count = usize::try_from(produced_end_ms / CYCLE_MS).expect("segment count");
            tokio::fs::write(
                directory.path().join("index.m3u8"),
                rolling_playlist(&vec![16.0; count], false),
            )
            .await
            .expect("writer playlist");
            if let Err(reason) = session
                .publication_cycle_at(
                    "rolling_publication_budget_wedged",
                    started
                        + Duration::from_millis(
                            u64::try_from(elapsed_ms + 1_000).expect("elapsed"),
                        ),
                )
                .await
            {
                retired = Some((step, reason));
                break;
            }
            tokio::time::advance(Duration::from_millis(251)).await;
        }
        let (step, reason) = retired.expect("a wedged viewer must eventually be retired");
        assert!(
            reason.starts_with("rolling_window_budget_exhausted:"),
            "unexpected verdict at step {step}: {reason}"
        );
        let deferred_for_ms = reason
            .split("deferred_for_ms=")
            .nth(1)
            .and_then(|tail| tail.trim_end_matches(')').parse::<u64>().ok())
            .expect("the verdict names how long publication waited");
        let grace_ms =
            u64::try_from(crate::playback_control::ROLLING_PAUSE_GRACE.as_millis()).expect("ms");
        assert!(
            deferred_for_ms > grace_ms && deferred_for_ms <= grace_ms + 2 * 16_000,
            "retired after waiting {deferred_for_ms} ms, expected just past the {grace_ms} ms grace"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_low_rate_retires_before_the_window_can_skip() {
        let directory = crate::test_tempdir().expect("low-rate budget");
        let session = Arc::new(test_session(directory.path().to_path_buf()));
        let started = Instant::now();
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0; 32], false),
        )
        .await
        .expect("writer playlist");

        for step in 0..=6_i64 {
            let elapsed_ms = step.saturating_mul(16_000);
            let position_ms = step.saturating_mul(4_000);
            accept_rolling_publication_demand(
                &session,
                u64::try_from(step + 1).expect("sequence"),
                position_ms,
                0.25,
                crate::playback_control::PlaybackDemand::Active,
                crate::playback_control::RenderState::Rendering,
            )
            .await;
            session
                .publication_cycle_at(
                    "rolling_publication_budget_low_rate",
                    started + Duration::from_millis(u64::try_from(elapsed_ms).expect("elapsed")),
                )
                .await
                .expect("low-rate floor remains safe before exhaustion");
            tokio::time::advance(Duration::from_millis(251)).await;
        }
        accept_rolling_publication_demand(
            &session,
            8,
            28_000,
            0.25,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Rendering,
        )
        .await;
        {
            // The policy cycles above use std::Instant, not Tokio's paused
            // clock. Translate that one synthetic timeline to the real
            // worker handoff; actor/control clocks and diagnostic staging
            // observations remain in their original real-time domain.
            let real_now = Instant::now();
            let synthetic_now = started + Duration::from_secs(112);
            let rebase = |at: Instant| {
                if at >= synthetic_now {
                    real_now.checked_add(at.duration_since(synthetic_now))
                } else {
                    real_now.checked_sub(synthetic_now.duration_since(at))
                }.expect("fixture policy timestamp fits the real monotonic clock")
            };
            let mut clock = session.publication.lock().await;
            if let Some(served) = clock.served.as_mut() {
                served.available_at = rebase(served.available_at);
            }
            clock.next_publish_at = clock.next_publish_at.map(rebase);
            clock.hard_deadline = clock.hard_deadline.map(rebase);
            clock.deferred_since = clock.deferred_since.map(rebase);
            clock.next_publish_at = Some(real_now.checked_sub(Duration::from_millis(1))
                .expect("fixture has a preceding publication instant"));
        }

        session.ensure_publication_worker("rolling_publication_budget_low_rate");
        tokio::time::timeout(Duration::from_secs(2), async {
            while !session.failed.load(Acquire) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("publication worker must retire the exhausted presentation");
        let failure = session.failure_reason();
        assert!(
            matches!(&failure, PlaylistError::SessionFailed(reason) if reason.starts_with("rolling_window_budget_exhausted:")),
            "unexpected worker verdict: {failure:?}"
        );
        // A retirement that ends a viewer's session has to say why in numbers;
        // the 2026-10-04 incident could not be explained from the bare verdict.
        let PlaylistError::SessionFailed(reason) = &failure else {
            unreachable!("matched above")
        };
        for field in [
            "consumed_end_ms=",
            "allowed_end_ms=",
            "first_new_end_ms=",
            "served_end_ms=",
            "reserve_max_ms=",
        ] {
            assert!(
                reason.contains(field),
                "the verdict must carry {field}: {reason}"
            );
        }
        assert_eq!(failure.code(), "session_failed");
        let lease = session
            .control
            .snapshot()
            .await
            .expect("active lease retained");
        assert_eq!(
            lease.demand.as_ref().map(|demand| demand.position_ms),
            Some(28_000),
            "bounded recovery must inherit the accepted film position"
        );
        assert_ne!(
            lease.terminal,
            Some(crate::playback_control::RollingTerminalCause::PauseExpired),
            "active window exhaustion is not pause expiry"
        );
    }

    #[tokio::test]
    async fn rolling_publication_budget_legacy_rapid_fetch_cannot_release_the_writer_tail() {
        let directory = crate::test_tempdir().expect("legacy publication budget");
        let session = test_session(directory.path().to_path_buf());
        let started = Instant::now();
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0; 3], false),
        )
        .await
        .expect("bootstrap playlist");
        session
            .publication_cycle_at("rolling_publication_budget_legacy", started)
            .await
            .expect("legacy bootstrap");
        assert!(
            commit_rolling_publication_media(&session, 2, 48_000).await,
            "bootstrap fetch"
        );

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0; 12], false),
        )
        .await
        .expect("burst writer playlist");
        session.publication.lock().await.next_publish_at =
            Some(Instant::now() - Duration::from_millis(1));
        session
            .publication_cycle_at(
                "rolling_publication_budget_legacy",
                session.control.snapshot().await.expect("delivered lease").delivery.first_media_committed_at.expect("first body commit") + ROLLING_PUBLICATION_TARGET,
            )
            .await
            .expect("bounded legacy publication");
        let clock = session.publication.lock().await;
        let served = clock.served.as_ref().expect("legacy snapshot");
        assert_eq!(served.end_ms, 80_000);
        assert_eq!(served.last_segment, 4);
        assert!(
            served.end_ms <= 16_000 + ROLLING_INITIAL_RUNWAY_MS + ROLLING_SEGMENT_MAX_MS,
            "rapid writer inventory escaped the fixed legacy clock plus one segment"
        );
        assert!(
            served.end_ms <= 48_000 + ROLLING_INITIAL_RUNWAY_MS,
            "rapid fetching released media beyond the fixed legacy fetch allowance"
        );
    }

    #[tokio::test]
    async fn rolling_publication_budget_legacy_variable_bootstrap_and_explicit_cutover() {
        let directory = crate::test_tempdir().expect("legacy variable publication budget");
        let session = test_session(directory.path().to_path_buf());
        let started = Instant::now();
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 15.0, 5.0], false),
        )
        .await
        .expect("variable bootstrap playlist");
        session
            .publication_cycle_at("rolling_publication_budget_legacy_variable", started)
            .await
            .expect("legacy variable bootstrap");
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|served| (served.last_segment, served.end_ms)),
            Some((2, 47_000)),
            "the safe prefix below the 48 second boundary must bootstrap"
        );
        assert!(
            commit_rolling_publication_media(&session, 2, 47_000).await,
            "legacy bootstrap fetch"
        );

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 15.0, 5.0, 8.0, 8.0, 8.0, 8.0], false),
        )
        .await
        .expect("paced variable playlist");
        session.publication.lock().await.next_publish_at =
            Some(Instant::now() - Duration::from_millis(1));
        session
            .publication_cycle_at(
                "rolling_publication_budget_legacy_variable",
                session.control.snapshot().await.expect("delivered lease").delivery.first_media_committed_at.expect("first body commit") + ROLLING_PUBLICATION_TARGET,
            )
            .await
            .expect("paced legacy publication");
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|served| served.end_ms),
            Some(76_000),
            "legacy publication exposes the last complete endpoint inside its clock"
        );

        accept_rolling_publication_demand(
            &session,
            1,
            20_000,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Rendering,
        )
        .await;
        session.publication.lock().await.next_publish_at =
            Some(Instant::now() - Duration::from_millis(1));
        session
            .publication_cycle_at(
                "rolling_publication_budget_legacy_variable",
                started + ROLLING_PUBLICATION_TARGET * 2,
            )
            .await
            .expect("explicit cutover publication");
        let clock = session.publication.lock().await;
        assert_eq!(clock.budget_anchor_sequence, Some(1));
        assert_eq!(
            clock.served.as_ref().map(|served| served.end_ms),
            Some(84_000),
            "accepted explicit demand replaces the legacy wall-clock budget"
        );
    }

    #[tokio::test]
    async fn rolling_publication_budget_commit_deadlines_begin_when_snapshot_is_available() {
        let directory = crate::test_tempdir().expect("publication commit clock");
        let session = test_session(directory.path().to_path_buf());
        accept_rolling_publication_demand(
            &session,
            1,
            0,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Rendering,
        )
        .await;
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0; 4], false),
        )
        .await
        .expect("writer playlist");
        let before_commit = Instant::now();
        session
            .publication_cycle_at(
                "rolling_publication_budget_commit_clock",
                before_commit - Duration::from_secs(60),
            )
            .await
            .expect("publication with an old policy observation");
        let mut clock = session.publication.lock().await;
        let served = clock.served.as_ref().expect("served snapshot");
        assert!(served.available_at >= before_commit);
        assert_eq!(
            clock.next_publish_at,
            Some(served.available_at + ROLLING_PUBLICATION_TARGET)
        );
        assert_eq!(
            clock.hard_deadline,
            Some(served.available_at + ROLLING_PUBLICATION_HARD)
        );
        let next_attempt = served.producer_attempt + 1;
        clock.reset_for_attempt(next_attempt);
        assert!(clock.served.is_none());
        assert!(clock.has_published, "a replacement producer must not count as first publication");
        clock.clear_attempt();
        assert!(clock.has_published, "clearing the producer must retain session publication history");
    }

    /// What a start leaves for later (the HEVC census it did not wait for)
    /// must not read the source before the first playlist is out, survives a
    /// producer replaced before then, and runs once.
    #[tokio::test]
    async fn work_left_by_a_start_runs_once_its_first_playlist_is_out() {
        let directory = crate::test_tempdir().expect("deferred start work");
        let session = test_session(directory.path().to_path_buf());
        let (ran, mut runs) = tokio::sync::mpsc::unbounded_channel();
        let first = ran.clone();
        session
            .after_first_publication(Box::pin(async move {
                first.send("first").expect("report");
            }))
            .await;
        {
            let mut clock = session.publication.lock().await;
            clock.clear_attempt();
            clock.reset_for_attempt(7);
            assert!(clock.after_first_publication.is_some());
        }
        tokio::task::yield_now().await;
        assert!(runs.try_recv().is_err(), "nothing is published yet");

        accept_rolling_publication_demand(
            &session,
            1,
            0,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Rendering,
        )
        .await;
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0; 4], false),
        )
        .await
        .expect("writer playlist");
        session
            .publication_cycle_at("deferred_start_work", Instant::now())
            .await
            .expect("first publication");
        {
            let clock = session.publication.lock().await;
            assert!(clock.has_published);
            assert!(clock.after_first_publication.is_none());
        }
        assert_eq!(runs.recv().await, Some("first"));

        // Left after the playlist is out, it runs at once.
        session
            .after_first_publication(Box::pin(async move {
                ran.send("second").expect("report");
            }))
            .await;
        assert_eq!(runs.recv().await, Some("second"));
        assert_eq!(runs.recv().await, None, "each runs once");
    }

    #[tokio::test]
    async fn rolling_publication_budget_eof_keeps_the_slow_viewers_protected_tail() {
        let directory = crate::test_tempdir().expect("EOF publication budget");
        let mut session = test_session(directory.path().to_path_buf());
        // The first snapshot is for this requested Resume. Prepublication
        // Rendering telemetry alone cannot establish a different playhead.
        session.start_seconds = 360.0;
        accept_rolling_publication_demand(
            &session,
            1,
            360_000,
            1.0,
            crate::playback_control::PlaybackDemand::Active,
            crate::playback_control::RenderState::Rendering,
        )
        .await;
        session.publication.lock().await.retention_first_segment = Some(70);
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[6.0; 80], true),
        )
        .await
        .expect("completed writer playlist");
        session
            .publication_cycle("rolling_publication_budget_eof")
            .await
            .expect("EOF publication");
        let clock = session.publication.lock().await;
        let served = clock.served.as_ref().expect("EOF snapshot");
        assert_eq!(
            served.first_segment, 53,
            "EOF must clamp an ahead-of-playback retention request to the protected segment"
        );
        assert_eq!(served.last_segment, 79);
        assert!(served.end_list);
        assert!(String::from_utf8_lossy(&served.raw).contains("#EXT-X-ENDLIST"));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn native_fel_eof_waits_for_two_unpublished_cuts_then_finishes_or_falls_back() {
        use crate::playback_control::{PlaybackDemand, RenderState};
        use plurx_core::transcode::dv_processing::DvEffectiveProcessingReport;

        let generation = "00000000-0000-4000-8000-000000000001";
        let wire = serde_json::json!({
            "generation": generation,
            "hdr10_enhanced": false,
            "profile81_reconstructed": true,
            "fel_contributed": true,
            "applied_operations": ["RpuColorConversion", "TargetMapping", "LinearNlqResidual"],
        });
        let report = DvEffectiveProcessingReport::from_owner_wire(
            &serde_json::to_vec(&wire).expect("processing wire"),
            generation,
            Some("dolby_vision"),
        ).expect("Profile 8.1 FEL report");

        for finish in ["enhanced", "elapsed", "cancelled", "existing deadline"] {
            let directory = crate::test_tempdir().expect("native FEL EOF");
            let mut session = test_session(directory.path().to_path_buf());
            session.publication.lock().await.bind_startup_transport(Some("native"));
            let split = Arc::new(crate::copyseg::NativeSplitInventory::default());
            session.native_split = Some(Arc::clone(&split));
            let attempt = session.control.current_producer_attempt();
            let mut worker = split.arm_fel_tail(attempt);
            let playlist = directory.path().join("index.m3u8");
            accept_rolling_publication_demand(
                &session, 1, 0, 1.0, PlaybackDemand::Active, RenderState::Rendering,
            ).await;
            tokio::fs::write(&playlist, rolling_playlist(&[8.0; 7], false))
                .await.expect("initial ordinary inventory");
            let now = Instant::now();
            session.publication_cycle_at("native-fel-eof", now)
                .await.expect("initial playable snapshot");
            let served = session.publication.lock().await.served.as_ref()
                .expect("initial publication").last_segment;
            let seal = |index| {
                assert!(split.commit_fel(
                    index, attempt, "tail-fixture".to_owned(),
                    crate::copyseg::PreparedNativeFelObject {
                        object: format!("enhanced-{index}.m4s"),
                        bytes: 1,
                        report: report.clone(),
                    },
                    None,
                ));
            };
            for index in u64::try_from(served).expect("nonnegative index")..=8 {
                seal(index);
            }
            tokio::fs::write(&playlist, rolling_playlist(&[8.0; 11], true))
                .await.expect("finished writer inventory");
            session.publication_cycle_at("native-fel-eof", now)
                .await.expect("publish enhanced prefix only");
            {
                let clock = session.publication.lock().await;
                let prefix = clock.served.as_ref().expect("playable prefix");
                assert!(prefix.last_segment <= 8);
                assert!(!prefix.end_list);
                assert!(!String::from_utf8_lossy(&prefix.raw).contains("#EXT-X-ENDLIST"));
                assert_eq!(clock.staged_eof, Some((10, 88_000)));
            }

            let next = match finish {
                "enhanced" => {
                    seal(9);
                    seal(10);
                    now + Duration::from_secs(1)
                }
                "elapsed" => now + ROLLING_PUBLICATION_HARD,
                "cancelled" => {
                    drop(worker.take());
                    // The actor may classify the raw EOF before the next
                    // cycle publishes the ordinary fallback.
                    assert!(session.retains_native_fel_eof_frontier(attempt, Some(10)).await);
                    assert!(!session.retains_native_fel_eof_frontier(attempt + 1, Some(10)).await);
                    now + Duration::from_secs(1)
                }
                "existing deadline" => {
                    session.publication.lock().await.hard_deadline = Some(now);
                    now + Duration::from_secs(1)
                }
                _ => unreachable!(),
            };
            session.publication_cycle_at("native-fel-eof", next)
                .await.expect("publish the complete playable tail");
            let clock = session.publication.lock().await;
            let finished = clock.served.as_ref().expect("terminal publication");
            assert_eq!(finished.last_segment, 10);
            assert!(finished.end_list);
            assert_eq!(String::from_utf8_lossy(&finished.raw).matches("#EXT-X-ENDLIST").count(), 1);
            for index in [9, 10] {
                assert_eq!(split.fel_object(index, attempt).is_some(), finish == "enhanced");
            }
        }
    }

    /// What one simulated rolling session did, sampled on the publication
    /// worker's own poll.
    #[derive(Debug, Default)]
    struct HeldRollingProducerRun {
        /// `(wall ms, media ms)` added by every snapshot after the first.
        batches: Vec<(i64, i64)>,
        /// Wall time the viewer spent with nothing published to present.
        stalled_ms: i64,
        /// Wall time of the last poll on which the viewer was stalled.
        last_stall_at_ms: Option<i64>,
        /// Smallest published lead over the viewer once playback began.
        min_runway_ms: i64,
        /// Smallest published lead over the viewer in the final third of the
        /// run, after any startup shortfall has had time to recover.
        min_late_runway_ms: i64,
        /// Largest produced lead over the viewer once playback began.
        max_produced_lead_ms: i64,
        /// Advertised media may never spend the private source-read bank.
        max_published_over_allowed_ms: i64,
        /// Polls releasing a fully staged producer past its private bank,
        /// including the one complete-cut envelope.
        releases_beyond_private_bank: Vec<(i64, i64, i64)>,
        /// Polls on which the flow controller held the producer.
        held_polls: usize,
    }

    impl HeldRollingProducerRun {
        fn single_segment_batches_after(&self, wall_ms: i64) -> usize {
            self.batches
                .iter()
                .filter(|(at, media)| *at > wall_ms && *media <= 2_000)
                .count()
        }
    }

    fn rolling_test_private_bank_ceiling_ms(rate: f64) -> i64 {
        let high = rolling_source_watermarks(rate).1 as i64;
        let guard = ((ROLLING_PUBLICATION_GUARD_MS as f64) * rate).ceil() as i64;
        // At 1x: 80s private bank + 10s exchange guard + one 2s cut.
        // At 2x: the reserve ceiling caps it at 124s + one 2s cut.
        high.saturating_add(guard).min(ROLLING_RESERVE_MAX_MS).saturating_add(2_000)
    }

    fn assert_rolling_test_frontiers(run: &HeldRollingProducerRun, rate: f64) {
        assert!(run.max_published_over_allowed_ms <= 0,
            "private media escaped the advertised allowance: {run:?}");
        assert!(run.max_produced_lead_ms <= rolling_test_private_bank_ceiling_ms(rate),
            "physical production escaped its bounded private bank: {run:?}");
        assert!(run.releases_beyond_private_bank.is_empty(),
            "producer released beyond its private bank: {run:?}");
    }

    /// Drive the rolling publication clock and the flow controller together,
    /// the way `publication_cycle` and `apply_ahead_window` share one
    /// session: a producer that runs at `producer_speed` only while
    /// `evaluate_flow` does not hold it, writing 2-second segments, and a
    /// viewer that presents at `playback_rate` whatever has been published
    /// and reports its position every exchange. `poll` is the publication
    /// worker's cadence including its own cycle work; a poll that does not
    /// divide the 16-second target observes each due publication slightly
    /// late, as production does.
    ///
    /// Time is Tokio's paused clock, which the control actor also reads, so
    /// the publication clock and the flow controller both project the
    /// viewer's position from its last report, as in production. The clock
    /// stamps a committed snapshot with the wall `Instant::now()`, which does
    /// not advance here, so the harness restamps it on the paused clock, where
    /// production's commit would have landed.
    async fn simulate_held_rolling_producer(
        label: &str,
        poll: Duration,
        producer_speed: f64,
        playback_rate: f64,
        wall: Duration,
    ) -> HeldRollingProducerRun {
        const SEGMENT_MS: i64 = 2_000;
        let directory = crate::test_tempdir().expect("held rolling producer");
        let session = test_session(directory.path().to_path_buf());
        session.control.bind_response_publication_contract(
            "held-rolling-presentation".to_owned(), Arc::clone(&session.failed),
        ).await.expect("bind simulated presentation");
        let poll_ms = i64::try_from(poll.as_millis()).expect("poll");
        let consumed_per_poll_ms = ((poll_ms as f64) * playback_rate).round() as i64;
        let exchange_ms = i64::from(crate::playback_control::NEXT_EXCHANGE_MS);
        let batch_ms = rolling_publication_batch_ms(playback_rate);
        let wall_ms = i64::try_from(wall.as_millis()).expect("wall");
        let mut run = HeldRollingProducerRun {
            min_runway_ms: i64::MAX,
            min_late_runway_ms: i64::MAX,
            max_published_over_allowed_ms: i64::MIN,
            ..HeldRollingProducerRun::default()
        };
        let mut segments = 0_usize;
        let mut written_segments = usize::MAX;
        let mut producer_progress_ms = 0.0_f64;
        let mut held = false;
        let mut position_ms = 0_i64;
        let mut playing = false;
        let mut sequence = 0_u64;
        let mut last_report_ms: Option<i64> = None;
        let mut served_end_ms: Option<i64> = None;
        let mut served_revision: Option<u64> = None;
        let mut elapsed_ms = 0_i64;

        while elapsed_ms <= wall_ms {
            let now = tokio::time::Instant::now().into_std();
            // The viewer presents only what has been published.
            let mut render_state = crate::playback_control::RenderState::Starting;
            if playing {
                let published = served_end_ms.unwrap_or(0);
                if position_ms.saturating_add(consumed_per_poll_ms) <= published {
                    position_ms = position_ms.saturating_add(consumed_per_poll_ms);
                    render_state = crate::playback_control::RenderState::Rendering;
                } else {
                    position_ms = published.max(position_ms);
                    run.stalled_ms = run.stalled_ms.saturating_add(poll_ms);
                    run.last_stall_at_ms = Some(elapsed_ms);
                    render_state = crate::playback_control::RenderState::Waiting;
                }
            }
            if last_report_ms.is_none_or(|last| elapsed_ms.saturating_sub(last) >= exchange_ms) {
                last_report_ms = Some(elapsed_ms);
                sequence = sequence.saturating_add(1);
                let mut snapshot = crate::playback_control::PlaybackDemandSnapshot::test_default(
                    crate::playback_control::ClientPlatform::Web,
                );
                snapshot.demand = crate::playback_control::PlaybackDemand::Active;
                snapshot.position_ms = position_ms;
                snapshot.buffered_from_ms = Some(position_ms);
                snapshot.buffered_through_ms =
                    served_end_ms.unwrap_or(position_ms).max(position_ms);
                snapshot.playback_rate = playback_rate;
                snapshot.render_state = render_state;
                let outcome = session
                    .control
                    .control(crate::playback_control::LocalControlRequest {
                        session_id: "rolling-budget-session",
                        generation: "rolling-budget-generation",
                        owner_node_id: "test-node",
                        owner_epoch: 1,
                        client_instance_id: "00000000-0000-4000-8000-000000000001",
                        sequence,
                        snapshot,
                        prepared_successor:
                            crate::playback_control::PreparedSuccessorObservation::NotRequested,
                    })
                    .await
                    .expect("viewer report accepted");
                assert_eq!(
                    outcome.disposition,
                    crate::playback_control::ControlDisposition::Accepted
                );
            }

            // The producer writes whole segments while it is not held.
            if !held {
                producer_progress_ms += (poll_ms as f64) * producer_speed;
                while producer_progress_ms >= SEGMENT_MS as f64 {
                    producer_progress_ms -= SEGMENT_MS as f64;
                    segments += 1;
                }
            }
            if segments > 0 && segments != written_segments {
                tokio::fs::write(
                    directory.path().join("index.m3u8"),
                    rolling_playlist(&vec![2.0; segments], false),
                )
                .await
                .expect("writer playlist");
                written_segments = segments;
            }
            let produced_end_ms = i64::try_from(segments).expect("segments") * SEGMENT_MS;

            session
                .publication_cycle_at(label, now)
                .await
                .expect("rolling publication stays live");
            let (published, allowed_end_ms) = {
                let mut clock = session.publication.lock().await;
                let revision = clock.served.as_ref().map(|served| served.revision);
                if revision != served_revision {
                    served_revision = revision;
                    clock.next_publish_at = Some(now + ROLLING_PUBLICATION_TARGET);
                    clock.hard_deadline = Some(now + ROLLING_PUBLICATION_HARD);
                    if let Some(served) = clock.served.as_mut() {
                        served.available_at = now;
                    }
                }
                (
                    clock.served.as_ref().map(|served| served.end_ms),
                    clock.allowed_end_ms,
                )
            };
            if let (Some(previous), Some(current)) = (served_end_ms, published) {
                if current > previous {
                    run.batches.push((elapsed_ms, current - previous));
                }
            }
            if published.is_some() && !playing {
                // The simulated viewer actually receives the video playlist.
                // Subsequent advancing reports must pass the same actor
                // admission as production before either clock extrapolates.
                session.control.authorize_response_publication(
                    crate::playback_control::RollingResponsePublication::attempt_media(
                        crate::playback_control::RollingResponseObject::VideoMediaPlaylist,
                        session.control.current_producer_attempt(), None,
                    ), None, now + Duration::from_secs(1),
                ).await.expect("simulated video playlist response");
                playing = true;
            }
            served_end_ms = published;
            if playing {
                let published = served_end_ms.unwrap_or(0);
                let runway_ms = published.saturating_sub(position_ms);
                run.min_runway_ms = run.min_runway_ms.min(runway_ms);
                if elapsed_ms * 3 >= wall_ms * 2 {
                    run.min_late_runway_ms = run.min_late_runway_ms.min(runway_ms);
                }
                run.max_produced_lead_ms = run
                    .max_produced_lead_ms
                    .max(produced_end_ms.saturating_sub(position_ms));
            }
            if let (Some(published), Some(allowed_end_ms)) = (published, allowed_end_ms) {
                run.max_published_over_allowed_ms = run.max_published_over_allowed_ms
                    .max(published.saturating_sub(allowed_end_ms));
            }

            // The flow controller, fed exactly as `apply_ahead_window` feeds
            // it: the writer's produced end and the clock's staged seconds.
            let lease = session.control.snapshot().await.expect("rolling lease");
            assert_eq!(
                lease.mode,
                crate::playback_control::RollingLeaseMode::Explicit
            );
            let staged_publication_seconds = session
                .staged_publication_seconds(session.control.current_producer_attempt())
                .await;
            let evaluation = evaluate_flow(FlowInputs {
                physical_ahead: None,
                produced_end_ms: (segments > 0).then_some(produced_end_ms),
                staged_publication_seconds,
                needs_native_fel_return: false,
                startup_protected: lease.startup.protects_from_time_hold(),
                media_origin_ms: 0,
                lease_mode: lease.mode,
                demand: lease.demand.as_ref(),
                demand_observation_age: lease.demand_observation_age,
                global_live_bytes: 0,
                global_ahead_bytes: 0,
                limits: AheadLimits {
                    max_secs: HLS_AHEAD_MAX_SECS_DEFAULT,
                    max_bytes: HLS_AHEAD_MAX_BYTES_DEFAULT,
                    global_max_bytes: 0,
                },
                currently_suspended: held,
                scratch_grant_exhausted: None,
            });
            held = evaluation.hold.is_some();
            if held {
                run.held_polls += 1;
            } else if let Some(staged) = staged_publication_seconds {
                // The private source bank amortizes physical reads; it is
                // intentionally distinct from the advertised allowance.
                let private_end_ms = position_ms.saturating_add(
                    rolling_test_private_bank_ceiling_ms(playback_rate));
                if !lease.startup.protects_from_time_hold()
                    && staged.saturating_mul(1_000) >= batch_ms && produced_end_ms > private_end_ms {
                    run.releases_beyond_private_bank.push((elapsed_ms, produced_end_ms, private_end_ms));
                }
            }

            tokio::time::advance(poll).await;
            elapsed_ms = elapsed_ms.saturating_add(poll_ms);
        }
        run
    }

    /// Regression: a publication observed a moment after its 16-second target
    /// must not leave the session publishing one segment per cycle forever.
    ///
    /// Each scheduled snapshot must reach `consumed + 48 s`; the flow
    /// controller used to hold the producer as soon as one 16-second batch was
    /// staged past the *published* end. In steady state that is exactly the
    /// media the next publication needs, so a cycle observed even 10 ms late
    /// finds the producer one segment short. The clock then publishes only the
    /// next segment, the producer may run just one segment further, and every
    /// later cycle is short again: 2 s published per 16 s while the viewer's
    /// runway drains (seen live on lab4 as `production_ahead 16/16` with
    /// 14-15 s stalls). The producer must instead be allowed to reach the
    /// media the next publication will ask for.
    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_late_cycle_does_not_trap_a_held_producer() {
        // 260 ms is the 250 ms worker poll plus a little cycle work.
        let run = simulate_held_rolling_producer(
            "rolling_publication_budget_late_cycle",
            Duration::from_millis(260),
            2.0,
            1.0,
            Duration::from_secs(300),
        )
        .await;
        assert_eq!(
            run.stalled_ms, 0,
            "the viewer must never run out of published media: {run:?}"
        );
        assert_eq!(
            run.single_segment_batches_after(0),
            0,
            "scheduled publications must stay batched, not one segment per cycle: {run:?}"
        );
        assert!(
            run.min_runway_ms
                >= ROLLING_INITIAL_RUNWAY_MS - ROLLING_SEGMENT_MAX_MS - ROLLING_PUBLICATION_GUARD_MS,
            "the published runway must not drain: {run:?}"
        );
        assert!(run.held_polls > 0, "the producer is still paced: {run:?}");
        assert_rolling_test_frontiers(&run, 1.0);
    }

    /// A realistic producer only 10% faster than playback. It reaches the
    /// initial runway with nothing to spare, so the first scheduled cycle
    /// legitimately finds it short and publishes one segment (measured: 2 s
    /// at 59.5 s, then a 32 s catch-up batch, runway low point 18 s). What
    /// must not happen is the permanent trap. The thresholds are therefore:
    /// no stall, at most that one short cycle and none after the first
    /// minute, a runway never below one batch, recovered in the final third
    /// to within one batch and one guard of the initial runway, with separate
    /// bounds for advertised media and the private physical-read bank.
    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_barely_faster_producer_recovers_from_late_cycles() {
        let wall = Duration::from_secs(600);
        let run = simulate_held_rolling_producer(
            "rolling_publication_budget_barely_faster",
            Duration::from_millis(260),
            1.1,
            1.0,
            wall,
        )
        .await;
        assert_eq!(run.stalled_ms, 0, "{run:?}");
        assert!(run.single_segment_batches_after(0) <= 1, "{run:?}");
        assert_eq!(
            run.single_segment_batches_after(60_000),
            0,
            "no permanent one-segment cycle: {run:?}"
        );
        assert!(run.min_runway_ms >= ROLLING_SEGMENT_MAX_MS, "{run:?}");
        assert!(
            run.min_late_runway_ms
                >= ROLLING_INITIAL_RUNWAY_MS - ROLLING_SEGMENT_MAX_MS - ROLLING_PUBLICATION_GUARD_MS,
            "runway recovers: {run:?}"
        );
        assert_rolling_test_frontiers(&run, 1.0);
    }

    /// At 2x, the private bank is capped by the physical reserve ceiling.
    /// Advertisement remains limited by the separate publication allowance.
    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_double_rate_release_stays_inside_the_allowance() {
        let run = simulate_held_rolling_producer(
            "rolling_publication_budget_double_rate",
            Duration::from_millis(260),
            3.0,
            2.0,
            Duration::from_secs(300),
        )
        .await;
        assert_eq!(run.stalled_ms, 0, "{run:?}");
        assert_eq!(run.single_segment_batches_after(0), 0, "{run:?}");
        assert_rolling_test_frontiers(&run, 2.0);
        assert!(
            run.min_runway_ms >= rolling_initial_runway_ms(2.0) - rolling_publication_batch_ms(2.0),
            "{run:?}"
        );
        assert!(run.held_polls > 0, "{run:?}");
    }

    /// Control for the regression above: a publication clock observed exactly
    /// on time keeps its existing contract -- one batch of about 16 s per
    /// cycle, a producer that is time-held between cycles, and a produced lead
    /// bounded by the reserve plus one batch and one segment of rounding.
    #[tokio::test(start_paused = true)]
    async fn rolling_publication_budget_on_time_cycles_keep_batching_and_pacing() {
        let run = simulate_held_rolling_producer(
            "rolling_publication_budget_on_time",
            ROLLING_PUBLICATION_POLL,
            2.0,
            1.0,
            Duration::from_secs(300),
        )
        .await;
        assert_eq!(run.stalled_ms, 0, "{run:?}");
        assert!(run.batches.len() >= 15, "{run:?}");
        assert!(
            run.batches
                .iter()
                .all(|(_, media)| (14_000..=18_000).contains(media)),
            "every scheduled publication is one ~16 s batch: {run:?}"
        );
        assert!(
            run.held_polls * 3 >= run.batches.len() * 16,
            "the producer spends a real part of each cycle time-held: {run:?}"
        );
        assert_rolling_test_frontiers(&run, 1.0);
    }

    /// Private production banks a bounded shared-read turn while advertised
    /// publication continues to obey its separate allowance.
    #[test]
    fn rolling_flow_release_target_keeps_the_bounded_private_source_bank() {
        let limits = AheadLimits {
            max_secs: HLS_AHEAD_MAX_SECS_DEFAULT,
            max_bytes: HLS_AHEAD_MAX_BYTES_DEFAULT,
            global_max_bytes: 0,
        };
        let evaluate = |demand: &crate::playback_control::PlaybackDemandSnapshot,
                        age: Duration,
                        produced_end_ms: i64| {
            evaluate_flow(FlowInputs {
                physical_ahead: None,
                produced_end_ms: Some(produced_end_ms),
                staged_publication_seconds: Some(64),
                needs_native_fel_return: false,
                startup_protected: false,
                media_origin_ms: 5_000,
                lease_mode: crate::playback_control::RollingLeaseMode::Explicit,
                demand: Some(demand),
                demand_observation_age: Some(age),
                global_live_bytes: 0,
                global_ahead_bytes: 0,
                limits,
                currently_suspended: false,
                scratch_grant_exhausted: None,
            })
            .hold
            .map(|hold| hold.reason)
        };
        // At 1x the private bank is 80s plus the 10s exchange guard.
        // Faster play reaches the common 124s physical reserve ceiling.
        // Advertised publication limits are checked independently above.
        for (rate, bank_ms) in [(1.0, 90_000), (1.6, 124_000), (2.0, 124_000), (4.0, 124_000)] {
            let mut demand = crate::playback_control::PlaybackDemandSnapshot::test_default(
                crate::playback_control::ClientPlatform::Web,
            );
            demand.playback_rate = rate;
            let age = Duration::from_secs(3);
            let consumed = 10_000 + ((3_000.0 * rate) as i64) - 5_000;
            assert_eq!(
                evaluate(&demand, age, consumed + bank_ms),
                Some(AheadHoldReason::Time),
                "hold at the bounded private bank at {rate}x"
            );
            assert_eq!(
                evaluate(&demand, age, consumed + bank_ms - 1_000),
                None,
                "finish the private read turn before yielding at {rate}x"
            );
        }
    }

    #[test]
    fn rolling_publication_budget_target_only_rounding_is_a_negative_control() {
        let mut frontier_ms = ROLLING_INITIAL_RUNWAY_MS;
        let mut violated = false;
        for step in 1..=60_i64 {
            frontier_ms = frontier_ms.saturating_add(18_000);
            let consumed_ms = step.saturating_mul(16_000);
            let desired_ms = consumed_ms.saturating_add(ROLLING_INITIAL_RUNWAY_MS);
            violated |= frontier_ms.saturating_sub(desired_ms) > ROLLING_SEGMENT_MAX_MS;
        }
        assert!(
            violated,
            "granting a fresh rounded batch per target must not satisfy cumulative accounting"
        );
    }

    #[test]
    fn rolling_publication_budget_renderer_keeps_only_the_selected_variable_duration_prefix() {
        let raw = rolling_playlist(&[16.0, 5.0, 11.0, 6.0, 9.0], false);
        let served = served_live_playlist(raw.into_bytes(), Some(1), Some(3), None, 0)
            .expect("bounded variable-duration prefix");
        let served = String::from_utf8(served).expect("UTF-8 playlist");
        assert!(!served.contains("seg00000.ts"), "{served}");
        for retained in ["seg00001.ts", "seg00002.ts", "seg00003.ts"] {
            assert!(served.contains(retained), "missing {retained}: {served}");
        }
        assert!(!served.contains("seg00004.ts"), "{served}");
        let index = SegmentIndex {
            segs: parse_playlist(&served),
            revision: 0,
        };
        assert_eq!(index.segs.len(), 3);
        assert_eq!(index.produced_playable_end_ms(), Some(22_000));
    }

    #[test]
    fn mkv_hls_schedule_scales_runway_and_batches_with_playback_rate() {
        let cases = [
            (0.25, 4_000, 48_000),
            (0.5, 8_000, 48_000),
            (1.0, 16_000, 48_000),
            (2.0, 32_000, 96_000),
            (4.0, 64_000, 124_000),
        ];
        for (rate, batch_ms, initial_ms) in cases {
            assert_eq!(
                rolling_publication_batch_ms(rate),
                batch_ms,
                "{rate}x batch"
            );
            assert_eq!(
                rolling_initial_runway_ms(rate),
                initial_ms,
                "{rate}x runway"
            );
            assert!(
                !rolling_insufficient_capacity(rate, Some(rate)),
                "{rate}x at capacity"
            );
        }
        assert!(rolling_insufficient_capacity(2.0, Some(1.0)));
        assert!(rolling_insufficient_capacity(1.0, Some(0.8)));
        assert!(!rolling_insufficient_capacity(0.5, Some(0.8)));
    }

    #[tokio::test]
    async fn mkv_hls_schedule_publishes_only_due_cumulative_media() {
        let directory = crate::test_tempdir().expect("publication clock");
        let session = test_session(directory.path().to_path_buf());
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 16.0], false),
        )
        .await
        .expect("initial writer playlist");
        session
            .publication_cycle("schedule-test")
            .await
            .expect("initial publication");
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|snapshot| (snapshot.revision, snapshot.last_segment)),
            Some((1, 2))
        );

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 16.0, 6.0], false),
        )
        .await
        .expect("staged writer playlist");
        session
            .publication_cycle("schedule-test")
            .await
            .expect("staging cycle");
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|snapshot| snapshot.last_segment),
            Some(2),
            "a short raw writer revision leaked before its scheduled batch"
        );

        assert!(
            commit_rolling_publication_media(&session, 2, 48_000).await,
            "legacy fetch frontier"
        );

        {
            let mut clock = session.publication.lock().await;
            let due = Instant::now() - Duration::from_millis(1);
            clock.next_publish_at = Some(due);
            clock.served.as_mut().expect("served snapshot").available_at =
                due - ROLLING_PUBLICATION_TARGET;
        }
        session
            .publication_cycle("schedule-test")
            .await
            .expect("scheduled publication");
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|snapshot| (snapshot.revision, snapshot.last_segment)),
            Some((2, 3)),
            "a due target publishes only the earned completed prefix"
        );

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 16.0, 6.0, 10.0], false),
        )
        .await
        .expect("complete staged batch");
        session
            .publication_cycle("schedule-test")
            .await
            .expect("rate-sized publication");
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|snapshot| (snapshot.revision, snapshot.last_segment)),
            Some((2, 3)),
            "new writer inventory stays private until the next target"
        );
    }

    #[tokio::test]
    async fn mkv_hls_schedule_fetch_stopped_session_has_a_finite_hard_deadline() {
        let directory = crate::test_tempdir().expect("publication deadline");
        let session = test_session(directory.path().to_path_buf());
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 16.0], false),
        )
        .await
        .expect("writer playlist");
        session
            .publication_cycle("deadline-test")
            .await
            .expect("initial publication");
        session.publication.lock().await.hard_deadline =
            Some(Instant::now() - Duration::from_millis(1));
        let reason = session
            .publication_cycle("deadline-test")
            .await
            .expect_err("a stopped writer cannot keep the presentation forever");
        assert!(reason.contains("hard deadline"), "{reason}");
    }

    async fn scratch_hold_write_playlist(session: &Session, durations: &[f64]) {
        tokio::fs::write(
            session.directory().join("index.m3u8"),
            rolling_playlist(durations, false),
        )
        .await
        .expect("writer playlist");
    }

    async fn scratch_hold_set(session: &Session, reason: Option<AheadHoldReason>, since: Instant) {
        *session.suspended_at.lock().await = reason.map(|reason| SuspendedAt {
            since,
            hold: AheadHold {
                reason,
                release_value: 1,
            },
        });
        session.suspended.store(reason.is_some(), Relaxed);
    }

    /// Publish once, then hold the producer for `reason` starting a second
    /// later. Returns the served snapshot's publication instant.
    async fn scratch_hold_published_and_held(session: &Session, reason: AheadHoldReason) -> Instant {
        scratch_hold_write_playlist(session, &[16.0, 16.0, 16.0]).await;
        session
            .publication_cycle("scratch-hold-deadline")
            .await
            .expect("initial publication");
        let published = session
            .publication
            .lock()
            .await
            .served
            .as_ref()
            .expect("served snapshot")
            .available_at;
        scratch_hold_set(session, Some(reason), published + Duration::from_secs(1)).await;
        published
    }

    /// A producer held because global scratch is exhausted is waiting on
    /// capacity, and scratch_put lets its starved writer wait as long as the
    /// session lives. The 24 s publication deadline used to retire it anyway,
    /// with the client still rendering from its buffer. Once the hold clears
    /// the deadline runs its full length again, so a producer that stays
    /// stuck is still retired.
    ///
    /// Run twice: with a slow speed frozen by the stop the capacity arm fires
    /// first on the deadline; with no measured speed only the hard-deadline
    /// arm can retire the session. Both must wait out the hold.
    #[tokio::test]
    async fn scratch_hold_publication_deadline_waits_out_a_global_scratch_hold() {
        for (recent_milli, retired_by) in [
            (Some(500), "rolling_insufficient_capacity"),
            (None, "hard deadline"),
        ] {
            let directory = crate::test_tempdir().expect("publication deadline");
            let session = test_session(directory.path().to_path_buf());
            let published =
                scratch_hold_published_and_held(&session, AheadHoldReason::Global).await;
            {
                let clock = session.publication.lock().await;
                assert!(!clock.initial_capacity_checked, "native unknown admission did not measure speed");
                assert!(!clock.initial_capacity_pending_after_short_admission, "native admission carries no short-start capacity debt");
            }
            if let Some(recent_milli) = recent_milli {
                session.progress.recent_milli.store(recent_milli, Relaxed);
            }
            let held_until = published + ROLLING_PUBLICATION_HARD * 3;
            let mut now = published;
            while now < held_until {
                now += Duration::from_secs(1);
                session
                    .publication_cycle_at("scratch-hold-deadline", now)
                    .await
                    .unwrap_or_else(|reason| {
                        panic!("a producer held for scratch is waiting, not stuck: {reason}")
                    });
            }

            scratch_hold_set(&session, None, held_until).await;
            session
                .publication_cycle_at(
                    "scratch-hold-deadline",
                    held_until + ROLLING_PUBLICATION_HARD - Duration::from_secs(1),
                )
                .await
                .expect("the deadline restarts from the end of the hold");
            let reason = session
                .publication_cycle_at(
                    "scratch-hold-deadline",
                    held_until + ROLLING_PUBLICATION_HARD + Duration::from_secs(1),
                )
                .await
                .expect_err("a producer still stuck after the hold clears is retired");
            assert!(reason.contains(retired_by), "{retired_by}: {reason}");
        }
    }

    /// Before the first snapshot the capacity check has no deadline: a
    /// session that has staged its initial runway at a measured speed below
    /// the playback rate is retired at once. A writer starved for global
    /// scratch stops FFmpeg with its last measured speed frozen, so that
    /// check must wait out the hold too, and apply as before once it clears.
    #[tokio::test]
    async fn scratch_hold_publication_deadline_prepublication_capacity_waits_out_a_global_scratch_hold(
    ) {
        let directory = crate::test_tempdir().expect("publication deadline");
        let mut session = test_session(directory.path().to_path_buf());
        session.start_seconds = 10.0;
        session.publication.lock().await
            .bind_startup_candidate_for_test(RollingStartupPolicy::Conservative);
        let started = Instant::now();
        // Even a slow producer is not judged below the fixed initial runway.
        session.progress.recent_milli.store(500, Relaxed);
        // Anchor the legacy publication budget below the initial runway.
        scratch_hold_write_playlist(&session, &[16.0, 16.0]).await;
        session
            .publication_cycle_at("scratch-hold-prepublication", started)
            .await
            .expect("below the initial runway nothing is judged");
        // Exactly the initial runway, measured at half speed, staged ten
        // seconds later: the legacy budget now wants 58 s, so nothing
        // publishes and the session stays in its pre-publication state.
        scratch_hold_write_playlist(&session, &[16.0, 16.0, 16.0]).await;
        scratch_hold_set(&session, Some(AheadHoldReason::Global), started).await;
        let held_until = started + ROLLING_PUBLICATION_HARD * 3;
        let mut now = started + Duration::from_secs(10);
        while now < held_until {
            session
                .publication_cycle_at("scratch-hold-prepublication", now)
                .await
                .unwrap_or_else(|reason| {
                    panic!("a producer held for scratch is waiting, not slow: {reason}")
                });
            now += Duration::from_secs(1);
        }
        assert!(
            session.publication.lock().await.served.is_none(),
            "the hold is observed before the first snapshot"
        );

        scratch_hold_set(&session, None, held_until).await;
        let reason = session
            .publication_cycle_at("scratch-hold-prepublication", held_until)
            .await
            .expect_err("a slow producer is judged as before once the hold clears");
        assert!(
            reason.starts_with("rolling_insufficient_capacity:"),
            "{reason}"
        );
    }

    async fn scratch_hold_keeps_the_deadline(reason: AheadHoldReason) {
        let directory = crate::test_tempdir().expect("publication deadline");
        let session = test_session(directory.path().to_path_buf());
        let published = scratch_hold_published_and_held(&session, reason).await;
        session
            .publication_cycle_at(
                "scratch-hold-deadline",
                published + ROLLING_PUBLICATION_HARD - Duration::from_secs(1),
            )
            .await
            .expect("inside the deadline");
        let error = session
            .publication_cycle_at(
                "scratch-hold-deadline",
                published + ROLLING_PUBLICATION_HARD + Duration::from_secs(1),
            )
            .await
            .expect_err("only a scratch hold extends the publication deadline");
        assert!(error.contains("hard deadline"), "{reason:?}: {error}");
    }

    /// Only a scratch hold suspends the deadline. A producer held because it
    /// ran ahead of demand has nothing to wait for from the budget, and keeps
    /// the ordinary deadline.
    #[tokio::test]
    async fn scratch_hold_publication_deadline_still_applies_to_a_demand_hold() {
        scratch_hold_keeps_the_deadline(AheadHoldReason::Demand).await;
    }

    /// The per-session byte bound is the closest neighbour to the global one,
    /// but it holds a producer for running ahead of its own client, not for
    /// shared capacity. It keeps the ordinary deadline.
    #[tokio::test]
    async fn scratch_hold_publication_deadline_still_applies_to_a_bytes_hold() {
        scratch_hold_keeps_the_deadline(AheadHoldReason::Bytes).await;
    }

    #[tokio::test]
    async fn rolling_publication_budget_retention_cannot_pass_the_protected_prefix() {
        let directory = crate::test_tempdir().expect("retention snapshot");
        let session = Arc::new(test_session(directory.path().to_path_buf()));
        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 16.0], false),
        )
        .await
        .expect("initial playlist");
        for index in 0..3 {
            tokio::fs::write(
                directory.path().join(format!("seg{index:05}.ts")),
                vec![u8::try_from(index).expect("test index"); 32],
            )
            .await
            .expect("segment");
        }
        session
            .publication_cycle("retention-snapshot")
            .await
            .expect("initial snapshot");
        session.refresh_segments().await;
        session.fetched_end_ms.store(200_000, Relaxed);
        gc_expired_segments(&session).await;
        assert_eq!(
            session
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .map(|served| served.first_segment),
            Some(0),
            "a prune-only repair pass changed the immutable served snapshot"
        );
        assert!(
            commit_rolling_publication_media(&session, 2, 48_000).await,
            "legacy fetch frontier"
        );

        tokio::fs::write(
            directory.path().join("index.m3u8"),
            rolling_playlist(&[16.0, 16.0, 16.0, 16.0], false),
        )
        .await
        .expect("advanced playlist");
        tokio::fs::write(directory.path().join("seg00003.ts"), vec![3_u8; 32])
            .await
            .expect("advanced segment");
        {
            let mut clock = session.publication.lock().await;
            let due = Instant::now() - Duration::from_millis(1);
            clock.next_publish_at = Some(due);
            clock.served.as_mut().expect("served snapshot").available_at =
                due - ROLLING_PUBLICATION_TARGET;
        }
        session
            .publication_cycle("retention-snapshot")
            .await
            .expect("sliding snapshot");
        let served = session
            .publication
            .lock()
            .await
            .served
            .as_ref()
            .expect("served snapshot")
            .raw
            .clone();
        let served = String::from_utf8_lossy(&served);
        assert!(served.contains("#EXT-X-MEDIA-SEQUENCE:0"), "{served}");
        let segments = session.segments.lock().await;
        assert!(matches!(
            segments.segs[0].visibility,
            SegmentVisibility::Advertised
        ));
        assert_eq!(
            segments.segs[0].bytes, 32,
            "protected media remains charged"
        );
        assert!(directory.path().join("seg00000.ts").exists());
    }

    #[tokio::test]
    async fn mkv_hls_retention_retired_objects_are_read_only_until_grace() {
        use plurx_core::store::SqliteStore;

        let directory = crate::test_tempdir().expect("retired grace");
        let manager = Arc::new(TranscodeManager::new(
            Arc::new(SqliteStore::open_in_memory().expect("store")),
            directory.path().join("manager"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        ));
        let session = Arc::new(test_session(directory.path().to_path_buf()));
        tokio::fs::write(directory.path().join("seg00000.ts"), b"promised")
            .await
            .expect("segment");
        tokio::fs::write(directory.path().join("init.mp4"), b"init")
            .await
            .expect("init");
        let now = Instant::now();
        let serve_until = now + Duration::from_secs(30);
        session.segments.lock().await.segs.push(SegmentMeta {
            index: 0,
            name: "seg00000.ts".to_owned(),
            start_ms: 0,
            end_ms: 16_000,
            bytes: 8,
            visibility: SegmentVisibility::Grace {
                removed_at: now,
                serve_until,
            },
        });
        let producer_attempt = session.control.current_producer_attempt();
        manager.retired_presentations.lock().await.insert(
            "retired-grace".to_owned(),
            RetiredPresentation {
                session: Arc::clone(&session),
                producer_attempt,
                serve_until,
            },
        );

        let segment = match manager
            .segment_for_publication("retired-grace", "seg00000.ts")
            .await
            .expect("segment lookup")
        {
            SegmentPublication::Ready(segment) => segment,
            _ => panic!("promised retired segment was not readable"),
        };
        let owner = segment.response_owner();
        let authorization = manager
            .authorize_response_publication(
                "retired-grace",
                &owner,
                MediaResponsePublication::attempt_media("segment-range", Some("seg00000.ts")),
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("read-only range authorization");
        manager
            .commit_authorized_media(authorization, true, Instant::now() + Duration::from_secs(1))
            .await
            .expect("read-only completion");
        let init = match manager
            .segment_for_publication("retired-grace", "init.mp4")
            .await
            .expect("init lookup")
        {
            SegmentPublication::Ready(init) => init,
            _ => panic!("promised retired init was not readable"),
        };
        let init_authorization = manager
            .authorize_response_publication(
                "retired-grace",
                &init.response_owner(),
                MediaResponsePublication::attempt_media("init-segment", Some("init.mp4")),
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("read-only init authorization");
        manager
            .commit_authorized_media(
                init_authorization,
                true,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect("read-only init completion");
        assert_eq!(
            session
                .control
                .snapshot()
                .await
                .expect("actor")
                .delivery
                .fetched_segment,
            None,
            "grace reads must not renew or advance retired delivery"
        );

        if let SegmentVisibility::Grace { serve_until, .. } =
            &mut session.segments.lock().await.segs[0].visibility
        {
            *serve_until = Instant::now() - Duration::from_millis(1);
        }
        assert!(matches!(
            manager
                .segment_for_publication("retired-grace", "seg00000.ts")
                .await
                .expect("expired lookup"),
            SegmentPublication::Missing(_)
        ));
    }

    #[test]
    fn mkv_hls_retention_grace_deadline_is_half_open() {
        let removed_at = Instant::now();
        let serve_until = removed_at + Duration::from_secs(64);
        let visibility = SegmentVisibility::Grace {
            removed_at,
            serve_until,
        };
        assert!(visibility.is_servable(serve_until - Duration::from_millis(1)));
        assert!(!visibility.is_servable(serve_until));
        assert!(!visibility.is_servable(serve_until + Duration::from_millis(1)));
        assert!(matches!(
            visibility,
            SegmentVisibility::Grace {
                removed_at: recorded,
                ..
            } if recorded == removed_at
        ));
    }

    #[test]
    fn every_rolling_writer_is_wrapped_in_one_fixed_covering_target() {
        let early = b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                      #EXTINF:2.0,\nseg00000.ts\n";
        let later = b"#EXTM3U\n#EXT-X-TARGETDURATION:9\n#EXT-X-PLAYLIST-TYPE:EVENT\n\
                      #EXTINF:2.0,\nseg00000.ts\n#EXTINF:8.5,\nseg00001.ts\n";
        assert!(validate_rolling_target(early).is_ok());
        assert!(validate_rolling_target(later).is_ok());

        for raw in [early.as_slice(), later.as_slice()] {
            let served = String::from_utf8(
                served_live_playlist(raw.to_vec(), Some(0), None, None, 0).expect("served playlist"),
            )
            .expect("UTF-8");
            assert_eq!(served.matches("#EXT-X-TARGETDURATION:16\n").count(), 1);
            assert!(!served.contains("#EXT-X-TARGETDURATION:2\n"));
            assert!(!served.contains("#EXT-X-TARGETDURATION:9\n"));
        }
    }

    #[test]
    fn a_served_playlist_names_the_picture_lead_as_a_comment() {
        let raw = b"#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nseg00000.m4s\n";
        let served = |lead| {
            String::from_utf8(
                served_live_playlist(raw.to_vec(), Some(0), None, None, lead)
                    .expect("served playlist"),
            )
            .expect("UTF-8")
        };
        let marked = served(185);
        // Not an `#EXT` tag, so every other player skips it, and ahead of the
        // first segment, so it belongs to the playlist.
        let at = marked.find("\n#PLURX-PICTURE-LEAD-MS:185\n").expect("lead");
        assert!(at < marked.find("#EXTINF").expect("segment"));
        assert_eq!(marked.replace("#PLURX-PICTURE-LEAD-MS:185\n", ""), served(0));
        assert!(!served(0).contains("PLURX"));
    }

    #[test]
    fn rolling_target_validation_rejects_one_tick_over_without_rounding() {
        let exact = b"#EXTM3U\n#EXT-X-TARGETDURATION:16\n#EXTINF:16.0,\nseg00000.ts\n";
        let over = b"#EXTM3U\n#EXT-X-TARGETDURATION:17\n#EXTINF:16.000001,\nseg00000.ts\n";
        assert!(validate_rolling_target(exact).is_ok());
        let reason = validate_rolling_target(over).expect_err("oversized EXTINF");
        assert!(reason.contains("exceeded the fixed 16s"), "{reason}");
    }

    /// The writer keeps an append-only EVENT history, but a client must never
    /// be offered names retention already unlinked. This pure pin also covers
    /// the HLS shape: a playlist that removes old entries is a sliding media
    /// playlist, not an EVENT playlist, and its first sequence advances.
    #[test]
    fn served_live_playlist_advances_past_the_pruned_prefix() {
        let raw = "#EXTM3U\n\
                   #EXT-X-VERSION:7\n\
                   #EXT-X-TARGETDURATION:10\n\
                   #EXT-X-MEDIA-SEQUENCE:0\n\
                   #EXT-X-PLAYLIST-TYPE:EVENT\n\
                   #EXT-X-MAP:URI=\"init.mp4\"\n\
                   #EXTINF:4.000,\n\
                   seg00000.m4s\n\
                   #EXTINF:10.500,\n\
                   seg00001.m4s\n\
                   #EXT-X-DISCONTINUITY\n\
                   #EXTINF:6.000,\n\
                   seg00002.m4s\n\
                   #EXT-X-ENDLIST\n";

        let first = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), Some(0), None, None, 0)
                .expect("valid rolling snapshot"),
        )
        .expect("initial playlist");
        assert!(!first.contains("#EXT-X-PLAYLIST-TYPE:EVENT"), "{first}");
        assert!(first.contains("#EXT-X-START:TIME-OFFSET=0"), "{first}");
        assert!(first.contains("#EXT-X-TARGETDURATION:16"), "{first}");

        let served = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), Some(2), None, None, 0)
                .expect("valid rolling snapshot"),
        )
        .expect("playlist utf8");
        assert!(served.contains("#EXT-X-MEDIA-SEQUENCE:2"), "{served}");
        assert!(!served.contains("#EXT-X-PLAYLIST-TYPE:EVENT"), "{served}");
        assert!(!served.contains("seg00000.m4s"), "{served}");
        assert!(!served.contains("seg00001.m4s"), "{served}");
        assert!(
            served.contains("#EXT-X-DISCONTINUITY\n#EXTINF:6.000,\nseg00002.m4s"),
            "tags attached to the first retained segment survive: {served}"
        );
        assert!(served.ends_with("seg00002.m4s\n#EXT-X-ENDLIST\n"));
    }

    #[tokio::test]
    async fn split_child_playlists_keep_interior_discontinuities_on_both_clocks() {
        let directory = crate::test_tempdir().expect("rolling split");
        let store = Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("store"));
        let manager = TranscodeManager::new(
            store,
            directory.path().to_owned(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let mut session = test_session(directory.path().to_owned());
        let split = Arc::new(crate::copyseg::NativeSplitInventory::default());
        let ids = split.seed_for_http_test(2);
        split.choose(Some((0, 1))).expect("split layout");
        session.native_split = Some(split);
        let start = "#EXT-X-START:TIME-OFFSET=0";
        let raw = format!("#EXTM3U\n#EXT-X-TARGETDURATION:16\n#EXT-X-DISCONTINUITY-SEQUENCE:2\n{start}\n#EXTINF:5.000,\nseg00000.m4s\n#EXT-X-DISCONTINUITY\n#EXTINF:6.000,\nseg00001.m4s\n#EXT-X-ENDLIST\n");
        session.publication.lock().await.served = Some(ServedPlaylistSnapshot {
            raw: Arc::from(raw.as_bytes()),
            producer_attempt: session.control.current_producer_attempt(),
            revision: 1,
            first_segment: 0,
            last_segment: 1,
            duration_ms: 11_000,
            end_ms: 11_000,
            end_list: true,
            available_at: Instant::now(),
        });
        manager.sessions.lock().await.insert("rolling-split".to_owned(), Arc::new(session));
        for (role, id, duration) in [("video", ids.video, "6.000"), ("audio", ids.audio, "4.000000")] {
            let (bytes, _) = manager.native_split_child_playlist("rolling-split", role, &id)
                .await.expect("child playlist");
            let text = String::from_utf8(bytes).expect("playlist text");
            assert_eq!(text.matches("#EXT-X-START:").count(), 1, "{text}");
            assert!(text.contains(&format!("{start}\n")), "{text}");
            assert!(text.contains("#EXT-X-DISCONTINUITY-SEQUENCE:2"));
            assert!(text.contains(&format!("segment/0.m4s\n#EXT-X-DISCONTINUITY\n#EXTINF:{duration},\nsegment/1.m4s")));
            assert_eq!(text.matches("#EXT-X-DISCONTINUITY\n").count(), 1);
        }
    }

    /// The rolling contract is not merely that EVENT disappears after a
    /// prune; it is that one session URL presents the same typeless envelope
    /// before and after that boundary. Only MEDIA-SEQUENCE and the retained
    /// body are allowed to advance.
    #[test]
    fn typeless_sliding_playlist_keeps_one_shape_across_pruning() {
        let raw = "#EXTM3U\n\
                   #EXT-X-VERSION:7\n\
                   #EXT-X-TARGETDURATION:10\n\
                   #EXT-X-MEDIA-SEQUENCE:0\n\
                   #EXT-X-PLAYLIST-TYPE:EVENT\n\
                   #EXT-X-MAP:URI=\"init.mp4\"\n\
                   #EXTINF:4.000,\n\
                   seg00000.m4s\n\
                   #EXTINF:4.000,\n\
                   seg00001.m4s\n\
                   #EXTINF:4.000,\n\
                   seg00002.m4s\n";
        let before = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), Some(0), None, None, 0)
                .expect("valid rolling snapshot"),
        )
        .expect("before utf8");
        let after = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), Some(2), None, None, 0)
                .expect("valid rolling snapshot"),
        )
        .expect("after utf8");

        for playlist in [&before, &after] {
            assert!(
                !playlist.contains("#EXT-X-PLAYLIST-TYPE:EVENT"),
                "{playlist}"
            );
            assert!(
                playlist.contains("#EXT-X-START:TIME-OFFSET=0"),
                "{playlist}"
            );
        }
        let stable_headers = |playlist: &str| {
            playlist
                .lines()
                .take_while(|line| !line.starts_with("#EXTINF:"))
                .filter(|line| !line.starts_with("#EXT-X-MEDIA-SEQUENCE:"))
                .map(str::to_owned)
                .collect::<Vec<_>>()
        };
        assert_eq!(stable_headers(&before), stable_headers(&after));
        assert!(before.contains("#EXT-X-MEDIA-SEQUENCE:0"), "{before}");
        assert!(after.contains("#EXT-X-MEDIA-SEQUENCE:2"), "{after}");
        assert!(before.contains("seg00000.m4s"), "{before}");
        assert!(!after.contains("seg00000.m4s"), "{after}");
        assert!(after.contains("seg00002.m4s"), "{after}");
    }

    #[test]
    fn rolling_playlist_refuses_an_inconsistent_writer_snapshot() {
        let raw = b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n#EXTINF:4.0,\nseg00000.ts\n";
        assert!(
            served_live_playlist(raw.to_vec(), Some(1), None, None, 0).is_none(),
            "a missing retained boundary must not expose the raw EVENT history"
        );
        assert!(
            served_live_playlist(
                b"#EXTM3U\n#EXT-X-PLAYLIST-TYPE:EVENT\n".to_vec(),
                Some(0),
                None,
                None, 0)
            .is_none(),
            "no playable segment is not a presentation"
        );
    }

    #[test]
    fn takeover_playlist_declares_one_monotone_discontinuity() {
        let raw = "#EXTM3U\n\
                   #EXT-X-VERSION:7\n\
                   #EXT-X-TARGETDURATION:2\n\
                   #EXT-X-MEDIA-SEQUENCE:4\n\
                   #EXT-X-PLAYLIST-TYPE:EVENT\n\
                   #EXT-X-MAP:URI=\"init-e2.mp4\"\n\
                   #EXTINF:2.000,\n\
                   seg00004.m4s\n\
                   #EXTINF:2.000,\n\
                   seg00005.m4s\n";
        let takeover = SessionTakeoverStart {
            provisional_session_id: "provisional-a".to_owned(),
            incarnation_id: "incarnation-a".to_owned(),
            origin_base_ms: 0,
            frontier_offset_ms: 8_000,
            media_sequence: 4,
            discontinuity_sequence: 1,
            owner_epoch: 2,
            predecessor_node_id: None,
        };
        let first = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), Some(4), None, Some(&takeover), 0)
                .expect("valid rolling snapshot"),
        )
        .expect("takeover playlist");
        assert!(first.contains("#EXT-X-MEDIA-SEQUENCE:4"), "{first}");
        assert!(first.contains("#EXT-X-DISCONTINUITY-SEQUENCE:0"), "{first}");
        assert_eq!(first.matches("#EXT-X-DISCONTINUITY\n").count(), 1);
        assert!(first.contains("#EXT-X-MAP:URI=\"init-e2.mp4\""));

        let slid = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), Some(5), None, Some(&takeover), 0)
                .expect("valid rolling snapshot"),
        )
        .expect("slid takeover playlist");
        assert!(slid.contains("#EXT-X-DISCONTINUITY-SEQUENCE:1"), "{slid}");
        assert!(!slid.contains("#EXT-X-DISCONTINUITY\n"), "{slid}");
    }

    /// A successor numbers from its epoch floor, so "nothing has been pruned
    /// yet" is that floor and not zero. Measuring from zero made the first
    /// response of every takeover claim it had already begun sliding, and
    /// pinned MEDIA-SEQUENCE to 0 while the segments on disk were numbered in
    /// the millions.
    #[test]
    fn an_untouched_takeover_playlist_reports_its_epoch_floor() {
        let raw = "#EXTM3U\n\
                   #EXT-X-VERSION:7\n\
                   #EXT-X-TARGETDURATION:2\n\
                   #EXT-X-MEDIA-SEQUENCE:2000000\n\
                   #EXT-X-MAP:URI=\"init-e2.mp4\"\n\
                   #EXTINF:2.000,\n\
                   seg2000000.m4s\n\
                   #EXTINF:2.000,\n\
                   seg2000001.m4s\n";
        let takeover = SessionTakeoverStart {
            provisional_session_id: "provisional-a".to_owned(),
            incarnation_id: "incarnation-a".to_owned(),
            origin_base_ms: 0,
            frontier_offset_ms: 8_000,
            media_sequence: 2_000_000,
            discontinuity_sequence: 1,
            owner_epoch: 2,
            predecessor_node_id: None,
        };
        let served = String::from_utf8(
            served_live_playlist(raw.as_bytes().to_vec(), None, None, Some(&takeover), 0)
                .expect("valid rolling snapshot"),
        )
        .expect("takeover playlist");

        assert!(served.contains("#EXT-X-MEDIA-SEQUENCE:2000000"), "{served}");
        assert!(
            served.contains("#EXT-X-DISCONTINUITY-SEQUENCE:0"),
            "{served}"
        );
        assert_eq!(served.matches("#EXT-X-DISCONTINUITY\n").count(), 1);
        assert!(served.contains("seg2000000.m4s"), "{served}");
        assert!(served.contains("seg2000001.m4s"), "{served}");

        // Every URI the successor advertises must be one the serving path
        // will actually hand back.
        for line in served.lines() {
            let line = line.trim();
            if let Some(uri) = line.strip_prefix("#EXT-X-MAP:URI=\"") {
                let uri = uri.trim_end_matches('"');
                assert!(
                    is_safe_segment(uri),
                    "advertised init {uri} must be servable"
                );
            } else if !line.starts_with('#') && !line.is_empty() {
                assert!(
                    is_safe_segment(line),
                    "advertised segment {line} must be servable"
                );
            }
        }
    }

    // ---- the append-oriented index (review §2.6) ----------------------------

    /// The steady state: a grown playlist APPENDS to the index. Known
    /// entries keep their measured sizes without being re-parsed, and the new
    /// entry's timeline continues from the held cursor.
    #[test]
    fn the_index_appends_what_is_new_and_keeps_what_it_measured() {
        let two = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:3.0,\nseg00001.ts\n";
        let mut index = SegmentIndex {
            segs: parse_playlist(two),
            revision: 0,
        };
        index.segs[0].bytes = 111;
        index.segs[1].bytes = 222;

        let three = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:3.0,\nseg00001.ts\n\
                     #EXTINF:2.5,\nseg00002.ts\n";
        assert!(
            !index.extend_from_playlist(three),
            "an append, not a rebuild"
        );
        assert_eq!(index.segs.len(), 3);
        assert_eq!(
            (index.segs[0].bytes, index.segs[1].bytes),
            (111, 222),
            "measured sizes stay put"
        );
        assert_eq!(
            (index.segs[2].start_ms, index.segs[2].end_ms),
            (5_000, 7_500),
            "the new entry continues the held timeline"
        );
        assert_eq!(
            index.segs[2].bytes, 0,
            "and is not pretended to be measured"
        );

        // Nothing new: still not a rebuild, still three.
        assert!(!index.extend_from_playlist(three));
        assert_eq!(index.segs.len(), 3);
    }

    /// A playlist with fewer entries than the index is a truncation or a
    /// recovery; what is held describes files that are gone. Rebuild, and
    /// drop the carried sizes with the timeline they measured.
    #[test]
    fn a_shrunken_playlist_rebuilds_the_index() {
        let three = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n\
                     #EXTINF:2.0,\nseg00002.ts\n";
        let mut index = SegmentIndex {
            segs: parse_playlist(three),
            revision: 0,
        };
        index.segs[0].bytes = 999;
        let one = "#EXTM3U\n#EXTINF:4.0,\nseg00000.ts\n";
        assert!(index.extend_from_playlist(one), "a shrink is a rebuild");
        assert_eq!(index.segs.len(), 1);
        assert_eq!(index.segs[0].end_ms, 4_000, "the new timeline, not the old");
        assert_eq!(
            index.segs[0].bytes, 0,
            "carried sizes went with the old one"
        );
    }

    /// The fallback respawn clears the directory and rewrites the timeline
    /// from the same seek point — same names, same indices, different cut
    /// points. The sentinel is the last known entry's duration: when it
    /// disagrees, everything held describes a timeline that no longer
    /// exists.
    #[test]
    fn a_replaced_timeline_is_caught_by_its_last_known_entry() {
        let two = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n";
        let mut index = SegmentIndex {
            segs: parse_playlist(two),
            revision: 0,
        };
        index.segs[1].bytes = 555;
        // Same names, but the second segment now cuts at 5s, and a third
        // exists. A blind append would graft a new timeline onto a stale one.
        let replaced = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:5.0,\nseg00001.ts\n\
                        #EXTINF:2.0,\nseg00002.ts\n";
        assert!(
            index.extend_from_playlist(replaced),
            "the disagreement rebuilds"
        );
        assert_eq!(index.segs.len(), 3);
        assert_eq!(
            (index.segs[1].start_ms, index.segs[1].end_ms),
            (2_000, 7_000),
            "the rewritten cut, not the remembered one"
        );
        assert_eq!(index.segs[1].bytes, 0, "and no stale size survives it");
    }

    #[test]
    fn a_prepared_stale_prefix_cannot_regress_a_newer_index() {
        let three = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n\
                     #EXTINF:2.0,\nseg00002.ts\n";
        let two = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n";
        let mut current = SegmentIndex {
            segs: parse_playlist(three),
            revision: 0,
        };
        current.segs[0].bytes = 111;
        let observed = SegmentIndex {
            segs: parse_playlist(two),
            revision: 0,
        };

        assert_eq!(current.merge_prepared(0, observed), Some(false));
        assert_eq!(current.segs.len(), 3, "an older concurrent read is ignored");
        assert_eq!(current.segs[0].bytes, 111, "measured state is retained");
    }

    #[test]
    fn an_older_same_attempt_rewrite_cannot_land_after_a_newer_one() {
        let base = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n";
        let newer = "#EXTM3U\n#EXTINF:3.0,\nseg00000.ts\n#EXTINF:3.0,\nseg00001.ts\n";
        let older = "#EXTM3U\n#EXTINF:4.0,\nseg00000.ts\n#EXTINF:4.0,\nseg00001.ts\n";
        let mut current = SegmentIndex {
            segs: parse_playlist(base),
            revision: 0,
        };
        let captured_revision = current.revision;

        assert_eq!(
            current.merge_prepared(
                captured_revision,
                SegmentIndex {
                    segs: parse_playlist(newer),
                    revision: 0,
                },
            ),
            Some(true),
            "the first completed rewrite lands"
        );
        assert_eq!(
            current.merge_prepared(
                captured_revision,
                SegmentIndex {
                    segs: parse_playlist(older),
                    revision: 0,
                },
            ),
            None,
            "the out-of-order preparation is fenced by its captured revision"
        );
        assert_eq!(current.segs[0].end_ms, 3_000);
        assert_eq!(current.revision, captured_revision + 1);
    }

    /// The two byte figures answer different questions (review §2.7): the
    /// AHEAD figure is the client's reserve, the TOTAL is what the disk
    /// actually holds — the retention window behind the frontier is on disk
    /// too, and summing reserves let several healthy sessions blow through
    /// the documented scratch cap by a whole window each.
    #[test]
    fn the_disk_budget_counts_retained_bytes_the_reserve_does_not() {
        let mut index = SegmentIndex {
            segs: (0..10)
                .map(|i| SegmentMeta {
                    index: i,
                    name: format!("seg{i:05}.ts"),
                    start_ms: i * 4_000,
                    end_ms: (i + 1) * 4_000,
                    bytes: 1_000_000,
                    visibility: SegmentVisibility::Advertised,
                })
                .collect(),
            revision: 0,
        };
        // Frontier at 20s: five segments ahead of it, five behind it —
        // retained for scrubbing, and every one of them still on disk.
        let ahead = ahead_of(&index, 20_000).expect("published");
        assert_eq!(ahead.bytes, 5_000_000, "the reserve is what pacing sees");
        assert_eq!(
            index.total_bytes(),
            10_000_000,
            "the disk holds the retention window too — the cap must count it"
        );
        // Retention deletes two; the budget follows the disk down.
        for seg in index.segs.iter_mut().take(2) {
            seg.bytes = 0;
            seg.visibility = SegmentVisibility::Deleted;
        }
        assert_eq!(index.total_bytes(), 8_000_000);
        assert_eq!(
            ahead_of(&index, 20_000).expect("published").bytes,
            5_000_000,
            "and the reserve never noticed — different questions"
        );
    }

    /// Flow control's limits come from the snapshot while it is fresh: an
    /// admin's change lands within the TTL, and the hot path stops paying
    /// three settings reads per segment event.
    #[tokio::test]
    async fn flow_limits_are_snapshotted_until_stale() {
        use plurx_core::store::SqliteStore;
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let mgr = TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );

        let first = mgr.ahead_limits().await;
        assert_eq!(first.max_secs, HLS_AHEAD_MAX_SECS_DEFAULT);

        store
            .put_setting(keys::HLS_AHEAD_MAX_SECS, "999")
            .await
            .expect("setting");
        assert_eq!(
            mgr.ahead_limits().await.max_secs,
            HLS_AHEAD_MAX_SECS_DEFAULT,
            "within the TTL the snapshot answers — that is the whole point"
        );
        mgr.forget_cached_limits();
        assert_eq!(
            mgr.ahead_limits().await.max_secs,
            999,
            "a stale snapshot re-reads the settings"
        );
    }

    #[tokio::test]
    async fn mkv_hls_scratch_reservations_serialize_concurrent_starts() {
        use plurx_core::store::SqliteStore;
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let mgr = TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let per_session = 100_i64;
        let reservation = per_session + ROLLING_SCRATCH_IN_FLIGHT_BYTES;
        store
            .put_setting(keys::HLS_AHEAD_MAX_BYTES, &per_session.to_string())
            .await
            .expect("per-session ceiling");
        store
            .put_setting(
                keys::HLS_SCRATCH_MAX_BYTES,
                &reservation.saturating_mul(2).saturating_sub(1).to_string(),
            )
            .await
            .expect("global ceiling");

        let first = mgr
            .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
            .await
            .expect("first permit");
        assert!(mgr
            .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
            .await
            .is_err());
        drop(first);
        assert!(mgr
            .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
            .await
            .is_ok());
    }

    /// Missing information never shortens a promise.
    #[test]
    fn scratch_charge_only_the_audited_transport_earns_a_shorter_promise() {
        assert_eq!(
            ReleaseClass::from_transport(Some("hlsjs")),
            ReleaseClass::HlsJs
        );
        for conservative in [
            None,
            Some("native"),
            Some("airplay"),
            Some("hls"),
            Some("hlsjs2"),
            Some(""),
        ] {
            assert_eq!(
                ReleaseClass::from_transport(conservative),
                ReleaseClass::Conservative,
                "{conservative:?} is not the audited teardown contract"
            );
        }
        assert_eq!(
            EXACT_RELEASE_ALLOWANCE.as_secs(),
            u64::from(plurx_core::transcode::ROLLING_PRESENTATION_TARGET_SECS),
            "the allowance is one session segment target, not the server's blocking budget"
        );

        assert!(session_transport_is_valid("hlsjs"));
        assert!(session_transport_is_valid("native"));
        assert!(!session_transport_is_valid(""));
        assert!(!session_transport_is_valid("HLSJS"), "labels stay bounded");
        assert!(!session_transport_is_valid("hls js"));
        assert!(!session_transport_is_valid(&"x".repeat(33)));
    }

    /// One accepted release moves the promise in, once. A duplicate DELETE
    /// cannot extend it, renew it, or shorten it a second time.
    #[test]
    fn scratch_charge_an_exact_release_shortens_one_promise_and_never_renews_it() {
        let now = Instant::now();
        let release = RetiredRelease::new();
        let original = now + Duration::from_secs(360);
        release.publish(original);

        assert!(release.accept_release(now, EXACT_RELEASE_ALLOWANCE));
        let shortened = release
            .shorten_to(now + EXACT_RELEASE_ALLOWANCE)
            .expect("the first release moves the deadline");
        assert_eq!(release.deadline(), Some(shortened));
        assert!(shortened < original);

        // A duplicate DELETE arrives a minute later.
        let later = now + Duration::from_secs(60);
        assert!(
            !release.accept_release(later, EXACT_RELEASE_ALLOWANCE),
            "the latch is taken; a second release is a no-op"
        );
        assert_eq!(
            release.shorten_to(later + EXACT_RELEASE_ALLOWANCE),
            None,
            "a later deadline is not a shortening"
        );
        assert_eq!(release.deadline(), Some(shortened));
    }

    #[tokio::test]
    async fn scratch_charge_a_stale_or_unknown_release_reaches_no_promise() {
        use plurx_core::store::SqliteStore;
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let mgr = TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        assert_eq!(
            mgr.accept_exact_session_release("never-existed", ReleaseClass::HlsJs)
                .await,
            None,
            "an unknown session id names no incarnation"
        );

        let dir = crate::test_tempdir().expect("scratch");
        let session = Arc::new(test_session(dir.path().to_path_buf()));
        mgr.register_session_for_test("live-one", Arc::clone(&session))
            .await;
        assert_eq!(
            mgr.accept_exact_session_release("live-one", ReleaseClass::Conservative)
                .await,
            None,
            "a class with no allowance records nothing at all"
        );
        assert_eq!(
            session.retired_release.released(),
            None,
            "and leaves the latch untaken for a later eligible release"
        );
    }

    /// The startup allowance has to cover the gate that actually holds the
    /// first playlist back, or a session admitted under it can never publish
    /// anything for a client to drain.
    #[test]
    fn scratch_charge_startup_sizing_covers_the_effective_publish_gate() {
        // 48 s of rolling runway at 1x, plus one 16 s segment, at 8 Mb/s.
        let bytes = rolling_startup_bytes(Some(8_000_000.0), 1.0);
        let media = 64 * 8_000_000 / 8;
        assert!(
            bytes > media,
            "sizing must exceed the {media} bytes of startup media: {bytes}"
        );
        assert!(
            bytes
                > i64::from(plurx_core::transcode::COPY_PUBLISH_GATE_SECS)
                    .saturating_mul(8_000_000 / 8),
            "the copy writer's own 12 s gate is not the effective one"
        );
        // Scaling with playback rate moves the runway with it.
        assert!(rolling_startup_bytes(Some(8_000_000.0), 2.0) > bytes);
        // An unknown rate gets the bootstrap, which is explicitly not a bound.
        assert_eq!(
            rolling_startup_bytes(None, 1.0),
            ROLLING_SCRATCH_UNKNOWN_RATE_BYTES
        );
        assert_eq!(
            rolling_scratch_envelope(None, 1.0),
            ROLLING_SCRATCH_UNKNOWN_RATE_BYTES
        );
        // Nothing smaller than one in-flight object is ever admitted.
        let limits = AheadLimits {
            max_secs: 180,
            max_bytes: HLS_AHEAD_MAX_BYTES_DEFAULT,
            global_max_bytes: HLS_SCRATCH_MAX_BYTES_DEFAULT,
        };
        assert_eq!(
            RollingScratchSizing::Startup(1).grant_bytes(limits),
            ROLLING_SCRATCH_MIN_GRANT_BYTES
        );
        // And nothing larger than the ceiling the whole-reservation path uses.
        assert_eq!(
            RollingScratchSizing::Startup(i64::MAX).grant_bytes(limits),
            RollingScratchSizing::SessionCeiling.grant_bytes(limits)
        );
    }

    /// D2 item 2: a full budget is a wait, but one start's grant above the
    /// whole ceiling waits for nothing — no other session ending makes room.
    /// The real admission path classifies the two apart.
    #[tokio::test]
    async fn scratch_grant_above_the_ceiling_is_a_terminal_refusal() {
        use plurx_core::store::SqliteStore;
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let mgr = TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let per_session = 100_i64;
        let reservation = per_session + ROLLING_SCRATCH_IN_FLIGHT_BYTES;
        store
            .put_setting(keys::HLS_AHEAD_MAX_BYTES, &per_session.to_string())
            .await
            .expect("per-session ceiling");
        store
            .put_setting(keys::HLS_SCRATCH_MAX_BYTES, &(reservation - 1).to_string())
            .await
            .expect("global ceiling below one grant");
        let refusal = mgr
            .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
            .await
            .expect_err("a grant above the ceiling is refused on an empty ledger");
        assert_eq!(
            capacity_refusal(&refusal).map(|(class, _)| class),
            Some(CapacityRefusal::Terminal(TRANSCODE_SCRATCH_EXHAUSTED)),
            "{refusal}"
        );
    }

    /// Real retained inventory, not reservations, is what the budget sums.
    ///
    /// One playback plus three successive replacements is the incident: at
    /// the default 2 GiB + 64 MiB reservation the fourth could never be
    /// admitted, whatever was actually on the disk. Here the first three
    /// retire with a small measured inventory and the fourth fits.
    #[tokio::test]
    async fn scratch_charge_a_fourth_replacement_fits_when_the_retained_bytes_fit() {
        use plurx_core::store::SqliteStore;
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let work = crate::test_tempdir().expect("work");
        let mgr = TranscodeManager::new(
            Arc::clone(&store),
            work.path().to_path_buf(),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        // The shipped defaults: a 2 GiB per-session ceiling under an 8 GiB
        // budget, which admits exactly three full reservations.
        let ceiling = HLS_AHEAD_MAX_BYTES_DEFAULT + ROLLING_SCRATCH_IN_FLIGHT_BYTES;
        assert!(HLS_SCRATCH_MAX_BYTES_DEFAULT / ceiling == 3);

        let mut retired = Vec::new();
        for _ in 0..3 {
            let permit = mgr
                .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
                .await
                .expect("a replacement admits");
            let key = permit.key();
            let ledger = permit.ledger();
            // Real transitions: fence the writers, then convert on a
            // completed measurement. No permit is dropped to make room.
            ledger.begin_retirement(key);
            let generation = ledger.inventory_generation(key).expect("generation");
            assert!(ledger.commit_quiescent_measurement(key, generation, 128 * 1024 * 1024));
            retired.push(permit);
        }
        let (charged, _) = mgr.global_flow_bytes().await;
        assert_eq!(charged, 3 * 128 * 1024 * 1024);
        let fourth = mgr
            .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
            .await;
        assert!(
            fourth.is_ok(),
            "384 MiB of retained media must not exhaust an 8 GiB budget"
        );
        let keys: Vec<_> = retired.iter().map(|permit| permit.key()).collect();
        drop((fourth, retired));
        assert_eq!(
            mgr.scratch_snapshot().total,
            3 * 128 * 1024 * 1024,
            "dropping the owner is not proof that a file disappeared; the bytes stay charged"
        );
        for key in keys {
            // What cleanup does once it has proved the names are gone.
            mgr.scratch_ledger.account_unlink_all(key);
        }
        assert_eq!(mgr.scratch_snapshot().total, 0);
        assert_eq!(mgr.scratch_snapshot().entries, 0);
    }

    /// A partial scan is not an inventory. The scanner preserves the previous
    /// charge on a stat failure, which is right and also indistinguishable at
    /// the call site from "measured that much" — so it reports which happened
    /// and the conversion refuses to collapse a reservation onto a guess.
    #[tokio::test]
    async fn scratch_charge_an_incomplete_measurement_keeps_the_conservative_charge() {
        let dir = crate::test_tempdir().expect("scratch");
        tokio::fs::write(dir.path().join("init.mp4"), vec![0_u8; 17])
            .await
            .expect("init");
        let session = test_session(dir.path().to_path_buf());
        assert_eq!(
            session.measure_scratch_bytes().await,
            ScratchMeasurement::Complete(17)
        );

        let missing = test_session(dir.path().join("gone-with-the-session"));
        assert_eq!(
            missing.measure_scratch_bytes().await,
            ScratchMeasurement::Absent,
            "a removed directory owes nothing; that is not the same as a failed read"
        );

        // A sparse fixture: the scanner sums apparent length, so the charge
        // is the promise the namespace makes and not its allocated blocks.
        let sparse = crate::test_tempdir().expect("sparse");
        let file = tokio::fs::File::create(sparse.path().join("seg00001.m4s"))
            .await
            .expect("sparse segment");
        file.set_len(4 * 1024 * 1024)
            .await
            .expect("apparent length");
        drop(file);
        let sparse_session = test_session(sparse.path().to_path_buf());
        assert_eq!(
            sparse_session.measure_scratch_bytes().await,
            ScratchMeasurement::Complete(4 * 1024 * 1024)
        );
    }

    #[tokio::test]
    async fn mkv_hls_scratch_measurement_includes_non_playlist_files() {
        let dir = crate::test_tempdir().expect("scratch");
        tokio::fs::write(dir.path().join("init.mp4"), vec![0_u8; 17])
            .await
            .expect("init");
        tokio::fs::write(dir.path().join("segment.tmp"), vec![0_u8; 29])
            .await
            .expect("temporary segment");
        let session = test_session(dir.path().to_path_buf());
        let _ = session.refresh_scratch_bytes().await;
        assert_eq!(session.live_bytes.load(Acquire), 46);
    }

    /// A pruned segment's file is deleted on purpose; the flag is what stops
    /// every later refresh from re-statting it forever, and an extend must
    /// not lose it.
    #[test]
    fn a_pruned_segment_stays_pruned_through_an_append() {
        let two = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n";
        let mut index = SegmentIndex {
            segs: parse_playlist(two),
            revision: 0,
        };
        index.segs[0].bytes = 0;
        index.segs[0].visibility = SegmentVisibility::Deleted;
        let three = "#EXTM3U\n#EXTINF:2.0,\nseg00000.ts\n#EXTINF:2.0,\nseg00001.ts\n\
                     #EXTINF:2.0,\nseg00002.ts\n";
        assert!(!index.extend_from_playlist(three));
        assert_eq!(index.segs[0].visibility, SegmentVisibility::Deleted);
        assert_eq!(
            index.segs[2].visibility,
            SegmentVisibility::Advertised,
            "the new entry is advertised"
        );
    }

    #[test]
    fn ahead_is_measured_against_the_fetched_frontier() {
        let index = SegmentIndex {
            segs: (0..10)
                .map(|i| SegmentMeta {
                    index: i,
                    name: format!("seg{i:05}.ts"),
                    start_ms: i * 4_000,
                    end_ms: (i + 1) * 4_000,
                    bytes: 1_000_000,
                    visibility: SegmentVisibility::Advertised,
                })
                .collect(),
            revision: 0,
        };
        // 40s published, nothing fetched → the whole 40s is reserve.
        let a = ahead_of(&index, 0).expect("published");
        assert_eq!(a.seconds, 40);
        assert_eq!(a.bytes, 10_000_000);
        // Frontier at 16s → 24s and six segments of reserve.
        let a = ahead_of(&index, 16_000).expect("published");
        assert_eq!(a.seconds, 24);
        assert_eq!(a.bytes, 6_000_000);
        // Caught up entirely.
        let a = ahead_of(&index, 40_000).expect("published");
        assert_eq!((a.seconds, a.bytes), (0, 0));
        // Nothing published is not "zero ahead" — it is "don't know".
        assert_eq!(ahead_of(&SegmentIndex::default(), 0), None);
    }

    /// One control exchange as the player sends it, carrying the same position
    /// and buffer the flow evaluation was given. The two sides of the loop must
    /// be reading one client, not two fixtures that happen to agree.
    fn control_request(
        demand: &crate::playback_control::PlaybackDemandSnapshot,
        render_state: crate::playback_control::RenderState,
        starved: bool,
    ) -> crate::playback_control::ControlRequestV1 {
        crate::playback_control::ControlRequestV1 {
            intent: None,
            protocol: crate::playback_control::PROTOCOL_V1.to_owned(),
            generation: uuid::Uuid::new_v4().to_string(),
            control_epoch: 1,
            client_instance_id: uuid::Uuid::new_v4().to_string(),
            sequence: 1,
            demand: demand.demand,
            position_ms: demand.position_ms,
            buffered_from_ms: demand.buffered_from_ms,
            buffered_through_ms: demand.buffered_through_ms,
            playback_rate: demand.playback_rate,
            render_state,
            seek_target_ms: demand.seek_target_ms,
            observed_download_bps: demand.observed_download_bps,
            selection: demand.selection.clone(),
            capabilities: demand.capabilities.clone(),
            observation: starved.then_some(crate::playback_control::ClientObservation {
                dropped_frames: None,
                decoder_state: Some(crate::playback_control::DecoderState::Starved),
                error_code: None,
                error_detail: None,
            }),
            acknowledgement: None,
            // The wire names, exactly as a client that has rolled out declares
            // them.
            supported_actions: Some(vec![
                "hold".to_owned(),
                "terminal".to_owned(),
                "retry_resource".to_owned(),
            ]),
        }
    }

    #[test]
    fn seek_buffer_gap_is_not_counted_as_producer_runway() {
        let mut demand = crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Web,
        );
        // Last accepted snapshot in the September 14 incident. No actual
        // buffer yet; the 68-second clock jump must not count as runway.
        demand.position_ms = 797_711;
        demand.buffered_from_ms = None;
        demand.buffered_through_ms = 797_711;
        demand.seek_target_ms = Some(729_643);
        demand.render_state = crate::playback_control::RenderState::Seeking;
        let flow = |demand: &crate::playback_control::PlaybackDemandSnapshot| {
            evaluate_flow(FlowInputs {
                physical_ahead: Some(Ahead {
                    seconds: 0,
                    bytes: 0,
                }),
                produced_end_ms: Some(86_086),
                staged_publication_seconds: None,
                media_origin_ms: 729_643,
                lease_mode: crate::playback_control::RollingLeaseMode::Explicit,
                demand: Some(demand),
                demand_observation_age: None,
                global_live_bytes: 64_391_174,
                global_ahead_bytes: 0,
                limits: AheadLimits {
                    max_secs: 180,
                    max_bytes: 0,
                    global_max_bytes: 0,
                },
                currently_suspended: true,
                scratch_grant_exhausted: None,
                needs_native_fel_return: false,
                startup_protected: false,
            })
        };
        let stale = flow(&demand);
        assert_eq!(demand.runway_ms(), 0);
        assert_eq!(stale.production_ahead_seconds, Some(86));
        assert_eq!(stale.production_target_seconds, Some(16));
        assert_eq!(stale.hold, None);

        // Counterfactual: if the client were presenting at this position and
        // could report its real 11.5-second buffer without a stale seek, the
        // same producer/frontier would be released. No extra bytes are needed.
        demand.seek_target_ms = None;
        demand.render_state = crate::playback_control::RenderState::Rendering;
        demand.buffered_from_ms = Some(797_711);
        demand.buffered_through_ms = 809_211;
        let current = flow(&demand);
        assert_eq!(current.production_ahead_seconds, Some(18));
        assert_eq!(current.production_target_seconds, Some(16));
        assert_eq!(current.hold, None);
    }

    #[test]
    fn lifecycle_refill_empty_and_loaded_waits_are_not_answered_with_their_hold() {
        // The whole loop, joined: the freeze produces the hold, and the
        // resolver must not hand that hold back as the answer to the freeze.
        //
        // In explicit lease mode the production target is measured from the
        // client's own buffer anchor, so a player frozen at 120 s with an empty
        // buffer asks for 30 s of reserve, already has 60 s published, and is
        // held on time. Testing the resolver alone would prove half of it —
        // that a hold can be withheld — and none of the part that matters,
        // which is that this is the hold a stalled client actually meets.
        let limits = AheadLimits {
            max_secs: 180,
            max_bytes: 2_000,
            global_max_bytes: 8_000,
        };
        let mut demand = crate::playback_control::PlaybackDemandSnapshot::test_default(
            crate::playback_control::ClientPlatform::Apple,
        );
        demand.position_ms = 120_000;
        // An empty buffer at the frozen position: nothing behind it, nothing
        // ahead of it. This is the reading that collapses the target.
        demand.buffered_from_ms = Some(120_000);
        demand.buffered_through_ms = 120_000;
        demand.playback_rate = 1.0;
        let flow = |currently_suspended| {
            evaluate_flow(FlowInputs {
                physical_ahead: Some(Ahead {
                    seconds: 60,
                    bytes: 1_000,
                }),
                produced_end_ms: Some(
                    20_000 + rolling_source_bank_target_ms(1.0, false)
                        + ROLLING_PUBLICATION_GUARD_MS,
                ),
                staged_publication_seconds: Some(16),
                // Pre-existing coverage: the startup grant is already spent, so
                // these assertions are about steady-state flow control.
                needs_native_fel_return: false,
                startup_protected: false,
                media_origin_ms: 100_000,
                lease_mode: crate::playback_control::RollingLeaseMode::Explicit,
                demand: Some(&demand),
                demand_observation_age: None,
                global_live_bytes: 1_000,
                global_ahead_bytes: 1_000,
                limits,
                currently_suspended,
                scratch_grant_exhausted: None,
            })
        };
        let held = flow(false);
        assert_eq!(held.production_ahead_seconds, Some(16));
        assert_eq!(
            held.production_target_seconds,
            Some(16),
            "the publication clock asks for one fixed batch",
        );
        assert_eq!(
            held.hold,
            Some(AheadHold {
                reason: AheadHoldReason::Time,
                release_value: 0,
            }),
        );
        assert_eq!(
            flow(true).hold.map(|hold| hold.release_value),
            Some(0),
            "the next publication tick releases the staged-batch hold",
        );

        // The same hold, as the control plane sees it, for a client that is
        // stalled, starved, and 30 s behind a frontier it has been served.
        let wedged = crate::playback_control::DeliveryView {
            presentation: "live-recovery".to_owned(),
            producer_state: "held".to_owned(),
            produced_through_ms: Some(180_000),
            fetched_through_ms: 150_000,
            delivered_bps: Some(4_000_000),
            delivered_idle_ms: Some(20_000),
            recent_producer_speed: Some(1.0),
            client_runway_ms: 0,
            admitted: None,
            producer_decision: None,
            hold_reason: held.hold.map(|hold| {
                match hold.reason {
                    AheadHoldReason::Demand => "demand",
                    AheadHoldReason::Time => "time",
                    AheadHoldReason::Bytes => "bytes",
                    AheadHoldReason::Global => "global",
                }
                .to_owned()
            }),
            subtitle_readiness: None,
            subtitle_revision: None,
            preparation: None,
            owner_node_hash: "n-0123456789abcdef".to_owned(),
            owner_epoch: 1,
        };
        let stalled = control_request(&demand, crate::playback_control::RenderState::Stalled, true);
        assert_eq!(
            crate::playback_control::resolve_action(
                &crate::playback_control::ControlAction::None,
                &wedged,
                &stalled,
            ),
            crate::playback_control::ControlAction::None,
            "the hold the stall manufactured must not be the answer to the stall",
        );

        // The second incident shape: AVPlayer reported about twenty-two
        // seconds of contiguous loaded media while the same producer was
        // time-held. That hold is normal source pacing; it is not authority
        // over a decoder that has bytes and still presents nothing. Remove the
        // fetch gap so this assertion can pass only through the loaded-media
        // boundary rather than accidentally repeating the empty-buffer case.
        let mut loaded_demand = demand.clone();
        loaded_demand.buffered_through_ms = 142_000;
        let loaded_flow = evaluate_flow(FlowInputs {
            physical_ahead: Some(Ahead {
                seconds: 60,
                bytes: 1_000,
            }),
            produced_end_ms: Some(20_000 + rolling_source_bank_target_ms(1.0, false) + ROLLING_PUBLICATION_GUARD_MS),
            staged_publication_seconds: Some(16),
            needs_native_fel_return: false,
            startup_protected: false,
            media_origin_ms: 100_000,
            lease_mode: crate::playback_control::RollingLeaseMode::Explicit,
            demand: Some(&loaded_demand),
            demand_observation_age: None,
            global_live_bytes: 1_000,
            global_ahead_bytes: 1_000,
            limits,
            currently_suspended: false,
            scratch_grant_exhausted: None,
        });
        assert_eq!(loaded_flow.production_target_seconds, Some(16));
        assert_eq!(
            loaded_flow.hold.map(|hold| hold.reason),
            Some(AheadHoldReason::Time),
            "the producer is correctly paced while already-loaded media waits downstream"
        );
        let mut loaded_wait = wedged.clone();
        loaded_wait.client_runway_ms = 22_000;
        loaded_wait.fetched_through_ms = loaded_wait
            .produced_through_ms
            .expect("known published frontier");
        let loaded_stall = control_request(
            &loaded_demand,
            crate::playback_control::RenderState::Stalled,
            true,
        );
        assert_eq!(
            crate::playback_control::resolve_action(
                &crate::playback_control::ControlAction::None,
                &loaded_wait,
                &loaded_stall,
            ),
            crate::playback_control::ControlAction::None,
            "a producer hold cannot own a loaded-but-unpresented wait"
        );

        // The opposite supply boundary already has a reachable exit: when the
        // published frontier is below the fixed demand target, time pacing is
        // not holding the producer. No refill credit or second policy is
        // needed to make this state progress.
        let supply_pending = evaluate_flow(FlowInputs {
            physical_ahead: Some(Ahead {
                seconds: 20,
                bytes: 1_000,
            }),
            produced_end_ms: Some(20_000),
            staged_publication_seconds: None,
            needs_native_fel_return: false,
            startup_protected: false,
            media_origin_ms: 100_000,
            lease_mode: crate::playback_control::RollingLeaseMode::Explicit,
            demand: Some(&demand),
            demand_observation_age: None,
            global_live_bytes: 1_000,
            global_ahead_bytes: 1_000,
            limits,
            currently_suspended: true,
            scratch_grant_exhausted: None,
        });
        assert_eq!(supply_pending.production_target_seconds, Some(16));
        assert_eq!(
            supply_pending.hold, None,
            "fixed-position supply below target must reach the existing resume operation"
        );

        // The same production hold, to a client that is playing with a full
        // buffer, is still an instruction — that is what the hold is for.
        let mut playing = wedged.clone();
        playing.client_runway_ms = 60_000;
        let rendering = control_request(
            &demand,
            crate::playback_control::RenderState::Rendering,
            false,
        );
        assert_eq!(
            crate::playback_control::resolve_action(
                &crate::playback_control::ControlAction::None,
                &playing,
                &rendering,
            ),
            crate::playback_control::ControlAction::Hold {
                reason: crate::playback_control::HoldReason::Time,
                revisit_after_ms: crate::playback_control::NEXT_EXCHANGE_MS,
            },
        );
    }
