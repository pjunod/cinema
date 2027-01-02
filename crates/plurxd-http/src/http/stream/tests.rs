use super::*;

/// Activity's Stop on a progressive remux: the owner kills ffmpeg and ends
/// the response body at once, without waiting for any serving grace.
#[tokio::test]
async fn remux_owner_ends_the_stream_on_an_admin_stop() {
    let mut command = tokio::process::Command::new("sleep");
    command.args(["60"]).kill_on_drop(true);
    let child = command.spawn().expect("spawn remux stand-in");
    let child_job = crate::process_control::ChildJob::attach(&child).expect("attach child job");
    let (_serving_tx, serving_rx) =
        tokio::sync::watch::channel(crate::serving_fence::ServingState {
            ready: true,
            loss_generation: 0,
        });
    let streams = crate::progressive::Streams::new();
    let (_stream, registry_guard) = streams.register("player", 7, ("paul", None), 42, 5, 1.0);
    let (_guard, fenced, owner) = spawn_remux_process_owner_with_source(
        child,
        child_job,
        serving_rx,
        0,
        Some(registry_guard),
        None,
        #[cfg(target_os = "linux")]
        None,
    );
    let stop_id = streams.list()[0].stop_id.clone();
    assert!(streams.stop(&stop_id));
    tokio::time::timeout(std::time::Duration::from_secs(10), owner)
        .await
        .expect("an admin stop ends the owner promptly")
        .expect("owner task must not panic");
    assert!(fenced.is_cancelled(), "the response body ends with it");
    assert!(streams.list().is_empty(), "the row leaves Activity");
}

/// Activity's Stop on a direct play ends the range body that is streaming
/// the file, short of its length, so the player sees the stream end.
#[tokio::test]
async fn a_direct_play_body_ends_on_an_admin_stop() {
    use http_body_util::BodyExt;
    let plays = crate::delivery::DirectPlays::new();
    let player = crate::delivery::Key::new(7, 42, Some("pb-1"));
    plays.record(player.clone(), "paul", None, 42, 5);
    let stop = plays.body_stop(&player).expect("served");
    let endless = futures_util::stream::repeat_with(|| {
        Ok::<_, std::io::Error>(bytes::Bytes::from_static(b"frame"))
    });
    let response = end_body_on_stop(Response::new(Body::from_stream(endless)), stop);
    let mut body = response.into_body();
    assert!(body.frame().await.is_some(), "bytes flow before the stop");
    assert!(plays.stop(&player.stop_id()));
    let drained = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while body.frame().await.is_some() {}
    })
    .await;
    assert!(drained.is_ok(), "the body ends after the stop");
    assert!(
        plays.body_stop(&player).is_none(),
        "and its retry is refused"
    );
}

#[test]
fn a05_candidate_catalog_never_promotes_legacy_prior_provenance() {
    let prior = plurx_core::domain::NetworkPrior {
        credential_generation: Default::default(),
        client_class: "web".to_owned(),
        network_fingerprint: "candidate-isolation".to_owned(),
        sustained_kbps: Some(1),
        worst_rung_height: Some(2160),
        starved_at_ms: Some(i64::MAX),
        sample_count: 99,
        updated_at_ms: i64::MAX,
        link_worst_rung_height: Some(2160),
        link_starved_at_ms: Some(i64::MAX),
    };
    assert!(prior_for_candidate_policy(Some(&prior), true).is_none());
    let legacy = prior_for_candidate_policy(Some(&prior), false)
        .expect("legacy consumers retain their unchanged prior");
    assert!(std::ptr::eq(legacy, &prior));
    assert_eq!(legacy.sustained_kbps, Some(1));
    assert!(prior_for_candidate_policy(None, false).is_none());
}

#[test]
fn flat_audio_channel_claim_is_bounded_at_the_request_boundary() {
    for value in ["0", "17", "255"] {
        assert!(
            serde_urlencoded::from_str::<Caps>(&format!("achannels={value}")).is_err(),
            "achannels={value} must not reach capability translation"
        );
    }
    assert_eq!(
        serde_urlencoded::from_str::<Caps>("achannels=16")
            .expect("the documented ceiling is valid")
            .achannels,
        Some(16)
    );
}

#[test]
fn progressive_aac_conversion_is_pinned_to_forty_eight_khz() {
    assert_eq!(
        progressive_audio_args(true),
        ["-c:a", "aac", "-ac", "2", "-b:a", "256k", "-ar", "48000"]
    );
    assert_eq!(progressive_audio_args(false), ["-c:a", "copy"]);
}

#[test]
fn progressive_query_preserves_the_existing_flat_audio_channel_claim() {
    let query: StreamQuery =
        serde_urlencoded::from_str("acodec=aac&achannels=2").expect("bounded flat claim");
    let caps = query.caps();
    assert_eq!(caps.achannels, Some(2));
    let source = plurx_core::domain::AudioStream {
        codec: "aac".into(),
        channels: Some(6),
        sample_rate: Some(48_000),
        ..Default::default()
    };
    let audio = plurx_core::playback::audio::resolve_audio(
        Some(&source),
        &caps.profile(NOW_MS),
        plurx_core::playback::audio::AudioRoute::Progressive,
        0,
    );
    assert!(matches!(
        audio.action,
        plurx_core::playback::audio::AudioAction::Encode { channels: 2, .. }
    ));
    let mut argv = Vec::new();
    plurx_core::transcode::push_audio_delivery_args(&mut argv, &audio, false);
    assert!(argv.windows(2).any(|pair| pair == ["-ac", "2"]));
    for value in [0, 17] {
        assert!(serde_urlencoded::from_str::<StreamQuery>(&format!("achannels={value}")).is_err());
    }
    assert!(serde_urlencoded::from_str::<StreamQuery>("")
        .expect("legacy query")
        .caps()
        .achannels
        .is_none());
}

/// A fixed clock for every test that builds a device profile.
///
/// `Caps::profile` takes the time because it decides which of a client's
/// learned limits still apply. A test that read the real clock would pass
/// today and fail whenever a fixture's timestamp aged past the browser's
/// re-test window.
const NOW_MS: i64 = 1_756_400_000_000;

#[test]
fn decision_source_frame_rate_preserves_probe_rational_and_absence() {
    let average = r#"{"streams":[
            {"codec_type":"audio","avg_frame_rate":"0/0"},
            {"codec_type":"video","avg_frame_rate":"24000/1001","r_frame_rate":"24/1"}
        ]}"#;
    let fallback = r#"{"streams":[
            {"codec_type":"video","avg_frame_rate":"0/0","r_frame_rate":"30000/1001"}
        ]}"#;
    let absent = r#"{"streams":[{"codec_type":"video"}]}"#;

    assert_eq!(
        source_frame_rate(Some(average)).as_deref(),
        Some("24000/1001")
    );
    assert_eq!(
        source_frame_rate(Some(fallback)).as_deref(),
        Some("30000/1001")
    );
    assert_eq!(source_frame_rate(Some(absent)), None);
    assert_eq!(source_frame_rate(None), None);
}

fn hevc_file(hdr: Option<&str>) -> MediaFile {
    MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 42,
        item_id: 1,
        path: "/movies/hevc.mp4".into(),
        size: 1,
        mtime: 1,
        duration_ms: Some(1_000),
        container: Some("mp4".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: Some("hvc1".into()),
        field_order: None,
        video_profile: Some("Main 10".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: hdr.map(str::to_owned),
        hdr_format: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(20_000_000),
        audio_streams: Vec::new(),
        subtitle_streams: Vec::new(),
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    }
}

/// PLAYBACK-CAPS-V2-PLAN §4.2: two wire shapes, one translation, one
/// profile.
///
/// The migration's whole risk is here. Every client will send both shapes
/// for at least one release — the v2 body to `/decision`, the legacy
/// `CAPS_Q` on the progressive `play_url` the web still builds — and a
/// device that gets Dolby Vision from one and a tone-mapped SDR ladder
/// from the other is a bug that looks like flaky hardware. So the two
/// shapes are not merely *expected* to agree: they are compared field for
/// field, from a real query string decoded by the same decoder axum's
/// `Query` extractor uses.
#[test]
fn the_legacy_query_and_the_v2_document_build_the_same_profile() {
    const CAPS_Q: &str = "vcodec=hevc,h264&acodec=aac,eac3&achannels=6\
                              &hdr=1&dv=1&dvprofile=5,8&dvhls=1\
                              &hdr10t=1&maxheight=2160";

    let legacy: Caps = serde_urlencoded::from_str(CAPS_Q).expect("CAPS_Q decodes as Caps");
    let from_query = legacy.profile(NOW_MS);

    // The same claims, said the v2 way. `hdr=1` is a *display* fact and
    // `hdr10t=1` is a per-codec presentation fact about HEVC — the legacy
    // query could not tell those apart, which is why the document does.
    let document: playback::DeviceCaps = serde_json::from_str(
        r#"{
                "v": 2,
                "video": [
                  { "codec": "hevc", "present": ["sdr", "pq"], "dv_profiles": [5, 8] },
                  { "codec": "h264", "present": ["sdr"] }
                ],
                "containers": [],
                "audio": ["aac", "eac3"],
                "audio_sinks": [
                  { "codec": "aac", "max_channels": 6 },
                  { "codec": "eac3", "max_channels": 6 }
                ],
                "dv_transport": "hls",
                "display": { "hdr": true, "dolby_vision": true },
                "max_height": 2160
            }"#,
    )
    .expect("the v2 document parses");
    let from_document = playback::DeviceProfile::from_caps_v2(&document);

    assert_eq!(
        from_query, from_document,
        "the legacy query and the v2 document must produce byte-identical \
             profiles; a difference here is a client that gets two different \
             verdicts for one device"
    );

    // Equality alone is `f(g(A)) == f(B)`: both sides end in
    // `from_caps_v2`, so a bug inside that function is invisible to it.
    // Pin the values themselves, from the side that has to be right.
    assert_eq!(from_query.video_codecs, vec!["hevc", "h264"]);
    assert!(from_query.supports_hdr, "hdr=1 is the display bit");
    assert!(
        from_query.supports_hdr10_transcode,
        "hdr10t=1 on a client that lists hevc"
    );
    assert_eq!(from_query.dolby_vision_profiles, vec![5, 8]);
    assert!(
        !from_query.supports_dolby_vision,
        "enumerating profiles retires the blanket claim"
    );
    assert!(from_query.remux_dolby_vision, "dvhls=1");
    assert_eq!(from_query.max_height, Some(2160));
    assert_eq!(from_query.max_audio_channels.get("aac"), Some(&6));
    assert_eq!(from_query.max_audio_channels.get("eac3"), Some(&6));
    assert_eq!(
        from_query
            .presents
            .get("hevc")
            .map(|set| set.iter().copied().collect::<Vec<_>>()),
        Some(vec![playback::Transfer::Sdr, playback::Transfer::Pq]),
        "hdr10t is a per-codec presentation claim, and only hevc made it"
    );
    assert_eq!(
        from_query
            .presents
            .get("h264")
            .map(|set| set.iter().copied().collect::<Vec<_>>()),
        Some(vec![playback::Transfer::Sdr])
    );
}

/// `hdr10t=1` must not become an HDR *display* claim.
///
/// The two bits come from different sources on the out-of-tree clients —
/// Android reads `hdr` off the raw MediaCodec registry and `hdr10t` off
/// `MediaCapabilities` — so `hdr10t=1&hdr=0` is a shape a real device
/// sends. Reading it as "shows HDR" direct-plays a PQ stream into an SDR
/// panel, which renders grey and *plays*, so nobody reports it.
#[test]
fn a_presentation_claim_is_not_a_display_claim() {
    let caps: Caps = serde_urlencoded::from_str("vcodec=hevc&hdr10t=1&maxheight=2160")
        .expect("the query decodes");
    let profile = caps.profile(NOW_MS);
    assert!(
        !profile.supports_hdr,
        "no hdr=1, so this client has not said it can show HDR"
    );
    assert!(
        profile.supports_hdr10_transcode,
        "…but it did prove the Main10 PQ decode, which is a different claim"
    );

    // A v2 document says the same thing the same way: a display block that
    // denies HDR is the authority over what its codecs can emit.
    let document: playback::DeviceCaps = serde_json::from_str(
        r#"{"v":2,"video":[{"codec":"hevc","present":["sdr","pq"]}],
                "audio":[],"containers":[],"display":{"hdr":false}}"#,
    )
    .expect("the v2 document parses");
    let from_document = playback::DeviceProfile::from_caps_v2(&document);
    assert!(!from_document.supports_hdr);
    assert!(from_document.supports_hdr10_transcode);

    // With no display block at all there is nothing to overrule the
    // codecs, and a client that presents PQ can show HDR.
    let no_display: playback::DeviceCaps = serde_json::from_str(
        r#"{"v":2,"video":[{"codec":"hevc","present":["sdr","pq"]}],
                "audio":[],"containers":[]}"#,
    )
    .expect("the v2 document parses");
    assert!(playback::DeviceProfile::from_caps_v2(&no_display).supports_hdr);
}

/// A document is diagnostic data before it is a contract.
///
/// Every field a client might get wrong has to degrade to "not claimed",
/// never to a refused create. The three shapes here are the ones the plan
/// itself makes likely: `learned_limits` serialized from a map whose KEY
/// was the identity, a transfer curve this build has not heard of, and a
/// timestamp spelled the way section 4.6 spells it.
#[test]
fn an_imperfect_capabilities_document_degrades_instead_of_refusing() {
    let caps: playback::DeviceCaps = serde_json::from_str(
        r#"{"v":2,
                "video":[{"codec":"hevc","present":["sdr","pq","hlg10"]}],
                "audio":["aac"],"containers":["mp4"],
                "learned_limits":[{"lost":41,"secs":60,"rate":41,"at":1756400000000}]}"#,
    )
    .expect("an unknown curve and a keyless learned limit must not fail the document");

    let profile = playback::DeviceProfile::from_caps_v2(&caps);
    assert!(
        profile.supports_hdr10_transcode,
        "the recognised curves still count"
    );
    assert_eq!(profile.learned_limits.len(), 1);
    assert_eq!(profile.learned_limits[0].identity, "");
    assert_eq!(
        profile.learned_limits[0].at_ms, 1_756_400_000_000,
        "section 4.6 spells the timestamp `at`"
    );
    assert!(
        profile.presents["hevc"].contains(&playback::Transfer::Unknown),
        "the unknown curve is carried and grades nothing"
    );
}

#[test]
fn decoder_bound_is_negotiated_and_legacy_documents_remain_admissible() {
    for count in [63, 64, 65] {
        let mut caps: playback::DeviceCaps = serde_json::from_value(serde_json::json!({
                "v": 2, "video": (0..count).map(|_| serde_json::json!({"codec": "h264", "present": ["sdr"]})).collect::<Vec<_>>()
            })).expect("decoder document");
        assert!(validate_device_caps(&caps).is_ok(), "legacy count {count}");
        caps.decoder_compaction = Some(playback::DECODER_COMPACTION_CONTRACT.to_owned());
        assert_eq!(validate_device_caps(&caps).is_ok(), count <= 64);
        assert_eq!(
            crate::playback_control::DecoderCapsSnapshot::from_device_caps(&caps, 1).is_ok(),
            count <= 64
        );
    }
}

#[test]
fn ambiguous_audio_sink_claims_are_refused_before_they_can_steer_playback() {
    let caps = playback::DeviceCaps {
        audio_sinks: vec![
            playback::AudioSink {
                limits: None,
                evidence: None,
                codec: "eac3".into(),
                max_channels: 6,
                passthrough: true,
                sample_rates_hz: vec![48_000],
            },
            playback::AudioSink {
                limits: None,
                evidence: None,
                codec: "EAC3".into(),
                max_channels: 2,
                passthrough: false,
                sample_rates_hz: vec![48_000],
            },
        ],
        ..Default::default()
    };
    assert!(validate_device_caps(&caps).is_err());
}

