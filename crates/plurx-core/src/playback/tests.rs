use super::*;
use crate::domain::{AudioStream, DolbyVisionFacts, MediaFile};

fn file(container: &str, vcodec: &str, acodec: &str) -> MediaFile {
    MediaFile {
        audio_equivalence: Vec::new(),
        downloaded_subtitles: Vec::new(),
        id: 1,
        item_id: 1,
        path: "/x".into(),
        size: 1,
        mtime: 1,
        duration_ms: Some(1000),
        container: Some(container.to_owned()),
        video_codec: Some(vcodec.to_owned()),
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
        audio_streams: vec![AudioStream {
            index: 0,
            codec: acodec.to_owned(),
            channels: Some(2),
            default: true,
            ..Default::default()
        }],
        subtitle_streams: vec![],
        scanned_at: 1,
        audio_offset_ms: 0,
        probed: true,
        dolby_vision: crate::domain::DolbyVisionFacts::default(),
    }
}

#[test]
fn profiles_load() {
    assert!(profile("web-h264").is_some());
    assert!(profile("directplay-any").is_some());
    assert_eq!(default_profile().name, "web-h264");
}

#[test]
fn mp4_h264_aac_direct_plays_on_web() {
    let d = decide(
        &file("mp4", "h264", "aac"),
        default_profile(),
        &RenderCaps::proven(true),
    );
    assert_eq!(d.method, PlaybackMethod::DirectPlay);
    assert!(d.reasons.is_empty());
}

#[test]
fn audio_only_audiobook_direct_plays_on_web() {
    let mut audiobook = file("m4b", "h264", "aac");
    audiobook.video_codec = None;
    audiobook.video_profile = None;
    audiobook.width = None;
    audiobook.height = None;
    audiobook.bit_depth = None;
    audiobook.hdr = None;
    audiobook.hdr_format = None;

    let decision = decide(&audiobook, default_profile(), &RenderCaps::proven(true));
    assert_eq!(decision.method, PlaybackMethod::DirectPlay);
    assert!(decision.reasons.is_empty());
}

fn claimed_profile(caps: &str) -> DeviceProfile {
    DeviceProfile::from_caps_v2(&serde_json::from_str(caps).expect("caps parse"))
}

fn with_audio(mut f: MediaFile, channels: i64, rate: Option<i64>) -> MediaFile {
    f.audio_streams[0].channels = Some(channels);
    f.audio_streams[0].sample_rate = rate;
    f
}

/// A direct play hands the client the source file, so playback info must
/// report the selected stream copied untouched — never the encode or the
/// AC-3 companion a progressive remux of the same file would have chosen.
#[test]
fn a_direct_play_reports_the_untouched_selected_audio() {
    let rendered = RenderCaps::proven(true);
    let tv = claimed_profile(
        r#"{"v":2,"video":[{"codec":"hevc"}],"audio":["aac","ac3","eac3","truehd"],
                "containers":["mkv"],
                "audio_sinks":[
                  {"codec":"ac3","max_channels":6,"passthrough":true,"sample_rates_hz":[48000]},
                  {"codec":"eac3","max_channels":8,"passthrough":true,"sample_rates_hz":[48000]}]}"#,
    );
    let d = decide(
        &with_audio(file("mkv", "hevc", "truehd"), 8, Some(48_000)),
        &tv,
        &rendered,
    );
    assert_eq!(d.method, PlaybackMethod::DirectPlay, "{:?}", d.reasons);
    assert_eq!(
        d.delivered_audio.action,
        audio::AudioAction::Copy {
            codec: "truehd".to_owned(),
            channels: 8
        }
    );
    assert_eq!(d.delivered_audio.source_index, None);
}

/// The first clients to send `audio_sinks` must not lose a direct play
/// they had: a codec the client decodes is mixed down and resampled by
/// the client for its own route, a codec the claim does not mention
/// keeps the codec-list answer, and only an undecoded bitstream must fit.
#[test]
fn sink_claims_never_cost_a_decodable_or_unmentioned_direct_play() {
    let rendered = RenderCaps::proven(true);
    // An Android TV on an AVR: DTS/TrueHD are passthrough bitstreams the
    // claim does not spell; Opus is decoded but has no sink entry.
    let tv = claimed_profile(
        r#"{"v":2,"video":[{"codec":"h264"},{"codec":"hevc"},{"codec":"vp9"}],
                "audio":["aac","mp3","opus","flac","ac3","eac3","dts","truehd"],
                "containers":["mkv","mp4","webm","mp3"],
                "audio_sinks":[
                  {"codec":"aac","max_channels":6,"sample_rates_hz":[44100,48000]},
                  {"codec":"mp3","max_channels":2,"sample_rates_hz":[44100,48000]},
                  {"codec":"flac","max_channels":6,"sample_rates_hz":[44100,48000]},
                  {"codec":"ac3","max_channels":6,"passthrough":true,"sample_rates_hz":[48000]},
                  {"codec":"eac3","max_channels":8,"passthrough":true,"sample_rates_hz":[48000]}]}"#,
    );
    for (codec, channels) in [("dts", 6), ("truehd", 8), ("opus", 6), ("eac3", 8)] {
        let d = decide(
            &with_audio(file("mkv", "hevc", codec), channels, Some(48_000)),
            &tv,
            &rendered,
        );
        assert_eq!(
            d.method,
            PlaybackMethod::DirectPlay,
            "{codec}: {:?}",
            d.reasons
        );
        assert!(!d.transcode_audio, "{codec}");
    }
    // Rates the claim does not list, and an unprobed rate, still play.
    for rate in [Some(22_050), Some(96_000), None] {
        let d = decide(
            &with_audio(file("mp3", "h264", "mp3"), 2, rate),
            &tv,
            &rendered,
        );
        assert!(!d.transcode_audio, "mp3 at {rate:?}: {:?}", d.reasons);
    }

    // A phone on a stereo route still direct-plays decodable 5.1.
    let phone = claimed_profile(
        r#"{"v":2,"video":[{"codec":"h264"}],"audio":["aac","eac3"],
                "containers":["mp4"],
                "audio_sinks":[
                  {"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
                  {"codec":"eac3","max_channels":2,"sample_rates_hz":[48000]}]}"#,
    );
    for codec in ["aac", "eac3"] {
        let d = decide(
            &with_audio(file("mp4", "h264", codec), 6, Some(24_000)),
            &phone,
            &rendered,
        );
        assert_eq!(
            d.method,
            PlaybackMethod::DirectPlay,
            "{codec}: {:?}",
            d.reasons
        );
    }

    // A receiver-only bitstream (no decoder claimed) must fit the sink.
    let receiver = claimed_profile(
        r#"{"v":2,"video":[{"codec":"h264"}],"audio":["aac"],
                "containers":["mp4"],
                "audio_sinks":[
                  {"codec":"aac","max_channels":2,"sample_rates_hz":[48000]},
                  {"codec":"eac3","max_channels":2,"passthrough":true,"sample_rates_hz":[48000]}]}"#,
    );
    let d = decide(
        &with_audio(file("mp4", "h264", "eac3"), 6, Some(48_000)),
        &receiver,
        &rendered,
    );
    assert!(
        d.transcode_audio,
        "a 5.1 bitstream exceeds a 2-channel receiver"
    );
    let d = decide(
        &with_audio(file("mp4", "h264", "eac3"), 2, Some(48_000)),
        &receiver,
        &rendered,
    );
    assert!(!d.transcode_audio, "{:?}", d.reasons);
}

#[test]
fn mkv_h264_aac_remuxes_on_web() {
    // Right codecs, wrong container → remux, no audio transcode.
    let d = decide(
        &file("mkv", "h264", "aac"),
        default_profile(),
        &RenderCaps::proven(true),
    );
    assert_eq!(d.method, PlaybackMethod::Remux);
    assert!(!d.transcode_audio);
}

#[test]
fn mkv_h264_ac3_remuxes_with_audio_transcode() {
    let d = decide(
        &file("mkv", "h264", "ac3"),
        default_profile(),
        &RenderCaps::proven(true),
    );
    assert_eq!(d.method, PlaybackMethod::Remux);
    assert!(
        d.transcode_audio,
        "ac3 not in web profile → re-encode audio"
    );
}

