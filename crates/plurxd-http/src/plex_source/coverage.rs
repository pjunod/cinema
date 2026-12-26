//! Whether a client can play a Plex part directly (T6 slice C, playback
//! §5.3), judged by Cinema's own engine: the part is described as the
//! `MediaFile` a Local scan would have written and handed to core
//! [`decide_forced`] with the client's capabilities, exactly as a Local
//! direct play is decided. Only `DirectPlay` covers it; a remux or a
//! transcode answer is the client's to ask for (`force=transcode`).
//!
//! Plex's names are mapped to the scanner's on the way: DTS and DTS-HD
//! (`dca`, `dca-ma`, `dts-hd`; Plex keeps the HD kind in the stream's
//! profile) are `dts`, as ffprobe names both, and `mpegts` is `ts`. A part
//! Plex has not shown to be SDR is not covered: how an HDR direct play
//! presents is not measured.
//!
//! A covered ask names the client's own bounds, never more than the client
//! declared: on each axis its declared bound for the part's codec, and on
//! an axis it bounds nowhere the part's own frame (F35: a width below the
//! file answers 3000). A bitrate the client caps is judged only against a
//! bitrate Plex listed: a part without one is not covered then.

use plurx_core::domain::{AudioStream, MediaFile};
use plurx_core::playback::{
    decide_forced, DeviceCaps, DeviceProfile, Force, PlaybackMethod, RenderCaps,
};

use super::reader::PlayablePart;

/// The largest dimension Plex's `videoResolution` takes.
const MAX_DIMENSION: i64 = 16_384;

/// What a covered direct ask names to Plex as `videoResolution`: the
/// client's own display and decoder bounds for the part's codec; the part's
/// own frame on an axis the client bounds nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientBounds {
    pub(crate) max_width: u32,
    pub(crate) max_height: u32,
}

/// The scanner's name for a Plex audio codec.
pub(crate) fn scanner_audio_codec(plex: &str) -> String {
    let codec = plex.to_ascii_lowercase();
    match codec.as_str() {
        "dca" | "dca-ma" | "dca-hra" | "dts-hd" | "dtshd" | "dts-hd-ma" | "dts" => "dts".to_owned(),
        _ => codec,
    }
}

/// The scanner's name for a Plex container.
fn scanner_container(plex: &str) -> String {
    let container = plex.to_ascii_lowercase();
    match container.as_str() {
        "mpegts" => "ts".to_owned(),
        _ => container,
    }
}

/// The part as the `MediaFile` a Local scan would describe; `None` when
/// Plex lists too little to judge it (no container, video codec, frame,
/// size, default audio, or a usable channel count for that track).
pub(crate) fn media_file(part: &PlayablePart) -> Option<MediaFile> {
    let (index, codec) = part.default_audio.clone()?;
    let channels = part
        .default_audio_channels
        .filter(|count| (1..=i64::from(u8::MAX)).contains(count))?;
    let positive = |value: Option<i64>| value.filter(|v| (1..=MAX_DIMENSION).contains(v));
    Some(MediaFile {
        downloaded_subtitles: Vec::new(),
        id: 0,
        item_id: 0,
        path: std::path::PathBuf::from(&part.part_key),
        size: part.size.filter(|size| *size > 0)?,
        mtime: 0,
        duration_ms: part.duration_ms,
        container: Some(scanner_container(part.container.as_deref()?)),
        video_codec: Some(part.video_codec.as_deref()?.to_ascii_lowercase()),
        video_codec_tag: None,
        field_order: None,
        video_profile: part.video_profile.clone(),
        width: Some(positive(part.source_width)?),
        height: Some(positive(part.source_height)?),
        bit_depth: None,
        hdr: None,
        hdr_format: None,
        hdr10plus_authored: None,
        max_cll: None,
        max_fall: None,
        mastering_max_luminance: None,
        luminance_source: None,
        bitrate: part.bitrate_kbps.map(|kbps| kbps.saturating_mul(1000)),
        audio_streams: vec![AudioStream {
            index,
            codec: scanner_audio_codec(&codec),
            channels: Some(channels),
            sample_rate: part.default_audio_sample_rate,
            channel_layout: part.default_audio_layout.clone(),
            profile: part.default_audio_profile.clone(),
            language: None,
            title: None,
            default: true,
            stream_id: None,
            // Plex does not report the container's label; absent is unknown.
            sample_entry: None,
            commentary: false,
            descriptions: false,
        }],
        subtitle_streams: Vec::new(),
        scanned_at: 0,
        audio_offset_ms: 0,
        // Audio equivalence requires measurements from the local scanner.
        audio_equivalence: Vec::new(),
        probed: true,
        dolby_vision: Default::default(),
    })
}