/// The one legacy claim that is deliberately unspellable in v2.
///
/// `dv=1` with no `dvprofile` meant "every profile, including the
/// dual-layer ones no consumer decoder takes". Safari sent exactly that
/// and got Profile 7 preserved — which changed the badge and never
/// rendered. It has to keep working byte-for-byte for one release, and it
/// has to be impossible to say in the new shape, or the deprecation never
/// lands.
#[test]
fn the_blanket_dolby_vision_claim_survives_translation_and_has_no_v2_spelling() {
    let blanket: Caps = serde_urlencoded::from_str("vcodec=hevc&dv=1").expect("the query decodes");
    let profile = blanket.profile(NOW_MS);
    assert!(
        profile.supports_dolby_vision,
        "a client that sent the blanket claim yesterday gets the same answer today"
    );
    assert!(
        profile.dolby_vision_profiles.is_empty(),
        "the blanket claim enumerates nothing; it is a separate bit"
    );

    // Enumerating profiles retires the blanket claim, exactly as the
    // legacy rule at the old `stream.rs:286` did.
    let enumerated: Caps =
        serde_urlencoded::from_str("vcodec=hevc&dv=1&dvprofile=5").expect("the query decodes");
    let enumerated = enumerated.profile(NOW_MS);
    assert!(!enumerated.supports_dolby_vision);
    assert_eq!(enumerated.dolby_vision_profiles, vec![5]);

    // And there is no JSON that sets it: the field is `serde(skip)`.
    let claimed: playback::DeviceCaps = serde_json::from_str(
        r#"{"v":2,"legacy_blanket_dolby_vision":true,
                "video":[{"codec":"hevc"}],"containers":[],"audio":[]}"#,
    )
    .expect("unknown-to-v2 keys are ignored, not refused");
    assert!(
        !playback::DeviceProfile::from_caps_v2(&claimed).supports_dolby_vision,
        "a v2 client cannot claim every Dolby Vision profile"
    );
}

#[test]
fn progressive_minimal_hevc_uses_an_in_band_sample_entry() {
    let file = hevc_file(None);
    let args = progressive_hevc_copy_args(&file, false, false, true).join(" ");
    assert!(args.contains("-tag:v hev1"), "{args}");
    assert!(!args.contains("-strict"), "{args}");
    assert!(!args.contains("remove_types=32-34"), "{args}");
}

#[test]
fn progressive_minimal_dolby_vision_keeps_its_in_band_identity() {
    let file = hevc_file(Some("dolby_vision"));
    let args = progressive_hevc_copy_args(&file, true, true, true).join(" ");
    assert!(args.contains("-tag:v dvhe"), "{args}");
    assert!(args.contains("-strict unofficial"), "{args}");
    assert!(!args.contains("-bsf:v"), "{args}");

    let stripped = progressive_hevc_copy_args(&file, true, false, true).join(" ");
    assert!(stripped.contains("-tag:v hev1"), "{stripped}");
    assert!(
        stripped.contains("dovi_rpu=strip=1,filter_units=remove_types=62-63"),
        "{stripped}"
    );
    assert!(!stripped.contains("-strict"), "{stripped}");
}

#[test]
fn minimal_hvcc_hvc1_only_requires_hls() {
    let caps = playback::DeviceCaps {
        v: playback::DeviceCaps::VERSION,
        transports: vec!["hls".into()],
        progressive_hevc_sample_entries: Some(vec!["hvc1".into()]),
        ..Default::default()
    };
    assert!(hevc_copy_requires_hls(&hevc_file(None), &caps, false, true)
        .expect("HLS is an admitted fallback"));
}

#[test]
fn progressive_dolby_vision_output_tag_matches_the_builder() {
    let file = hevc_file(Some("dolby_vision"));
    assert_eq!(
        progressive_hevc_output_tag(&file, true, false),
        Some("dvh1"),
        "complete hvcC follows the progressive builder's preserved-DV branch"
    );
    assert_eq!(
        progressive_hevc_output_tag(&file, true, true),
        Some("dvhe"),
        "minimal hvcC follows the builder's in-band preserved-DV branch"
    );
    assert_eq!(
        progressive_hevc_output_tag(&file, false, true),
        Some("hev1"),
        "stripping DV leaves the in-band ordinary HEVC sample entry"
    );
}

#[test]
fn android_dv_delivery_native_progressive_packaging_uses_structured_source_facts() {
    let mut p8 = hevc_file(Some("dolby_vision"));
    p8.dolby_vision.profile = Some(8);
    p8.dolby_vision.bl_compat_id = Some(1);
    p8.dolby_vision.rpu_present = Some(true);
    let p8_args = progressive_hevc_copy_args(&p8, true, true, false).join(" ");
    assert!(p8_args.contains("-tag:v hvc1"), "{p8_args}");
    assert!(p8_args.contains("-strict unofficial"), "{p8_args}");

    let mut p5 = p8.clone();
    p5.dolby_vision.profile = Some(5);
    p5.dolby_vision.bl_compat_id = Some(0);
    let p5_args = progressive_hevc_copy_args(&p5, true, true, false).join(" ");
    assert!(p5_args.contains("-tag:v dvh1"), "{p5_args}");
    assert!(p5_args.contains("-strict unofficial"), "{p5_args}");

    let stripped = progressive_hevc_copy_args(&p8, true, false, false).join(" ");
    assert!(stripped.contains("-tag:v hvc1"), "{stripped}");
    assert!(!stripped.contains("-strict"), "{stripped}");
}

#[test]
fn android_dv_delivery_native_progressive_mux_retains_record_and_rpus() {
    use plurx_core::fmp4::{self, FragmentReader, Unit};
    use std::process::Command;

    plurx_core::testfixtures::require_ffmpeg();
    for (profile, compatibility, expected_tag, expected_box) in
        [(8u8, 1u8, "hvc1", b"dvvC"), (5u8, 0u8, "dvh1", b"dvcC")]
    {
        // A DV record must describe the actual base layer: Jellyfin's
        // muxer rejects an 8-bit SDR source labelled P8.1 or P5. These
        // committed CC0 controls carry HDR10 Main10 and P5 IPT-PQ-C2
        // respectively; the P5 control already has matching P5 RPUs.
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../plurxd/fixtures/macos-processing")
            .join(if profile == 8 {
                "hdr10.mp4"
            } else {
                "strict_p5_fresh.mp4"
            });
        let mut fixture_command = Command::new(crate::ffmpeg::ffmpeg_bin());
        fixture_command
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(fixture)
            .args([
                "-map",
                "0:v:0",
                "-an",
                "-sn",
                "-c:v",
                "copy",
                "-tag:v",
                expected_tag,
                "-strict",
                "unofficial",
                "-bsf:v",
                "filter_units=remove_types=32-34",
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof+delay_moov",
                "-f",
                "mp4",
                "pipe:1",
            ]);
        let feed = plurx_core::testfixtures::run(&mut fixture_command);
        let feed = if profile == 8 {
            plurx_core::testfixtures::with_dolby_vision_rpus(&feed)
        } else {
            feed
        };
        let mut reader = FragmentReader::new();
        reader.push(&feed);
        let Some(Unit::Init(mut source_init)) = reader.next_unit().expect("source init") else {
            panic!("fixture must begin with an init");
        };
        let video = source_init.video().expect("source video track");
        let video_id = video.id;
        let nal_length_size = video.nal_length_size;
        let record = fmp4::DolbyVisionRecord::new(profile, 6, false, true, true, compatibility)
            .expect("native DV record");
        fmp4::set_dolby_vision_record(&mut source_init, &record).expect("write source DV record");
        let mut source_bytes = source_init.bytes.clone();
        while let Some(unit) = reader.next_unit().expect("source media") {
            if let Unit::Fragment(mut fragment) = unit {
                if profile == 8 {
                    // Match the injected RPUs to the single HDR10 layer
                    // rather than merely relabelling Profile 7 metadata.
                    fmp4::rewrite_video_samples(
                        &mut fragment,
                        &source_init.tracks,
                        video_id,
                        |sample| {
                            let mut converted = Vec::new();
                            plurx_core::transcode::dvconvert::convert_length_prefixed(
                                sample,
                                nal_length_size,
                                None,
                                &mut converted,
                            )
                            .expect("convert fixture RPUs to P8.1");
                            Ok(converted)
                        },
                    )
                    .expect("rewrite P8.1 fixture samples");
                }
                source_bytes.extend_from_slice(&fragment.bytes);
            }
        }

        let base = crate::test_tempdir().expect("native DV progressive fixture");
        let input = base.path().join(format!("p{profile}-source.mp4"));
        let output = base.path().join(format!("p{profile}-progressive.mp4"));
        std::fs::write(&input, source_bytes).expect("write native DV source");

        let mut media = hevc_file(Some("dolby_vision"));
        media.path = input.clone();
        media.dolby_vision.profile = Some(i64::from(profile));
        media.dolby_vision.level = Some(6);
        media.dolby_vision.bl_compat_id = Some(i64::from(compatibility));
        media.dolby_vision.el_present = Some(false);
        media.dolby_vision.rpu_present = Some(true);

        let mut command = Command::new(crate::ffmpeg::ffmpeg_bin());
        command
            .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
            .arg(&input)
            .args(["-map", "0:v:0", "-an", "-sn", "-c:v", "copy"])
            .args(progressive_hevc_copy_args(&media, false, true, false))
            .args(finished_progressive_args(None, &output));
        let result = command.output().expect("run progressive mux");
        assert!(
            result.status.success(),
            "P{profile} mux failed: {}",
            String::from_utf8_lossy(&result.stderr)
        );

        let output_bytes = std::fs::read(&output).expect("read progressive output");
        let mut output_reader = FragmentReader::new();
        output_reader.push(&output_bytes);
        let Some(Unit::Init(output_init)) = output_reader.next_unit().expect("output init") else {
            panic!("P{profile} output must begin with a complete init");
        };
        assert!(
            output_init
                .bytes
                .windows(4)
                .any(|window| window == expected_tag.as_bytes()),
            "P{profile} output must use {expected_tag}"
        );
        assert!(
            output_init
                .bytes
                .windows(4)
                .any(|window| window == expected_box),
            "P{profile} output must carry {}",
            String::from_utf8_lossy(expected_box)
        );
        let output_record = fmp4::dolby_vision_record(&output_init)
            .expect("parse output record")
            .expect("output record present");
        assert_eq!(output_record.profile, profile);
        assert_eq!(output_record.bl_signal_compatibility_id, compatibility);
        assert!(!output_record.el_present);
        assert!(output_record.rpu_present);

        let Some(Unit::Fragment(mut fragment)) =
            output_reader.next_unit().expect("output fragment")
        else {
            panic!("P{profile} output must carry a complete media fragment");
        };
        let video = output_init.video().expect("video track");
        let width = usize::from(video.nal_length_size);
        let mut rpus = 0usize;
        fmp4::rewrite_video_samples(&mut fragment, &output_init.tracks, video.id, |sample| {
            let mut at = 0usize;
            while at + width <= sample.len() {
                let mut declared = 0usize;
                for byte in &sample[at..at + width] {
                    declared = (declared << 8) | usize::from(*byte);
                }
                at += width;
                if declared == 0 || at + declared > sample.len() {
                    break;
                }
                if (sample[at] >> 1) & 0x3f == 62 {
                    rpus += 1;
                }
                at += declared;
            }
            Ok(sample.to_vec())
        })
        .expect("inspect output samples");
        assert!(rpus > 0, "P{profile} progressive output must retain RPUs");
    }
}

fn android_dv_p7_source() -> MediaFile {
    let mut file = hevc_file(Some("dolby_vision"));
    file.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".into());
    file.dolby_vision.profile = Some(7);
    file.dolby_vision.level = Some(6);
    file.dolby_vision.bl_compat_id = Some(1);
    file.dolby_vision.el_present = Some(true);
    file.dolby_vision.rpu_present = Some(true);
    file
}

fn android_dv_caps(transports: &[&str]) -> playback::DeviceCaps {
    playback::DeviceCaps {
        v: playback::DeviceCaps::VERSION,
        video: vec![playback::VideoCaps {
            codec: "hevc".into(),
            profiles: vec!["main10".into()],
            max_height: Some(2160),
            present: vec![playback::Transfer::Sdr, playback::Transfer::Pq],
            dv_profiles: vec![5, 8],
            ..Default::default()
        }],
        containers: vec!["mp4".into()],
        transports: transports.iter().map(|value| (*value).to_owned()).collect(),
        display: Some(playback::caps::DisplayCaps {
            hdr10plus: None,
            hdr: true,
            dolby_vision: true,
            max_nits: None,
            peak_source: None,
            presentation_target: None,
        }),
        ..Default::default()
    }
}

#[test]
fn android_dv_delivery_conversion_requires_an_available_hls_producer() {
    let source = android_dv_p7_source();
    let hls = android_dv_caps(&["hls", "progressive"]);
    let progressive = android_dv_caps(&["progressive"]);

    let converted = Caps {
        caps_v2: Some(hls.clone()),
        ..Default::default()
    }
    .decide(
        &source,
        &decision_render_caps(playback::RenderCaps::proven(true), Some(&hls)),
        NOW_MS,
    );
    assert!(converted.convert_dolby_vision);
    assert!(converted.preserve_dolby_vision);
    assert!(
        remux_requires_hls(&source, &converted, Some(&hls), false).expect("copy HLS is admitted")
    );

    let stripped = Caps {
        caps_v2: Some(progressive.clone()),
        ..Default::default()
    }
    .decide(
        &source,
        &decision_render_caps(playback::RenderCaps::proven(true), Some(&progressive)),
        NOW_MS,
    );
    assert!(!stripped.convert_dolby_vision);
    assert!(!stripped.preserve_dolby_vision);
    assert_eq!(stripped.delivered_dynamic_range, "hdr10");
    assert_eq!(stripped.delivered_dolby_vision_profile, None);

    let legacy = Caps {
        vcodec: Some("hevc".into()),
        container: Some("mp4".into()),
        hdr: Some(1),
        dvprofile: Some("5,8".into()),
        hdr10t: Some(1),
        ..Default::default()
    }
    .decide(
        &source,
        &decision_render_caps(playback::RenderCaps::proven(true), None),
        NOW_MS,
    );
    assert!(legacy.convert_dolby_vision);
    assert!(remux_requires_hls(&source, &legacy, None, false)
        .expect("legacy transport is not an explicit refusal"));
}

#[test]
fn android_dv_delivery_converted_vod_identity_differs_from_preserved_profile_seven() {
    let source = android_dv_p7_source();
    let preserved = plurx_core::transcode::CopyVideoOptions::new(true, true);
    let converted = preserved.with_dolby_vision_conversion(true);

    assert_ne!(
        crate::fragindex::identity_for(&source, preserved),
        crate::fragindex::identity_for(&source, converted),
        "a converted decision must not report the preserved Profile 7 index as ready"
    );
}

#[test]
fn progressive_only_incompatible_hevc_returns_409() {
    let caps = playback::DeviceCaps {
        v: playback::DeviceCaps::VERSION,
        transports: vec!["progressive".into()],
        progressive_hevc_sample_entries: Some(vec!["hvc1".into()]),
        ..Default::default()
    };
    let error = hevc_copy_requires_hls(&hevc_file(None), &caps, false, true)
        .expect_err("hev1 is not admitted and HLS was not claimed");
    assert!(matches!(
        error,
        ApiError::Typed {
            status: StatusCode::CONFLICT,
            code: "unsupported_hevc_delivery",
            ..
        }
    ));
}

#[test]
fn compatible_progressive_hevc_does_not_require_hls() {
    let caps = playback::DeviceCaps {
        v: playback::DeviceCaps::VERSION,
        progressive_hevc_sample_entries: Some(vec!["hev1".into()]),
        ..Default::default()
    };
    assert!(
        !hevc_copy_requires_hls(&hevc_file(None), &caps, false, true)
            .expect("the actual progressive tag is admitted")
    );

    let hvc1_caps = playback::DeviceCaps {
        v: playback::DeviceCaps::VERSION,
        progressive_hevc_sample_entries: Some(vec!["hvc1".into()]),
        ..Default::default()
    };
    assert!(
        !hevc_copy_requires_hls(&hevc_file(None), &hvc1_caps, false, false)
            .expect("the complete-hvcC progressive output is admitted")
    );
}

fn planned(method: playback::PlaybackMethod) -> Decision {
    Decision {
        convert_dolby_vision: false,
        method,
        reasons: Vec::new(),
        transcode_audio: true,
        delivered_audio: playback::resolve_audio(
            None,
            playback::default_profile(),
            playback::AudioRoute::RollingHls,
            0,
        ),
        preserve_dolby_vision: true,
        container: "mp4",
        delivered_dynamic_range: "dolby_vision",
        delivered_dolby_vision_profile: Some(8),
        delivered_hdr10plus: None,
        transcode_grade: plurx_core::transcode::OutputGrade::Sdr,
    }
}