#[test]
fn hevc_transcodes_on_web_but_direct_plays_on_native() {
    let hevc = file("mkv", "hevc", "aac");
    assert_eq!(
        decide(&hevc, default_profile(), &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    );
    let native = profile("directplay-any").expect("profile");
    assert_eq!(
        decide(&hevc, native, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );
}

#[test]
fn hdr_forces_transcode_on_sdr_profile() {
    let mut f = file("mp4", "h264", "aac");
    f.hdr = Some("hdr10".to_owned());
    let d = decide(&f, default_profile(), &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert!(d.reasons.iter().any(|r| r.contains("HDR")));
}

// HDR10+ is an attribute of an "hdr10" delivery: a copy keeps the title's
// metadata and says so beside the unchanged grade; a transcode answers only
// once its session knows; a plain HDR10 title answers nothing.
#[test]
fn an_hdr10plus_title_copied_reports_hdr10plus_beside_the_hdr10_grade() {
    use super::hdr10plus_rows::Hdr10PlusDelivered;
    let mut plus = file("mkv", "hevc", "aac");
    plus.bit_depth = Some(10);
    plus.hdr = Some("hdr10".to_owned());
    plus.hdr_format = Some("HDR10+".to_owned());
    let native = profile("directplay-any").expect("profile");
    let copied = decide(&plus, native, &RenderCaps::proven(true));
    assert_ne!(copied.method, PlaybackMethod::Transcode);
    assert_eq!(
        copied.delivered_dynamic_range, "hdr10",
        "the control token is unchanged"
    );
    assert_eq!(copied.delivered_hdr10plus, Some(Hdr10PlusDelivered::Copied));
    let wire = serde_json::to_value(&copied).expect("decision");
    assert_eq!(wire["delivered_dynamic_range"], "hdr10");
    assert_eq!(wire["delivered_hdr10plus"], "copied");

    let transcoded = decide(&plus, default_profile(), &RenderCaps::proven(true));
    assert_eq!(transcoded.method, PlaybackMethod::Transcode);
    assert_eq!(transcoded.delivered_hdr10plus, None);
    assert!(serde_json::to_value(&transcoded)
        .expect("decision")
        .get("delivered_hdr10plus")
        .is_none());

    let mut plain = plus.clone();
    plain.hdr_format = Some("HDR10".to_owned());
    assert_eq!(
        decide(&plain, native, &RenderCaps::proven(true)).delivered_hdr10plus,
        None
    );
}

// A Dolby Vision hybrid keeps its Dolby Vision label; its HDR10 base's own
// HDR10+ is the separate authored fact. It counts as HDR10+ only for an
// HDR10 delivery: a delivery that keeps Dolby Vision is answered by its
// profile, so it reports none.
#[test]
fn a_dolby_vision_hybrid_reports_its_own_hdr10plus_only_when_delivered_as_hdr10() {
    use super::hdr10plus_rows::Hdr10PlusDelivered;
    let mut hybrid = file("mkv", "hevc", "aac");
    hybrid.bit_depth = Some(10);
    hybrid.hdr = Some("dolby_vision".to_owned());
    hybrid.hdr_format = Some("Dolby Vision · Profile 8.1 (HDR10-compatible)".to_owned());
    hybrid.dolby_vision.profile = Some(8);
    hybrid.dolby_vision.bl_compat_id = Some(1);
    assert!(!is_hdr10plus(&hybrid), "unobserved");
    hybrid.hdr10plus_authored = Some(false);
    assert!(!is_hdr10plus(&hybrid), "observed without HDR10+");
    hybrid.hdr10plus_authored = Some(true);
    assert!(is_hdr10plus(&hybrid));
    for method in [PlaybackMethod::DirectPlay, PlaybackMethod::Remux] {
        assert_eq!(
            delivered_hdr10plus(&hybrid, method, "hdr10"),
            Some(Hdr10PlusDelivered::Copied),
            "{method:?}: the HDR10 base keeps the title's own messages"
        );
        assert_eq!(
            delivered_hdr10plus(&hybrid, method, "dolby_vision"),
            None,
            "{method:?}: a Dolby Vision delivery is answered by its profile"
        );
    }
    assert_eq!(
        delivered_hdr10plus(&hybrid, PlaybackMethod::Transcode, "hdr10"),
        None
    );
    assert!(delivery_counts_hdr10plus(&hybrid, false));
    assert!(!delivery_counts_hdr10plus(&hybrid, true));
    // A plain HDR10+ title is never a Dolby Vision delivery; the label alone
    // still decides it.
    let mut plus = file("mkv", "hevc", "aac");
    plus.hdr = Some("hdr10".to_owned());
    plus.hdr_format = Some("HDR10+".to_owned());
    assert!(is_hdr10plus(&plus));
    assert_eq!(
        delivered_hdr10plus(&plus, PlaybackMethod::Remux, "hdr10"),
        Some(Hdr10PlusDelivered::Copied)
    );
}

// A browser that reports HEVC (e.g. Safari) turns a would-be transcode into
// a copy-video remux — the whole point of runtime capability probing.
#[test]
fn hevc_direct_or_remuxes_when_browser_reports_it() {
    let hevc_mp4 = file("mp4", "hevc", "aac");
    let caps = caps_profile(
        vec!["mp4".into(), "webm".into()],
        vec!["h264".into(), "hevc".into()],
        vec!["aac".into(), "opus".into()],
        None,
        false,
        false,
    );
    assert_eq!(
        decide(&hevc_mp4, &caps, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );
    // Same codecs, MKV container → remux (copy video), not transcode.
    let hevc_mkv = file("mkv", "hevc", "aac");
    assert_eq!(
        decide(&hevc_mkv, &caps, &RenderCaps::proven(true)).method,
        PlaybackMethod::Remux
    );
}

/// An Android TV box on a receiver: it decodes nothing Dolby itself and
/// passes AC-3 and E-AC-3 through, up to 7.1.
fn passthrough_tv() -> DeviceProfile {
    claimed_profile(
        r#"{"v":2,"video":[{"codec":"h264"},{"codec":"hevc"}],
                "audio":["aac","ac3","eac3"],
                "containers":["mkv","mp4"],
                "audio_sinks":[
                  {"codec":"aac","max_channels":6,"sample_rates_hz":[44100,48000]},
                  {"codec":"ac3","max_channels":6,"passthrough":true,"sample_rates_hz":[48000]},
                  {"codec":"eac3","max_channels":8,"passthrough":true,"sample_rates_hz":[48000]}]}"#,
    )
}

/// Blu-ray Dolby Digital Plus 7.1 in MP4: E-AC-3 essence, 8 channels, under
/// the sample entry `entry` (`None` for a row probed before it was kept).
fn ddp71_mp4(entry: Option<&str>) -> MediaFile {
    let mut source = with_audio(file("mp4", "hevc", "eac3"), 8, Some(48_000));
    source.audio_streams[0].sample_entry = entry.map(str::to_owned);
    source
}

const AC3_LABEL_COPIED: &str = "audio track is labelled AC-3 in this MP4 but carries E-AC-3; \
                                relabelled through copy delivery";
const AC3_LABEL_REPLACED: &str = "audio track is labelled AC-3 in this MP4 but carries E-AC-3, \
                                  so the file is not sent as it is";

/// The measured fault. The box claims E-AC-3 passthrough, so everything about
/// the essence is playable; what is not is the file, whose entry tells the
/// player to open AC-3. A copy remux keeps every byte of both tracks.
#[test]
fn an_ac3_labelled_eac3_track_is_copied_instead_of_direct_played() {
    let decision = decide(
        &ddp71_mp4(Some("ac-3")),
        &passthrough_tv(),
        &RenderCaps::proven(true),
    );
    assert_eq!(decision.method, PlaybackMethod::Remux);
    assert_eq!(decision.reasons, [AC3_LABEL_COPIED]);
    assert!(!decision.transcode_audio);
    assert_eq!(
        decision.delivered_audio.action,
        audio::AudioAction::Copy {
            codec: "eac3".to_owned(),
            channels: 8
        }
    );
}

/// The same essence under its own entry, and a row that cannot say which
/// entry it has, keep the direct play they had.
#[test]
fn a_correct_or_unknown_audio_sample_entry_still_direct_plays() {
    for entry in [Some("ec-3"), None] {
        let decision = decide(
            &ddp71_mp4(entry),
            &passthrough_tv(),
            &RenderCaps::proven(true),
        );
        assert_eq!(
            decision.method,
            PlaybackMethod::DirectPlay,
            "{entry:?}: {:?}",
            decision.reasons
        );
        assert!(decision.reasons.is_empty(), "{entry:?}");
    }
    // An AC-3 track under an AC-3 entry is what the label says.
    let mut ac3 = with_audio(file("mp4", "hevc", "ac3"), 6, Some(48_000));
    ac3.audio_streams[0].sample_entry = Some("ac-3".into());
    let decision = decide(&ac3, &passthrough_tv(), &RenderCaps::proven(true));
    assert_eq!(decision.method, PlaybackMethod::DirectPlay);
}

/// No client reads a mislabelled entry, so none is exempt: not a profile that
/// takes everything, and not a client that decodes E-AC-3 itself.
#[test]
fn a_mislabelled_audio_entry_is_not_a_client_capability() {
    let decoder = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into(), "eac3".into()],
        None,
        true,
        false,
    );
    for profile in [profile("directplay-any").expect("built in"), &decoder] {
        let decision = decide(&ddp71_mp4(Some("ac-3")), profile, &RenderCaps::proven(true));
        assert_eq!(
            decision.method,
            PlaybackMethod::Remux,
            "{}: {:?}",
            profile.name,
            decision.reasons
        );
        assert!(
            decision
                .reasons
                .iter()
                .any(|reason| reason.starts_with("audio track is labelled AC-3 in this MP4")),
            "{}: {:?}",
            profile.name,
            decision.reasons
        );
    }
}

/// A client that cannot take E-AC-3 at all was already remuxed with the
/// track converted. The label is still why the file is not sent, but nothing
/// is relabelled: the reason must not claim a copy that does not happen.
#[test]
fn a_mislabelled_entry_whose_audio_is_converted_claims_no_relabel() {
    let aac_only = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    let decision = decide(
        &ddp71_mp4(Some("ac-3")),
        &aac_only,
        &RenderCaps::proven(true),
    );
    assert_eq!(decision.method, PlaybackMethod::Remux);
    assert!(decision.transcode_audio);
    assert_eq!(
        decision.reasons,
        ["audio codec eac3 unsupported", AC3_LABEL_REPLACED]
    );
}

/// Original means no video re-encode, which a copy honours. A forced
/// transcode replaces the picture and says why the file itself was not an
/// option in the delivery's own terms.
#[test]
fn forced_decisions_do_not_direct_play_a_mislabelled_audio_entry() {
    let node = RenderCaps::proven(true);
    let source = ddp71_mp4(Some("ac-3"));
    let original = decide_forced(&source, &passthrough_tv(), Force::Original, &node);
    assert_eq!(original.method, PlaybackMethod::Remux);
    assert_eq!(
        original.reasons,
        [
            "forced original quality (no video transcode)",
            AC3_LABEL_COPIED
        ]
    );
    assert!(!original.transcode_audio);

    let auto = decide_forced(&source, &passthrough_tv(), Force::Auto, &node);
    assert_eq!(auto.method, PlaybackMethod::Remux);

    let transcode = decide_forced(&source, &passthrough_tv(), Force::Transcode, &node);
    assert_eq!(transcode.method, PlaybackMethod::Transcode);
    // The television takes E-AC-3 as it is, so the forced transcode still
    // copies the soundtrack and the copy is what relabels it.
    assert_eq!(
        transcode.delivered_audio.action,
        audio::AudioAction::Copy {
            codec: "eac3".into(),
            channels: 8
        }
    );
    assert_eq!(
        transcode.reasons,
        [
            "forced transcode (manual quality)",
            "audio track is labelled AC-3 in this MP4 but carries E-AC-3; relabelled through \
             copy delivery"
        ]
    );

    // An unlabelled row is as it was under every force.
    let unknown = ddp71_mp4(None);
    assert_eq!(
        decide_forced(&unknown, &passthrough_tv(), Force::Original, &node).method,
        PlaybackMethod::DirectPlay
    );
}

/// The verdict covers the whole file. A direct play hands over every track,
/// and the player may start on, or be switched to, another than the server
/// judged, so one mislabelled track anywhere refuses it. The reason speaks
/// of the judged track only when that is the mislabelled one.
#[test]
fn one_mislabelled_track_refuses_direct_play_whichever_track_is_judged() {
    let mut source = with_audio(file("mp4", "hevc", "aac"), 2, Some(48_000));
    source.audio_streams[0].sample_entry = Some("mp4a".into());
    source.audio_streams.push(AudioStream {
        index: 1,
        codec: "eac3".into(),
        channels: Some(8),
        sample_rate: Some(48_000),
        sample_entry: Some("ac-3".into()),
        ..Default::default()
    });
    let node = RenderCaps::proven(true);
    let container_default = decide(&source, &passthrough_tv(), &node);
    assert_eq!(container_default.method, PlaybackMethod::Remux);
    assert_eq!(
        container_default.reasons,
        [
            "another audio track is labelled AC-3 in this MP4 but carries E-AC-3, so the file is \
          not sent as it is"
        ]
    );
    assert!(!container_default.transcode_audio);
    let original = decide_forced(&source, &passthrough_tv(), Force::Original, &node);
    assert_eq!(original.method, PlaybackMethod::Remux);

    source.audio_streams[0].default = false;
    source.audio_streams[1].default = true;
    let selected = decide(&source, &passthrough_tv(), &node);
    assert_eq!(selected.method, PlaybackMethod::Remux);
    assert_eq!(selected.reasons, [AC3_LABEL_COPIED]);

    // With every label right, or unknown, the file is sent as it is.
    source.audio_streams[1].sample_entry = Some("ec-3".into());
    assert_eq!(
        decide(&source, &passthrough_tv(), &node).method,
        PlaybackMethod::DirectPlay
    );
    source.audio_streams[1].sample_entry = None;
    assert_eq!(
        decide(&source, &passthrough_tv(), &node).method,
        PlaybackMethod::DirectPlay
    );
}

fn constrained_hevc_profile(entries: &[&str]) -> DeviceProfile {
    let mut profile = caps_profile(
        vec!["mp4".into(), "m4v".into(), "mov".into(), "mkv".into()],
        vec!["h264".into(), "hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    profile.progressive_hevc_sample_entries =
        Some(entries.iter().map(|entry| (*entry).to_owned()).collect());
    profile
}

#[test]
fn sdr_hev1_requires_copy_remux() {
    let mut source = file("mp4", "hevc", "aac");
    source.video_codec_tag = Some("hev1".into());
    let decision = decide(
        &source,
        &constrained_hevc_profile(&["hvc1"]),
        &RenderCaps::proven(true),
    );
    assert_eq!(decision.method, PlaybackMethod::Remux);
    assert_eq!(
        decision.reasons,
        [
            "HEVC sample entry hev1 not admitted for progressive playback; normalizing through \
              copy-video delivery"
        ]
    );
    assert!(!decision.transcode_audio);
}

#[test]
fn avatar_p8_hev1_requires_copy_remux() {
    let mut source = file("mp4", "hevc", "aac");
    source.video_codec_tag = Some("hev1".into());
    source.video_profile = Some("Main 10".into());
    source.bit_depth = Some(10);
    source.hdr = Some("dolby_vision".into());
    source.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".into());
    source.dolby_vision = DolbyVisionFacts {
        profile: Some(8),
        bl_compat_id: Some(1),
        rpu_present: Some(true),
        ..DolbyVisionFacts::default()
    };
    let mut profile = constrained_hevc_profile(&["hvc1"]);
    profile.dolby_vision_profiles = vec![8];
    let decision = decide(&source, &profile, &RenderCaps::proven(true));
    assert_eq!(decision.method, PlaybackMethod::Remux);
    assert!(decision.preserve_dolby_vision);
    assert_eq!(decision.delivered_dynamic_range, "dolby_vision");
    assert_eq!(decision.delivered_dolby_vision_profile, Some(8));
    assert!(decision.reasons.iter().any(|reason| {
        reason
            == "HEVC sample entry hev1 not admitted for progressive playback; normalizing through \
                copy-video delivery"
    }));
}

#[test]
fn original_preserves_packaging_reason() {
    let mut source = file("mp4", "hevc", "aac");
    source.video_codec_tag = None;
    let decision = decide_forced(
        &source,
        &constrained_hevc_profile(&["hvc1"]),
        Force::Original,
        &RenderCaps::proven(true),
    );
    assert_eq!(decision.method, PlaybackMethod::Remux);
    assert_eq!(
        decision.reasons,
        [
            "forced original quality (no video transcode)",
            "HEVC sample entry unknown; normalizing for the reported packaging constraint",
        ]
    );
}

#[test]
fn admitted_and_unaffected_sample_entries_keep_existing_routes() {
    let hvc1_profile = constrained_hevc_profile(&["hvc1"]);

    let mut hvc1 = file("mp4", "hevc", "aac");
    hvc1.video_codec_tag = Some("hvc1".into());
    assert_eq!(
        decide(&hvc1, &hvc1_profile, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );

    let mut hev1 = hvc1.clone();
    hev1.video_codec_tag = Some("hev1".into());
    assert_eq!(
        decide(
            &hev1,
            &constrained_hevc_profile(&["hvc1", "hev1"]),
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::DirectPlay
    );

    let h264 = file("mp4", "h264", "aac");
    assert_eq!(
        decide(&h264, &hvc1_profile, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );

    let mut mkv = hvc1;
    mkv.container = Some("mkv".into());
    mkv.video_codec_tag = Some("hev1".into());
    assert_eq!(
        decide(&mkv, &hvc1_profile, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay,
        "the progressive ISO-BMFF constraint does not govern MKV"
    );
}

#[test]
fn packaging_reason_does_not_claim_copy_delivery_for_a_transcode() {
    let mut source = file("mp4", "hevc", "aac");
    source.video_codec_tag = Some("hev1".into());
    source.height = Some(2160);
    let mut profile = constrained_hevc_profile(&["hvc1"]);
    profile.max_height = Some(1080);
    let decision = decide(&source, &profile, &RenderCaps::proven(true));
    assert_eq!(decision.method, PlaybackMethod::Transcode);
    assert!(decision
        .reasons
        .iter()
        .all(|reason| !reason.contains("copy-video delivery")));
    assert!(decision
        .reasons
        .iter()
        .any(|reason| reason == "resolution above device maximum"));
}

#[test]
fn hls_hevc_claim_is_independent_exact_and_bounded() {
    let legacy: DeviceCaps = serde_json::from_value(serde_json::json!({
        "v": 2, "progressive_hevc_sample_entries": ["hvc1"]
    }))
    .expect("legacy progressive capability");
    assert!(legacy.hls_hevc_sample_entries.is_none());
    for entries in [vec![], vec!["hvc1"], vec!["hev1"], vec!["hvc1", "hev1"]] {
        let caps = DeviceCaps {
            hls_hevc_sample_entries: Some(entries.into_iter().map(str::to_owned).collect()),
            ..DeviceCaps::default()
        };
        assert!(caps.validate_hls_hevc_sample_entries().is_ok());
    }
    for entries in [
        vec!["HVC1"],
        vec!["dvh1"],
        vec!["hvc1", "hvc1"],
        vec!["hvc1", "hev1", "avc1"],
    ] {
        let caps = DeviceCaps {
            hls_hevc_sample_entries: Some(entries.into_iter().map(str::to_owned).collect()),
            ..DeviceCaps::default()
        };
        assert!(caps.validate_progressive_hevc_sample_entries().is_err());
    }
    assert!(DeviceCaps::from_legacy_query(&LegacyCaps::default())
        .hls_hevc_sample_entries
        .is_none());
}

#[test]
fn progressive_hevc_sample_entry_validation_is_exact_and_bounded() {
    for entries in [vec![], vec!["hvc1"], vec!["hvc1", "hev1", "dvh1", "dvhe"]] {
        let caps = DeviceCaps {
            progressive_hevc_sample_entries: Some(entries.into_iter().map(str::to_owned).collect()),
            ..DeviceCaps::default()
        };
        assert!(caps.validate_progressive_hevc_sample_entries().is_ok());
    }
    for entries in [
        vec!["HVC1"],
        vec![" hvc1"],
        vec!["hvc1", "hvc1"],
        vec!["hvc1", "hev1", "dvh1", "dvhe", "avc1"],
    ] {
        let caps = DeviceCaps {
            progressive_hevc_sample_entries: Some(entries.into_iter().map(str::to_owned).collect()),
            ..DeviceCaps::default()
        };
        assert!(caps.validate_progressive_hevc_sample_entries().is_err());
    }
}

#[test]
fn automatic_routing_matrix_covers_every_compatibility_dimension() {
    let baseline = file("mp4", "h264", "aac");
    assert_eq!(
        decide(&baseline, default_profile(), &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );

    let mut wrong_container = baseline.clone();
    wrong_container.container = Some("mkv".into());
    assert_eq!(
        decide(
            &wrong_container,
            default_profile(),
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::Remux
    );

    let mut wrong_audio = baseline.clone();
    wrong_audio.audio_streams[0].codec = "dts".into();
    let audio = decide(&wrong_audio, default_profile(), &RenderCaps::proven(true));
    assert_eq!(audio.method, PlaybackMethod::Remux);
    assert!(audio.transcode_audio);

    let mut corrected_sync = baseline.clone();
    corrected_sync.audio_offset_ms = 125;
    assert_eq!(
        decide(
            &corrected_sync,
            default_profile(),
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::Remux
    );

    let mut wrong_video = baseline.clone();
    wrong_video.video_codec = Some("mpeg2video".into());
    assert_eq!(
        decide(&wrong_video, default_profile(), &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    );

    let mut capped = default_profile().clone();
    capped.max_height = Some(720);
    assert_eq!(
        decide(&baseline, &capped, &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    );

    capped.max_height = None;
    capped.max_bitrate = Some(4_000_000);
    assert_eq!(
        decide(&baseline, &capped, &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    );

    let mut hdr = baseline.clone();
    hdr.hdr = Some("hdr10".into());
    assert_eq!(
        decide(&hdr, default_profile(), &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    );

    let mut unprobed_container = baseline;
    unprobed_container.container = None;
    assert_eq!(
        decide(
            &unprobed_container,
            default_profile(),
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::Remux,
        "unknown compatibility is not permission to hand over the raw container"
    );
}

#[test]
fn manual_quality_matrix_pins_auto_original_and_every_rung() {
    assert_eq!(Force::parse("auto"), Force::Auto);
    assert_eq!(Force::parse("original"), Force::Original);
    assert_eq!(Force::parse("transcode"), Force::Transcode);
    assert_eq!(Force::parse("future-value"), Force::Auto);

    let unsupported_video = file("mp4", "hevc", "aac");
    assert_eq!(
        decide_forced(
            &unsupported_video,
            default_profile(),
            Force::Auto,
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::Transcode
    );
    assert_eq!(
            decide_forced(
                &unsupported_video,
                default_profile(),
                Force::Original,
                &RenderCaps::proven(true)
            )
            .method,
            PlaybackMethod::DirectPlay,
            "Original keeps the source bytes when its container and audio are usable; the client owns the rescue"
        );

    let incompatible_envelope = file("mkv", "hevc", "dts");
    let original = decide_forced(
        &incompatible_envelope,
        default_profile(),
        Force::Original,
        &RenderCaps::proven(true),
    );
    assert_eq!(original.method, PlaybackMethod::Remux);
    assert!(original.transcode_audio);

    let direct = file("mp4", "h264", "aac");
    assert_eq!(
        decide_forced(
            &direct,
            default_profile(),
            Force::Transcode,
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::Transcode
    );
}

/// The Chrome-refuses-Dolby-Vision failure, as a decision. Both films it
/// was found on (a P7 and a P8 disc remux, both "HDR10-compatible") were
/// remuxed to Chrome because the client claimed HDR — and Chrome refused
/// the track outright, so the player's error path re-encoded a 4K remux
/// down to the Auto rung. Safari played the same files untouched.
#[test]
fn dolby_vision_is_not_handed_to_a_browser_that_cannot_decode_it() {
    let mut dv = file("mkv", "hevc", "aac");
    dv.hdr = Some("dolby_vision".to_owned());
    dv.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    // A client that takes this source's Dolby Vision names the profile it
    // takes. The blanket flag is a claim about the format and does not
    // cover dual-layer — see `decodes_dolby_vision_as_copied` — so a
    // fixture that set only the flag would be testing that rule rather
    // than the one this test is about.
    let hdr_client = |dolby: bool| {
        let mut profile = caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into(), "h264".into()],
            vec!["aac".into()],
            None,
            true,
            dolby,
        );
        if dolby {
            profile.dolby_vision_profiles = vec![7];
        }
        profile
    };

    // Safari: decodes DV, so nothing changes — the file direct-plays.
    let safari = hdr_client(true);
    assert_eq!(
        decide(&dv, &safari, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay,
        "a client that decodes Dolby Vision is handed it untouched"
    );
    assert!(decide(&dv, &safari, &RenderCaps::proven(true)).preserve_dolby_vision);

    // Chrome, on a server that can strip: a remux, not a re-encode. The
    // base layer is kept, so the viewer still gets the source's pixels —
    // but it takes ffmpeg, so the raw file may not be handed over.
    let chrome = hdr_client(false);
    let stripped = decide(&dv, &chrome, &RenderCaps::proven(true));
    assert_eq!(stripped.method, PlaybackMethod::Remux);
    assert!(
        stripped.reasons.iter().any(|r| r.contains("Dolby Vision")),
        "and it says so: {:?}",
        stripped.reasons
    );
    assert!(!stripped.preserve_dolby_vision);

    // Chrome, on a server that cannot strip (ffmpeg < 7.1): the only
    // stream this browser will play is a re-encoded one. Deciding that up
    // front is the point — the alternative is what shipped: a remux the
    // browser refuses, then a rescue nobody asked for.
    let reencoded = decide(&dv, &chrome, &RenderCaps::proven(false));
    assert_eq!(reencoded.method, PlaybackMethod::Transcode);
    assert!(
        reencoded.reasons.iter().any(|r| r.contains("7.1")),
        "naming the fix, not just the symptom: {:?}",
        reencoded.reasons
    );

    // An HDR10 file is untouched by any of this — the rule is about the
    // Dolby Vision configuration, not about HDR.
    let mut hdr10 = file("mp4", "hevc", "aac");
    hdr10.hdr = Some("hdr10".to_owned());
    assert_eq!(
        decide(&hdr10, &chrome, &RenderCaps::proven(false)).method,
        PlaybackMethod::DirectPlay
    );
}

/// Dolby Vision found only in the pictures (a verified packet sample, no
/// configuration record) reaches every client as its base layer: a copy
/// carries no signalling, so there is nothing to strip and nothing a DV
/// decoder would act on.
#[test]
fn in_band_only_dolby_vision_is_routed_by_its_base_layer() {
    let mut sampled = file("mkv", "hevc", "aac");
    sampled.hdr = Some("dolby_vision".to_owned());
    sampled.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".to_owned());
    sampled.dolby_vision = DolbyVisionFacts {
        profile: Some(8),
        rpu_present: Some(true),
        in_band_only: true,
        ..DolbyVisionFacts::default()
    };
    let client = |dolby: bool| {
        let mut profile = caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into(), "h264".into()],
            vec!["aac".into()],
            None,
            true,
            dolby,
        );
        if dolby {
            profile.dolby_vision_profiles = vec![8];
        }
        profile
    };
    assert!(dolby_vision_in_band_only(&sampled));

    // Without Dolby Vision: the HDR10 base direct-plays, as it did before the
    // scanner could see the RPUs. No strip remux for a record that is absent.
    let chrome = decide(&sampled, &client(false), &RenderCaps::proven(true));
    assert_eq!(chrome.method, PlaybackMethod::DirectPlay);
    assert!(!chrome.preserve_dolby_vision);

    // With Dolby Vision: the copy is not claimed as Dolby Vision, because it
    // hands the decoder no configuration to act on.
    let safari = client(true);
    assert!(!safari.decodes_dolby_vision_as_copied(&sampled));
    let safari = decide(&sampled, &safari, &RenderCaps::proven(true));
    assert_eq!(safari.method, PlaybackMethod::DirectPlay);
    assert!(!safari.preserve_dolby_vision);

    // A client that normalizes Dolby Vision through a copy remux (Apple)
    // has nothing to normalize: the HDR10 base direct-plays.
    let mut apple = client(true);
    apple.remux_dolby_vision = true;
    let apple = decide(&sampled, &apple, &RenderCaps::proven(true));
    assert_eq!(
        apple.method,
        PlaybackMethod::DirectPlay,
        "{:?}",
        apple.reasons
    );
    // And the base layer's own HDR still has to be presentable: a DV client
    // whose display never proved HDR is not excused by a claim it cannot use.
    let mut unproven = client(true);
    unproven.supports_hdr = false;
    assert!(
        !evaluate(&sampled, &unproven, &RenderCaps::default())
            .0
            .hdr_ok
    );

    // The same row from a declared record keeps its earlier routing.
    let mut declared = sampled.clone();
    declared.dolby_vision.in_band_only = false;
    declared.dolby_vision.bl_compat_id = Some(1);
    assert!(!dolby_vision_in_band_only(&declared));
    assert!(decide(&declared, &client(true), &RenderCaps::proven(true)).preserve_dolby_vision);
    assert_eq!(
        decide(&declared, &client(false), &RenderCaps::proven(true)).method,
        PlaybackMethod::Remux
    );

    // A sampled Profile 5 has no base any client can watch without its RPUs:
    // it is never handed over as a copy, and it needs the RPU renderer.
    let mut p5 = sampled.clone();
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());
    p5.dolby_vision.profile = Some(5);
    let mut p5_client = client(true);
    p5_client.dolby_vision_profiles = vec![5];
    assert!(!p5_client.decodes_dolby_vision_as_copied(&p5));
    assert!(dolby_vision_needs_rpu_render(&p5));
    let p5_decision = decide(&p5, &p5_client, &RenderCaps::proven(true));
    assert_eq!(p5_decision.method, PlaybackMethod::Transcode);
    assert!(!p5_decision.preserve_dolby_vision);
}

/// A Profile 7 source whose enhancement layer is a track of its own: a plain
/// copy is its HDR10 base, and only a converting copy is Dolby Vision.
#[test]
fn separate_layers_are_dolby_vision_only_through_a_conversion() {
    let mut split = file("mp4", "hevc", "aac");
    split.hdr = Some("dolby_vision".to_owned());
    split.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    split.dolby_vision = DolbyVisionFacts {
        profile: Some(7),
        level: Some(6),
        bl_compat_id: Some(6),
        el_present: Some(true),
        rpu_present: Some(true),
        in_band_only: true,
    };
    assert!(dolby_vision_layers_are_split(&split));
    let client = |profiles: &[u8]| {
        let mut profile = caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into(), "h264".into()],
            vec!["aac".into()],
            None,
            true,
            !profiles.is_empty(),
        );
        profile.dolby_vision_profiles = profiles.to_vec();
        profile
    };
    let converts = RenderCaps {
        dolby_vision_convert: true,
        ..RenderCaps::proven(true)
    };

    let off = RenderCaps {
        dolby_vision_convert: false,
        ..RenderCaps::proven(true)
    };

    // Profile 8 decoders are converted to, and so is a client that lists 7:
    // no copy can hand it the source's own layers.
    for profiles in [&[5, 8][..], &[7, 8]] {
        let client = client(profiles);
        assert!(!client.decodes_dolby_vision_as_copied(&split));
        let decision = decide(&split, &client, &converts);
        assert_eq!(decision.method, PlaybackMethod::Remux, "{profiles:?}");
        assert!(decision.preserve_dolby_vision && decision.convert_dolby_vision);
        // Without the conversion it is the HDR10 film it always was.
        let decision = decide(&split, &client, &off);
        assert_eq!(decision.method, PlaybackMethod::DirectPlay, "{profiles:?}");
        assert!(!decision.preserve_dolby_vision && !decision.convert_dolby_vision);
    }
    let plain = decide(&split, &client(&[]), &converts);
    assert_eq!(plain.method, PlaybackMethod::DirectPlay);
    assert!(!plain.preserve_dolby_vision && !plain.convert_dolby_vision);

    // One interleaved stream still goes to a Profile 7 client as it is.
    split.dolby_vision.in_band_only = false;
    let decision = decide(&split, &client(&[7, 8]), &converts);
    assert!(decision.preserve_dolby_vision && !decision.convert_dolby_vision);
}

/// "I do Dolby Vision" is a claim about the format. Dual-layer needs a
/// claim about the *profile*.
///
/// The two are the same sentence for every single-layer profile, and for a
/// dual-layer one they are the difference between a stream that plays and
/// one that does not: an unconverted copy hands over the source's own
/// configuration record, its RPUs and its type-63 enhancement layer, and no
/// consumer decoder outside Blu-ray hardware takes that. Every client that
/// has ever set the blanket flag meant single-layer.
///
/// Read the wide way, this is how a Profile 7 remux reached Safari and came
/// back `MEDIA_ERR_DECODE` — the server having promised, in the same
/// breath, a conversion the delivery then did not perform.
#[test]
fn a_blanket_dolby_vision_claim_is_not_a_claim_about_dual_layer() {
    let mut p7 = file("mkv", "hevc", "aac");
    p7.hdr = Some("dolby_vision".to_owned());
    p7.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    p7.dolby_vision = DolbyVisionFacts {
        profile: Some(7),
        level: Some(9),
        bl_compat_id: Some(1),
        el_present: Some(true),
        rpu_present: Some(true),
        in_band_only: false,
    };
    let client = |dolby: bool| {
        caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into(), "h264".into()],
            vec!["aac".into()],
            None,
            true,
            dolby,
        )
    };

    // The blanket flag, on a node whose conversion this client's silence
    // does not reach: the base layer is what it gets, and that decodes.
    let blanket = decide(&p7, &client(true), &RenderCaps::proven(true));
    assert_eq!(
        blanket.method,
        PlaybackMethod::Remux,
        "handing over the raw dual-layer file is the failure this closes"
    );
    assert!(
        !blanket.preserve_dolby_vision,
        "and keeping the RPUs in the copy is the same failure one layer down"
    );
    assert_eq!(blanket.delivered_dynamic_range, "hdr10");

    // The blanket flag still excuses the client's HDR bit. Narrowing that
    // too would tone-map this title to SDR, which is strictly worse than
    // the base layer and is the regression the wide `allows_dolby_vision`
    // exists to avoid.
    let mut sdr_bit = client(true);
    sdr_bit.supports_hdr = false;
    let excused = decide(&p7, &sdr_bit, &RenderCaps::proven(true));
    assert_eq!(excused.delivered_dynamic_range, "hdr10");
    assert!(
        !excused
            .reasons
            .iter()
            .any(|reason| reason.contains("tone-mapping to SDR")),
        "{:?}",
        excused.reasons
    );

    // The same client, enumerating the profile. It asked for dual-layer by
    // number, so it gets it — the rule narrows a claim nobody made, not a
    // claim somebody did.
    let mut enumerating = client(false);
    enumerating.dolby_vision_profiles = vec![7];
    let asked_for_it = decide(&p7, &enumerating, &RenderCaps::proven(true));
    assert_eq!(asked_for_it.method, PlaybackMethod::DirectPlay);
    assert!(asked_for_it.preserve_dolby_vision);
    assert!(
        !asked_for_it.convert_dolby_vision,
        "converting for a client that enumerated 7 would discard the layer it \
             asked for"
    );

    // And a client that takes 8 and not 7 still gets the conversion, which
    // is the branch this rule must not have swallowed.
    let mut takes_eight = client(false);
    takes_eight.dolby_vision_profiles = vec![8];
    let converted = decide(
        &p7,
        &takes_eight,
        &RenderCaps {
            dolby_vision_convert: true,
            ..RenderCaps::proven(true)
        },
    );
    assert!(converted.convert_dolby_vision);
    assert!(converted.preserve_dolby_vision);

    // A row whose Dolby Vision columns were never backfilled answers from
    // its label, and answers the same way. It cannot convert either
    // (`file_can_convert_to_p81` needs the numbers), so preserving it would
    // be the undecodable delivery with no conversion behind it.
    let mut label_only = p7.clone();
    label_only.dolby_vision = DolbyVisionFacts::default();
    assert!(
        !decide(&label_only, &client(true), &RenderCaps::proven(true)).preserve_dolby_vision,
        "no columns, no conversion — and therefore no preservation either"
    );

    // Single-layer is untouched: the blanket flag means what it always
    // meant for it. Profile 5 in particular has no compatible base to fall
    // back to, so getting this wrong would tone-map rather than strip.
    for (label, profile, compat) in [
        ("Dolby Vision · Profile 8.1 (HDR10-compatible)", 8, Some(1)),
        ("Dolby Vision · Profile 5", 5, None),
    ] {
        let mut single = p7.clone();
        single.hdr_format = Some(label.to_owned());
        single.dolby_vision = DolbyVisionFacts {
            profile: Some(profile),
            level: Some(9),
            bl_compat_id: compat,
            // The flag a muxer writes over a stream that has no
            // enhancement layer. The profile is the answer, not this.
            el_present: Some(true),
            rpu_present: Some(true),
            in_band_only: false,
        };
        let decided = decide(&single, &client(true), &RenderCaps::proven(true));
        assert_eq!(decided.method, PlaybackMethod::DirectPlay, "{label}");
        assert!(decided.preserve_dolby_vision, "{label}");
    }

    // With no profile at all, the flag is the only witness there is, and
    // the conservative reading is the right one.
    let mut nameless = p7.clone();
    nameless.hdr_format = Some("Dolby Vision".to_owned());
    nameless.dolby_vision = DolbyVisionFacts {
        el_present: Some(true),
        ..DolbyVisionFacts::default()
    };
    assert!(dolby_vision_is_dual_layer(&nameless));
    assert!(!decide(&nameless, &client(true), &RenderCaps::proven(true)).preserve_dolby_vision);
}

/// Original means "no video re-encode", and a DV strip honours that — the
/// base layer is copied. But it still cannot be direct play, because the
/// raw file is what the browser refuses.
#[test]
fn forced_original_strips_dolby_vision_rather_than_handing_over_the_raw_file() {
    let mut dv = file("mp4", "hevc", "aac"); // container+audio both fine
    dv.hdr = Some("dolby_vision".to_owned());
    dv.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    let chrome = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    let d = decide_forced(&dv, &chrome, Force::Original, &RenderCaps::proven(true));
    assert_eq!(
        d.method,
        PlaybackMethod::Remux,
        "direct play would hand over the DV track the browser refuses"
    );
    assert!(
        !d.transcode_audio,
        "and the audio it can already play is copied"
    );

    // Names the profile, for the reason in
    // `dolby_vision_is_not_handed_to_a_browser_that_cannot_decode_it`.
    let mut safari = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        true,
    );
    safari.dolby_vision_profiles = vec![7];
    assert_eq!(
        decide_forced(&dv, &safari, Force::Original, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );
}

/// The whole point of M5, at the decision layer.
///
/// A Chrome-shaped client — HEVC Main10 decoder, HDR display, no Dolby
/// Vision at any profile — handed a Profile 5 file used to be laddered
/// down to an SDR H.264 transcode, because the only re-encode grade that
/// existed was SDR. With `hdr10t=1` it gets the HEVC Main10 PQ rung
/// instead, and the badge says so.
#[test]
fn a_main10_pq_client_gets_the_hdr10_rung_for_a_profile5_source() {
    let mut p5 = file("mkv", "hevc", "aac");
    p5.hdr = Some("dolby_vision".to_owned());
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());

    let mut chrome = caps_profile(
        vec!["mp4".into(), "webm".into()],
        vec!["h264".into(), "hevc".into()],
        vec!["aac".into()],
        Some(2160),
        true,
        false,
    );
    chrome.supports_hdr10_transcode = true;

    let hdr10 = decide(&p5, &chrome, &RenderCaps::proven(true));
    assert_eq!(hdr10.method, PlaybackMethod::Transcode);
    assert!(!hdr10.preserve_dolby_vision);
    assert_eq!(hdr10.transcode_grade, OutputGrade::Hdr10);
    assert_eq!(hdr10.delivered_dynamic_range, "hdr10");
    assert!(
        hdr10
            .reasons
            .iter()
            .any(|reason| reason.contains("Main10 PQ")),
        "the grade change has to be explainable: {:?}",
        hdr10.reasons
    );
    // The static-metadata gap is disclosed, not hidden: a real Profile 5
    // source carries no MDCV/CLL to inherit.
    assert!(
        hdr10.reasons.iter().any(|reason| reason.contains("static")),
        "{:?}",
        hdr10.reasons
    );

    // The same client, same file, without the proof: today's path,
    // unchanged in every field.
    let mut unproven = chrome.clone();
    unproven.supports_hdr10_transcode = false;
    let sdr = decide(&p5, &unproven, &RenderCaps::proven(true));
    assert_eq!(sdr.method, PlaybackMethod::Transcode);
    assert_eq!(sdr.transcode_grade, OutputGrade::Sdr);
    assert_eq!(sdr.delivered_dynamic_range, "sdr");
    assert!(
        !sdr.reasons
            .iter()
            .any(|reason| reason.contains("re-encoding to HEVC Main10 PQ")),
        "{:?}",
        sdr.reasons
    );
    assert!(
        sdr.reasons
            .iter()
            .any(|reason| reason.contains("this client did not prove")),
        "the refusal names the client that refused: {:?}",
        sdr.reasons
    );
    // …and nothing else about the verdict moved.
    assert!(!sdr.preserve_dolby_vision);
    assert!(!sdr.transcode_audio);
    assert_eq!(sdr.container, "mp4");

    // A client that decodes the source's Dolby Vision still gets Dolby
    // Vision. The HDR10 rung is a consolation prize, never a downgrade of
    // a client that never needed one — and `hdr10t=1` must not become a
    // reason to stop preserving.
    let mut safari = chrome.clone();
    safari.dolby_vision_profiles = vec![5, 8];
    let preserved = decide(&p5, &safari, &RenderCaps::proven(true));
    assert!(preserved.preserve_dolby_vision);
    assert_eq!(preserved.delivered_dynamic_range, "dolby_vision");
    assert_eq!(preserved.transcode_grade, OutputGrade::Sdr);
    assert_ne!(preserved.method, PlaybackMethod::Transcode);
}

/// The columns answer, and the label is only the fallback.
///
/// Reading a profile number back out of a display string is exactly as
/// fragile as it sounds. The case that mattered: a scan that saw the codec
/// tag but no configuration record wrote the bare string "Dolby Vision",
/// which parses to no profile at all — so the file was unclaimable by
/// every client, forever, however good its actual record was.
#[test]
fn dolby_vision_facts_come_from_the_columns_before_the_label() {
    let mut file = file("mkv", "hevc", "aac");
    file.hdr = Some("dolby_vision".to_owned());

    // A row the backfill has not reached: the label is all there is.
    file.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".to_owned());
    assert_eq!(dolby_vision_profile(&file), Some(8));
    assert!(has_compatible_dv_base(&file));

    // The same row with columns: they win, and they can say things the
    // label cannot spell.
    file.dolby_vision = DolbyVisionFacts {
        profile: Some(7),
        level: Some(6),
        bl_compat_id: Some(6),
        el_present: Some(true),
        rpu_present: Some(true),
        in_band_only: false,
    };
    assert_eq!(dolby_vision_profile(&file), Some(7));
    assert!(has_compatible_dv_base(&file));

    // A file whose label says nothing at all is still claimable once its
    // columns are filled in — this is the state the backfill exists for.
    file.hdr_format = Some("Dolby Vision".to_owned());
    assert_eq!(dolby_vision_profile(&file), Some(7));
    assert!(
        has_compatible_dv_base(&file),
        "the compatibility id is a fact the bare label never carried"
    );

    // A compatibility id of 0 is a real answer, not a missing one: a
    // Profile 5 has no base a non-DV client can watch, whatever a stale
    // label claims.
    file.dolby_vision = DolbyVisionFacts {
        profile: Some(5),
        bl_compat_id: Some(0),
        rpu_present: Some(true),
        el_present: Some(false),
        ..DolbyVisionFacts::default()
    };
    file.hdr_format = Some("Dolby Vision · Profile 5 (HDR10-compatible)".to_owned());
    assert!(
        !has_compatible_dv_base(&file),
        "the column overrules a label that disagrees with it"
    );
    assert!(dolby_vision_needs_rpu_render(&file));

    // And the decision that hangs off it: a client listing profile 7 can
    // claim a file whose label never named one.
    let mut chrome = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    chrome.dolby_vision_profiles = vec![7];
    file.dolby_vision = DolbyVisionFacts {
        profile: Some(7),
        bl_compat_id: Some(6),
        ..DolbyVisionFacts::default()
    };
    file.hdr_format = Some("Dolby Vision".to_owned());
    assert!(
        decide(&file, &chrome, &RenderCaps::proven(true)).preserve_dolby_vision,
        "an unlabelled Profile 7 was unclaimable by every client before M2"
    );
}

/// The whole negotiation, one row per (source, client, node) triple.
///
/// The point of the matrix rather than a handful of cases: the rule is
/// "the highest grade all three admit", and a rule with three inputs has
/// exactly one way to be tested — every combination that can occur, with
/// the answer written down beside it.
#[test]
fn the_grade_is_the_highest_all_three_parties_admit() {
    let hdr_client = || {
        let mut client = caps_profile(
            vec!["mp4".into()],
            vec!["h264".into(), "hevc".into()],
            vec!["aac".into()],
            None,
            true,
            false,
        );
        client.supports_hdr10_transcode = true;
        client
    };
    let source = |hdr: Option<&str>, label: Option<&str>| {
        let mut file = file("mkv", "hevc", "aac");
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = label.map(str::to_owned);
        file
    };
    let p8 = || {
        source(
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 8 (HDR10-compatible)"),
        )
    };
    let p5 = || source(Some("dolby_vision"), Some("Dolby Vision · Profile 5"));

    let everything = RenderCaps::proven(true);
    let no_plain = RenderCaps {
        dv_strippable: true,
        dolby_vision_p5_render: true,
        hdr10_passthrough: false,
        hdr10_max_height: HDR10_MAX_MEASURED_HEIGHT,
        hdr10_burn: false,
        dolby_vision_convert: false,
        video_codec_tags_recorded: false,
    };
    let no_rpu = RenderCaps {
        dv_strippable: true,
        dolby_vision_p5_render: false,
        hdr10_passthrough: true,
        hdr10_max_height: HDR10_MAX_MEASURED_HEIGHT,
        hdr10_burn: false,
        dolby_vision_convert: false,
        video_codec_tags_recorded: false,
    };
    let nothing = RenderCaps::strip_only(true);

    // (source, node, expected grade, a fragment of the expected reason)
    let cases: [(MediaFile, RenderCaps, OutputGrade, &str); 10] = [
        // An SDR source has no grade to lose and says nothing about it.
        (source(None, None), everything, OutputGrade::Sdr, ""),
        // Plain PQ, by the plain route.
        (
            source(Some("hdr10"), None),
            everything,
            OutputGrade::Hdr10,
            "HDR kept",
        ),
        (
            source(Some("hdr10plus"), None),
            everything,
            OutputGrade::Hdr10,
            "HDR kept",
        ),
        (
            source(Some("hdr10"), None),
            no_plain,
            OutputGrade::Sdr,
            "this node",
        ),
        // The Dolby route and the plain route are proved separately, and
        // each source takes only its own: a node that proved the RPU
        // renderer and not the plain encode still tone-maps plain HDR10.
        (p5(), everything, OutputGrade::Hdr10, "HDR kept"),
        (p5(), no_rpu, OutputGrade::Sdr, "this node"),
        (p5(), nothing, OutputGrade::Sdr, "this node"),
        // A Dolby Vision base layer that is HDR10-compatible decodes to
        // ordinary PQ frames, so it is the PLAIN route, not the RPU one.
        (p8(), no_rpu, OutputGrade::Hdr10, "HDR kept"),
        (p8(), no_plain, OutputGrade::Sdr, "this node"),
        // HLG has no grade that spells it. Refused on every node.
        (
            source(Some("hlg"), None),
            everything,
            OutputGrade::Sdr,
            "HLG has no HDR encode rung",
        ),
    ];
    for (file, node, expected, reason) in cases {
        let (grade, why) = target_grade(&file, &hdr_client(), &node);
        assert_eq!(
            grade, expected,
            "{:?} / {:?} on {node:?}",
            file.hdr, file.hdr_format
        );
        assert!(
            why.contains(reason),
            "{:?} / {:?}: reason {why:?} does not name {reason:?}",
            file.hdr,
            file.hdr_format
        );
    }

    // The client is the third party, and it refuses independently of the
    // other two. Both of its bits are required: `supports_hdr` is "this
    // display shows HDR at all", `supports_hdr10_transcode` is "this
    // decoder takes Main10 PQ", and either one absent means not proven.
    let mut no_pq = hdr_client();
    no_pq.supports_hdr10_transcode = false;
    let (grade, why) = target_grade(&source(Some("hdr10"), None), &no_pq, &everything);
    assert_eq!(grade, OutputGrade::Sdr);
    assert!(why.contains("this client did not prove"), "{why}");

    // An SDR display is refused too, but silently: `evaluate` has already
    // pushed "HDR (…) presentation was not proven by this client", which
    // names the bit that actually refused. A second line here would put
    // two entries in the badge for one refusal and blame the Main10
    // decoder for a decision the display made.
    let mut sdr_display = hdr_client();
    sdr_display.supports_hdr = false;
    let (grade, why) = target_grade(&source(Some("hdr10"), None), &sdr_display, &everything);
    assert_eq!(grade, OutputGrade::Sdr);
    assert_eq!(why, "");
    let plan = decide(&source(Some("hdr10"), None), &sdr_display, &everything);
    assert_eq!(
        plan.reasons
            .iter()
            .filter(|reason| reason.contains("tone-map"))
            .count(),
        1,
        "one refusal, one line: {:?}",
        plan.reasons
    );

    // A client that cannot decode HEVC is refused whatever it proved about
    // PQ: the rung emits HEVC Main10 and nothing else.
    let mut no_hevc = hdr_client();
    no_hevc.video_codecs = vec!["h264".into()];
    let (grade, why) = target_grade(&source(Some("hdr10"), None), &no_hevc, &everything);
    assert_eq!(grade, OutputGrade::Sdr);
    assert!(why.contains("does not decode HEVC"), "{why}");
}

/// The grade classification and the renderer choice read the same
/// function, so the badge and the bytes cannot disagree about which graph
/// ran.
///
/// The two graphs are not interchangeable in either direction, and both
/// mistakes are silent. The Dolby graph applies an RPU and, handed plain
/// PQ frames, emits crushed shadows and clipping above roughly 70% at exit
/// 0. The plain graph copies pixel values and would put a Profile 5 base
/// layer — which is not an HDR10 grade in any sense — on the wire tagged
/// as one.
#[test]
fn every_hdr_source_names_exactly_one_renderer() {
    let cases = [
        (None, None, None),
        (Some("hdr10"), None, Some(HdrRoute::Passthrough)),
        (Some("hdr10plus"), None, Some(HdrRoute::Passthrough)),
        (Some("hlg"), None, None),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 5"),
            Some(HdrRoute::DolbyVisionRpu),
        ),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 8 (HDR10-compatible)"),
            Some(HdrRoute::Passthrough),
        ),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 7 (HDR10-compatible)"),
            Some(HdrRoute::Passthrough),
        ),
        // An HLG-compatible base is still HLG, and there is no HLG rung.
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 7 (HLG-compatible)"),
            None,
        ),
        // No compatible base and no RPU this server can read.
        (Some("dolby_vision"), Some("Dolby Vision · Profile 7"), None),
        (Some("dolby_vision"), Some("Dolby Vision · Profile 4"), None),
        (Some("dolby_vision"), Some("Dolby Vision"), None),
        (Some("dolby_vision"), None, None),
    ];
    for (hdr, label, expected) in cases {
        let mut file = file("mkv", "hevc", "aac");
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = label.map(str::to_owned);
        assert_eq!(hdr_route(&file), expected, "{hdr:?} / {label:?}");
        // And the one route that exists agrees with the RPU predicate the
        // daemon's renderer choice is pinned to.
        assert_eq!(
            hdr_route(&file) == Some(HdrRoute::DolbyVisionRpu),
            dolby_vision_needs_rpu_render(&file),
            "{hdr:?} / {label:?}"
        );
    }
}

fn four_k_hevc() -> MediaFile {
    let mut file = file("mp4", "hevc", "aac");
    file.video_profile = Some("Main 10".into());
    file.width = Some(3840);
    file.height = Some(2160);
    file.bit_depth = Some(10);
    file.bitrate = Some(50_000_000);
    file
}

fn learned(file: &MediaFile, age_ms: i64) -> caps::LearnedLimit {
    caps::LearnedLimit {
        identity: caps::decode_limit_identity(file),
        label: "4K HEVC Main 10".to_owned(),
        lost: 41,
        secs: 60,
        rate: 41.0,
        at_ms: NOW_MS - age_ms,
    }
}

const NOW_MS: i64 = 1_756_400_000_000;
const DAY_MS: i64 = 24 * 60 * 60 * 1_000;

fn applied(profile: &DeviceProfile, file: &MediaFile, now_ms: i64) -> Decision {
    let mut profile = profile.clone();
    profile.retain_applicable_learned_limits(now_ms);
    decide(file, &profile, &RenderCaps::proven(true))
}

/// A limit the client already applies, applied by the server too.
///
/// The gap this closes: the browser routed every matching title to a
/// forced transcode after one stuttery session and told nobody, so
/// `/decision` kept promising a direct play the client had already
/// decided against — and every reason string shown to that viewer
/// described a delivery that never happened.
#[test]
fn a_learned_client_limit_demotes_the_verdict_in_the_clients_own_words() {
    let file = four_k_hevc();
    let mut profile = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );

    // Without the limit this is an ordinary direct play.
    assert_eq!(
        applied(&profile, &file, NOW_MS).method,
        PlaybackMethod::DirectPlay
    );

    profile.learned_limits = vec![learned(&file, DAY_MS)];
    let after = applied(&profile, &file, NOW_MS);
    assert_eq!(
        after.method,
        PlaybackMethod::Transcode,
        "a decoder that could not keep up with these frames is not helped \
             by the same frames in a different envelope"
    );
    assert!(
        after.reasons.iter().any(|reason| reason
            == "learned client-performance limit for 4K HEVC Main 10: \
                    lost 41 frames in 60s (41/min)"),
        "the reason must be the browser's own sentence: {:?}",
        after.reasons
    );

    // A limit for a different media load does not touch this one. The
    // identity exists because the old codec-and-height key poisoned every
    // 4K HEVC title on the strength of one 90 Mb/s remux.
    let mut other = file.clone();
    other.bitrate = Some(90_000_000);
    assert_eq!(
        applied(&profile, &other, NOW_MS).method,
        PlaybackMethod::DirectPlay,
        "a limit learned at 50 Mb/s must not condemn the 90 Mb/s load"
    );
}

/// The server applies the client's policy, not a stricter one of its own.
///
/// The browser stops *applying* an entry after a week and only stops
/// *keeping* it after a month, so an identity match alone would honour,
/// for twenty-three days, entries the browser had already decided to
/// re-measure. Worse, it would break the re-measurement: the browser only
/// consults its own limits when the server answered `direct_play` or
/// `remux`, so a server that answers `transcode` first is a server that
/// makes the weekly re-test — the fix for limits that were "in practice
/// permanent" — never run again.
///
/// Standing aside at exactly the right moment is therefore not leniency.
/// It is what hands the decision back to the only party that can
/// re-measure it.
#[test]
fn an_expired_limit_hands_the_decision_back_to_the_client_that_can_retest() {
    let file = four_k_hevc();
    let mut profile = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );

    for (age_days, expected, why) in [
        (0, PlaybackMethod::Transcode, "measured moments ago"),
        (6, PlaybackMethod::Transcode, "inside the re-test window"),
        (7, PlaybackMethod::Transcode, "exactly at the boundary"),
        (
            8,
            PlaybackMethod::DirectPlay,
            "past re-test: the browser would re-measure, so the server steps aside",
        ),
        (
            31,
            PlaybackMethod::DirectPlay,
            "past the TTL: the browser has already thrown this away",
        ),
    ] {
        profile.learned_limits = vec![learned(&file, age_days * DAY_MS)];
        assert_eq!(
            applied(&profile, &file, NOW_MS).method,
            expected,
            "{age_days} days old: {why}"
        );
    }

    // A negative age is a clock disagreement, not a very fresh entry, and
    // an entry with no timestamp is not evidence of freshness either.
    for at_ms in [NOW_MS + DAY_MS, 0, -1] {
        profile.learned_limits = vec![caps::LearnedLimit {
            at_ms,
            ..learned(&file, 0)
        }];
        assert_eq!(
            applied(&profile, &file, NOW_MS).method,
            PlaybackMethod::DirectPlay,
            "at_ms {at_ms}"
        );
    }

    // And a server with no clock applies nothing at all.
    profile.learned_limits = vec![learned(&file, 0)];
    assert_eq!(
        applied(&profile, &file, 0).method,
        PlaybackMethod::DirectPlay
    );
}

/// What the demotion costs the picture is part of the sentence.
///
/// The browser appends `HDR10 → SDR` when its own limit is what turns an
/// HDR delivery into an SDR one, and `docs/PLAYBACK.md` promises the
/// Reason row names that consequence. A server that dropped it would put
/// two different explanations of one decision in front of one viewer.
#[test]
fn the_reason_names_the_grade_the_demotion_costs() {
    let mut file = four_k_hevc();
    file.hdr = Some("hdr10".into());
    file.hdr_format = Some("HDR10".into());

    // A client that cannot present PQ: this demotion really does cost the
    // grade, so the browser's consequence clause applies.
    let mut sdr_only = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    sdr_only.learned_limits = vec![learned(&file, DAY_MS)];
    let lost = applied(&sdr_only, &file, NOW_MS);
    assert!(
        lost.reasons
            .iter()
            .any(|reason| reason.ends_with("lost 41 frames in 60s (41/min); HDR10 \u{2192} SDR")),
        "{:?}",
        lost.reasons
    );

    // A client that presents Main10 PQ keeps HDR10 through the transcode,
    // so nothing was lost and the clause must not appear — reporting a
    // grade loss on a rung that is still HDR10 is the same lie in reverse.
    let mut pq = sdr_only.clone();
    pq.supports_hdr10_transcode = true;
    pq.presents = [(
        "hevc".to_owned(),
        [caps::Transfer::Sdr, caps::Transfer::Pq]
            .into_iter()
            .collect(),
    )]
    .into();
    let kept = applied(&pq, &file, NOW_MS);
    assert_eq!(kept.transcode_grade, OutputGrade::Hdr10);
    assert!(
        kept.reasons
            .iter()
            .any(|reason| reason.ends_with("(41/min)")),
        "{:?}",
        kept.reasons
    );
}

#[test]
fn av1_profile_10_does_not_promise_a_metadata_strip_on_a_copy() {
    let mut source = file("mp4", "av1", "aac");
    source.bit_depth = Some(10);
    source.hdr = Some("dolby_vision".into());
    source.dolby_vision = DolbyVisionFacts {
        profile: Some(10),
        bl_compat_id: Some(6),
        rpu_present: Some(true),
        el_present: Some(false),
        ..Default::default()
    };
    let mut client = caps_profile(
        vec!["mp4".into()],
        vec!["av1".into(), "hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    client.dolby_vision_profiles = vec![5, 8];
    let node = RenderCaps::proven(true);
    let fallback = decide(&source, &client, &node);
    assert_eq!(fallback.method, PlaybackMethod::Transcode, "{fallback:?}");
    assert!(!fallback.preserve_dolby_vision);
    assert!(!fallback.convert_dolby_vision);
    assert!(fallback.reasons.iter().any(|r| r.contains("AV1")));

    client.dolby_vision_profiles.push(10);
    let native = decide(&source, &client, &node);
    assert_eq!(native.method, PlaybackMethod::DirectPlay);
    assert!(native.preserve_dolby_vision);
    assert_eq!(native.delivered_dolby_vision_profile, Some(10));
}

/// A planned strip that gets overtaken must not keep describing itself.
///
/// The strip branch says the compatible HDR base was "kept" — true of the
/// remux it plans. A learned limit then turns that remux into a
/// transcode, and the sentence becomes a claim about untouched bytes on a
/// delivery that re-encoded them.
#[test]
fn a_strip_overtaken_by_a_demotion_stops_claiming_the_base_was_kept() {
    let mut file = four_k_hevc();
    file.hdr = Some("dolby_vision".into());
    file.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".into());

    let mut profile = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );

    let stripped = applied(&profile, &file, NOW_MS);
    assert_eq!(stripped.method, PlaybackMethod::Remux);
    assert!(
        stripped
            .reasons
            .iter()
            .any(|reason| reason.ends_with("compatible HDR base kept")),
        "{:?}",
        stripped.reasons
    );

    profile.learned_limits = vec![learned(&file, DAY_MS)];
    let demoted = applied(&profile, &file, NOW_MS);
    assert_eq!(demoted.method, PlaybackMethod::Transcode);
    assert!(
        !demoted
            .reasons
            .iter()
            .any(|reason| reason.contains("HDR base kept")),
        "a re-encode did not keep anything untouched: {:?}",
        demoted.reasons
    );
    assert!(
        demoted
            .reasons
            .iter()
            .any(|reason| reason.contains("re-encoding from the compatible HDR base")),
        "{:?}",
        demoted.reasons
    );
}

/// The reason is reprinted verbatim, so what a client may put in it is
/// bounded before it is ever printed.
///
/// It reaches the badge, the stats overlay, the admin session list and
/// the server log. A newline in a log line is how one line becomes two
/// forged ones, and sixty thousand characters of label is an
/// authenticated caller choosing how much of every `/decision` response
/// it occupies.
#[test]
fn a_hostile_learned_limit_is_bounded_before_it_is_ever_printed() {
    let caps: caps::DeviceCaps = serde_json::from_str(&format!(
        r#"{{"v":2,"video":[{{"codec":"hevc"}}],"audio":[],"containers":[],
                "learned_limits":[{{"identity":"decode-v2:[]","label":{},
                                   "lost":1,"secs":1,"rate":1,"at_ms":1}}]}}"#,
        serde_json::Value::from(format!("x\n2026 WARN forged\r\n{}", "y".repeat(60_000)))
    ))
    .expect("the document still parses");

    let profile = DeviceProfile::from_caps_v2(&caps);
    let label = &profile.learned_limits[0].label;
    assert!(
        !label.chars().any(char::is_control),
        "a control character in a reprinted label forges log lines: {label:?}"
    );
    assert!(label.chars().count() <= 160, "{}", label.chars().count());

    // And the count of entries is bounded too, not just each one.
    let many: Vec<serde_json::Value> = (0..500)
        .map(|n| serde_json::json!({"identity": format!("decode-v2:[{n}]"), "at_ms": 1}))
        .collect();
    let flood: caps::DeviceCaps = serde_json::from_value(serde_json::json!({
        "v": 2, "video": [{"codec": "hevc"}], "audio": [], "containers": [],
        "learned_limits": many,
    }))
    .expect("the document parses");
    assert_eq!(
        DeviceProfile::from_caps_v2(&flood).learned_limits.len(),
        256
    );
}

/// A limit with no identity matches nothing, ever.
///
/// The browser stores these in a map keyed BY the identity, so the
/// obvious client serialization — the map's values — omits it, and
/// `LearnedLimit::identity` is `#[serde(default)]` precisely so that
/// mistake cannot refuse a create. It must therefore also be unable to
/// match: an empty identity that compared equal to anything would demote
/// every title on the server on the strength of one malformed entry.
#[test]
fn a_learned_limit_with_no_identity_can_never_match() {
    let file = four_k_hevc();
    let mut profile = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    profile.learned_limits = vec![caps::LearnedLimit {
        identity: String::new(),
        ..learned(&file, DAY_MS)
    }];
    assert_eq!(
        applied(&profile, &file, NOW_MS).method,
        PlaybackMethod::DirectPlay
    );
}

/// A limit with no label, and one the browser recorded at a zero rate.
///
/// Both are shapes a real `localStorage` entry takes, and neither may
/// produce a sentence with a hole in it — nor a sentence the browser
/// would not have written. `pruneDecodeLimits` deliberately keeps a
/// zero-rate entry, so printing "measured unstable original playback"
/// over it would be the server inventing a wording for a measurement the
/// browser prints in full.
#[test]
fn a_partial_learned_limit_still_produces_a_whole_sentence() {
    let unlabelled = caps::LearnedLimit {
        identity: "decode-v2:[\"hevc\"]".to_owned(),
        label: "   ".to_owned(),
        lost: 41,
        secs: 60,
        rate: 41.0,
        at_ms: NOW_MS,
    };
    assert_eq!(
        unlabelled.reason(None),
        "learned client-performance limit for decode-v2:[\"hevc\"]: \
             lost 41 frames in 60s (41/min)"
    );

    let zero_rate = caps::LearnedLimit {
        label: "HEVC Main 10".to_owned(),
        lost: 0,
        rate: 0.0,
        ..unlabelled.clone()
    };
    assert_eq!(
        zero_rate.reason(None),
        "learned client-performance limit for HEVC Main 10: \
             lost 0 frames in 60s (0/min)",
        "the browser keeps a zero-rate entry and prints it in full"
    );

    let anonymous = caps::LearnedLimit {
        identity: String::new(),
        label: String::new(),
        ..unlabelled
    };
    assert_eq!(
        anonymous.reason(Some("dolby_vision")),
        "learned client-performance limit for this media load: \
             lost 41 frames in 60s (41/min); Dolby Vision \u{2192} SDR",
        "no subject is still not a sentence with a hole in it"
    );
}

/// The document the browser actually sends must deserialize.
///
/// This is the one that shipped broken. `capsDocument` puts the rate on
/// the wire exactly as `lostFrameRate` measured it — one decimal place —
/// and `serde_json` refuses a floating-point literal for an integer field,
/// `4.0` included. The refusal is not scoped to the field: it aborts the
/// whole `DeviceCaps`, and with it the `CreateSession` or decision body
/// carrying it. So one decode rescue recorded in a browser's local storage
/// was enough to make that browser's capabilities unreadable for thirty
/// days.
///
/// It went unseen because `askDecision` catches the 400 and retries as the
/// flat query, so the viewer got a working, quietly less informed answer.
/// A create has no such fallback: once the web client sends its caps
/// there, this is a title that will not play.
#[test]
fn a_learned_limit_survives_the_rate_the_browser_measures() {
    // Verbatim shape from `capsDocument`, fraction and all.
    let document: caps::DeviceCaps = serde_json::from_str(
        r#"{"v":2,"video":[{"codec":"hevc"}],
                "learned_limits":[{"identity":"v1|hevc|main10|2160|b40","label":"4K HEVC Main 10",
                                   "lost":13,"secs":19,"rate":41.1,"at":1788000000000}]}"#,
    )
    .expect("the document the browser sends has to deserialize");
    let limit = &document.learned_limits[0];
    assert!((limit.rate - 41.1).abs() < f64::EPSILON);
    assert_eq!(limit.at_ms, 1_788_000_000_000, "`at` is the web's spelling");
    assert!(
        limit.reason(None).contains("41.1/min"),
        "the fraction the client measured is what gets printed: {}",
        limit.reason(None)
    );

    // A whole number is a float on this wire too — `+(4).toFixed(1)` is
    // `4`, so both spellings reach the server from the same code path.
    let whole: caps::DeviceCaps =
        serde_json::from_str(r#"{"v":2,"audio":["aac"],"learned_limits":[{"rate":4}]}"#)
            .expect("an integer rate is still a rate");
    assert!((whole.learned_limits[0].rate - 4.0).abs() < f64::EPSILON);
}

/// The browser and the server must key a learned limit identically.
///
/// `tests/playback/decode-limit-identity.json` is the contract, and it is
/// generated from the browser's own function. `web-policy.test.js` runs
/// the same rows through `decodeLimitIdentity`, so a change to either
/// spelling fails in both languages at once.
///
/// A divergence here has no symptom. Nothing errors: the server's key
/// simply never matches the browser's, no limit is ever applied, and the
/// viewer keeps stuttering through the exact title they already taught
/// their browser to avoid.
#[test]
fn the_server_keys_a_learned_limit_the_way_the_browser_does() {
    #[derive(serde::Deserialize)]
    struct Source {
        video_codec: Option<String>,
        video_profile: Option<String>,
        width: Option<i64>,
        height: Option<i64>,
        bit_depth: Option<i64>,
        hdr: Option<String>,
        hdr_format: Option<String>,
        bitrate: Option<i64>,
    }
    #[derive(serde::Deserialize)]
    struct Case {
        name: String,
        source: Source,
        identity: String,
    }
    #[derive(serde::Deserialize)]
    struct Fixture {
        cases: Vec<Case>,
    }

    let raw = include_str!("../../../../tests/playback/decode-limit-identity.json");
    let fixture: Fixture = serde_json::from_str(raw).expect("the shared fixture parses");
    assert!(
        fixture.cases.len() >= 10,
        "a fixture this small stops being a contract"
    );

    for case in &fixture.cases {
        let mut media = file("mkv", "hevc", "aac");
        media.video_codec = case.source.video_codec.clone();
        media.video_profile = case.source.video_profile.clone();
        media.width = case.source.width;
        media.height = case.source.height;
        media.bit_depth = case.source.bit_depth;
        media.hdr = case.source.hdr.clone();
        media.hdr_format = case.source.hdr_format.clone();
        media.bitrate = case.source.bitrate;
        assert_eq!(
            caps::decode_limit_identity(&media),
            case.identity,
            "{}",
            case.name
        );
    }

    // The rows are also chosen to prove properties, and a fixture that
    // only regression-pins its own output proves none of them. Each
    // lookup below panics if its row is renamed or dropped, so an
    // assertion cannot end up passing over an empty set — which is
    // exactly what the first version of this test did.
    let by_name = |needle: &str| -> &str {
        fixture
            .cases
            .iter()
            .find(|case| case.name.contains(needle))
            .unwrap_or_else(|| panic!("the fixture has lost its `{needle}` row"))
            .identity
            .as_str()
    };

    // The bucket tolerates jitter inside one 10 Mb/s step and separates
    // the loads either side of it. This is the property that replaced the
    // old `codec@height` key, which condemned every 4K HEVC title on the
    // strength of one 90 Mb/s remux.
    assert_eq!(
        by_name("the 4K Profile 7 remux"),
        by_name("inside one bucket"),
        "one bucket, one key"
    );
    assert_ne!(
        by_name("the 4K Profile 7 remux"),
        by_name("one bucket up"),
        "two buckets, two keys — this is the whole point of the bucket"
    );

    // "Dolby Vision · Profile 7 (HDR10-compatible)" contains both words,
    // and the browser checks Dolby Vision first. Reading them in the
    // other order re-keys the exact label this feature exists for.
    assert!(
        by_name("BOTH dolby vision and hdr10").contains("\"dolby_vision\""),
        "the check order is not a detail: {}",
        by_name("BOTH dolby vision and hdr10")
    );

    // A word boundary, not a substring, and JavaScript's notion of one:
    // `_` is a word character and `中` is not.
    for (row, expected) in [
        ("'advanced' is not DV", "sdr_or_unknown"),
        ("'highlight' is not HLG", "sdr_or_unknown"),
        ("underscores are word characters", "sdr_or_unknown"),
        ("Unicode letter next to the word", "dolby_vision"),
    ] {
        assert!(
            by_name(row).contains(&format!("\"{expected}\"")),
            "{row}: {}",
            by_name(row)
        );
    }

    // Both integer clamps, which exist only because JavaScript cannot
    // represent the values above them.
    assert!(
        by_name("above MAX_SAFE_INTEGER, where JS clamps").contains("9007199254740991,90071992"),
        "{}",
        by_name("above MAX_SAFE_INTEGER, where JS clamps")
    );
    assert!(
        by_name("where the bucket clamps").ends_with(",900719925]"),
        "{}",
        by_name("where the bucket clamps")
    );
}

/// Who gets a converted Profile 7 stream, and who does not.
///
/// The whole value of the conversion is the gap between two client
/// answers: a device that takes Profile 8 but not 7 — which is every
/// consumer Dolby Vision decoder, because dual-layer never shipped
/// outside Blu-ray hardware — gets a Profile 7 title as HDR10 today, and
/// as Dolby Vision after. Every other client is unaffected, and each of
/// those "unaffected" cases is a separate way to get this wrong.
#[test]
fn only_a_client_that_takes_eight_but_not_seven_gets_a_converted_stream() {
    let p7 = || {
        let mut file = file("mkv", "hevc", "aac");
        file.hdr = Some("dolby_vision".to_owned());
        file.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
        // The columns, not only the label: the conversion needs the level
        // and the compatibility id as numbers to build the configuration
        // record its output has to declare.
        file.dolby_vision.profile = Some(7);
        file.dolby_vision.level = Some(6);
        file.dolby_vision.bl_compat_id = Some(1);
        file
    };
    let client = |profiles: Vec<u8>| {
        let mut profile = caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into()],
            vec!["aac".into()],
            None,
            true,
            false,
        );
        profile.dolby_vision_profiles = profiles;
        profile
    };
    let node = RenderCaps::proven(true);

    assert!(
        dolby_vision_converts_to_p81(&p7(), &client(vec![5, 8]), &node),
        "Safari and Apple TV: the case this exists for"
    );

    // A client that enumerates 7 takes the stream as it is. Converting
    // would discard an enhancement layer it asked for.
    assert!(!dolby_vision_converts_to_p81(
        &p7(),
        &client(vec![7, 8]),
        &node
    ));
    // A client that takes neither gets the ordinary strip to HDR10.
    assert!(!dolby_vision_converts_to_p81(&p7(), &client(vec![]), &node));
    assert!(!dolby_vision_converts_to_p81(
        &p7(),
        &client(vec![5]),
        &node
    ));

    // An operator can turn it off, and then nobody gets it.
    assert!(!dolby_vision_converts_to_p81(
        &p7(),
        &client(vec![5, 8]),
        &RenderCaps {
            dolby_vision_convert: false,
            ..node
        }
    ));
}