/// Whether `caps` cover playing `part` directly, and the bounds the direct
/// ask then names. `None` is not covered: the Start answers
/// `sharing_plex_direct_unavailable` and the client decides again.
pub(crate) fn covers(caps: &DeviceCaps, part: &PlayablePart) -> Option<ClientBounds> {
    if caps.is_empty() || !part.sdr {
        return None;
    }
    let file = media_file(part)?;
    let profile = DeviceProfile::from_caps_v2(caps);
    let decision = decide_forced(&file, &profile, Force::Auto, &RenderCaps::default());
    if decision.method != PlaybackMethod::DirectPlay {
        return None;
    }
    let codec = file.video_codec.as_deref()?;
    // The engine passes an unknown bitrate under any ceiling; a client that
    // declared one is not covered by a part Plex lists none for.
    let capped = profile.max_bitrate.is_some()
        || caps.video.iter().any(|video| {
            video.codec.eq_ignore_ascii_case(codec) && video.max_bitrate_bps.is_some()
        });
    if capped && file.bitrate.is_none() {
        return None;
    }
    let (width, height) = (file.width?, file.height?);
    // The narrowest height the client gave for this codec (or for its
    // profile), and its global ceiling: Cinema's own rule, which the
    // decision above already held the file to.
    let height_bound = match (
        profile.max_height,
        profile.codec_height_ceiling(codec, file.video_profile.as_deref()),
    ) {
        (Some(global), Some(codec)) => Some(global.min(codec)),
        (global, codec) => global.or(codec),
    };
    let width_bound = caps
        .video
        .iter()
        .filter(|video| video.codec.eq_ignore_ascii_case(codec))
        .filter_map(|video| video.max_width)
        .filter(|max| *max > 0)
        .min();
    let bound = |declared: Option<i64>, source: i64| -> Option<u32> {
        let value = declared.unwrap_or(source).min(MAX_DIMENSION);
        // A bound below the file is not covered: Plex would refuse it
        // (3000) and the engine never judges width.
        (value >= source).then(|| u32::try_from(value).ok())?
    };
    Some(ClientBounds {
        max_width: bound(width_bound, width)?,
        max_height: bound(height_bound, height)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::playback::VideoCaps;

    fn part() -> PlayablePart {
        PlayablePart {
            rating_key: "1".into(),
            media_index: 0,
            part_index: 0,
            part_key: "/library/parts/1/1796338873/file.mkv".into(),
            source_height: Some(1080),
            source_width: Some(1920),
            video_codec: Some("h264".into()),
            audio: [(1, 2)].into(),
            subtitles: [(2, 9)].into(),
            media_id: 1,
            part_id: 1,
            container: Some("mkv".into()),
            size: Some(236_523_074),
            duration_ms: Some(360_021),
            video_profile: Some("high".into()),
            sdr: true,
            default_audio: Some((1, "aac".into())),
            default_audio_channels: Some(2),
            default_audio_layout: None,
            default_audio_profile: None,
            default_audio_sample_rate: None,
            bitrate_kbps: Some(5443),
            view_count: 0,
        }
    }

    fn caps(height: i64) -> DeviceCaps {
        DeviceCaps {
            v: 2,
            containers: vec!["mkv".into()],
            audio: vec!["aac".into(), "dts".into()],
            video: vec![VideoCaps {
                codec: "h264".into(),
                max_height: Some(height),
                ..Default::default()
            }],
            ..Default::default()
        }
    }

    #[test]
    fn a_covered_part_asks_with_the_clients_own_bounds() {
        // The client's height, the file's width where it bounds none.
        assert_eq!(
            covers(&caps(2160), &part()),
            Some(ClientBounds {
                max_width: 1920,
                max_height: 2160
            })
        );
        let mut bounded = caps(1080);
        bounded.video[0].max_width = Some(1920);
        assert_eq!(
            covers(&bounded, &part()),
            Some(ClientBounds {
                max_width: 1920,
                max_height: 1080
            })
        );
    }

    #[test]
    fn a_bound_below_the_file_is_never_covered_or_inflated() {
        // F35: 1280x720 for a 1080p file is Plex's 3000; Cinema never asks.
        assert_eq!(covers(&caps(720), &part()), None);
        let mut narrow = caps(2160);
        narrow.video[0].max_width = Some(1280);
        assert_eq!(covers(&narrow, &part()), None);
        // A bitrate ceiling below the file (F35's 3001) is not covered.
        let mut slow = caps(2160);
        slow.video[0].max_bitrate_bps = Some(2_000_000);
        assert_eq!(covers(&slow, &part()), None);
        // A ceiling the file is under is covered; one Plex lists no
        // bitrate for is not judged as passing.
        let mut fast = caps(2160);
        fast.video[0].max_bitrate_bps = Some(20_000_000);
        assert!(covers(&fast, &part()).is_some());
        let mut unknown = part();
        unknown.bitrate_kbps = None;
        assert_eq!(covers(&fast, &unknown), None);
        assert!(
            covers(&caps(2160), &unknown).is_some(),
            "no ceiling to judge"
        );
    }

    #[test]
    fn direct_coverage_requires_known_audio_channels_under_the_decoder_ceiling() {
        let mut capped = caps(2160);
        capped.audio_sink_version = Some(DeviceCaps::AUDIO_SINK_EVIDENCE_VERSION);
        capped.audio_sinks = serde_json::from_value(serde_json::json!([{
            "codec": "aac",
            "max_channels": 2,
            "sample_rates_hz": [48000],
            "evidence": {"decode": true, "decode_max_channels": 2}
        }]))
        .expect("two-channel AAC decoder");
        capped
            .validate_audio_sinks()
            .expect("valid decoder evidence");

        let mut audio = part();
        audio.default_audio_sample_rate = Some(48000);
        assert!(covers(&capped, &audio).is_some());
        for channels in [None, Some(0), Some(256), Some(6)] {
            audio.default_audio_channels = channels;
            assert_eq!(covers(&capped, &audio), None, "{channels:?}");
        }
    }

    #[test]
    fn detailed_audio_routes_match_the_pms_default_track_facts() {
        let mut detailed = caps(2160);
        detailed.audio_sink_version = Some(2);
        detailed.audio_sinks = serde_json::from_value(serde_json::json!([{
            "codec": "aac",
            "max_channels": 2,
            "sample_rates_hz": [48000],
            "evidence": {"decode": true},
            "limits": {"version": 1, "paths": [
                {"path": "decode", "profile": "aac_lc", "layout": "mono", "sample_rate_hz": 48000, "objects": false},
                {"path": "decode", "profile": "aac_lc", "layout": "stereo", "sample_rate_hz": 48000, "objects": false}
            ]}
        }])).expect("detailed AAC sink");

        let mut audio = part();
        audio.default_audio_profile = Some("lc".into());
        audio.default_audio_layout = Some("stereo".into());
        audio.default_audio_sample_rate = Some(48000);
        assert!(covers(&detailed, &audio).is_some());

        for omit in [
            |p: &mut PlayablePart| p.default_audio_profile = None,
            |p: &mut PlayablePart| p.default_audio_layout = None,
            |p: &mut PlayablePart| p.default_audio_sample_rate = None,
        ] {
            let mut unknown = audio.clone();
            omit(&mut unknown);
            assert!(covers(&detailed, &unknown).is_none());
        }
        audio.default_audio_sample_rate = Some(44100);
        assert!(covers(&detailed, &audio).is_none());
    }

    #[test]
    fn dts_hd_is_dts_as_the_scanner_names_it() {
        for plex in ["dca", "dca-ma", "DCA", "dts-hd"] {
            assert_eq!(scanner_audio_codec(plex), "dts", "{plex}");
        }
        assert_eq!(scanner_audio_codec("eac3"), "eac3");
        let mut dts = part();
        dts.default_audio = Some((1, "dca".into()));
        dts.default_audio_channels = Some(8);
        assert!(covers(&caps(2160), &dts).is_some());
        let mut no_dts = caps(2160);
        no_dts.audio = vec!["aac".into()];
        assert_eq!(covers(&no_dts, &dts), None);
    }

    #[test]
    fn what_cannot_be_judged_is_not_covered() {
        assert_eq!(covers(&DeviceCaps::default(), &part()), None);
        let mut hdr = part();
        hdr.sdr = false;
        assert_eq!(covers(&caps(2160), &hdr), None);
        for strip in [
            |p: &mut PlayablePart| p.container = None,
            |p: &mut PlayablePart| p.video_codec = None,
            |p: &mut PlayablePart| p.source_width = None,
            |p: &mut PlayablePart| p.size = None,
            |p: &mut PlayablePart| p.default_audio = None,
        ] {
            let mut unknown = part();
            strip(&mut unknown);
            assert_eq!(covers(&caps(2160), &unknown), None);
        }
        // Another container, video codec or audio codec than the client's.
        let mut mp4 = caps(2160);
        mp4.containers = vec!["mp4".into()];
        assert_eq!(covers(&mp4, &part()), None);
        let mut hevc = part();
        hevc.video_codec = Some("hevc".into());
        assert_eq!(covers(&caps(2160), &hevc), None);
        let mut eac3 = part();
        eac3.default_audio = Some((1, "eac3".into()));
        assert_eq!(covers(&caps(2160), &eac3), None);
    }
}