/// An explicit choice of a track the container does not flag as default
/// cannot be direct-played, and a remux is the cheapest delivery that maps
/// it. A video codec the client claims for whole files only is not copied
/// into that remux: its picture is re-encoded.
#[test]
fn a_selected_audio_track_never_remuxes_a_packaging_bound_codec() {
    let mut file = hevc_file(None);
    file.audio_streams = [(1, true), (2, false)]
        .into_iter()
        .map(|(index, default)| plurx_core::domain::AudioStream {
            index,
            codec: "aac".into(),
            default,
            ..Default::default()
        })
        .collect();
    let direct = || {
        let mut decision = planned(playback::PlaybackMethod::DirectPlay);
        decision.preserve_dolby_vision = false;
        decision.delivered_dynamic_range = "sdr";
        decision.delivered_dolby_vision_profile = None;
        decision
    };

    let mut ordinary = direct();
    apply_unselectable_direct_audio(&mut ordinary, &file, Some(2), Some(1), None);
    assert_eq!(ordinary.method, playback::PlaybackMethod::Remux);

    // The transcode is a whole decision of its own, so nothing a direct play
    // said about the delivery survives into it.
    let transcode = || {
        let mut decision = planned(playback::PlaybackMethod::Transcode);
        decision.preserve_dolby_vision = false;
        decision.delivered_dynamic_range = "hdr10";
        decision.transcode_grade = plurx_core::transcode::OutputGrade::Hdr10;
        decision.reasons = vec![
            "forced transcode (manual quality)".into(),
            "from the transcode decision".into(),
        ];
        decision
    };
    let mut bound = direct();
    bound.reasons = vec!["kept".into()];
    apply_unselectable_direct_audio(&mut bound, &file, Some(2), Some(1), Some(transcode()));
    assert_eq!(bound.method, playback::PlaybackMethod::Transcode);
    assert_eq!(bound.delivered_dynamic_range, "hdr10");
    assert_eq!(
        bound.transcode_grade,
        plurx_core::transcode::OutputGrade::Hdr10
    );
    assert_eq!(bound.reasons.first().map(String::as_str), Some("kept"));
    assert!(bound
        .reasons
        .contains(&"from the transcode decision".to_owned()));
    assert!(!bound
        .reasons
        .iter()
        .any(|reason| reason.starts_with("forced transcode")));
    assert!(
        bound
            .reasons
            .iter()
            .any(|reason| reason.contains("claimed for whole files only")),
        "{:?}",
        bound.reasons
    );

    // The container's own default, or no selection, is still direct play.
    for selected in [Some(1), None] {
        let mut untouched = direct();
        apply_unselectable_direct_audio(
            &mut untouched,
            &file,
            selected,
            Some(1),
            Some(transcode()),
        );
        assert_eq!(untouched.method, playback::PlaybackMethod::DirectPlay);
    }
}

/// `/decision` must put the delivered Dolby Vision profile at the *top*
/// level of its body, because that is where both mobile clients read it
/// (`decision.delivered_dolby_vision_profile` in Android's `DecisionDto`
/// and Apple's `Decision`). It gets there only through the
/// `#[serde(flatten)]` on `DecisionResponse::decision`, and nothing else
/// in the tree asserts that flatten holds: the core crate proves the
/// field is *computed* and the client suites prove a body carrying it is
/// *decoded*, with the server's own serialization the untested seam
/// between them. Drop the flatten — or mark the field `#[serde(skip)]`,
/// as its neighbor `transcode_grade` already is — and every badge goes
/// quietly inert with no test to say so.
#[test]
fn decision_body_carries_the_delivered_dolby_vision_profile_at_top_level() {
    fn body(decision: Decision) -> serde_json::Value {
        let (play_url, delivery) = delivery_plan(42, &decision, None, false);
        let mut file = hevc_file(Some("dolby_vision"));
        file.dolby_vision.profile = Some(8);
        file.dolby_vision.rpu_present = Some(true);
        serde_json::to_value(DecisionResponse {
            enhancement: direct_enhancement(&file, &decision, &delivery, None),
            display_aware_auto_protocol: Some("route-v1".to_owned()),
            quality_candidate_id: None,
            quality_candidates: None,
            measured_candidate_outputs: None,
            file_id: 42,
            vod_indexed: false,
            subtitle_burn_keeps_hdr10: false,
            sent_stream: direct_sent_stream(42, &delivery),
            decision,
            play_url,
            delivery,
            source: SourceSummary {
                container: None,
                video_codec: None,
                video_profile: None,
                width: None,
                height: None,
                bit_depth: None,
                hdr: None,
                hdr_format: None,
                dv_profile: None,
                dv_el_present: None,
                hdr10plus_authored: None,
                bitrate: None,
                duration_ms: None,
                frame_rate: None,
            },
            audio: Vec::new(),
            subtitles: Vec::new(),
            selection: None,
            markers: Vec::new(),
            audio_offset_ms: 0,
            declared_offset_ms: None,
            ladder: Vec::new(),
            prior_kbps: None,
            prefer_segmented: None,
        })
        .expect("serialize decision body")
    }

    let direct = body(planned(playback::PlaybackMethod::DirectPlay));
    // Direct play hands the file's own Dolby Vision to the display: the rows
    // say what it gets, and no badge claims it as the server's work.
    assert_eq!(
        direct.pointer("/enhancement/active"),
        Some(&serde_json::json!([]))
    );
    assert_eq!(
        direct.pointer("/enhancement/details/1/badge"),
        Some(&serde_json::json!("DYN"))
    );
    let converted = body(planned(playback::PlaybackMethod::Remux));
    assert!(
        converted.get("enhancement").is_none(),
        "session owns its enhancement"
    );
    assert!(
        converted.get("sent_stream").is_none(),
        "a remux is described by its session, which does not exist yet: {converted}"
    );
    assert_eq!(
        converted.pointer("/delivered_audio/action/kind"),
        Some(&serde_json::json!("none")),
        "the independently resolved audio contract is flattened beside the verdict: {converted}"
    );
    assert_eq!(
        converted.get("delivered_dolby_vision_profile"),
        Some(&serde_json::json!(8)),
        "clients read this key off the body root: {converted}"
    );
    assert!(
        converted.get("decision").is_none(),
        "the verdict is flattened, not nested — a nested `decision` object \
             means every client stopped seeing all of it: {converted}"
    );

    // Absent means "this delivery carries no Dolby Vision", which is not
    // the same as a serializer that dropped the field: the sibling range
    // readout still has to be there to prove the difference.
    let mut no_dv = planned(playback::PlaybackMethod::Remux);
    no_dv.delivered_dolby_vision_profile = None;
    no_dv.delivered_dynamic_range = "hdr10";
    let stripped = body(no_dv);
    assert!(
        stripped.get("delivered_dolby_vision_profile").is_none(),
        "{stripped}"
    );
    assert_eq!(
        stripped.get("delivered_dynamic_range"),
        Some(&serde_json::json!("hdr10")),
        "{stripped}"
    );
}

/// The decision's enhancement reads the complete-title scan from the probe
/// document: a Profile 7 MEL title (Gran Turismo 2023's remux) says MEL, and
/// the same file before its scan does not claim FEL.
#[test]
fn direct_enhancement_names_the_scanned_layer_kind() {
    use plurx_core::playback::enhancement::{EnhancementBadge, TitleScanFacts};
    use plurx_core::scan::dv_title::{
        DvTitleStats, TitleConstant, TitleElKind, PROBE_FIELD, SCHEMA,
    };
    let mut file = hevc_file(Some("dolby_vision"));
    file.dolby_vision.profile = Some(7);
    file.dolby_vision.rpu_present = Some(true);
    file.dolby_vision.el_present = Some(true);
    let mut decision = planned(playback::PlaybackMethod::DirectPlay);
    decision.preserve_dolby_vision = true;
    decision.convert_dolby_vision = false;
    decision.delivered_dynamic_range = "dolby_vision";
    decision.delivered_dolby_vision_profile = Some(7);
    let (_, delivery) = delivery_plan(file.id, &decision, None, false);
    let probe = |el_kind| {
        serde_json::json!({ PROBE_FIELD: DvTitleStats {
            schema: SCHEMA,
            complete: true,
            decoded_frames: 1,
            valid_l1_frames: 1,
            missing_l1_frames: 0,
            invalid_l1_frames: 0,
            max_l1_pq: Some(3079),
            mastering_luminance: TitleConstant::Unknown,
            mastering_primaries: TitleConstant::Unknown,
            el_kind,
        }})
        .to_string()
    };
    let layer_row = |document: Option<String>| {
        let title = TitleScanFacts::from_probe(document.as_deref());
        let enhancement = direct_enhancement(&file, &decision, &delivery, Some(&title))
            .expect("preserved Profile 7 Dolby Vision");
        let row = enhancement
            .details
            .iter()
            .find(|detail| detail.badge == EnhancementBadge::Fel)
            .expect("layer row")
            .text
            .clone();
        (
            row,
            serde_json::to_value(&enhancement).expect("serialize")["el_kind"].clone(),
        )
    };
    let (mel, kind) = layer_row(Some(probe(TitleConstant::Consistent(TitleElKind::Mel))));
    assert!(mel.starts_with("MEL: minimal enhancement layer"), "{mel}");
    assert_eq!(kind, serde_json::json!("mel"));
    let (fel, kind) = layer_row(Some(probe(TitleConstant::Consistent(TitleElKind::Fel))));
    assert_eq!(fel, "FEL: delivered for the display to decode");
    assert_eq!(kind, serde_json::json!("fel"));
    for unscanned in [None, Some(probe(TitleConstant::Unknown))] {
        let (row, kind) = layer_row(unscanned);
        assert!(
            !row.starts_with("FEL:") && !row.starts_with("MEL:"),
            "{row}"
        );
        assert!(kind.is_null());
    }
}

#[test]
fn direct_enhancement_reports_only_preserved_original_dolby_vision_metadata() {
    use plurx_core::playback::enhancement::EnhancementBadge;
    let mut file = hevc_file(Some("dolby_vision"));
    file.dolby_vision.profile = Some(8);
    file.dolby_vision.rpu_present = Some(true);
    file.dolby_vision.el_present = Some(false);
    let decision = planned(playback::PlaybackMethod::DirectPlay);
    let (_, delivery) = delivery_plan(file.id, &decision, None, false);
    let enhancement = direct_enhancement(&file, &decision, &delivery, None)
        .expect("preserved original Dolby Vision describes its metadata");
    assert!(enhancement.active.is_empty());
    assert!(!enhancement.requires_effective_processing);
    let wire = serde_json::to_value(&enhancement).expect("serialize enhancement report");
    assert_eq!(wire["active"], serde_json::json!([]));
    for badge in [EnhancementBadge::Rpu, EnhancementBadge::Dyn] {
        assert!(enhancement.details.iter().any(|detail| {
            detail.badge == badge && !detail.active && detail.text.contains("display")
        }));
    }

    for rpu_present in [None, Some(false)] {
        let mut unknown_metadata = file.clone();
        unknown_metadata.dolby_vision.rpu_present = rpu_present;
        assert!(direct_enhancement(&unknown_metadata, &decision, &delivery, None).is_none());
    }
    let mut unknown_profile = file.clone();
    unknown_profile.dolby_vision.profile = None;
    assert!(direct_enhancement(&unknown_profile, &decision, &delivery, None).is_none());
    let mut ordinary_hdr = file.clone();
    ordinary_hdr.hdr = Some("hdr10".into());
    assert!(direct_enhancement(&ordinary_hdr, &decision, &delivery, None).is_none());

    let mut fallback = decision.clone();
    fallback.delivered_dynamic_range = "hdr10";
    assert!(direct_enhancement(&file, &fallback, &delivery, None).is_none());
    fallback = decision.clone();
    fallback.preserve_dolby_vision = false;
    assert!(direct_enhancement(&file, &fallback, &delivery, None).is_none());
    fallback = decision.clone();
    fallback.delivered_dolby_vision_profile = Some(5);
    assert!(direct_enhancement(&file, &fallback, &delivery, None).is_none());
    fallback = decision.clone();
    fallback.convert_dolby_vision = true;
    assert!(direct_enhancement(&file, &fallback, &delivery, None).is_none());

    for method in [
        playback::PlaybackMethod::Remux,
        playback::PlaybackMethod::Transcode,
    ] {
        let session_decision = planned(method);
        let (_, session_delivery) = delivery_plan(file.id, &session_decision, None, true);
        assert!(direct_enhancement(&file, &session_decision, &session_delivery, None).is_none());
        assert!(direct_enhancement(&file, &decision, &session_delivery, None).is_none());
    }
}

#[test]
fn every_verdict_has_one_server_owned_execution_plan() {
    let (legacy, direct) = delivery_plan(
        42,
        &planned(playback::PlaybackMethod::DirectPlay),
        None,
        false,
    );
    assert_eq!(legacy, "/api/v1/files/42/direct");
    assert!(matches!(
        direct,
        DeliveryPlan::Direct { url } if url == "/api/v1/files/42/direct"
    ));

    let (legacy, remux) = delivery_plan(42, &planned(playback::PlaybackMethod::Remux), None, false);
    assert_eq!(legacy, "/api/v1/files/42/stream.mp4");
    assert!(matches!(
        remux,
        DeliveryPlan::Remux {
            url,
            sessions_url,
            aac: true,
            requires_hls: false,
            preserve_dolby_vision: true,
            audio: None,
        } if url == "/api/v1/files/42/stream.mp4"
            && sessions_url == "/api/v1/files/42/hls/sessions"
    ));

    let (legacy, transcode) = delivery_plan(
        42,
        &planned(playback::PlaybackMethod::Transcode),
        None,
        false,
    );
    assert_eq!(legacy, "/api/v1/files/42/stream.mp4");
    assert!(matches!(
        transcode,
        DeliveryPlan::Transcode { sessions_url, audio: None }
            if sessions_url == "/api/v1/files/42/hls/sessions"
    ));
}

#[test]
fn remux_plan_serializes_the_hls_requirement_only_when_true() {
    let (_, ordinary) = delivery_plan(42, &planned(playback::PlaybackMethod::Remux), None, false);
    let ordinary = serde_json::to_value(ordinary).expect("serialize ordinary remux");
    assert!(ordinary.get("requires_hls").is_none(), "{ordinary}");

    let (_, constrained) = delivery_plan(42, &planned(playback::PlaybackMethod::Remux), None, true);
    let constrained = serde_json::to_value(constrained).expect("serialize constrained remux");
    assert_eq!(
        constrained.get("requires_hls"),
        Some(&serde_json::json!(true)),
        "{constrained}"
    );
}

/// The loop review finding 1 named: a plan is only executable if following
/// it delivers the track the caller selected. Feed the plan's own URL back
/// through the remux endpoint's extractor and track rule, and the answer
/// must be the selection — not the language policy the bare URL re-derives.
#[test]
fn a_selection_aware_plan_url_delivers_the_selected_track() {
    use plurx_core::domain::AudioStream;

    let tracks = vec![
        AudioStream {
            index: 0,
            codec: "aac".into(),
            language: Some("eng".into()),
            default: true,
            ..Default::default()
        },
        AudioStream {
            index: 1,
            codec: "aac".into(),
            language: Some("fre".into()),
            default: false,
            ..Default::default()
        },
    ];
    let prefs = plurx_core::tracks::LangPrefs {
        audio_lang: "eng".into(),
        ..Default::default()
    };
    // The policy default is track 0, so a bare plan URL would deliver it.
    assert_eq!(remux_audio_index(&tracks, None, &prefs), 0);

    let (play_url, remux) = delivery_plan(
        42,
        &planned(playback::PlaybackMethod::Remux),
        Some(1),
        false,
    );
    assert_eq!(play_url, "/api/v1/files/42/stream.mp4?audio=1");
    let DeliveryPlan::Remux { url, audio, .. } = remux else {
        panic!("a remux verdict must plan a remux");
    };
    assert_eq!(audio, Some(1));

    let uri: axum::http::Uri = url.parse().expect("the plan URL is a valid URI");
    let Query(followed) = Query::<StreamQuery>::try_from_uri(&uri)
        .expect("the remux endpoint's own extractor accepts the plan URL it was handed");
    assert_eq!(
        remux_audio_index(&tracks, followed.audio, &prefs),
        1,
        "following the plan must deliver the selected French track, not the policy default"
    );

    let (_, transcode) = delivery_plan(
        42,
        &planned(playback::PlaybackMethod::Transcode),
        Some(1),
        false,
    );
    assert!(
        matches!(transcode, DeliveryPlan::Transcode { audio: Some(1), .. }),
        "an HLS session create takes the selection in its body, so the plan carries it"
    );
}

#[test]
fn remux_omission_uses_the_preferred_audio_instead_of_stream_zero() {
    use plurx_core::domain::AudioStream;

    let track = |index: i64, language: &str, default: bool| AudioStream {
        stream_id: None,
        sample_entry: None,
        commentary: false,
        descriptions: false,
        profile: None,
        index,
        codec: "eac3".into(),
        channels: Some(6),
        sample_rate: Some(48_000),
        channel_layout: None,
        language: Some(language.into()),
        title: None,
        default,
    };
    // Scary Movie's shape: the mux calls Italian default, while the server
    // preference and `/decision` select English stream 2.
    let audio = vec![
        track(0, "ita", true),
        track(1, "ita", true),
        track(2, "eng", false),
        track(3, "eng", false),
    ];
    let prefs = plurx_core::tracks::LangPrefs::default();

    assert_eq!(remux_audio_index(&audio, None, &prefs), 2);
    assert_eq!(remux_audio_index(&audio, Some(3), &prefs), 3);
}