/// Every source shape that must not be converted, and why each is its own
/// refusal rather than one rule.
#[test]
fn a_source_without_a_profile_7_compatible_base_is_never_converted() {
    let client = {
        let mut profile = caps_profile(
            vec!["mkv".into()],
            vec!["hevc".into()],
            vec!["aac".into()],
            None,
            true,
            false,
        );
        profile.dolby_vision_profiles = vec![5, 8];
        profile
    };
    let node = RenderCaps::proven(true);
    let source = |hdr: Option<&str>, label: Option<&str>| {
        let mut file = file("mkv", "hevc", "aac");
        file.hdr = hdr.map(str::to_owned);
        file.hdr_format = label.map(str::to_owned);
        file
    };

    for (hdr, label, why) in [
        (None, None, "an SDR title has no Dolby Vision to convert"),
        (Some("hdr10"), Some("HDR10"), "neither does plain HDR10"),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 8 (HDR10-compatible)"),
            "a Profile 8 title is already what the conversion produces",
        ),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 5"),
            "Profile 5 has no HDR10-compatible base to keep",
        ),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 7 (HLG-compatible)"),
            "an HLG base is not an HDR10 one, and there is no HLG rung",
        ),
        (
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 7"),
            "no compatible base named at all: nothing to convert to",
        ),
    ] {
        assert!(
            !dolby_vision_converts_to_p81(&source(hdr, label), &client, &node),
            "{why}"
        );
    }

    // A row whose label says Profile 7 over an HDR10 base and whose
    // columns say nothing is NOT converted, even though every other
    // routing question in this module would answer it from that label.
    //
    // The conversion asks something prose cannot answer: its output has to
    // declare a Dolby Vision configuration record, plurx writes that
    // record itself, and building one needs the level and the
    // compatibility id as numbers. Converting on a label alone would route
    // the session to an index that can never be built — a permanent
    // `vod_index_pending` and a fall through to live recovery on every
    // play. Such a row keeps the strip until a rescan fills the columns
    // in, which is a working delivery rather than a broken one.
    assert!(!dolby_vision_converts_to_p81(
        &source(
            Some("dolby_vision"),
            Some("Dolby Vision · Profile 7 (HDR10-compatible)")
        ),
        &client,
        &node
    ));

    // …and with the columns it converts, so the list above is a set of
    // exclusions rather than a function that always says no.
    let mut described = source(
        Some("dolby_vision"),
        Some("Dolby Vision · Profile 7 (HDR10-compatible)"),
    );
    described.dolby_vision.profile = Some(7);
    described.dolby_vision.level = Some(6);
    described.dolby_vision.bl_compat_id = Some(1);
    assert!(dolby_vision_converts_to_p81(&described, &client, &node));

    // A level column missing on its own is enough to stand the conversion
    // down, because the record cannot be built without it.
    let mut levelless = described.clone();
    levelless.dolby_vision.level = None;
    assert!(!dolby_vision_converts_to_p81(&levelless, &client, &node));

    // …and so is a level the record cannot hold. `DolbyVisionRecord::new`
    // refuses 0 and anything past 0x3f because the field is six bits, so a
    // row outside that range routes to a conversion whose index can never
    // be built — the same permanent `vod_index_pending` a label-only row
    // would produce, from a value that merely looks present. Real levels
    // are 1 to 13; the bounds are asserted rather than the realistic range,
    // because the bound that matters is the record's.
    for level in [0i64, 0x40, 255, i64::MAX] {
        let mut out_of_range = described.clone();
        out_of_range.dolby_vision.level = Some(level);
        assert!(
            !dolby_vision_converts_to_p81(&out_of_range, &client, &node),
            "level {level} cannot be written into a Dolby Vision record"
        );
        assert!(
            crate::fmp4::DolbyVisionRecord::new(
                8,
                u8::try_from(level).unwrap_or(0xff),
                false,
                true,
                true,
                1
            )
            .is_err(),
            "…which is the reason: level {level} is refused by the writer"
        );
    }
    for level in [1i64, 6, 13, 0x3f] {
        let mut in_range = described.clone();
        in_range.dolby_vision.level = Some(level);
        assert!(
            dolby_vision_converts_to_p81(&in_range, &client, &node),
            "level {level} is a level the record can hold"
        );
    }
}