#[test]
fn preferred_truehd_audio_is_transcoded_for_android_hdr_remux() {
    use plurx_core::domain::AudioStream;

    let mut file = MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 5698,
        item_id: 1,
        path: "/movies/Michael (2026).mkv".into(),
        size: 1,
        mtime: 1,
        duration_ms: Some(120_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
        video_codec_tag: None,
        field_order: None,
        video_profile: Some("Main 10".into()),
        width: Some(3840),
        height: Some(2160),
        bit_depth: Some(10),
        hdr: Some("dolby_vision".into()),
        hdr_format: Some("Dolby Vision · Profile 7 (HDR10-compatible)".into()),
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        hdr10plus_authored: None,
        bitrate: Some(90_892_368),
        // The columns, not only the label. The conversion needs the level
        // and the compatibility id as numbers to build the configuration
        // record its output declares, so a label-only row is deliberately
        // not converted — see `file_can_convert_to_p81`.
        audio_streams: vec![
            AudioStream {
                stream_id: None,
                sample_entry: None,
                commentary: false,
                descriptions: false,
                profile: None,
                index: 0,
                codec: "eac3".into(),
                channels: Some(8),
                sample_rate: Some(48_000),
                channel_layout: None,
                language: Some("fra".into()),
                title: Some("French E-AC-3".into()),
                default: true,
            },
            AudioStream {
                stream_id: None,
                sample_entry: None,
                commentary: false,
                descriptions: false,
                profile: None,
                index: 3,
                codec: "truehd".into(),
                channels: Some(8),
                sample_rate: Some(48_000),
                channel_layout: None,
                language: Some("eng".into()),
                title: Some("English TrueHD Atmos".into()),
                default: false,
            },
        ],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: plurx_core::domain::DolbyVisionFacts {
            profile: Some(7),
            level: Some(6),
            bl_compat_id: Some(1),
            ..Default::default()
        },
    };
    let caps = Caps {
        vcodec: Some("h264,hevc,av1,vp9".into()),
        acodec: Some("aac,mp3,opus,flac,ac3,eac3".into()),
        container: Some("mp4,webm".into()),
        hdr: Some(1),
        dvprofile: Some("5,8".into()),
        ..Default::default()
    };
    let prefs = plurx_core::tracks::LangPrefs::default();

    let selected = remux_audio_index(&file.audio_streams, None, &prefs);
    assert_eq!(selected, 3, "English preference selects the TrueHD track");
    set_selected_audio_default(&mut file.audio_streams, Some(selected));
    let english = caps.decide(&file, &playback::RenderCaps::proven(true), NOW_MS);
    assert_eq!(english.method, playback::PlaybackMethod::Remux);
    assert!(english.transcode_audio, "TrueHD must become AAC in MP4");
    // Since M5a a Profile 7 source over an HDR10 base reaches a client
    // that decodes profile 8 as a conversion rather than a strip. This
    // test is about the audio; the range is asserted because the audio
    // decision must not disturb the video one — a track swap re-encoding
    // the picture's grade would be the bug worth catching here.
    assert!(english.convert_dolby_vision);
    assert_eq!(english.delivered_dynamic_range, "dolby_vision");
    assert!(english
        .reasons
        .iter()
        .any(|reason| reason.contains("audio codec truehd unsupported")));

    set_selected_audio_default(&mut file.audio_streams, Some(0));
    let french = caps.decide(&file, &playback::RenderCaps::proven(true), NOW_MS);
    assert!(!french.transcode_audio, "the E-AC-3 alternative can copy");
}

#[test]
fn explicit_dolby_vision_profiles_override_the_legacy_all_profiles_bit() {
    let caps = Caps {
        vcodec: Some("hevc".into()),
        acodec: Some("aac".into()),
        container: Some("mp4".into()),
        hdr: Some(1),
        // Kept for compatibility with an older server, which ignores the
        // new profile list. A new server must prefer the specific list.
        dv: Some(1),
        dvprofile: Some("5,8".into()),
        dvhls: Some(1),
        ..Default::default()
    };

    let profile = caps.profile(NOW_MS);
    assert!(!profile.supports_dolby_vision);
    assert_eq!(profile.dolby_vision_profiles, vec![5, 8]);
    assert!(profile.remux_dolby_vision);
}

#[test]
fn runtime_caps_parse_per_codec_height_limits() {
    let caps = Caps {
        vcodec: Some("h264,hevc,av1".into()),
        acodec: Some("aac".into()),
        container: Some("mp4".into()),
        maxheight: Some(2160),
        vmaxheight: Some(" H264:1080,hevc:2160,av1:bad,empty:0,broken ".into()),
        ..Default::default()
    };

    let profile = caps.profile(NOW_MS);
    assert_eq!(profile.max_height, Some(2160));
    assert_eq!(profile.video_max_heights.get("h264"), Some(&1080));
    assert_eq!(profile.video_max_heights.get("hevc"), Some(&2160));
    assert!(!profile.video_max_heights.contains_key("av1"));
    assert!(!profile.video_max_heights.contains_key("empty"));
}

#[test]
fn constrained_avc_decision_does_not_admit_the_broader_profile() {
    let caps = Caps {
        caps_v2: Some(
            serde_json::from_value(serde_json::json!({
                "v": 2, "containers": ["mp4"], "transports": ["progressive"],
                "video": [{"codec": "h264", "profiles": ["constrainedhigh"],
                           "max_height": 1080, "max_width": 1920, "present": ["sdr"]}]
            }))
            .expect("valid Constrained High decoder caps"),
        ),
        ..Default::default()
    };
    let mut source = hevc_file(None);
    source.video_codec = Some("h264".into());
    source.video_codec_tag = Some("avc1".into());
    source.width = Some(1920);
    source.height = Some(1080);
    source.bit_depth = Some(8);
    let decide = |source: &plurx_core::domain::MediaFile| {
        capability_verdict(
            source,
            &caps,
            playback::RenderCaps::proven(true),
            NOW_MS,
            None,
        )
        .method
    };
    source.video_profile = Some("High".into());
    assert_eq!(decide(&source), playback::PlaybackMethod::Transcode);
    source.video_profile = Some("Constrained High".into());
    assert_ne!(decide(&source), playback::PlaybackMethod::Transcode);
    source.video_profile = None;
    assert_eq!(decide(&source), playback::PlaybackMethod::Transcode);
}

/// A film is copied only inside the size and rate the decoder claimed. A film
/// whose size could not be measured keeps the plain verdict; one whose rate is
/// unknown does not pass a decoder that limits it.
#[test]
fn hevc_decision_holds_the_source_to_the_decoder_size_and_rate() {
    let caps = Caps {
        caps_v2: Some(
            serde_json::from_value(serde_json::json!({
                "v": 2, "containers": ["mp4"], "transports": ["progressive"],
                "video": [{"codec": "hevc", "profiles": ["main10"], "present": ["sdr"],
                           "max_height": 2160, "max_width": 3840,
                           "max_frame_rate": {"numerator": 60, "denominator": 1}}]
            }))
            .expect("valid HEVC decoder caps"),
        ),
        ..Default::default()
    };
    let decide = |width: Option<i64>, height: Option<i64>, rate: &str| {
        let facts = plurx_core::transcode::DecodeFacts::from_ffprobe_json(
            &serde_json::json!({"streams": [{"index": 0, "codec_type": "video",
                "codec_name": "hevc", "profile": "Main 10", "width": width, "height": height,
                "pix_fmt": "yuv420p10le", "avg_frame_rate": rate, "r_frame_rate": rate}]}),
            plurx_core::transcode::DecodeSourceIdentity::from_sha256("a".repeat(64))
                .expect("source identity"),
        )
        .expect("decode facts");
        capability_verdict(
            &hevc_file(None),
            &caps,
            playback::RenderCaps::proven(true),
            NOW_MS,
            Some(&facts),
        )
        .method
    };
    let transcode = playback::PlaybackMethod::Transcode;
    // Below and at the limit.
    assert_ne!(decide(Some(1920), Some(1080), "24000/1001"), transcode);
    assert_ne!(decide(Some(3840), Some(2160), "60/1"), transcode);
    // Above it, one axis at a time.
    assert_eq!(decide(Some(4096), Some(2160), "24/1"), transcode);
    assert_eq!(decide(Some(3840), Some(2400), "24/1"), transcode);
    assert_eq!(decide(Some(3840), Some(2160), "120/1"), transcode);
    // Unknown.
    assert_ne!(decide(None, None, "24/1"), transcode);
    assert_eq!(decide(Some(3840), Some(2160), "0/0"), transcode);
}

/// ffmpeg's `-progress` shares stderr with its diagnostics here, because
/// stdout is the MP4. Telling them apart is the whole trick, and getting it
/// wrong in either direction is silent: a misread error line vanishes from
/// the log, a misread progress line does nothing at all.
#[test]
fn progress_blocks_are_distinguishable_from_ffmpegs_prose() {
    for line in [
        "out_time_us=5960000",
        "speed=4.02x",
        "frame=142",
        "progress=continue",
        "bitrate=N/A",
    ] {
        assert!(
            plurx_core::transcode::progress::is_progress_line(line),
            "progress: {line}"
        );
    }
    for line in [
        "[matroska @ 0x55f4] Could not find codec parameters",
        "Error opening input file /media/x.mkv.",
        "Conversion failed!",
        "",
        // An ffmpeg message that happens to contain '=' is still prose:
        // the key side has spaces and capitals, which progress keys never do.
        "[out#0/mp4 @ 0x1] Output file is empty, nothing was encoded",
        "filter_units=remove_types=32-34",
        "some_future_key=1",
    ] {
        assert!(
            !plurx_core::transcode::progress::is_progress_line(line),
            "prose: {line}"
        );
    }
}

#[tokio::test]
async fn tracked_remux_logs_diagnostics_without_advancing_progress() {
    use tokio::io::AsyncWriteExt as _;
    use tracing_subscriber::prelude::*;

    let logs = std::sync::Arc::new(crate::logbuf::LogBuffer::new(8));
    let subscriber = tracing_subscriber::registry()
        .with(crate::logbuf::BufferLayer(std::sync::Arc::clone(&logs)));
    let _guard = tracing::subscriber::set_default(subscriber);
    let progress = std::sync::Arc::new(crate::transcode::Progress::new());
    let generation = progress.begin_attempt();

    let (mut diagnostic_writer, diagnostic_reader) = tokio::io::duplex(256);
    diagnostic_writer
        .write_all(b"filter_units=remove_types=32-34\n")
        .await
        .expect("write diagnostic transcript");
    diagnostic_writer
        .shutdown()
        .await
        .expect("finish diagnostic transcript");
    consume_remux_stderr(
        diagnostic_reader,
        Some((std::sync::Arc::clone(&progress), generation)),
    )
    .await;

    assert_eq!(progress.speed(), None);
    assert_eq!(progress.out_time_ms(), None);
    let captured = logs.tail("trace", 8);
    assert_eq!(captured.len(), 1, "{captured:?}");
    assert!(
        captured[0]
            .message
            .contains("remux ffmpeg: filter_units=remove_types=32-34"),
        "{}",
        captured[0].message
    );

    let (mut progress_writer, progress_reader) = tokio::io::duplex(256);
    progress_writer
        .write_all(b"speed=2.50x\nout_time_us=1250000\n")
        .await
        .expect("write progress transcript");
    progress_writer
        .shutdown()
        .await
        .expect("finish progress transcript");
    consume_remux_stderr(progress_reader, Some((progress.clone(), generation))).await;

    assert_eq!(progress.speed(), Some(2.5));
    assert_eq!(progress.out_time_ms(), Some(1_250));
    assert_eq!(
        logs.tail("trace", 8).len(),
        1,
        "progress lines stay out of logs"
    );
}

/// This is the response-start budget in isolation: an artificially cold
/// origin probe cannot add its full delay before the progressive body is
/// returned. The production call uses the pinned one-second budget; the
/// short test budget keeps the suite fast while exercising the same race.
#[tokio::test]
async fn delayed_origin_probe_cannot_hold_progressive_first_byte_past_budget() {
    assert_eq!(
        PROGRESSIVE_MEDIA_ORIGIN_PROBE_TIMEOUT,
        std::time::Duration::from_secs(1)
    );
    let budget = std::time::Duration::from_millis(20);
    let began = std::time::Instant::now();
    let origin = bounded_progressive_media_origin(42.0, budget, async {
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        40.0
    })
    .await;
    assert_eq!(origin, 42.0, "timeout falls back to the requested seek");
    assert!(
        began.elapsed() < std::time::Duration::from_millis(100),
        "the delayed probe held response creation for {:?}",
        began.elapsed()
    );

    assert_eq!(
        bounded_progressive_media_origin(42.0, budget, async { 40.0 }).await,
        40.0,
        "a prompt keyframe answer still reaches the response header"
    );
}

/// A progressive remux owner around a stand-in child, with the serving
/// watch under the test's control and no HTTP body: the owner, not body
/// polling, holds and reaps the child.
fn remux_owner_stand_in() -> (
    tokio::sync::watch::Sender<crate::serving_fence::ServingState>,
    RemuxProcessGuard,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    remux_owner_around("sleep", &["60"])
}

fn remux_owner_around(
    program: &str,
    args: &[&str],
) -> (
    tokio::sync::watch::Sender<crate::serving_fence::ServingState>,
    RemuxProcessGuard,
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    let mut command = tokio::process::Command::new(program);
    command.args(args).kill_on_drop(true);
    let child = command.spawn().expect("spawn remux stand-in");
    let child_job = crate::process_control::ChildJob::attach(&child).expect("attach child job");
    let (serving_tx, serving_rx) =
        tokio::sync::watch::channel(crate::serving_fence::ServingState {
            ready: true,
            loss_generation: 0,
        });
    let (guard, fenced, owner) = spawn_remux_process_owner(child, child_job, serving_rx, 0, None);
    (serving_tx, guard, fenced, owner)
}

fn publish_serving(
    serving: &tokio::sync::watch::Sender<crate::serving_fence::ServingState>,
    ready: bool,
    loss_generation: u64,
) {
    // send_replace, because an owner that already ended has dropped its
    // receiver, and a test publishing past that point is not an error.
    serving.send_replace(crate::serving_fence::ServingState {
        ready,
        loss_generation,
    });
}

/// The 2026-10-04 shape on the progressive path: a leader restart costs
/// every voter its serving authority for a second or two. A loss that
/// recovers inside the grace must keep ffmpeg and the response.
#[tokio::test]
async fn remux_owner_keeps_the_child_through_a_brief_loss() {
    let grace = crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let (serving, guard, fenced, owner) = remux_owner_stand_in();
    publish_serving(&serving, false, 1);
    tokio::time::sleep(grace / 4).await;
    publish_serving(&serving, true, 1);
    // Well past the point at which a sustained loss would have ended it.
    tokio::time::sleep(grace + grace / 2).await;
    assert!(
        !owner.is_finished(),
        "a brief authority loss must not reap the progressive child"
    );
    assert!(
        !fenced.is_cancelled(),
        "a brief authority loss must not end the response body"
    );
    drop(guard);
    tokio::time::timeout(std::time::Duration::from_secs(10), owner)
        .await
        .expect("dropping the body still ends the owner")
        .expect("owner task must not panic");
}

/// The fence's safety property still holds: a node that has truly lost
/// authority stops serving within the grace, and not before it.
#[tokio::test]
async fn remux_owner_reaps_the_child_after_a_sustained_loss() {
    let grace = crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let (serving, _guard, fenced, owner) = remux_owner_stand_in();
    let lost_at = std::time::Instant::now();
    publish_serving(&serving, false, 1);
    tokio::time::timeout(grace + std::time::Duration::from_secs(10), owner)
        .await
        .expect("a sustained loss must reap the child once the grace is spent")
        .expect("owner task must not panic");
    assert!(
        fenced.is_cancelled(),
        "the body learns the owner ended the stream"
    );
    assert!(
        lost_at.elapsed() >= grace,
        "reaped after {:?}, before the {grace:?} grace",
        lost_at.elapsed()
    );
}