/// The decision a converting client actually receives.
///
/// The three flags have to move together or the badge lies: a converted
/// stream preserves Dolby Vision (the RPUs survive the bitstream filter),
/// converts it (they are rewritten in the fragments), and delivers
/// Dolby Vision (which is the whole point — before this, the same client
/// on the same title was handed the HDR10 base).
#[test]
fn a_converting_client_is_told_it_is_getting_dolby_vision() {
    let mut p7 = file("mkv", "hevc", "aac");
    p7.hdr = Some("dolby_vision".into());
    p7.dolby_vision.profile = Some(7);
    p7.dolby_vision.bl_compat_id = Some(1);
    p7.dolby_vision.level = Some(6);

    let client = |profiles: Vec<u8>| {
        let mut profile = caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into()],
            vec!["aac".into()],
            None,
            true,
            false,
        );
        profile.dolby_vision_profiles = profiles;
        profile
    };
    let node = RenderCaps::proven(true);

    // Safari and Apple TV: profile 8, not 7.
    let converted = decide(&p7, &client(vec![5, 8]), &node);
    assert!(converted.convert_dolby_vision);
    assert!(
        converted.preserve_dolby_vision,
        "there is nothing to convert in a stream the filter removed"
    );
    assert_eq!(converted.delivered_dynamic_range, "dolby_vision");
    assert_eq!(
        converted.delivered_dolby_vision_profile,
        Some(8),
        "the badge has to be able to say `DV P7 → DV P8`; the range alone \
             cannot, because a preserved P7 answers `dolby_vision` too"
    );
    assert_eq!(
        converted.method,
        PlaybackMethod::Remux,
        "the picture is copied; only the per-frame metadata is rewritten"
    );
    assert!(
        converted
            .reasons
            .iter()
            .any(|reason| reason.contains("Profile 7 is not supported directly")),
        "{:?}",
        converted.reasons
    );
    // The session can replace the copy conversion with FEL reconstruction.
    // Both automatic and Original decisions must explain compatibility without
    // claiming what the later session did with the picture or enhancement layer.
    let original = decide_forced(&p7, &client(vec![5, 8]), Force::Original, &node);
    assert!(original.convert_dolby_vision);
    for decision in [&converted, &original] {
        let reason = decision
            .reasons
            .iter()
            .find(|reason| reason.contains("Dolby Vision"))
            .expect("the device's Dolby Vision compatibility is explained");
        assert!(reason.contains("Profile 7 is not supported directly"));
        assert!(reason.contains("Profile 8.1 is supported"));
        assert!(!reason.contains("copied untouched"), "{reason}");
        assert!(!reason.contains("is dropped"), "{reason}");
        assert!(!reason.contains("converted to"), "{reason}");
    }

    // A client that decodes Profile 7 takes the stream untouched:
    // converting would discard an enhancement layer it asked for.
    let native = decide(&p7, &client(vec![7, 8]), &node);
    assert!(!native.convert_dolby_vision);
    assert!(native.preserve_dolby_vision);
    assert_eq!(
        native.delivered_dolby_vision_profile,
        Some(7),
        "the same range as the converted answer, and this is what tells \
             them apart"
    );

    // A client that decodes neither still gets the ordinary strip.
    let stripped = decide(&p7, &client(vec![]), &node);
    assert!(!stripped.convert_dolby_vision);
    assert!(!stripped.preserve_dolby_vision);
    assert_eq!(stripped.delivered_dynamic_range, "hdr10");
    assert_eq!(
        stripped.delivered_dolby_vision_profile, None,
        "a stripped stream carries no Dolby Vision to name"
    );

    // And an operator can turn it off, which puts that client back on the
    // strip rather than on a refusal.
    let off = decide(
        &p7,
        &client(vec![5, 8]),
        &RenderCaps {
            dolby_vision_convert: false,
            ..node
        },
    );
    assert!(!off.convert_dolby_vision);
    assert_eq!(off.delivered_dynamic_range, "hdr10");
    assert_eq!(off.delivered_dolby_vision_profile, None);
}