/// Recovery, then more losses before the quorum has been stable for a
/// grace: they spend one budget, so a flapping quorum still ends the
/// stream, even though every single loss is shorter than the grace.
#[tokio::test]
async fn remux_owner_losses_after_a_recovery_share_one_grace() {
    let slice = crate::serving_fence::SERVING_FENCE_SESSION_GRACE / 3;
    let (serving, _guard, fenced, owner) = remux_owner_stand_in();
    for generation in 1..=4 {
        publish_serving(&serving, false, generation);
        tokio::time::sleep(slice).await;
        publish_serving(&serving, true, generation);
        tokio::task::yield_now().await;
    }
    // Authority is back now; only the shared budget can end the stream.
    tokio::time::timeout(
        crate::serving_fence::SERVING_FENCE_SESSION_GRACE + std::time::Duration::from_secs(10),
        owner,
    )
    .await
    .expect("losses summing past the grace must reap the child")
    .expect("owner task must not panic");
    assert!(fenced.is_cancelled(), "the body is ended with the child");
}

/// Recovery published before the owner gets a scheduling point leaves it
/// a new generation with authority already restored. Until 2026-10-04
/// this alone reaped the child; the owner now adopts the new generation.
#[tokio::test]
async fn remux_owner_adopts_a_new_generation_when_authority_is_already_back() {
    let grace = crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let (serving, guard, fenced, owner) = remux_owner_stand_in();
    publish_serving(&serving, false, 1);
    publish_serving(&serving, true, 1);
    tokio::time::sleep(grace + grace / 2).await;
    assert!(
        !owner.is_finished(),
        "a generation bump with authority restored must not reap the child"
    );
    assert!(!fenced.is_cancelled(), "nor end the response body");
    // The adopted generation is the one later losses are judged against:
    // a sustained loss after it still ends the stream.
    publish_serving(&serving, false, 2);
    tokio::time::timeout(grace + std::time::Duration::from_secs(10), owner)
        .await
        .expect("a sustained loss after recovery still reaps the child")
        .expect("owner task must not panic");
    assert!(fenced.is_cancelled());
    drop(guard);
}

/// Shutdown while authority is lost does not wait out the grace.
#[tokio::test]
async fn remux_owner_reaps_the_child_when_the_fence_closes_during_a_loss() {
    let grace = crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let (serving, _guard, fenced, owner) = remux_owner_stand_in();
    publish_serving(&serving, false, 1);
    tokio::task::yield_now().await;
    drop(serving);
    tokio::time::timeout(grace / 2, owner)
        .await
        .expect("a closed fence reaps the child without waiting for the grace")
        .expect("owner task must not panic");
    assert!(fenced.is_cancelled(), "the body is ended with the child");
}

/// ffmpeg finished on its own, and the body may still hold its tail. The
/// owner keeps the authority decision until the body is dropped, so a
/// loss after the exit still ends the body within the grace instead of
/// leaving it waiting for authority forever.
#[tokio::test]
async fn remux_owner_still_decides_for_the_body_after_a_natural_exit() {
    let grace = crate::serving_fence::SERVING_FENCE_SESSION_GRACE;
    let (serving, guard, fenced, owner) = remux_owner_around("true", &[]);
    tokio::time::sleep(grace / 4).await;
    assert!(
        !owner.is_finished(),
        "a natural exit leaves the owner deciding for the body"
    );
    publish_serving(&serving, false, 1);
    tokio::time::timeout(grace + std::time::Duration::from_secs(10), owner)
        .await
        .expect("a sustained loss after the exit still ends the owner")
        .expect("owner task must not panic");
    assert!(fenced.is_cancelled(), "and tells the body to stop waiting");
    drop(guard);

    let (_serving, guard, fenced, owner) = remux_owner_around("true", &[]);
    tokio::time::sleep(grace / 4).await;
    drop(guard);
    tokio::time::timeout(std::time::Duration::from_secs(10), owner)
        .await
        .expect("dropping the body ends an owner whose child already exited")
        .expect("owner task must not panic");
    assert!(!fenced.is_cancelled(), "an ordinary end is not a fence");
}

/// The body publishes only under authority: bytes produced during a loss
/// are held until authority returns, and dropped when the owner gives up.
#[tokio::test]
async fn remux_body_publishes_nothing_while_authority_is_lost() {
    use futures_util::StreamExt as _;
    use tokio::io::AsyncWriteExt as _;

    let (mut writer, reader) = tokio::io::duplex(1024);
    let (serving, serving_rx) = tokio::sync::watch::channel(crate::serving_fence::ServingState {
        ready: true,
        loss_generation: 0,
    });
    let fenced = tokio_util::sync::CancellationToken::new();
    let guard = RemuxProcessGuard {
        cancel: tokio_util::sync::CancellationToken::new(),
    };
    let body = remux_body(reader, None, guard, None, serving_rx, fenced.clone());
    tokio::pin!(body);

    writer.write_all(b"one").await.expect("write");
    let chunk = body.next().await.expect("chunk").expect("bytes");
    assert_eq!(&chunk[..], b"one");

    publish_serving(&serving, false, 1);
    writer.write_all(b"two").await.expect("write");
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), body.next())
            .await
            .is_err(),
        "nothing is published while authority is lost"
    );
    publish_serving(&serving, true, 1);
    let chunk = body.next().await.expect("chunk").expect("bytes");
    assert_eq!(
        &chunk[..],
        b"two",
        "held bytes follow once authority returns"
    );

    publish_serving(&serving, false, 2);
    writer.write_all(b"three").await.expect("write");
    fenced.cancel();
    assert!(
        body.next().await.is_none(),
        "an owner that gave up ends the body without publishing what it held"
    );
}

fn headers_with_range(value: &str) -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert(header::RANGE, value.parse().expect("valid header"));
    h
}

#[test]
fn range_parsing() {
    let len = 1000;
    assert_eq!(
        parse_range(&headers_with_range("bytes=0-99"), len),
        Ok(Some((0, 99)))
    );
    assert_eq!(
        parse_range(&headers_with_range("bytes=100-"), len),
        Ok(Some((100, 999)))
    );
    assert_eq!(
        parse_range(&headers_with_range("bytes=-100"), len),
        Ok(Some((900, 999)))
    );
    // Open end clamps to len-1.
    assert_eq!(
        parse_range(&headers_with_range("bytes=0-99999"), len),
        Ok(Some((0, 999)))
    );
    // Invalid / out of range.
    assert_eq!(
        parse_range(&headers_with_range("bytes=2000-3000"), len),
        Err(())
    );
    assert_eq!(
        parse_range(&headers_with_range("bytes=500-100"), len),
        Err(())
    );
    assert_eq!(parse_range(&HeaderMap::new(), len), Ok(None));
}

#[test]
fn direct_range_handles_empty_files_huge_integers_and_complete_lists() {
    for range in ["bytes=0-", "bytes=0-0", "bytes=-0"] {
        assert_eq!(
            parse_range(&headers_with_range(range), 0),
            Err(()),
            "{range}"
        );
    }
    for range in [
        "bytes=",
        "bytes=, ,",
        "bytes=+1-2",
        "bytes=1-+2",
        "bytes=1 -2",
        "bytes=0-1,bad",
        "bytes=0-1,8-7",
        "bytes=-0",
        "bytes=99-",
        "bytes=0-1,18446744073709551617-18446744073709551616",
    ] {
        assert_eq!(
            parse_range(&headers_with_range(range), 10),
            Err(()),
            "{range}"
        );
    }
    for (range, expected) in [
        ("bytes=99-,2-3", (2, 3)),
        ("bytes=0-1,8-9", (0, 1)),
        ("bytes=, 2-3,", (2, 3)),
        ("Bytes=1-2", (1, 2)),
        ("bytes=00001-00002", (1, 2)),
        ("bytes=0-99999999999999999999999999999999999", (0, 9)),
        ("bytes=-99999999999999999999999999999999999", (0, 9)),
    ] {
        assert_eq!(
            parse_range(&headers_with_range(range), 10),
            Ok(Some(expected)),
            "{range}"
        );
    }
    assert_eq!(
        parse_range(&headers_with_range("bytes=999999999999999999999999-"), 10),
        Err(())
    );
    assert_eq!(parse_range(&headers_with_range("items=0-1"), 10), Ok(None));
    assert_eq!(parse_range(&headers_with_range("bytes=-1"), 0), Ok(None));
    assert_eq!(
        parse_range(&headers_with_range("bytes=-1,broken"), 0),
        Err(())
    );
    assert_eq!(
        parse_range(&headers_with_range("bytes=0-"), u64::MAX),
        Ok(Some((0, u64::MAX - 1)))
    );
    let excessive = format!("bytes={}", vec!["0-1"; 17].join(","));
    assert_eq!(parse_range(&headers_with_range(&excessive), 10), Err(()));
    let mut repeated = headers_with_range("bytes=0-1");
    repeated.append(header::RANGE, HeaderValue::from_static("bytes=2-3"));
    assert_eq!(parse_range(&repeated, 10), Err(()));
}

#[tokio::test]
async fn direct_range_response_has_exact_status_headers_and_bytes() {
    let directory = crate::test_tempdir().expect("temporary raw file");
    let path = directory.path().join("movie.mp4");
    tokio::fs::write(&path, b"0123456789")
        .await
        .expect("write raw fixture");
    for (range, status, content_range, body) in [
        (None, StatusCode::OK, None, "0123456789"),
        (
            Some("bytes=0-1,18446744073709551617-18446744073709551616"),
            StatusCode::RANGE_NOT_SATISFIABLE,
            Some("bytes */10"),
            "",
        ),
        (
            Some("bytes=2-4"),
            StatusCode::PARTIAL_CONTENT,
            Some("bytes 2-4/10"),
            "234",
        ),
        (
            Some("bytes=-3"),
            StatusCode::PARTIAL_CONTENT,
            Some("bytes 7-9/10"),
            "789",
        ),
        (
            Some("bytes=99-,3-4"),
            StatusCode::PARTIAL_CONTENT,
            Some("bytes 3-4/10"),
            "34",
        ),
        (
            Some("bytes=10-"),
            StatusCode::RANGE_NOT_SATISFIABLE,
            Some("bytes */10"),
            "",
        ),
        (
            Some("bytes=bad"),
            StatusCode::RANGE_NOT_SATISFIABLE,
            Some("bytes */10"),
            "",
        ),
        (
            Some("bytes=0-1,bad"),
            StatusCode::RANGE_NOT_SATISFIABLE,
            Some("bytes */10"),
            "",
        ),
        (Some("items=0-1"), StatusCode::OK, None, "0123456789"),
    ] {
        let headers = range.map(headers_with_range).unwrap_or_default();
        let response = serve_file_range(&path, &headers, &Method::GET, None)
            .await
            .expect("range response");
        assert_eq!(response.status(), status, "{range:?}");
        assert_eq!(
            response
                .headers()
                .get(header::CONTENT_RANGE)
                .map(|value| value.to_str().expect("ASCII Content-Range")),
            content_range
        );
        assert_eq!(response.headers()[header::ACCEPT_RANGES], "bytes");
        assert_eq!(
            response.headers()[header::CONTENT_LENGTH],
            body.len().to_string()
        );
        let received = axum::body::to_bytes(response.into_body(), 100)
            .await
            .expect("read response");
        assert_eq!(received.as_ref(), body.as_bytes(), "{range:?}");
    }
}

#[tokio::test]
async fn direct_range_empty_head_and_unvalidated_if_range_cannot_underflow_or_send_partial_media() {
    let directory = crate::test_tempdir().expect("temporary raw files");
    let path = directory.path().join("empty.mp4");
    tokio::fs::write(&path, b"").await.expect("empty fixture");
    for (headers, status) in [
        (HeaderMap::new(), StatusCode::OK),
        (headers_with_range("bytes=-1"), StatusCode::OK),
        (headers_with_range("bytes=-1,0-"), StatusCode::OK),
        (
            headers_with_range("bytes=0-"),
            StatusCode::RANGE_NOT_SATISFIABLE,
        ),
        (
            headers_with_range("bytes=-1,broken"),
            StatusCode::RANGE_NOT_SATISFIABLE,
        ),
    ] {
        let response = serve_file_range(&path, &headers, &Method::GET, None)
            .await
            .expect("empty response");
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[header::CONTENT_LENGTH], "0");
        assert!(axum::body::to_bytes(response.into_body(), 1)
            .await
            .expect("read empty-file response")
            .is_empty());
    }
    tokio::fs::write(&path, b"0123456789")
        .await
        .expect("populated fixture");
    let response = serve_file_range(&path, &headers_with_range("bytes=99-"), &Method::HEAD, None)
        .await
        .expect("HEAD");
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()[header::CONTENT_LENGTH], "10");
    assert!(!response.headers().contains_key(header::CONTENT_RANGE));
    assert!(axum::body::to_bytes(response.into_body(), 1)
        .await
        .expect("read HEAD response")
        .is_empty());
    for validator in ["\"unknown\"", "W/\"weak\"", "Fri, 04 Sep 2026 20:00:00 GMT"] {
        let mut headers = headers_with_range("bytes=2-3");
        headers.insert(
            header::IF_RANGE,
            validator.parse().expect("If-Range fixture"),
        );
        let response = serve_file_range(&path, &headers, &Method::GET, None)
            .await
            .expect("If-Range response");
        assert_eq!(response.status(), StatusCode::OK);
        assert!(!response.headers().contains_key(header::CONTENT_RANGE));
        assert_eq!(
            axum::body::to_bytes(response.into_body(), 10)
                .await
                .expect("read complete If-Range response")
                .as_ref(),
            b"0123456789"
        );
    }
}

#[test]
fn remux_readrate_accepts_only_finite_nonnegative_values() {
    for value in [
        "NaN", "inf", "+inf", "-inf", "Infinity", "1e999", "-1", "bad", "",
    ] {
        assert_eq!(parse_readrate(value), None, "{value}");
    }
    for (value, expected) in [("0", 0.0), (" 4.0 ", 4.0), ("1.25", 1.25)] {
        assert_eq!(parse_readrate(value), Some(expected));
    }
}

#[test]
fn content_types() {
    assert_eq!(content_type(Path::new("a.mp4")), "video/mp4");
    assert_eq!(content_type(Path::new("a.mkv")), "video/x-matroska");
    assert_eq!(content_type(Path::new("a.webm")), "video/webm");
    assert_eq!(content_type(Path::new("a.m4b")), "audio/mp4");
    assert_eq!(content_type(Path::new("a.aac")), "audio/aac");
    assert_eq!(content_type(Path::new("a.mp3")), "audio/mpeg");
    assert_eq!(content_type(Path::new("a.flac")), "audio/flac");
    assert_eq!(content_type(Path::new("a.epub")), "application/epub+zip");
    assert_eq!(content_type(Path::new("a.pdf")), "application/pdf");
}