/// A verdict that re-encodes the picture converts nothing.
///
/// The conversion lives inside a copy pipe. Once the video is being
/// re-encoded there is no copy left for it to sit in, and a decision still
/// claiming it would put a Dolby Vision badge on a transcode.
#[test]
fn a_transcode_never_claims_to_convert() {
    let mut p7 = file("mkv", "hevc", "aac");
    p7.hdr = Some("dolby_vision".into());
    p7.dolby_vision.profile = Some(7);
    p7.dolby_vision.bl_compat_id = Some(1);
    p7.dolby_vision.level = Some(6);
    p7.height = Some(2160);

    // A client that takes profile 8 but caps height below the source:
    // the height check forces a transcode, and the conversion falls away
    // with it.
    let mut profile = caps_profile(
        vec!["mkv".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        Some(1080),
        true,
        false,
    );
    profile.dolby_vision_profiles = vec![5, 8];
    let decision = decide(&p7, &profile, &RenderCaps::proven(true));

    assert_eq!(decision.method, PlaybackMethod::Transcode);
    assert!(!decision.convert_dolby_vision);
    assert!(!decision.preserve_dolby_vision);
    assert_ne!(decision.delivered_dynamic_range, "dolby_vision");
    for reason in &decision.reasons {
        assert!(!reason.contains("converted to Profile 8.1"), "{reason}");
        assert!(!reason.contains("copied untouched"), "{reason}");
        assert!(!reason.contains("enhancement layer, which"), "{reason}");
    }
}

/// The same exclusions, decided from the stored columns rather than the
/// label — which is the branch that actually runs.
///
/// M2 populates `dv_profile` and `bl_compat_id` from the container, and
/// both `dolby_vision_profile` and `has_hdr10_dv_base` prefer them; the
/// label parse is the fallback for rows scanned before those columns
/// existed. A suite that only sets label strings therefore leaves the
/// production path uncovered — widening the compatibility set from `1 | 6`
/// to `1 | 4 | 6`, which would convert an HLG-based Profile 7 into an
/// HDR10-labelled 8.1 and get every frame's transfer function wrong,
/// passes every label-only test there is.
#[test]
fn the_conversion_reads_the_stored_columns_not_only_the_label() {
    let client = {
        let mut profile = caps_profile(
            vec!["mkv".into()],
            vec!["hevc".into()],
            vec!["aac".into()],
            None,
            true,
            false,
        );
        profile.dolby_vision_profiles = vec![5, 8];
        profile
    };
    let node = RenderCaps::proven(true);

    // No label at all, so nothing but the columns can answer.
    let source = |dv_profile: i64, compat: i64| {
        let mut file = file("mkv", "hevc", "aac");
        file.hdr = Some("dolby_vision".into());
        file.hdr_format = None;
        file.dolby_vision.profile = Some(dv_profile);
        file.dolby_vision.bl_compat_id = Some(compat);
        file.dolby_vision.level = Some(6);
        file
    };

    // 1 and 6 are the two ids that mean an HDR10 base layer, and an HDR10
    // base layer is what 8.1 is defined as. Both convert.
    for compat in [1, 6] {
        assert!(
            dolby_vision_converts_to_p81(&source(7, compat), &client, &node),
            "compatibility id {compat} is an HDR10 base"
        );
    }

    // Everything else is a different base, and plurx has a rung for none
    // of them: 4 is HLG (whose target would be 8.4), 2 is SDR, 0 is a base
    // no client can watch on its own.
    for (compat, what) in [(4, "HLG"), (2, "SDR"), (0, "none")] {
        assert!(
            !dolby_vision_converts_to_p81(&source(7, compat), &client, &node),
            "a {what} base is not the HDR10 one profile 8.1 promises"
        );
    }

    // And the profile column gates it exactly as the label did.
    assert!(!dolby_vision_converts_to_p81(&source(5, 1), &client, &node));
    assert!(!dolby_vision_converts_to_p81(&source(8, 1), &client, &node));

    // A column and a label that disagree: the column wins, because it came
    // out of the container and the label came out of a scanner's prose.
    let mut contradicted = source(7, 4);
    contradicted.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".into());
    assert!(
        !dolby_vision_converts_to_p81(&contradicted, &client, &node),
        "the stored compatibility id is the fact; the label is the fallback"
    );
}

/// The two-entry HEVC ladder that replaces the web's min-of-rungs hack —
/// and the fallback that decides what an unknown profile gets.
///
/// The hack it replaces (PLAYBACK-CAPS-V2-PLAN §2, edge E5): a browser
/// that decodes 8-bit HEVC at 4K and Main10 only at 1080p had one number
/// to send, so it sent 1080 — transcoding every 4K 8-bit title it would
/// have direct-played. The document says both, and this is where the
/// saying pays off.
#[test]
fn a_per_profile_ceiling_narrows_by_profile_and_falls_back_to_the_narrowest() {
    let caps: caps::DeviceCaps = serde_json::from_str(
        r#"{"v":2,
                "video":[
                  {"codec":"hevc","profiles":["main"],"max_height":2160},
                  {"codec":"hevc","profiles":["main10"],"max_height":1080},
                  {"codec":"h264","max_height":1080}
                ],
                "audio":["aac"],"containers":["mp4"]}"#,
    )
    .expect("the two-entry ladder parses");
    let profile = DeviceProfile::from_caps_v2(&caps);

    // The point of the ladder: 8-bit 4K is admitted…
    assert_eq!(
        profile.codec_height_ceiling("hevc", Some("Main")),
        Some(2160)
    );
    // …and Main10 4K is not, from the same document.
    assert_eq!(
        profile.codec_height_ceiling("hevc", Some("Main 10")),
        Some(1080),
        "ffprobe writes 'Main 10'; the document says 'main10'"
    );
    assert_eq!(
        profile.codec_height_ceiling("hevc", Some("main10")),
        Some(1080)
    );

    // The case that decides whether this is safe: `video_profile` is the
    // raw ffprobe column and is nullable, and ffprobe omits it for plenty
    // of HEVC streams. An unknown profile takes the NARROWEST ceiling the
    // client gave for the codec. Taking the widest would hand this device
    // a 4K Main10 title at 2160 on nothing but a missing column — it
    // plays black, and the file looks fine in the library.
    for unknown in [None, Some("unknown"), Some("Rext")] {
        assert_eq!(
            profile.codec_height_ceiling("hevc", unknown),
            Some(1080),
            "{unknown:?}"
        );
    }

    // A codec with one entry is unaffected: its minimum is its ceiling,
    // profile or no profile.
    assert_eq!(profile.codec_height_ceiling("h264", None), Some(1080));
    assert_eq!(
        profile.codec_height_ceiling("h264", Some("High")),
        Some(1080)
    );
    assert_eq!(profile.codec_height_ceiling("av1", None), None);
}