/// `/decision` must preview the soundtrack create delivers, so it reads the
/// same saved Dolby Vision choice.
#[tokio::test]
async fn decision_previews_source_audio_unless_a_picture_upgrade_keeps_the_split() {
    use plurx_core::domain::{
        AudioStream, DolbyVisionFacts, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult,
    };
    let (_, mut state) = super::super::tests::test_app_with_state();
    // This server can copy the HDR10 base out of a Dolby Vision title.
    let mut system = (*state.system).clone();
    system.dovi_rpu = true;
    state.system = std::sync::Arc::new(system);
    let directory = crate::test_tempdir().expect("fixture directory");
    let path = directory.path().join("dolby-vision.mkv");
    std::fs::write(&path, b"presence only").expect("fixture file");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Films".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Film".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let track = |index, codec: &str, channels| AudioStream {
        index,
        codec: codec.into(),
        channels: Some(channels),
        sample_rate: Some(48_000),
        default: index == 1,
        ..Default::default()
    };
    let id = state
        .store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            13,
            1000,
            &ProbeResult {
                duration_ms: Some(600_000),
                container: Some("mkv".into()),
                video_codec: Some("hevc".into()),
                width: Some(3840),
                height: Some(2160),
                bit_depth: Some(10),
                hdr: Some("dolby_vision".into()),
                hdr_format: Some("Dolby Vision · Profile 8 (HDR10-compatible)".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(8),
                    level: Some(6),
                    bl_compat_id: Some(1),
                    rpu_present: Some(true),
                    ..Default::default()
                },
                audio_streams: vec![track(1, "truehd", 8), track(2, "aac", 2)],
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let caps: playback::DeviceCaps = serde_json::from_value(serde_json::json!({
        "v": 2,
        "video": [{"codec": "hevc", "max_height": 2160, "present": ["sdr", "pq"]}],
        "audio": ["aac", "truehd"],
        "audio_sinks": [{"codec": "aac", "max_channels": 2, "sample_rates_hz": [48000]}],
        "containers": ["mp4"],
        "transports": ["hls", "hls-split-av-v1"],
        "hls_hevc_sample_entries": ["hvc1"],
        // No progressive HEVC, so both settings deliver the copy over HLS.
        "progressive_hevc_sample_entries": [],
        "hls_audio_sample_entries": ["mlpa"],
        "display": {"hdr": true}
    }))
    .expect("caps");
    for (setting, copies) in [("0", true), ("1", false)] {
        state
            .store
            .put_setting(plurx_core::store::keys::DV_HDR_PROCESSING, setting)
            .await
            .expect("setting");
        let file = state.store.get_file(id).await.expect("read").expect("file");
        let decision = decision_for_source_file(
            &state,
            file,
            Caps {
                caps_v2: Some(caps.clone()),
                audio: Some(1),
                ..Default::default()
            },
        )
        .await
        .expect("decision");
        assert_eq!(
            decision.decision.method,
            playback::PlaybackMethod::Remux,
            "processing={setting}"
        );
        assert_eq!(decision.decision.delivered_dynamic_range, "hdr10");
        assert_eq!(
            decision.decision.delivered_audio.transcodes(),
            !copies,
            "processing={setting}: {:?}",
            decision.decision.delivered_audio
        );
    }
}

/// Bound hangs on loaded shards. The test checks the stored markers and
/// verifies that the decision leaves no backfill or queued analysis. A probe
/// attempt that fails without side effects is outside these assertions.
const STORED_MARKER_TEST_HANG_GUARD: std::time::Duration = std::time::Duration::from_secs(60);

#[tokio::test]
async fn sharing_source_decision_reads_stored_markers_without_live_probe_or_backfill() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    let (_, state) = super::super::tests::test_app_with_state();
    let directory = crate::test_tempdir().expect("Source marker fixture");
    let path = directory.path().join("legacy-source.mp4");
    std::fs::write(&path, b"Source marker presence fixture").expect("actual presence");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Source markers".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Source".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let raw = r#"{"format":{"duration":"600.0"},"streams":[]}"#;
    let id = state
        .store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            30,
            1000,
            &ProbeResult {
                duration_ms: Some(600_000),
                container: Some("mp4".into()),
                video_codec: Some("h264".into()),
                width: Some(1920),
                height: Some(1080),
                bit_depth: Some(8),
                raw_json: Some(raw.into()),
                ..Default::default()
            },
        )
        .await
        .expect("scan without chapter capture");
    let file = state
        .store
        .get_file(id)
        .await
        .expect("file read")
        .expect("file");
    let caps: playback::DeviceCaps = serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]})).expect("actual v2 caps");
    let decision = tokio::time::timeout(
        STORED_MARKER_TEST_HANG_GUARD,
        decision_for_source_file(
            &state,
            file.clone(),
            Caps {
                caps_v2: Some(caps.clone()),
                ..Default::default()
            },
        ),
    )
    .await
    .expect("Source decision settles from stored markers")
    .expect("actual Source engine");
    assert!(
        decision.markers.is_empty(),
        "unobserved chapters are unknown"
    );
    let user = state
        .store
        .create_user("startup-preview", "hash", true)
        .await
        .expect("preview user");
    let Json(preview) = tokio::time::timeout(
        STORED_MARKER_TEST_HANG_GUARD,
        startup_decision_post(
            AuthUser(user),
            State(state.clone()),
            AxPath(id),
            Query(Caps::default()),
            HeaderMap::new(),
            crate::http::network::RemoteAddress(None),
            Json(DecisionBody {
                caps,
                overrides: None,
            }),
        ),
    )
    .await
    .expect("startup preview settles from stored markers")
    .expect("authenticated startup preview");
    assert_eq!(
        serde_json::to_value(&preview.markers).expect("preview markers"),
        serde_json::to_value(&decision.markers).expect("source markers"),
    );
    assert_eq!(
        state
            .store
            .get_file_probe_json(id)
            .await
            .expect("unchanged scan"),
        Some(raw.into())
    );
    assert!(
        state
            .store
            .timeline_annotation_set(id, &annotation_source_identity(&file))
            .await
            .expect("annotation read")
            .is_none(),
        "decision must not backfill an annotation set"
    );
    assert!(state
        .store
        .analysis_requests(10)
        .await
        .expect("analysis requests")
        .is_empty());
    let ambiguous = annotation_set_from_markers(annotation_source_identity(&file), &[]);
    state
        .store
        .put_timeline_annotation_set(id, 600_000, &ambiguous)
        .await
        .expect("legacy fallback set without chapter evidence");
    let chapters = [serde_json::json!({
        "start_time": "0.0", "end_time": "60.0", "tags": {"title": "Intro"},
    })];
    let scanned_chapters = serde_json::to_string(&chapters).expect("scan chapters");
    state
        .store
        .merge_file_probe_chapters(id, &scanned_chapters)
        .await
        .expect("scanner evidence fixture");
    assert_eq!(
        serde_json::to_value(stored_markers_for_source(&state, &file).await)
            .expect("stored markers"),
        serde_json::to_value(markers_from_chapters(&chapters, file.duration_ms))
            .expect("same common marker engine")
    );
    let manual = annotation_set_from_markers(
        annotation_source_identity(&file),
        &markers_from_chapters(
            &[serde_json::json!({
                "start_time": "0", "end_time": "90", "tags": {"title": "Opening"},
            })],
            file.duration_ms,
        ),
    );
    state
        .store
        .put_timeline_annotation_set(id, 600_000, &manual)
        .await
        .expect("persisted annotation fixture");
    assert_eq!(
        serde_json::to_value(stored_markers_for_source(&state, &file).await)
            .expect("persisted markers"),
        serde_json::to_value(markers_from_annotation_set(manual)).expect("persisted evidence wins")
    );
}

#[tokio::test]
async fn chapters_backfill_into_the_stored_probe() {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::{SqliteStore, Store};
    let store: std::sync::Arc<dyn Store> =
        std::sync::Arc::new(SqliteStore::open_in_memory().expect("store"));
    let lib = store
        .create_library(&NewLibrary {
            name: "L".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let item = store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Heat".into(),
            year: Some(1995),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    // A pre-chapters probe: real JSON, no `chapters` key.
    let legacy = store
        .upsert_file(
            item,
            "/media/legacy.mkv",
            1,
            1,
            &ProbeResult {
                duration_ms: Some(600_000),
                raw_json: Some(r#"{"format":{"duration":"600.0"},"streams":[]}"#.into()),
                ..Default::default()
            },
        )
        .await
        .expect("legacy file");
    // A file whose probe failed outright: probe_json IS NULL.
    let unprobed = store
        .upsert_file(item, "/media/broken.mkv", 1, 1, &ProbeResult::default())
        .await
        .expect("unprobed file");

    let chapters = r#"[{"start_time":"0.0","end_time":"60.0","tags":{"title":"Intro"}}]"#;
    store
        .merge_file_probe_chapters_if_missing(legacy, 1, 1, chapters)
        .await
        .expect("merge");
    store
        .merge_file_probe_chapters_if_missing(unprobed, 1, 1, chapters)
        .await
        .expect("merge on a null probe is a no-op, not an error");

    store
        .merge_file_probe_chapters_if_missing(legacy, 1, 2, "[]")
        .await
        .expect("merge file probe chapters if missing");
    store
        .merge_file_probe_chapters_if_missing(legacy, 1, 1, "[]")
        .await
        .expect("merge file probe chapters if missing");

    let raw = store
        .get_file_probe_json(legacy)
        .await
        .expect("read")
        .expect("has probe json");
    let v: serde_json::Value = serde_json::from_str(&raw).expect("valid json");
    let stored = v
        .get("chapters")
        .and_then(|c| c.as_array())
        .expect("grafted");
    assert_eq!(stored.len(), 1);
    assert_eq!(markers_from_chapters(stored, None)[0].kind, "intro");
    // The rest of the document survived the graft.
    assert!(v.get("format").is_some(), "format survived");
    assert!(v.get("streams").is_some(), "streams survived");

    // The failed probe is still recognisably a failed probe.
    assert!(
        store
            .get_file_probe_json(unprobed)
            .await
            .expect("read")
            .is_none(),
        "a null probe must stay null — the repair job keys on it"
    );
}

#[test]
fn native_is_not_the_same_question_as_text() {
    fn sub(index: i64, codec: &str) -> plurx_core::domain::SubtitleStream {
        plurx_core::domain::SubtitleStream {
            index,
            codec: codec.into(),
            ..Default::default()
        }
    }
    let mut file = MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path: "/media/anime.mkv".into(),
        size: 1,
        mtime: 1,
        duration_ms: Some(1_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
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
        bitrate: Some(1_000),
        audio_streams: vec![],
        subtitle_streams: vec![
            sub(0, "subrip"),
            sub(1, "ass"),
            sub(2, "ssa"),
            sub(3, "hdmv_pgs_subtitle"),
            sub(4, "webvtt"),
        ],
        scanned_at: 0,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    };
    let tracks = sub_tracks(&file, false);

    // SRT and WebVTT: text, and servable as a rendition.
    assert!(tracks[0].text && tracks[0].native);
    assert!(tracks[4].text && tracks[4].native);

    // The trap. ASS/SSA carry text, so `text` is true — but their authored
    // styling does not survive WebVTT, the master never advertises them,
    // and `POST …/hls/sessions` rejects one. A client routing on `text`
    // asks for a session the server refuses, and the natural recovery from
    // that refusal is a burn.
    assert!(tracks[1].text, "ASS carries text");
    assert!(!tracks[1].native, "ASS cannot be a native rendition");
    assert!(tracks[2].text && !tracks[2].native, "SSA likewise");

    // Bitmap is neither, and always was.
    assert!(!tracks[3].text && !tracks[3].native);
    assert!(subtitle_requires_burn_in(&file, Some(3), false));
    assert!(!subtitle_requires_burn_in(&file, Some(0), false));

    // The three answers the capability governs. A client that posted a
    // document and did not claim the protocol cannot paint one; a client
    // that posted no document at all has said nothing, and the legacy GET
    // path — which both native clients fall back to on any 400/404/405 —
    // is exactly that case. Reading silence as a refusal is what would
    // send a capable client off to re-encode a whole film.
    let capable = plurx_core::playback::DeviceCaps {
        subtitle_overlays: vec![crate::pgs_overlay::PROTOCOL.to_owned()],
        ..Default::default()
    };
    let silent = plurx_core::playback::DeviceCaps::default();
    assert!(
        !silent.renders_subtitle_overlay(crate::pgs_overlay::PROTOCOL),
        "absent is never a claim"
    );
    assert!(capable.renders_subtitle_overlay(crate::pgs_overlay::PROTOCOL));
    assert!(
        !capable.renders_subtitle_overlay("pgs-v2"),
        "claiming one protocol claims nothing about its successor"
    );

    assert!(overlay_for_caller(true, Some(&capable)));
    assert!(
        !overlay_for_caller(true, Some(&silent)),
        "a document that claims nothing is a client that cannot paint it"
    );
    assert!(
        overlay_for_caller(true, None),
        "no document at all is silence, not a refusal — the legacy GET \
             fallback must not turn an overlay into a whole-film burn"
    );
    assert!(
        !overlay_for_caller(false, Some(&capable)),
        "the client's claim never overrides an operator switch that is off"
    );

    // Default-off and old servers remain wire-compatible: the additive
    // field is absent rather than null.
    let disabled = serde_json::to_value(&tracks).expect("subtitle DTOs");
    assert!(disabled
        .as_array()
        .expect("array")
        .iter()
        .all(|track| track.get("overlay").is_none()));

    let enabled = sub_tracks(&file, true);
    assert_eq!(enabled[3].overlay, Some("pgs-v1"));
    assert!(
        !subtitle_requires_burn_in(&file, Some(3), true),
        "an enabled PGS overlay keeps the video bytes untouched"
    );
    assert!(enabled
        .iter()
        .enumerate()
        .all(|(index, track)| index == 3 || track.overlay.is_none()));

    // And the field agrees with the classifier the master and the 400 use,
    // rather than being a second opinion about the same codecs.
    for (track, source) in tracks.iter().zip(&file.subtitle_streams) {
        assert_eq!(
            track.native,
            plurx_core::tracks::is_native_text_subtitle(&source.codec)
        );
    }

    // Bad Boys for Life's exact shape: HDR source, but `hdr=0` already
    // made the base decision SDR before its forced PGS track was applied.
    // Burning that track is not an HDR downgrade and must remain valid.
    file.hdr = Some("hdr10".into());
    let mut already_sdr = planned(playback::PlaybackMethod::Transcode);
    already_sdr.delivered_dynamic_range = "sdr";
    assert!(!plurx_core::playback::burn_would_discard_hdr(
        "sdr", true, false
    ));
    apply_selected_subtitle(&mut already_sdr, &file, Some(3), true, "sdr", false);
    assert_eq!(already_sdr.method, playback::PlaybackMethod::Transcode);
    assert!(already_sdr
        .reasons
        .iter()
        .any(|reason| reason.contains("requires burn-in")));

    let mut still_hdr = planned(playback::PlaybackMethod::Remux);
    still_hdr.delivered_dynamic_range = "hdr10";
    assert!(plurx_core::playback::burn_would_discard_hdr(
        "hdr10", true, false
    ));
    apply_selected_subtitle(&mut still_hdr, &file, Some(3), true, "hdr10", false);
    assert_eq!(still_hdr.method, playback::PlaybackMethod::Remux);
    assert!(
        still_hdr.reasons.is_empty(),
        "a burn must not silently replace an HDR delivery with SDR"
    );

    // The row the old `/decision` predicate got wrong, and the reason the
    // `method != Transcode` term is gone: since the M4 HDR10 rung, an HDR
    // title that transcodes for a height cap is putting HDR10 on the
    // wire. Burning into it drops the grade, so it must refuse — the old
    // predicate exempted it purely for being a transcode.
    let mut negotiated_hdr10 = planned(playback::PlaybackMethod::Transcode);
    negotiated_hdr10.delivered_dynamic_range = "hdr10";
    assert!(plurx_core::playback::burn_would_discard_hdr(
        "hdr10", true, false
    ));
    let mut keeps_hdr10 = negotiated_hdr10.clone();
    apply_selected_subtitle(&mut keeps_hdr10, &file, Some(3), true, "hdr10", true);
    assert_eq!(keeps_hdr10.delivered_dynamic_range, "hdr10");
    assert!(
        keeps_hdr10
            .reasons
            .iter()
            .any(|reason| reason.contains("requires burn-in")),
        "a node that draws into HDR10 burns and keeps the grade"
    );
    apply_selected_subtitle(&mut negotiated_hdr10, &file, Some(3), true, "hdr10", false);
    assert_eq!(negotiated_hdr10.delivered_dynamic_range, "hdr10");
    assert!(
        negotiated_hdr10.reasons.is_empty(),
        "an HDR10 transcode is an HDR delivery; a burn into it is a downgrade"
    );
}

/// One classifier for all four routes, so a client never has to rebuild
/// it out of `text`/`native`/`overlay` — which is how the web client came
/// to hand ASS to a `<track>` while Android re-encoded the same file.
#[test]
fn the_subtitle_route_names_how_the_cues_are_produced() {
    let file = MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path: "/media/routes.mkv".into(),
        size: 1,
        mtime: 1,
        duration_ms: Some(1_000),
        container: Some("mkv".into()),
        video_codec: Some("hevc".into()),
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
        bitrate: Some(1_000),
        audio_streams: vec![],
        subtitle_streams: [
            "subrip",
            "ass",
            "mov_text",
            "hdmv_pgs_subtitle",
            "dvd_subtitle",
        ]
        .iter()
        .enumerate()
        .map(|(index, codec)| plurx_core::domain::SubtitleStream {
            index: index as i64,
            codec: (*codec).into(),
            language: None,
            title: None,
            default: false,
            forced: false,
            hearing_impaired: false,
        })
        .collect(),
        scanned_at: 0,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: Default::default(),
    };

    for (index, off, on) in [
        (0, "native", "native"),
        (1, "sidecar", "sidecar"),
        (2, "sidecar", "sidecar"),
        // The only row the overlay moves, and it moves it off `burn`.
        (3, "burn", "overlay"),
        // VobSub is not PGS; the overlay contract does not cover it.
        (4, "burn", "burn"),
    ] {
        assert_eq!(subtitle_route(&file, Some(index), false, false), Some(off));
        assert_eq!(subtitle_route(&file, Some(index), true, false), Some(on));
    }

    assert_eq!(
        subtitle_route(&file, None, true, false),
        None,
        "nothing selected"
    );
    // mpv reads image tracks out of the original file, and out of nothing else.
    for index in [3, 4] {
        assert_eq!(
            subtitle_route(&file, Some(index), false, true),
            Some("native")
        );
    }
    for (transport, method, draws) in [
        (Some("mpv"), playback::PlaybackMethod::DirectPlay, true),
        (Some("mpv"), playback::PlaybackMethod::Remux, false),
        (Some("mpv"), playback::PlaybackMethod::Transcode, false),
        (Some("native"), playback::PlaybackMethod::DirectPlay, false),
        (None, playback::PlaybackMethod::DirectPlay, false),
    ] {
        assert_eq!(player_draws_images(transport, method), draws);
    }
    assert_eq!(
        subtitle_route(&file, Some(99), true, false),
        None,
        "a track this file does not have is not a route"
    );

    // And it agrees with the two flags it exists to stop clients from
    // combining by hand.
    for index in 0..5 {
        let burns = subtitle_route(&file, Some(index), false, false) == Some("burn");
        assert_eq!(burns, subtitle_requires_burn_in(&file, Some(index), false));
    }
}

/// The whole guard, as one table. Four rows, one function, and the same
/// function the create path and the preparation path now call.
#[test]
fn one_burn_guard_judges_the_delivery_without_the_burn() {
    for (base, want, why) in [
        (
            "dolby_vision",
            true,
            "an HDR copy has no encode to burn into",
        ),
        ("hdr10", true, "including one a transcode negotiated"),
        ("hlg", true, "and HLG is HDR too"),
        ("sdr", false, "an already tone-mapped plan loses nothing"),
        ("", false, "an unknown grade is not a claim of HDR"),
    ] {
        assert_eq!(
            plurx_core::playback::burn_would_discard_hdr(base, true, false),
            want,
            "{base}: {why}"
        );
        assert_eq!(
            plurx_core::playback::burn_would_discard_hdr(base, true, true),
            want && base != "hdr10",
            "{base}: only an HDR10 encode can carry the burn"
        );
        assert!(
            !plurx_core::playback::burn_would_discard_hdr(base, false, false),
            "{base}: a track that needs no burn is never refused"
        );
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn queued_media_frame_keeps_original_protection_after_body_drop() {
    use http_body_util::BodyExt;
    use std::sync::Arc;

    let protection = Arc::new(
        crate::admission::Admissions::new()
            .try_acquire_protected_playback_lane()
            .expect("no competing trial"),
    );
    let original = Arc::downgrade(&protection);
    let mut body = protect_body(Response::new(Body::from("queued media")), protection).into_body();
    let queued = body
        .frame()
        .await
        .expect("data frame")
        .expect("valid frame");
    let bytes = queued.into_data().expect("response data");
    drop(body);

    assert_eq!(bytes.as_ref(), b"queued media");
    assert!(
        original.upgrade().is_some(),
        "buffered egress retains its exact lane"
    );
    drop(bytes);
    assert!(
        original.upgrade().is_none(),
        "all original egress aliases have closed"
    );
}

/// The protected lane outlives the request: with every request-side alias gone
/// it stays registered while ffmpeg runs, and through the owner's kill and
/// reap until the stderr reader has closed too.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn remux_owner_releases_its_protected_lane_only_after_the_child_is_reaped() {
    let admissions = crate::admission::Admissions::new();
    let lane = ProtectedOriginalWork::new(
        admissions
            .try_acquire_protected_playback_lane()
            .expect("no competing trial"),
    );
    lane.track_original(true);
    let mut command = tokio::process::Command::new("sleep");
    command.args(["60"]).process_group(0).kill_on_drop(true);
    let child = command.spawn().expect("spawn remux stand-in");
    let proc_entry = std::path::PathBuf::from(format!("/proc/{}", child.id().expect("child pid")));
    let child_job = crate::process_control::ChildJob::attach(&child).expect("attach child job");
    let (_serving, serving_rx) = tokio::sync::watch::channel(crate::serving_fence::ServingState {
        ready: true,
        loss_generation: 0,
    });
    let (close_stderr, stderr_closed) = tokio::sync::oneshot::channel::<()>();
    let (guard, _fenced, owner) = spawn_remux_process_owner_with_source(
        child,
        child_job,
        serving_rx,
        0,
        None,
        None,
        Some(RemuxProtection {
            lane,
            stderr: tokio::spawn(async move {
                let _ = stderr_closed.await;
            }),
        }),
    );
    // An epoch is offered only while no protected playback is registered.
    let released = || admissions.capture_trial_epoch().is_some();

    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(proc_entry.exists(), "the stand-in is running");
    assert!(!released(), "held while the child runs");

    drop(guard);
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while proc_entry.exists() {
            assert!(!released(), "held until the child is reaped");
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("a dropped body reaps the child");
    assert!(!released(), "held until the stderr reader closes");

    close_stderr.send(()).expect("the owner joins stderr");
    tokio::time::timeout(std::time::Duration::from_secs(10), owner)
        .await
        .expect("the owner settles")
        .expect("owner task must not panic");
    assert!(released(), "a proven reap returns the lane");
}

/// Direct play, ranged the way a player fetches: the file as reassembled from
/// its byte ranges carries every source RPU's extension blocks — the
/// SYNTHETIC vector's L15, L18, extended L11 and level 200 included —
/// identical and in order.
#[tokio::test]
async fn direct_play_ranges_keep_every_extension_block() {
    let source = plurx_core::testfixtures::synthetic_dv_vector("p81");
    let directory = crate::test_tempdir().expect("temporary raw files");
    let path = directory.path().join("SYNTHETIC-cm4plus-p81.mp4");
    tokio::fs::write(&path, &source).await.expect("fixture");
    let len = source.len();
    let get = |range: Option<String>| {
        let path = path.clone();
        async move {
            let headers = range.as_deref().map(headers_with_range).unwrap_or_default();
            let response = serve_file_range(&path, &headers, &Method::GET, None)
                .await
                .expect("range response");
            axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("read response")
                .to_vec()
        }
    };

    let whole = get(None).await;
    // A start, a middle window that cuts through boxes, and an open tail.
    let (a, b) = (len / 3, 2 * len / 3);
    let mut ranged = get(Some(format!("bytes=0-{}", a - 1))).await;
    ranged.extend(get(Some(format!("bytes={a}-{}", b - 1))).await);
    ranged.extend(get(Some(format!("bytes={b}-"))).await);
    for (route, delivered) in [("direct play", &whole), ("direct play, ranged", &ranged)] {
        assert_eq!(delivered.as_slice(), source.as_slice(), "{route}");
        plurx_core::testfixtures::assert_dv_blocks_kept(
            route,
            &source,
            delivered,
            Some(0),
            plurx_core::testfixtures::BlockKeeping::Every,
        );
    }
}

/// Progressive remux (ffmpeg stream copy with Dolby Vision preserved), from
/// the start and from a seek: every delivered RPU carries its source frame's
/// extension blocks — the SYNTHETIC vector's L15, L18, extended L11 and
/// level 200 included — identical and in order.
#[test]
fn progressive_remux_keeps_every_extension_block_from_start_and_seek() {
    use plurx_core::fmp4::{FragmentReader, Unit};
    use std::process::Command;

    plurx_core::testfixtures::require_ffmpeg();
    let timescale_of = |stream: &[u8]| {
        let mut reader = FragmentReader::new();
        reader.push(stream);
        let Some(Unit::Init(init)) = reader.next_unit().expect("source init") else {
            panic!("the vector begins with an init");
        };
        init.video().expect("video").timescale
    };
    // The P8.1 vector has one keyframe, so it proves the remux from the
    // start. A seek needs keyframes to land on: the clean-CRA film (one every
    // 42 frames, 12 s) with the same synthetic blocks in every sample.
    let vector = plurx_core::testfixtures::synthetic_dv_vector("p81");
    let film = {
        let mut command = Command::new(plurx_core::testfixtures::ffmpeg());
        command
            .args(["-hide_banner", "-loglevel", "error", "-i"])
            .arg(plurx_core::testfixtures::source("clean-cra"))
            .args([
                "-map", "0:v:0", "-an", "-sn", "-c:v", "copy", "-tag:v", "hvc1",
            ])
            .args([
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
                "-f",
                "mp4",
                "pipe:1",
            ]);
        plurx_core::testfixtures::with_synthetic_cm4plus_rpus(&plurx_core::testfixtures::run(
            &mut command,
        ))
    };

    let base = crate::test_tempdir().expect("progressive scratch");
    for (route, source, start) in [
        ("progressive remux", &vector, 0.0),
        ("progressive remux, seek", &film, 5.0),
    ] {
        let timescale = timescale_of(source);
        let frames = plurx_core::transcode::dv_ext_blocks::fmp4_frame_blocks(source)
            .expect("source blocks")
            .len();
        let input = base.path().join(format!("SYNTHETIC-cm4plus-{start}.mp4"));
        std::fs::write(&input, source).expect("write vector");
        let mut media = hevc_file(Some("dolby_vision"));
        media.path = input.clone();
        media.dolby_vision.profile = Some(8);
        media.dolby_vision.level = Some(6);
        media.dolby_vision.bl_compat_id = Some(1);
        media.dolby_vision.el_present = Some(false);
        media.dolby_vision.rpu_present = Some(true);

        let output = base.path().join(format!("progressive-{start}.mp4"));
        let mut command = Command::new(crate::ffmpeg::ffmpeg_bin());
        command
            .args(["-y", "-hide_banner", "-loglevel", "error"])
            .args(plurx_core::transcode::copy_input_seek_args(start))
            .arg("-i")
            .arg(&input)
            .args(["-map", "0:V:0?", "-an", "-sn", "-c:v", "copy"])
            .args(progressive_hevc_copy_args(&media, false, true, false))
            .args(["-video_track_timescale", &timescale.to_string()])
            .args(finished_progressive_args(Some(start), &output));
        let result = command.output().expect("run progressive mux");
        assert!(
            result.status.success(),
            "{route}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let delivered = std::fs::read(&output).expect("progressive output");
        // The offset is derived from the first delivered frame's blocks, which
        // carry its source frame index, and every later frame is held to it.
        let compared = plurx_core::testfixtures::assert_dv_blocks_kept(
            route,
            source,
            &delivered,
            None,
            plurx_core::testfixtures::BlockKeeping::Every,
        );
        if start == 0.0 {
            assert_eq!(compared, frames, "{route}: every frame");
        } else {
            // A copy seek lands on the keyframe at or before 5 s (frame 84,
            // 3.5 s) and runs to the end.
            assert!(
                compared < frames && compared > 0,
                "{route}: {compared} of {frames}"
            );
            assert_eq!(compared, frames - 84, "{route}: from the keyframe at 3.5 s");
        }
    }
}

/// `/decision` names the candidate the create will take. With the 2160 rung
/// decoder incompatible and no compatible rung playable yet, it names the
/// 1080 rung instead of nothing (which sent the client to a create the server
/// then refused), and names nothing only when no rung is compatible.
#[test]
fn decision_names_the_highest_decoder_compatible_rung_below_an_incompatible_auto_height() {
    use plurx_core::playback::candidate::{CandidateId, CandidateRoute, QualityCandidate};
    let row = |height: u32, compatible: bool| {
        let digest = [(height / 8) as u8; 32];
        QualityCandidate {
            processed_dv: false,
            id: CandidateId::for_recipe_digest(digest),
            recipe_digest: digest,
            route: CandidateRoute::Encode,
            planned_codec: None,
            normalized_geometry: true,
            width: height * 16 / 9,
            height,
            target_height: height,
            average_bps: None,
            peak_bps: None,
            grade: plurx_core::transcode::OutputGrade::Sdr,
            decoder_compatible: compatible,
            complete_cache: false,
            sustainable: false,
        }
    };
    let catalog = vec![row(2160, false), row(1080, true), row(720, true)];
    let aspect = plurx_core::playback::geometry::DisplayAspect::from_source(
        3840,
        2160,
        Some((1, 1)),
        Some(0),
    );
    for display_aspect in [aspect, None] {
        assert_eq!(
            decision_quality_candidate_id(&catalog, true, display_aspect, None, 2160),
            Some(catalog[1].id),
            "aspect known: {}",
            display_aspect.is_some()
        );
    }
    let none_compatible = vec![row(2160, false), row(1080, false), row(720, false)];
    assert_eq!(
        decision_quality_candidate_id(&none_compatible, true, aspect, None, 2160),
        None
    );
}

/// The file and the decision both state what the probe saw, whatever the
/// track is titled, so no client has to read a title for it.
#[test]
fn an_audio_track_states_its_object_audio_from_the_probe_and_not_its_title() {
    let stream = |profile: Option<&str>, title: &str| plurx_core::domain::AudioStream {
        codec: "truehd".into(),
        profile: profile.map(str::to_owned),
        title: Some(title.into()),
        ..Default::default()
    };
    let fact = |stream: plurx_core::domain::AudioStream| {
        let mut file = hevc_file(None);
        file.audio_streams = vec![stream.clone()];
        let track = serde_json::to_value(&audio_tracks(&file)[0]).expect("serializes");
        let listed =
            serde_json::to_value(crate::http::dto::FileAudioDto::from(stream)).expect("serializes");
        assert_eq!(track.get("object_audio"), listed.get("object_audio"));
        assert_eq!(listed["codec"], "truehd", "the stream's own fields stay");
        track.get("object_audio").cloned()
    };
    assert_eq!(
        fact(stream(Some("Dolby TrueHD + Dolby Atmos"), "English")),
        Some("truehd_atmos".into())
    );
    assert_eq!(
        fact(stream(Some("Dolby TrueHD"), "Dolby Atmos")),
        Some("none".into())
    );
    assert_eq!(
        fact(stream(None, "Dolby Atmos")),
        None,
        "unknown is omitted"
    );
}

/// A progressive remux's sent-stream description (playback info §6 item 9)
/// follows the same inputs as its ffmpeg arguments: the video is a copy and
/// repeats nothing of the source, and the audio is the typed delivery, the
/// AAC fallback or a copy of the selected track.
#[test]
fn progressive_sent_stream_follows_the_remux_plan() {
    use plurx_core::playback::sent_stream::{Reading, SentSessionKind, TrackAction};
    let mut file = hevc_file(Some("dolby_vision"));
    file.audio_streams = vec![
        plurx_core::domain::AudioStream {
            index: 0,
            language: Some("fre".into()),
            ..Default::default()
        },
        plurx_core::domain::AudioStream {
            index: 1,
            language: Some("eng".into()),
            ..Default::default()
        },
    ];
    // A Dolby Vision source remuxed for a client without Dolby Vision: the
    // copy strips it to the HDR10 base, and the decision says so.
    let stripped = (
        plurx_core::playback::delivered_dynamic_range(
            &file,
            plurx_core::playback::PlaybackMethod::Remux,
            false,
            plurx_core::transcode::OutputGrade::Sdr,
        ),
        plurx_core::playback::delivered_dolby_vision_profile(
            &file,
            plurx_core::playback::PlaybackMethod::Remux,
            false,
            false,
        ),
    );
    assert_eq!(stripped, ("hdr10", None));
    let stripped = (stripped.0, stripped.1, None);
    let copy = progressive_sent_stream("pb-1", &file, stripped, None, false, 1);
    assert!(copy.describes(SentSessionKind::Progressive, "pb-1"));
    let json = serde_json::to_value(&copy).expect("serialize");
    assert_eq!(
        json["video"],
        serde_json::json!({
            "action": {"value": "copy", "basis": "planned"},
            "dynamic_range": {"value": "hdr10", "basis": "planned"},
        })
    );
    // Converted from Profile 7 to 8.1: Dolby Vision, Profile 8.
    let converted = progressive_sent_stream(
        "pb-1",
        &file,
        ("dolby_vision", Some(8), None),
        None,
        false,
        1,
    )
    .video
    .expect("video");
    // An HDR10+ title copied: HDR10, with its dynamic metadata kept.
    let hdr10plus = progressive_sent_stream(
        "pb-1",
        &file,
        (
            "hdr10",
            None,
            Some(plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivered::Copied),
        ),
        None,
        false,
        1,
    );
    assert_eq!(
        serde_json::to_value(&hdr10plus).expect("serialize")["video"]["hdr10plus"],
        serde_json::json!({"value": "copied", "basis": "planned"})
    );
    assert_eq!(converted.dolby_vision_profile, Some(Reading::planned(8)));
    assert_eq!(
        json["audio"],
        serde_json::json!({
            "action": {"value": "copy", "basis": "planned"},
            "source_index": {"value": 1, "basis": "planned"},
            "language": {"value": "eng", "basis": "planned"},
        })
    );

    let fallback = progressive_sent_stream("pb-1", &file, stripped, None, true, 0)
        .audio
        .expect("audio");
    assert_eq!(fallback.action, Reading::planned(TrackAction::Encode));
    assert_eq!(fallback.codec, Some(Reading::planned("aac".to_owned())));
    assert_eq!(fallback.channels, Some(Reading::planned(2)));
    assert_eq!(fallback.bitrate_bps, Some(Reading::planned(256_000)));
    assert_eq!(fallback.language, Some(Reading::planned("fre".to_owned())));
    // The fallback's planned values are the arguments it passes.
    assert_eq!(
        progressive_audio_args(true),
        &["-c:a", "aac", "-ac", "2", "-b:a", "256k", "-ar", "48000"]
    );

    let typed = plurx_core::playback::audio::AudioDelivery {
        action: plurx_core::playback::audio::AudioAction::Encode {
            codec: "aac".into(),
            channels: 6,
            layout: None,
            bitrate_kbps: 384,
            sample_rate: 48_000,
        },
        downmix: None,
        reason: "test".into(),
        source_index: None,
    };
    let audio = progressive_sent_stream("pb-1", &file, stripped, Some(&typed), true, 1)
        .audio
        .expect("audio");
    assert_eq!(audio.channels, Some(Reading::planned(6)));
    assert_eq!(audio.bitrate_bps, Some(Reading::planned(384_000)));

    // `?audio=5` on a two-track file: `a:5?` maps nothing, so nothing is sent.
    assert!(
        progressive_sent_stream("pb-1", &file, stripped, None, false, 5)
            .audio
            .is_none()
    );

    file.audio_streams.clear();
    assert!(
        progressive_sent_stream("pb-1", &file, stripped, None, true, 0)
            .audio
            .is_none()
    );
}

/// A Dolby Vision Profile 8.1 hybrid whose HDR10 base carries authored
/// HDR10+, for the `compatible_hdr_base` decision override.
fn authored_hdr10plus_hybrid(authored: Option<bool>) -> MediaFile {
    let mut file = android_dv_p7_source();
    file.hdr_format = Some("Dolby Vision · Profile 8.1 (HDR10-compatible)".into());
    file.dolby_vision.profile = Some(8);
    file.dolby_vision.el_present = Some(false);
    file.hdr10plus_authored = authored;
    file
}

/// The viewer's "HDR10+ (authored)" choice: the decision declines Dolby
/// Vision for the HDR10 base and answers the hybrid's own HDR10+ as copied,
/// while the capability document it was asked with stays the device's.
#[test]
fn compatible_hdr_base_override_delivers_a_hybrids_own_hdr10plus() {
    use plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivered;
    let caps = android_dv_caps(&["progressive"]);
    let body: DecisionBody = serde_json::from_value(serde_json::json!({
        "caps": caps,
        "overrides": {"compatible_hdr_base": true},
    }))
    .expect("decision body with overrides");
    let q = decision_document(Caps::default(), body).expect("decision document");
    assert!(q.compatible_hdr_base);
    assert_eq!(
        q.caps_v2
            .as_ref()
            .map(|recorded| recorded.video[0].dv_profiles.clone()),
        Some(vec![5, 8]),
        "the recorded device capabilities are not lowered"
    );
    let source = authored_hdr10plus_hybrid(Some(true));
    let render = decision_render_caps(playback::RenderCaps::proven(true), q.caps_v2.as_ref());
    let mut decision = q.decide(&source, &render, NOW_MS);
    assert!(
        decision.preserve_dolby_vision,
        "Dolby Vision without the override"
    );
    assert_eq!(decision.delivered_dynamic_range, "dolby_vision");
    assert_eq!(decision.delivered_hdr10plus, None);
    let method = decision.method;

    apply_compatible_hdr_base(&mut decision, &source, &render, q.compatible_hdr_base);
    assert_eq!(decision.method, method, "the server still picks the mode");
    assert!(!decision.preserve_dolby_vision);
    assert!(!decision.convert_dolby_vision);
    assert_eq!(decision.delivered_dynamic_range, "hdr10");
    assert_eq!(decision.delivered_dolby_vision_profile, None);
    assert_eq!(
        decision.delivered_hdr10plus,
        Some(Hdr10PlusDelivered::Copied)
    );

    // Checked without HDR10+ of its own: the base is plain HDR10.
    let plain = authored_hdr10plus_hybrid(Some(false));
    let mut decision = q.decide(&plain, &render, NOW_MS);
    apply_compatible_hdr_base(&mut decision, &plain, &render, true);
    assert_eq!(decision.delivered_dynamic_range, "hdr10");
    assert_ne!(
        decision.delivered_hdr10plus,
        Some(Hdr10PlusDelivered::Copied)
    );
}

/// The override only lowers a Dolby Vision plan: absent, it changes
/// nothing; on a plan that is not Dolby Vision it leaves only a note.
#[test]
fn compatible_hdr_base_override_never_changes_a_plan_without_dolby_vision() {
    let caps = android_dv_caps(&["progressive"]);
    let body: DecisionBody =
        serde_json::from_value(serde_json::json!({"caps": caps})).expect("decision body");
    let q = decision_document(Caps::default(), body).expect("decision document");
    assert!(!q.compatible_hdr_base, "absent overrides decline nothing");
    let render = decision_render_caps(playback::RenderCaps::proven(true), q.caps_v2.as_ref());

    let source = authored_hdr10plus_hybrid(Some(true));
    let mut decision = q.decide(&source, &render, NOW_MS);
    apply_compatible_hdr_base(&mut decision, &source, &render, false);
    assert!(decision.preserve_dolby_vision);

    let hdr10 = hevc_file(Some("hdr10"));
    let mut decision = q.decide(&hdr10, &render, NOW_MS);
    let (range, method) = (decision.delivered_dynamic_range, decision.method);
    apply_compatible_hdr_base(&mut decision, &hdr10, &render, true);
    assert_eq!(
        (decision.delivered_dynamic_range, decision.method),
        (range, method)
    );
    assert!(decision
        .reasons
        .iter()
        .any(|reason| reason.contains("compatible_hdr_base had nothing to decline")));
}

/// Profile 5 has no HDR10-compatible base, and a node without the strip
/// filter cannot copy one out: the override declines nothing in either case.
#[test]
fn compatible_hdr_base_override_refuses_a_base_that_cannot_be_delivered() {
    let caps = android_dv_caps(&["progressive"]);
    let q = Caps {
        caps_v2: Some(caps.clone()),
        compatible_hdr_base: true,
        ..Default::default()
    };
    let render = decision_render_caps(playback::RenderCaps::proven(true), Some(&caps));
    let mut p5 = authored_hdr10plus_hybrid(Some(true));
    p5.hdr_format = Some("Dolby Vision · Profile 5".into());
    p5.dolby_vision.profile = Some(5);
    p5.dolby_vision.bl_compat_id = Some(0);
    let mut decision = q.decide(&p5, &render, NOW_MS);
    let before = (
        decision.preserve_dolby_vision,
        decision.delivered_dynamic_range,
    );
    apply_compatible_hdr_base(&mut decision, &p5, &render, true);
    assert_eq!(
        (
            decision.preserve_dolby_vision,
            decision.delivered_dynamic_range
        ),
        before
    );
    assert!(decision
        .reasons
        .iter()
        .any(|reason| reason.contains("no HDR10-compatible base")));

    let hybrid = authored_hdr10plus_hybrid(Some(true));
    let mut decision = q.decide(&hybrid, &render, NOW_MS);
    decision.method = playback::PlaybackMethod::Remux;
    let unstrippable = playback::RenderCaps {
        dv_strippable: false,
        ..render
    };
    apply_compatible_hdr_base(&mut decision, &hybrid, &unstrippable, true);
    assert!(
        decision.preserve_dolby_vision,
        "a copy this node cannot strip"
    );
}

/// A progressive copy shows every picture and sound at its own film time, from
/// the start and after a seek that lands on the film's first picture: with
/// B-frames, whose decoding starts before zero, with sound a correction moves
/// ahead of the film or behind it, and with a source clock of one tick a frame.
/// A first picture that comes seconds after its sound is held from zero.
#[test]
fn progressive_copy_keeps_film_time() {
    use std::process::Command;
    plurx_core::testfixtures::require_ffmpeg();
    let dir = crate::test_tempdir().expect("progressive clock");
    let film = |name: &str, late: &str, output: &[&str]| {
        let path = dir.path().join(name);
        plurx_core::testfixtures::run(
            Command::new(plurx_core::testfixtures::ffmpeg())
                .args(["-v", "error", "-y", "-itsoffset", late])
                .args(["-f", "lavfi", "-i"])
                .arg("testsrc2=size=192x108:rate=25:duration=6")
                .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=9"])
                .args(["-c:v", "libx264", "-preset", "ultrafast"])
                .args(["-pix_fmt", "yuv420p", "-g", "50", "-bf", "3"])
                .args(output)
                .arg(&path),
        );
        path
    };
    let ordinary = film("film.mkv", "0", &["-c:a", "eac3"]);
    let late = film("late.mkv", "3", &["-c:a", "eac3"]);
    let coarse = film(
        "coarse.mp4",
        "0",
        &["-c:a", "aac", "-video_track_timescale", "25"],
    );
    for (source, start, correction) in [
        (&ordinary, 0.0, "0"),
        (&ordinary, 0.0, "-2.5"),
        (&ordinary, 0.0, "2.5"),
        (&ordinary, 1.0, "0"),
        (&ordinary, 1.0, "-2.5"),
        (&late, 0.0, "0"),
        (&late, 0.0, "-2.5"),
        (&coarse, 0.0, "0"),
        (&coarse, 1.0, "0"),
    ] {
        let case = format!("{}, start {start}, sound {correction}", source.display());
        let out = dir.path().join("out.mp4");
        let mut args: Vec<String> = ["-v", "error", "-y"].map(str::to_owned).into();
        for offset in ["0", correction] {
            if start > 0.0 {
                args.extend(plurx_core::transcode::copy_input_seek_args(start));
            }
            args.extend(["-itsoffset", offset, "-i"].map(str::to_owned));
            args.push(source.to_string_lossy().into_owned());
        }
        args.extend(["-map", "0:v:0", "-map", "1:a:0", "-c", "copy"].map(str::to_owned));
        // A copy's own filters stay in the chain.
        args.extend(["-bsf:v", "filter_units=remove_types=9"].map(str::to_owned));
        finish_progressive_args(&mut args, Some(start), &out.to_string_lossy());
        plurx_core::testfixtures::run(Command::new(plurx_core::testfixtures::ffmpeg()).args(&args));
        let (pictures, film) = (packet_times(&out, "v:0"), packet_times(source, "v:0"));
        assert_eq!(pictures.len(), film.len(), "{case}");
        // A coarse clock keeps its decode times, so a seek counts from the
        // first of them.
        let zero = if source == &coarse { pictures[0] } else { 0.0 };
        assert!(start > 0.0 || zero < 0.001, "{case}: {zero}");
        assert!(
            (pictures[0] - zero).abs() < 0.001,
            "{case}: {}",
            pictures[0]
        );
        for (picture, expected) in pictures.iter().zip(&film).skip(1) {
            assert!(
                (picture - zero - expected).abs() < 0.001,
                "{case}: a picture of {expected} is at {picture}"
            );
        }
        let sounds = packet_times(&out, "a:0");
        let expected = packet_times(source, "a:0").last().expect("sound")
            + correction.parse::<f64>().expect("seconds");
        let last = sounds.last().expect("sound") - zero;
        assert!(
            (last - expected).abs() < 0.002,
            "{case}: {last}, not {expected}"
        );
        assert!(sounds[0] >= 0.0, "{case}: sound at {}", sounds[0]);
    }
}

/// A progressive copy sends sound beside its pictures however far apart the
/// film's keyframes are, from the start and after a seek, and cutting it
/// shorter changes no packet.
#[test]
fn progressive_copy_interleaves_sound_within_a_long_keyframe_group() {
    use plurx_core::fmp4::{FragmentReader, Unit};
    use std::process::Command;
    plurx_core::testfixtures::require_ffmpeg();
    let dir = crate::test_tempdir().expect("progressive fragments");
    let source = dir.path().join("film.mkv");
    plurx_core::testfixtures::run(
        Command::new(plurx_core::testfixtures::ffmpeg())
            .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=192x108:rate=25:duration=24")
            .args(["-f", "lavfi", "-i", "sine=sample_rate=48000:duration=24"])
            .args(["-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt"])
            .args(["yuv420p", "-g", "250", "-keyint_min", "250"])
            .args(["-sc_threshold", "0", "-bf", "3", "-c:a", "aac"])
            .arg(&source),
    );
    let copy = |start: f64, whole_groups: bool| {
        let out = dir.path().join(format!("{start}-{whole_groups}.mp4"));
        let mut args: Vec<String> = ["-v", "error", "-y"].map(str::to_owned).into();
        if start > 0.0 {
            args.extend(plurx_core::transcode::copy_input_seek_args(start));
        }
        args.extend(["-i".to_owned(), source.to_string_lossy().into_owned()]);
        args.extend(["-map", "0:v:0", "-map", "0:a:0", "-c", "copy"].map(str::to_owned));
        finish_progressive_args(&mut args, Some(start), &out.to_string_lossy());
        if whole_groups {
            let at = args
                .iter()
                .position(|arg| arg == "-frag_duration")
                .expect("a progressive copy bounds its fragments");
            args.drain(at..at + 2);
        }
        plurx_core::testfixtures::run(Command::new(plurx_core::testfixtures::ffmpeg()).args(&args));
        out
    };
    // (video seconds, video samples, audio samples) of every fragment.
    let fragments = |path: &std::path::Path| {
        let mut reader = FragmentReader::new();
        reader.push(&std::fs::read(path).expect("copy"));
        let Some(Unit::Init(init)) = reader.next_unit().expect("init") else {
            panic!("a copy begins with an init");
        };
        let video = init.video().expect("video").clone();
        let mut found = Vec::new();
        while let Some(unit) = reader.next_unit().expect("media") {
            if let Unit::Fragment(fragment) = unit {
                let sound = fragment
                    .tracks
                    .iter()
                    .filter(|track| track.track_id != video.id)
                    .map(|track| track.sample_count())
                    .sum::<usize>();
                let pictures = fragment.track(video.id).map_or(0, |t| t.sample_count());
                let seconds = fragment.video_duration(&init) as f64 / f64::from(video.timescale);
                found.push((seconds, pictures, sound));
            }
        }
        found
    };
    // Every packet's time, flags and content, whatever its place in the file.
    let packets = |path: &std::path::Path| {
        let probe = plurx_core::testfixtures::run(
            Command::new(plurx_core::testfixtures::ffprobe())
                .args(["-v", "error", "-show_data_hash", "sha256"])
                .args(["-show_entries"])
                .arg("packet=stream_index,pts,dts,duration,size,flags,data_hash")
                .args(["-of", "csv=p=0"])
                .arg(path),
        );
        let mut rows: Vec<String> = String::from_utf8_lossy(&probe)
            .lines()
            .map(str::to_owned)
            .collect();
        rows.sort();
        rows
    };
    for start in [0.0, 11.0] {
        let served = copy(start, false);
        let whole = copy(start, true);
        let longest = |path: &std::path::Path| {
            fragments(path)
                .iter()
                .map(|fragment| fragment.0)
                .fold(0.0, f64::max)
        };
        // The film really has the layout that froze a player.
        assert!(longest(&whole) > 9.0, "start {start}");
        let cut = fragments(&served);
        for (at, (seconds, pictures, sound)) in cut.iter().enumerate() {
            // One picture over: FFmpeg cuts at the first packet past the bound.
            assert!(*seconds <= 1.1, "start {start}, fragment {at}: {seconds}");
            assert!(
                *pictures == 0 || *sound > 0 || at + 1 == cut.len(),
                "start {start}, fragment {at}: {pictures} pictures without sound"
            );
        }
        assert_eq!(packets(&served), packets(&whole), "start {start}");
    }
}

/// The times of the packets a player shows, in order.
pub(crate) fn packet_times(path: &std::path::Path, track: &str) -> Vec<f64> {
    let probe = plurx_core::testfixtures::run(
        std::process::Command::new(plurx_core::testfixtures::ffprobe())
            .args(["-v", "error", "-select_streams", track])
            .args(["-show_entries", "packet=pts_time,flags"])
            .args(["-of", "csv=p=0"])
            .arg(path),
    );
    let mut times: Vec<f64> = String::from_utf8_lossy(&probe)
        .lines()
        // A discarded packet lies before the edit list's start.
        .filter(|line| !line.contains('D'))
        .filter_map(|line| line.split(',').next()?.parse().ok())
        .collect();
    times.sort_by(f64::total_cmp);
    times
}

/// [`finish_progressive_args`] for a command that names its own streams and
/// has no filters of its own to keep.
fn finished_progressive_args(start: Option<f64>, output: &std::path::Path) -> Vec<String> {
    let mut args = Vec::new();
    finish_progressive_args(&mut args, start, &output.to_string_lossy());
    args
}