/// A legacy client keeps the ceiling behaviour it has always had.
///
/// `profile_max_heights` is empty for every named profile and for every
/// `CAPS_Q` translation, so the whole per-profile path has to degenerate
/// to the old `video_max_heights` lookup. If it does not, this change
/// re-decides playback for every device on the fleet that never sent a
/// v2 document.
#[test]
fn a_client_with_no_profile_ladder_keeps_the_old_codec_ceiling() {
    let mut profile = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        Some(2160),
        true,
        false,
    );
    profile.video_max_heights = [("hevc".to_owned(), 2160), ("h264".to_owned(), 1080)].into();
    assert!(profile.profile_max_heights.is_empty());

    for source_profile in [None, Some("Main 10"), Some("High"), Some("garbage")] {
        assert_eq!(
            profile.codec_height_ceiling("hevc", source_profile),
            Some(2160),
            "{source_profile:?}"
        );
        assert_eq!(
            profile.codec_height_ceiling("h264", source_profile),
            Some(1080),
            "{source_profile:?}"
        );
    }
}

/// Every source the HDR10 rung must refuse, and why each one is a
/// separate refusal rather than one rule.
#[test]
fn the_hdr10_rung_is_refused_for_every_source_it_was_not_measured_on() {
    let mut chrome = caps_profile(
        vec!["mp4".into()],
        vec!["h264".into(), "hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    chrome.supports_hdr10_transcode = true;

    // A plain HDR10 source. It carries no RPU, so the Dolby Vision
    // passthrough filter must never see it — that filter emits a broken
    // picture at exit 0 rather than failing. Since M4 it does not have to:
    // a source like this reaches the HDR10 rung by the plain 10-bit route
    // instead, which is what the node's `hdr10_passthrough` proof is for.
    let mut hdr10_source = file("mkv", "hevc", "aac");
    hdr10_source.hdr = Some("hdr10".to_owned());
    assert!(!dolby_vision_needs_rpu_render(&hdr10_source));
    // A browser that cannot decode HEVC at all. It has to re-encode for a
    // reason that has nothing to do with the grade — the case that was
    // silently tone-mapped before M4 — but it must NOT be handed the HDR10
    // rung, whose output is HEVC Main10 and nothing else. `hdr10t=1` is an
    // honest claim from a device with an HDR panel and an H.264-only
    // decoder, and reading it as an HEVC claim is a black screen.
    let mut no_hevc = chrome.clone();
    no_hevc.video_codecs = vec!["h264".into()];
    let d = decide(&hdr10_source, &no_hevc, &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert_eq!(d.transcode_grade, OutputGrade::Sdr);
    assert!(
        d.reasons.iter().any(|r| r.contains("does not decode HEVC")),
        "{:?}",
        d.reasons
    );

    // The same source on a client that DOES decode HEVC, forced to
    // re-encode by a height ceiling rather than a codec: this is the case
    // M4 exists for.
    let mut capped = chrome.clone();
    capped.max_height = Some(1080);
    let mut uhd = hdr10_source.clone();
    uhd.width = Some(3840);
    uhd.height = Some(2160);
    let d = decide(&uhd, &capped, &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert_eq!(d.transcode_grade, OutputGrade::Hdr10);
    assert_eq!(d.delivered_dynamic_range, "hdr10");
    // And it is still refused on a node that has not proved that encode.
    let unproved = RenderCaps {
        dv_strippable: true,
        dolby_vision_p5_render: true,
        hdr10_passthrough: false,
        hdr10_max_height: HDR10_MAX_MEASURED_HEIGHT,
        hdr10_burn: false,
        dolby_vision_convert: false,
        video_codec_tags_recorded: false,
    };
    let d = decide(&uhd, &capped, &unproved);
    assert_eq!(d.transcode_grade, OutputGrade::Sdr);
    assert!(
        d.reasons.iter().any(|r| r.contains("this node")),
        "the demotion has to name which of the three refused: {:?}",
        d.reasons
    );
    // A node that proved the graph but only at a height this delivery can
    // never reach is the same refusal — and it is the one that was
    // missing: a node with no hardware encoder resolves Auto to 720p,
    // where no measured rung exists.
    let short = RenderCaps {
        hdr10_max_height: 720,
        ..RenderCaps::proven(true)
    };
    assert_eq!(
        decide(&uhd, &capped, &short).transcode_grade,
        OutputGrade::Sdr
    );
    // And a source too small to fill the smallest measured rung, on a node
    // that proved everything.
    let mut small = hdr10_source.clone();
    small.width = Some(1280);
    small.height = Some(720);
    assert_eq!(
        decide(&small, &capped, &RenderCaps::proven(true)).transcode_grade,
        OutputGrade::Sdr
    );
    // A client that never proved it presents Main10 PQ is refused too,
    // and the reason names the client rather than the node.
    let mut no_pq = capped.clone();
    no_pq.supports_hdr10_transcode = false;
    let d = decide(&uhd, &no_pq, &RenderCaps::proven(true));
    assert_eq!(d.transcode_grade, OutputGrade::Sdr);
    assert!(
        d.reasons
            .iter()
            .any(|r| r.contains("this client did not prove")),
        "{:?}",
        d.reasons
    );

    // HLG has no rung of its own: re-tagging it as PQ would change the
    // grade rather than keep it, so it tone-maps whatever anyone proved.
    let mut hlg = hdr10_source.clone();
    hlg.hdr = Some("hlg".to_owned());
    assert!(!dolby_vision_needs_rpu_render(&hlg));
    assert_eq!(
        decide(&hlg, &capped, &RenderCaps::proven(true)).transcode_grade,
        OutputGrade::Sdr
    );
    assert!(!dolby_vision_needs_rpu_render(&file("mkv", "hevc", "aac")));

    // Dolby Vision WITH a compatible base: the daemon renders it through
    // zscale or a vendor graph, neither of which reads an RPU. Claiming
    // HDR10 here would be a badge the renderer does not honour.
    let mut p8 = file("mkv", "hevc", "aac");
    p8.hdr = Some("dolby_vision".to_owned());
    p8.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".to_owned());
    assert!(!dolby_vision_needs_rpu_render(&p8));
    // With no dovi_rpu this becomes a re-encode. The RPU renderer is still
    // refused — but the base layer decodes to ordinary PQ frames, so since
    // M4 the plain HDR10 rung takes it rather than tone-mapping.
    let d = decide(&p8, &chrome, &RenderCaps::proven(false));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert_eq!(d.transcode_grade, OutputGrade::Hdr10);
    assert_eq!(d.delivered_dynamic_range, "hdr10");

    // A Dolby Vision profile the RPU renderer was never built for, with no
    // compatible base to fall back on: nothing can render this as HDR, so
    // it tone-maps however much the client and the node proved.
    let mut p7 = p8.clone();
    p7.hdr_format = Some("Dolby Vision · Profile 7".to_owned());
    assert!(!dolby_vision_needs_rpu_render(&p7));
    let d = decide(&p7, &chrome, &RenderCaps::proven(true));
    assert_eq!(d.transcode_grade, OutputGrade::Sdr);
    // …and one whose profile the scan could not read at all.
    let mut unknown = p8.clone();
    unknown.hdr_format = None;
    assert!(!dolby_vision_needs_rpu_render(&unknown));
    assert_eq!(
        decide(&unknown, &chrome, &RenderCaps::proven(true)).transcode_grade,
        OutputGrade::Sdr
    );

    // Only the one it was measured on.
    let mut p5 = p8;
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());
    assert!(dolby_vision_needs_rpu_render(&p5));
    assert_eq!(
        decide(&p5, &chrome, &RenderCaps::proven(true)).transcode_grade,
        OutputGrade::Hdr10
    );
}

/// A grade only exists where something is encoded. A remux and a direct
/// play carry the source's own bytes, so an HDR10 grade left on either
/// would be a badge describing an encode that never ran.
#[test]
fn a_delivery_that_encodes_nothing_reports_no_grade() {
    let mut p5 = file("mkv", "hevc", "aac");
    p5.hdr = Some("dolby_vision".to_owned());
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());
    let mut client = caps_profile(
        vec!["mkv".into(), "mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    client.supports_hdr10_transcode = true;
    client.dolby_vision_profiles = vec![5];

    let direct = decide(&p5, &client, &RenderCaps::proven(true));
    assert_eq!(direct.method, PlaybackMethod::DirectPlay);
    assert_eq!(direct.transcode_grade, OutputGrade::Sdr);
    assert_eq!(direct.delivered_dynamic_range, "dolby_vision");

    // Original never re-encodes video, whatever was asked for.
    let forced = decide_forced(&p5, &client, Force::Original, &RenderCaps::proven(true));
    assert_eq!(forced.transcode_grade, OutputGrade::Sdr);
    // The quality menu's Transcode asks for a smaller stream, not a worse
    // picture: since M4 it negotiates a grade like every other transcode.
    let manual = decide_forced(&p5, &client, Force::Transcode, &RenderCaps::proven(true));
    assert_eq!(manual.method, PlaybackMethod::Transcode);
    assert_eq!(manual.transcode_grade, OutputGrade::Hdr10);
    assert_eq!(manual.delivered_dynamic_range, "hdr10");
    // On a node that never proved the Profile 5 renderer, the same request
    // tone-maps and says whose refusal it was.
    let unproved = RenderCaps {
        dv_strippable: true,
        dolby_vision_p5_render: false,
        hdr10_passthrough: true,
        hdr10_max_height: HDR10_MAX_MEASURED_HEIGHT,
        hdr10_burn: false,
        dolby_vision_convert: false,
        video_codec_tags_recorded: false,
    };
    let manual = decide_forced(&p5, &client, Force::Transcode, &unproved);
    assert_eq!(manual.transcode_grade, OutputGrade::Sdr);
    assert_eq!(manual.delivered_dynamic_range, "sdr");
    assert!(manual
        .reasons
        .iter()
        .any(|r| r.contains("this node's ffmpeg")));
}

/// The reporter itself, at both grades, on the same file.
#[test]
fn the_delivered_range_of_a_transcode_is_its_grade() {
    let mut p5 = file("mkv", "hevc", "aac");
    p5.hdr = Some("dolby_vision".to_owned());
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());
    assert_eq!(
        delivered_dynamic_range(&p5, PlaybackMethod::Transcode, false, OutputGrade::Sdr),
        "sdr"
    );
    assert_eq!(
        delivered_dynamic_range(&p5, PlaybackMethod::Transcode, false, OutputGrade::Hdr10),
        "hdr10"
    );
    // The grade is inert for anything that copies bytes.
    assert_eq!(
        delivered_dynamic_range(&p5, PlaybackMethod::Remux, true, OutputGrade::Hdr10),
        "dolby_vision"
    );
    assert_eq!(
        delivered_dynamic_range(&p5, PlaybackMethod::DirectPlay, false, OutputGrade::Hdr10),
        "hdr10",
        "a stripped Profile 5 copy's over-claim is unchanged by M5"
    );
}

#[test]
fn dolby_vision_profiles_are_negotiated_individually() {
    let mut apple = caps_profile(
        vec!["mp4".into(), "mov".into(), "m4v".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    apple.dolby_vision_profiles = vec![5, 8];
    apple.remux_dolby_vision = true;
    let mut android = caps_profile(
        vec![
            "mkv".into(),
            "mp4".into(),
            "webm".into(),
            "mov".into(),
            "ts".into(),
        ],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    android.dolby_vision_profiles = vec![5, 8];

    let mut p5 = file("mp4", "hevc", "aac");
    p5.hdr = Some("dolby_vision".to_owned());
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());
    let supported = decide(&p5, &apple, &RenderCaps::proven(true));
    assert_eq!(supported.method, PlaybackMethod::Remux);
    assert!(supported.preserve_dolby_vision);
    assert_eq!(supported.delivered_dynamic_range, "dolby_vision");
    assert!(supported
        .reasons
        .iter()
        .any(|reason| reason.contains("copy-video HLS")));

    let mut p8 = file("mkv", "hevc", "aac");
    p8.hdr = Some("dolby_vision".to_owned());
    p8.hdr_format = Some("Dolby Vision · Profile 8 (HDR10-compatible)".to_owned());
    let apple_p8 = decide(&p8, &apple, &RenderCaps::proven(true));
    assert_eq!(apple_p8.method, PlaybackMethod::Remux);
    assert!(apple_p8.preserve_dolby_vision);
    assert_eq!(apple_p8.delivered_dynamic_range, "dolby_vision");
    let android_p8 = decide(&p8, &android, &RenderCaps::proven(true));
    assert_eq!(android_p8.method, PlaybackMethod::DirectPlay);
    assert!(android_p8.preserve_dolby_vision);
    assert_eq!(android_p8.delivered_dynamic_range, "dolby_vision");

    let mut p7 = file("mp4", "hevc", "aac");
    p7.hdr = Some("dolby_vision".to_owned());
    p7.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    p7.dolby_vision.profile = Some(7);
    p7.dolby_vision.level = Some(6);
    p7.dolby_vision.bl_compat_id = Some(1);
    // Profile 7 on a client that decodes 8 but not 7. Since M5a this is
    // the conversion rather than the strip: the same client on the same
    // title used to be handed the HDR10 base, and now gets Dolby Vision.
    let converted = decide(&p7, &apple, &RenderCaps::proven(true));
    assert_eq!(converted.method, PlaybackMethod::Remux);
    assert!(converted.convert_dolby_vision);
    assert!(converted.preserve_dolby_vision);
    assert_eq!(converted.delivered_dynamic_range, "dolby_vision");
    assert!(converted
        .reasons
        .iter()
        .all(|reason| !reason.contains("browser")));
    let android_converted = decide(&p7, &android, &RenderCaps::proven(true));
    assert_eq!(android_converted.method, PlaybackMethod::Remux);
    assert!(android_converted.convert_dolby_vision);
    assert_eq!(android_converted.delivered_dynamic_range, "dolby_vision");

    // The pre-M5a answer is still the answer on a node where an operator
    // turned the conversion off. Kept rather than replaced, because it is
    // the behaviour every deployed node had until this milestone and the
    // switch is what an operator uses to get it back.
    let unconverted = RenderCaps {
        dolby_vision_convert: false,
        ..RenderCaps::proven(true)
    };
    let fallback = decide(&p7, &apple, &unconverted);
    assert_eq!(fallback.method, PlaybackMethod::Remux);
    assert!(!fallback.preserve_dolby_vision);
    assert!(!fallback.convert_dolby_vision);
    assert_eq!(fallback.delivered_dynamic_range, "hdr10");
    let android_fallback = decide(&p7, &android, &unconverted);
    assert_eq!(android_fallback.method, PlaybackMethod::Remux);
    assert!(!android_fallback.preserve_dolby_vision);
    assert_eq!(android_fallback.delivered_dynamic_range, "hdr10");

    let sdr = caps_profile(
        vec!["mkv".into(), "mp4".into()],
        vec!["hevc".into(), "h264".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    let sdr_fallback = decide(&p8, &sdr, &RenderCaps::proven(true));
    assert_eq!(sdr_fallback.method, PlaybackMethod::Transcode);
    assert!(!sdr_fallback.preserve_dolby_vision);
    assert_eq!(sdr_fallback.delivered_dynamic_range, "sdr");
}

/// A Dolby Vision claim is not allowed to be overruled by `hdr=0`.
///
/// Android computes the two bits from different registries: `hdr=1` needs
/// `video/hevc` in the RAW `MediaCodecList`, while Dolby Vision is probed
/// through Media3's decoder selector (the gap PR #370 opened that path
/// for). A Google TV box can therefore send `dv=1&dvprofile=5&hdr=0` for a
/// panel and decoder that genuinely play the file — and got an SDR
/// transcode of it, because `hdr_ok` vetoed the plan even though
/// `DvHandling` had already answered `None`. Any client with that shape
/// (Apple, web) would hit the same thing, which is why the guard lives
/// here rather than in one client's caps builder.
#[test]
fn a_dolby_vision_claim_is_not_overruled_by_a_missing_hdr_bit() {
    let mut p5 = file("mp4", "hevc", "aac");
    p5.hdr = Some("dolby_vision".to_owned());
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());

    // dv=1&dvprofile=5, hdr=0 — the box that reported the bug.
    let mut dv_no_hdr_bit = caps_profile(
        vec!["mkv".into(), "mp4".into(), "mov".into(), "ts".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        false, // hdr=0
        false,
    );
    dv_no_hdr_bit.dolby_vision_profiles = vec![5, 8];

    let d = decide(&p5, &dv_no_hdr_bit, &RenderCaps::proven(true));
    assert_ne!(
        d.method,
        PlaybackMethod::Transcode,
        "a client that just claimed DV Profile 5 must not be tone-mapped: {:?}",
        d.reasons
    );
    assert_eq!(d.method, PlaybackMethod::DirectPlay);
    assert!(d.preserve_dolby_vision);
    assert_eq!(d.delivered_dynamic_range, "dolby_vision");
    assert!(
        d.reasons.iter().all(|r| !r.contains("tone-mapping")),
        "{:?}",
        d.reasons
    );

    // Same box, but the delivery envelope it wants is normalized HLS:
    // a copy-video remux, still no re-encode and still Dolby Vision.
    let mut dv_hls = dv_no_hdr_bit.clone();
    dv_hls.remux_dolby_vision = true;
    let remuxed = decide(&p5, &dv_hls, &RenderCaps::proven(true));
    assert_eq!(remuxed.method, PlaybackMethod::Remux);
    assert!(remuxed.preserve_dolby_vision);
    assert_eq!(remuxed.delivered_dynamic_range, "dolby_vision");
}

/// The other half of the guard: it excuses a client that claimed THIS
/// file's Dolby Vision, and nothing else. A genuinely SDR-only client
/// still gets tone-mapped, so the fix above is not a blanket `hdr_ok`
/// bypass for every DV source.
#[test]
fn a_client_that_never_claimed_dolby_vision_still_tone_maps_it() {
    let mut p5 = file("mp4", "hevc", "aac");
    p5.hdr = Some("dolby_vision".to_owned());
    p5.hdr_format = Some("Dolby Vision · Profile 5".to_owned());

    // No dv bit, no dvprofile, hdr=0 — an SDR panel.
    let sdr_only = caps_profile(
        vec!["mkv".into(), "mp4".into(), "mov".into(), "ts".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    let d = decide(&p5, &sdr_only, &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert!(!d.preserve_dolby_vision);
    assert_eq!(d.delivered_dynamic_range, "sdr");

    // And a client that probed DV but not THIS profile is equally not
    // excused: Profile 5 has no compatible base to strip to.
    let mut dv_p8_only = sdr_only.clone();
    dv_p8_only.dolby_vision_profiles = vec![8];
    let d = decide(&p5, &dv_p8_only, &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert!(!d.preserve_dolby_vision);
    assert_eq!(d.delivered_dynamic_range, "sdr");
}

/// Regression pin for the dimension the guard must not touch: a plain
/// HDR10 source is still judged by `supports_hdr` alone, whatever the
/// client's Dolby Vision claim says.
#[test]
fn plain_hdr10_is_still_decided_by_the_hdr_bit_alone() {
    let mut hdr10 = file("mp4", "hevc", "aac");
    hdr10.hdr = Some("hdr10".to_owned());

    // hdr=1, no DV claim → unchanged: direct play, HDR10 delivered.
    let hdr_no_dv = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    let d = decide(&hdr10, &hdr_no_dv, &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::DirectPlay);
    assert!(!d.preserve_dolby_vision);
    assert_eq!(d.delivered_dynamic_range, "hdr10");

    // hdr=0 plus a full DV claim does NOT buy an HDR10 file a pass: the
    // excuse is about the file's own dynamic range, not the client's
    // general HDR ambitions.
    let mut dv_no_hdr_bit = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    dv_no_hdr_bit.dolby_vision_profiles = vec![5, 8];
    let d = decide(&hdr10, &dv_no_hdr_bit, &RenderCaps::proven(true));
    assert_eq!(d.method, PlaybackMethod::Transcode);
    assert_eq!(d.delivered_dynamic_range, "sdr");
    assert!(
        d.reasons.iter().any(|r| r.contains("tone-mapping")),
        "{:?}",
        d.reasons
    );
}

/// The badge's whole reason for existing: a DV disc remux says "DV P7"
/// while Chrome watches a tone-mapped 1080p SDR encode of it. The
/// decision already knows which of the three deliveries happened — this
/// pins that it now says so out loud, per delivery.
#[test]
fn a_dolby_vision_plan_reports_the_grade_it_actually_delivers() {
    let mut dv = file("mkv", "hevc", "aac");
    dv.hdr = Some("dolby_vision".to_owned());
    dv.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    // A client that takes this source's Dolby Vision names the profile it
    // takes. The blanket flag is a claim about the format and does not
    // cover dual-layer — see `decodes_dolby_vision_as_copied` — so a
    // fixture that set only the flag would be testing that rule rather
    // than the one this test is about.
    let hdr_client = |dolby: bool| {
        let mut profile = caps_profile(
            vec!["mkv".into(), "mp4".into()],
            vec!["hevc".into(), "h264".into()],
            vec!["aac".into()],
            None,
            true,
            dolby,
        );
        if dolby {
            profile.dolby_vision_profiles = vec![7];
        }
        profile
    };

    // Safari decodes DV: the file goes over untouched, RPUs and all.
    let safari = decide(&dv, &hdr_client(true), &RenderCaps::proven(true));
    assert_eq!(safari.method, PlaybackMethod::DirectPlay);
    assert_eq!(safari.delivered_dynamic_range, "dolby_vision");

    // Chrome on a server that can strip: the base layer survives, and
    // the base layer is what the compatibility marker names.
    let stripped = decide(&dv, &hdr_client(false), &RenderCaps::proven(true));
    assert_eq!(stripped.method, PlaybackMethod::Remux);
    assert_eq!(
        stripped.delivered_dynamic_range, "hdr10",
        "an HDR10-compatible base delivers HDR10, not Dolby Vision"
    );
    let mut hlg_base = dv.clone();
    hlg_base.hdr_format = Some("Dolby Vision · Profile 8 (HLG-compatible)".to_owned());
    assert_eq!(
        decide(&hlg_base, &hdr_client(false), &RenderCaps::proven(true)).delivered_dynamic_range,
        "hlg",
        "and an HLG-compatible base delivers HLG"
    );

    // Chrome on a server that cannot strip: a re-encode, which is H.264
    // 8-bit through the tone-map graph however the source was graded.
    let reencoded = decide(&dv, &hdr_client(false), &RenderCaps::proven(false));
    assert_eq!(reencoded.method, PlaybackMethod::Transcode);
    assert_eq!(reencoded.delivered_dynamic_range, "sdr");
}

/// The non-DV half of the truth table. Copied video keeps whatever the
/// source was graded in; a transcode answers whatever grade the
/// negotiation reached, and for a client that proved nothing about PQ
/// that is still SDR.
///
/// The name is left as it was on purpose: it records what this was true of
/// before M4, and every client in it proves nothing about Main10 PQ, so
/// every answer below is unchanged.
#[test]
fn copied_video_keeps_the_sources_grade_and_a_transcode_never_does() {
    let mut hdr10 = file("mkv", "hevc", "aac"); // MKV → container mismatch
    hdr10.hdr = Some("hdr10".to_owned());
    let hdr_client = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    let remuxed = decide(&hdr10, &hdr_client, &RenderCaps::proven(true));
    assert_eq!(remuxed.method, PlaybackMethod::Remux);
    assert_eq!(remuxed.delivered_dynamic_range, "hdr10");

    // Same file, SDR display: the server tone-maps, and says so.
    let sdr_client = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    let toned = decide(&hdr10, &sdr_client, &RenderCaps::proven(true));
    assert_eq!(toned.method, PlaybackMethod::Transcode);
    assert_eq!(toned.delivered_dynamic_range, "sdr");

    // An SDR source is SDR wherever it goes — there is no grade to lose.
    let plain = file("mp4", "h264", "aac");
    assert_eq!(
        decide(&plain, default_profile(), &RenderCaps::proven(true)).delivered_dynamic_range,
        "sdr"
    );
    assert_eq!(
        decide(
            &file("mkv", "h264", "ac3"),
            default_profile(),
            &RenderCaps::proven(true)
        )
        .delivered_dynamic_range,
        "sdr"
    );
}

/// A manual quality pick is still a delivery, so it still has to answer.
/// Original honours the strip (base layer kept); Transcode overrides a
/// perfectly direct-playable DV file, and tone-maps it for a client that
/// never proved it presents Main10 PQ — which is every client here. Since
/// M4 that control negotiates a grade like any other transcode rather than
/// being pinned to SDR; `a_delivery_that_encodes_nothing_reports_no_grade`
/// covers the client that does prove it.
#[test]
fn a_forced_quality_reports_the_grade_that_override_delivers() {
    let mut dv = file("mp4", "hevc", "aac"); // container+audio both fine
    dv.hdr = Some("dolby_vision".to_owned());
    dv.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
    let chrome = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    let original = decide_forced(&dv, &chrome, Force::Original, &RenderCaps::proven(true));
    assert_eq!(original.method, PlaybackMethod::Remux);
    assert_eq!(original.delivered_dynamic_range, "hdr10");

    // Names the profile, for the reason in
    // `dolby_vision_is_not_handed_to_a_browser_that_cannot_decode_it`.
    let mut safari = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        true,
    );
    safari.dolby_vision_profiles = vec![7];
    assert_eq!(
        decide_forced(&dv, &safari, Force::Original, &RenderCaps::proven(true))
            .delivered_dynamic_range,
        "dolby_vision",
        "Original on a client that decodes DV delivers DV"
    );
    assert_eq!(
        decide_forced(&dv, &safari, Force::Transcode, &RenderCaps::proven(true))
            .delivered_dynamic_range,
        "sdr",
        "and a forced rung tone-maps the same file for a client that never \
             proved it presents Main10 PQ, direct-playable or not"
    );
}

#[test]
fn caps_hdr_flag_gates_tone_mapping() {
    let mut f = file("mp4", "hevc", "aac");
    f.hdr = Some("hdr10".to_owned());
    let sdr = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    assert_eq!(
        decide(&f, &sdr, &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    ); // SDR display → tone-map
    let hdr = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        None,
        true,
        false,
    );
    assert_eq!(
        decide(&f, &hdr, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    ); // HDR display → direct
}

#[test]
fn four_k_direct_plays_when_uncapped() {
    let mut f = file("mp4", "h264", "aac");
    f.height = Some(2160);
    // No max_height in caps → a decodable 4K stream direct-plays (browser
    // downscales on a smaller screen).
    let caps = caps_profile(
        vec!["mp4".into()],
        vec!["h264".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    assert_eq!(
        decide(&f, &caps, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );
}

#[test]
fn runtime_height_ceiling_is_specific_to_the_source_codec() {
    let mut caps = caps_profile(
        vec!["mp4".into()],
        vec!["h264".into(), "hevc".into()],
        vec!["aac".into()],
        None,
        false,
        false,
    );
    caps.video_max_heights.insert("h264".into(), 1080);
    caps.video_max_heights.insert("hevc".into(), 2160);

    let mut h264 = file("mp4", "h264", "aac");
    h264.height = Some(2160);
    let mut hevc = file("mp4", "hevc", "aac");
    hevc.height = Some(2160);

    let rejected = decide(&h264, &caps, &RenderCaps::proven(true));
    assert_eq!(rejected.method, PlaybackMethod::Transcode);
    assert!(rejected
        .reasons
        .iter()
        .any(|reason| reason == "resolution above device maximum"));
    assert_eq!(
        decide(&hevc, &caps, &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );
}

#[test]
fn global_height_ceiling_still_narrows_codec_specific_limit() {
    let mut caps = caps_profile(
        vec!["mp4".into()],
        vec!["hevc".into()],
        vec!["aac".into()],
        Some(1080),
        false,
        false,
    );
    caps.video_max_heights.insert("hevc".into(), 2160);
    let mut hevc = file("mp4", "hevc", "aac");
    hevc.height = Some(2160);

    assert_eq!(
        decide(&hevc, &caps, &RenderCaps::proven(true)).method,
        PlaybackMethod::Transcode
    );
}

#[test]
fn forced_original_never_transcodes_video() {
    // HEVC the browser can't take would auto-transcode; Original forces a
    // copy-video remux instead (client rescues if it truly won't decode).
    let hevc = file("mkv", "hevc", "aac");
    let d = decide_forced(
        &hevc,
        default_profile(),
        Force::Original,
        &RenderCaps::proven(true),
    );
    assert_eq!(d.method, PlaybackMethod::Remux);
    assert!(
        decide(&hevc, default_profile(), &RenderCaps::proven(true)).method
            == PlaybackMethod::Transcode
    );
}

#[test]
fn forced_transcode_overrides_a_direct_playable_file() {
    let mp4 = file("mp4", "h264", "aac");
    assert_eq!(
        decide(&mp4, default_profile(), &RenderCaps::proven(true)).method,
        PlaybackMethod::DirectPlay
    );
    let d = decide_forced(
        &mp4,
        default_profile(),
        Force::Transcode,
        &RenderCaps::proven(true),
    );
    assert_eq!(d.method, PlaybackMethod::Transcode);
}

#[test]
fn forced_auto_matches_plain_decide() {
    let mkv = file("mkv", "h264", "ac3");
    assert_eq!(
        decide_forced(
            &mkv,
            default_profile(),
            Force::Auto,
            &RenderCaps::proven(true)
        )
        .method,
        decide(&mkv, default_profile(), &RenderCaps::proven(true)).method
    );
}

#[test]
fn a_disc_remux_wants_segments_without_any_storage_measurement() {
    let why = prefer_segmented(Some(69_000_000)).expect("probed remux");
    assert!(why.contains("69 Mb/s"), "{why}");
}

#[test]
fn every_probed_remux_has_a_stable_segmented_reason() {
    // Average source rate cannot predict a Wi-Fi, scheduler, or network
    // filesystem gap. Pin both the widened route and its viewer-facing
    // explanation; a partial restoration of the old 40 Mb/s gate fails.
    assert_eq!(
        prefer_segmented(Some(25_000_000)).as_deref(),
        Some("25 Mb/s remux — progressive fMP4 buffers about 2.2 s; HLS allows deeper read-ahead")
    );
    assert!(prefer_segmented(Some(10_000_000)).is_some());
}

#[test]
fn nothing_is_claimed_about_a_file_that_was_never_probed() {
    // No bitrate means no measurement, not a small file. Guessing one from
    // resolution would reroute a library on an inference.
    assert_eq!(prefer_segmented(None), None);
    assert_eq!(prefer_segmented(Some(0)), None);
    assert!(prefer_segmented(Some(20_000_000)).is_some());
    assert!(prefer_segmented(Some(69_000_000)).is_some());
}

fn packaged(container: &str, codec: &str, tag: Option<&str>) -> MediaFile {
    let mut packaged = file(container, codec, "aac");
    packaged.video_codec_tag = tag.map(str::to_owned);
    packaged
}

/// A server whose catalogue has every video codec tag recorded.
fn tags_recorded() -> RenderCaps {
    RenderCaps {
        video_codec_tags_recorded: true,
        ..RenderCaps::proven(true)
    }
}

/// A decoder is not a player: a client that reads a codec from some
/// packagings and not others says so, and only those direct-play. Everything
/// else it claims is untouched.
#[test]
fn a_packaging_claim_direct_plays_only_what_the_client_reads() {
    let rendered = tags_recorded();
    let client = claimed_profile(
        r#"{"v":2,"video":[{"codec":"h264"},
            {"codec":"mpeg4","packaging":[{"container":"mp4"},{"container":"MKV","track":"native"}]},
            {"codec":"vc1","packaging":[{"container":"mkv","track":"vfw"}]},
            {"codec":"vvc","packaging":[{"container":"mp4"}]}],
            "audio":["aac"],"containers":["mkv","mp4"]}"#,
    );
    let method = |file: &MediaFile| decide(file, &client, &rendered).method;

    for readable in [
        packaged("mp4", "mpeg4", Some("mp4v")),
        packaged("mkv", "mpeg4", None),
        packaged("mkv", "vc1", Some("wvc1")),
        packaged("mp4", "vvc", Some("vvc1")),
        // No packaging on the entry: the containers list alone decides.
        packaged("mkv", "h264", Some("h264")),
    ] {
        assert_eq!(
            method(&readable),
            PlaybackMethod::DirectPlay,
            "{:?} in {:?} tagged {:?}",
            readable.video_codec,
            readable.container,
            readable.video_codec_tag
        );
    }

    for unreadable in [
        // A remux from AVI: the Matroska track names its codec by FourCC.
        packaged("mkv", "mpeg4", Some("xvid")),
        // The native VC-1 mapping, where only the FourCC one is read.
        packaged("mkv", "vc1", None),
        packaged("mkv", "vvc", None),
    ] {
        let decision = decide(&unreadable, &client, &rendered);
        assert_eq!(
            decision.method,
            PlaybackMethod::Transcode,
            "{:?} in {:?} tagged {:?}",
            unreadable.video_codec,
            unreadable.container,
            unreadable.video_codec_tag
        );
        assert!(
            decision
                .reasons
                .iter()
                .any(|reason| reason.contains("is not readable from this mkv packaging")),
            "{:?}",
            decision.reasons
        );
    }
}

/// The codec tag column was added to catalogues that already held files.
/// Until its backfill is stamped complete, a Matroska row without a tag may
/// be a `V_MS/VFW/FOURCC` track nobody has looked at, so it is not read as
/// the native mapping. Containers with one mapping are unaffected.
#[test]
fn a_matroska_row_without_a_tag_is_native_only_once_every_tag_is_recorded() {
    let client = claimed_profile(
        r#"{"v":2,"video":[{"codec":"mpeg4","packaging":[{"container":"mp4"},{"container":"mkv"}]}],
            "audio":["aac"],"containers":["mkv","mp4"]}"#,
    );
    let untagged = packaged("mkv", "mpeg4", None);
    let backfilling = RenderCaps::proven(true);
    assert!(!backfilling.video_codec_tags_recorded);
    assert_eq!(
        decide(&untagged, &client, &backfilling).method,
        PlaybackMethod::Transcode
    );
    assert_eq!(
        decide(&untagged, &client, &tags_recorded()).method,
        PlaybackMethod::DirectPlay
    );
    // The backfill reads a row's stored probe. A row without one was never
    // looked at, so the stamp says nothing about its tag.
    let mut never_probed = untagged.clone();
    never_probed.probed = false;
    assert_eq!(
        decide(&never_probed, &client, &tags_recorded()).method,
        PlaybackMethod::Transcode
    );
    for (container, tag, expected) in [
        ("mp4", None, PlaybackMethod::DirectPlay),
        ("mp4", Some("mp4v"), PlaybackMethod::DirectPlay),
        ("mkv", Some("xvid"), PlaybackMethod::Transcode),
    ] {
        assert_eq!(
            decide(&packaged(container, "mpeg4", tag), &client, &backfilling).method,
            expected,
            "{container} tagged {tag:?}"
        );
    }
}

/// A packaging claim names files. A remux hands the client the same stream
/// in fragmented MP4, which no claim covers, so a packaging-bound codec is
/// delivered as the file itself or re-encoded, never copied.
#[test]
fn a_packaging_bound_codec_is_never_copied_into_a_remux() {
    let client = claimed_profile(
        r#"{"v":2,"video":[{"codec":"h264"},
            {"codec":"mpeg4","packaging":[{"container":"mp4"},{"container":"mkv"}]}],
            "audio":["aac"],"containers":["mkv","mp4"]}"#,
    );
    let rendered = tags_recorded();
    // Readable where it sits, but the sound needs converting.
    let mut foreign_audio = packaged("mkv", "mpeg4", None);
    foreign_audio.audio_streams[0].codec = "dts".to_owned();
    let decision = decide(&foreign_audio, &client, &rendered);
    assert_eq!(decision.method, PlaybackMethod::Transcode);
    assert!(
        decision
            .reasons
            .iter()
            .any(|reason| reason.contains("claimed for whole files only")),
        "{:?}",
        decision.reasons
    );
    // A manual sync correction also needs ffmpeg.
    let mut offset = packaged("mp4", "mpeg4", Some("mp4v"));
    offset.audio_offset_ms = 120;
    assert_eq!(
        decide(&offset, &client, &rendered).method,
        PlaybackMethod::Transcode
    );
    // A codec with no packaging claim is copied as before.
    let mut ordinary = packaged("mkv", "h264", None);
    ordinary.audio_streams[0].codec = "dts".to_owned();
    assert_eq!(
        decide(&ordinary, &client, &rendered).method,
        PlaybackMethod::Remux
    );
    assert!(client.video_copy_needs_source_packaging(&foreign_audio));
    assert!(!client.video_copy_needs_source_packaging(&ordinary));

    // A direct play is "not a transcode", which the HLS preparation and the
    // candidate catalogue used to read as "the video may be copied". For a
    // packaging-bound codec it may not, whatever the method.
    let direct = packaged("mkv", "mpeg4", None);
    let direct_decision = decide(&direct, &client, &rendered);
    assert_eq!(direct_decision.method, PlaybackMethod::DirectPlay);
    assert!(!client.admits_video_copy(&direct, &direct_decision));
    let ordinary_decision = decide(&ordinary, &client, &rendered);
    assert!(client.admits_video_copy(&ordinary, &ordinary_decision));
    let direct_h264 = packaged("mkv", "h264", None);
    assert!(client.admits_video_copy(&direct_h264, &decide(&direct_h264, &client, &rendered)));
    let refused = packaged("mkv", "mpeg4", Some("xvid"));
    assert!(!client.admits_video_copy(&refused, &decide(&refused, &client, &rendered)));
}

/// One entry that makes no statement leaves its codec to the containers
/// list, a track kind this server does not know matches no file, and a
/// document without the field serializes as it always did.
#[test]
fn a_packaging_claim_is_exhaustive_only_when_every_entry_makes_one() {
    let mixed = claimed_profile(
        r#"{"v":2,"video":[{"codec":"mpeg4","max_height":1080,"packaging":[{"container":"mp4"}]},
            {"codec":"mpeg4","max_height":480}],
            "audio":["aac"],"containers":["mkv","mp4"]}"#,
    );
    assert!(mixed.video_packaging.is_empty());
    // So the codec is claimed as any unpackaged one is: by container alone.
    assert_eq!(
        decide(
            &packaged("mkv", "mpeg4", Some("xvid")),
            &mixed,
            &tags_recorded()
        )
        .method,
        PlaybackMethod::DirectPlay
    );

    let newer = claimed_profile(
        r#"{"v":2,"video":[{"codec":"mpeg4","packaging":[{"container":"mkv","track":"segmented"}]}],
            "audio":["aac"],"containers":["mkv"]}"#,
    );
    let rendered = tags_recorded();
    assert_eq!(
        decide(&packaged("mkv", "mpeg4", None), &newer, &rendered).method,
        PlaybackMethod::Transcode
    );
    // Nor does it match a row whose own kind is unknown.
    assert_eq!(
        decide(
            &packaged("mkv", "mpeg4", None),
            &newer,
            &RenderCaps::proven(true)
        )
        .method,
        PlaybackMethod::Transcode
    );

    let plain: DeviceCaps =
        serde_json::from_str(r#"{"v":2,"video":[{"codec":"hevc"}]}"#).expect("caps parse");
    let stored = serde_json::to_string(&plain.video).expect("caps serialize");
    assert!(!stored.contains("packaging"), "{stored}");
}
