/// The source timeline behind one capability-authenticated HLS session.
/// Subtitle child requests resolve this instead of accepting a file id from
/// the URL, so one session capability can never be used to read another file.
///
/// HDR retains its established diagnostic declaration. SDR master variants
/// carry no `CODECS`.
#[derive(Debug, Clone, PartialEq)]
pub struct HlsContext {
    /// A versioned resolved output budget; absence preserves legacy metadata.
    pub bandwidth: Option<plurx_core::transcode::OutputBandwidth>,
    pub file_id: i64,
    pub start_seconds: f64,
    /// The source timestamp that this session's media calls t=0: its earliest
    /// packet, which may precede the first picture and, at a film's start, zero.
    /// Subtitle cue shifting uses this. `Session::media_origin_seconds` is the
    /// player's zero, and using it or `start_seconds` here misplaces cues.
    pub media_origin_seconds: f64,
    /// Where the media's own clock puts that t=0, in whole seconds
    /// (`rolling_copy_film_zero_seconds`). Zero for every other output.
    pub film_zero_seconds: u32,
    pub codecs: String,
    pub codec_facts: Option<FrozenHlsCodecFacts>,
    pub supplemental_codecs: Option<String>,
    /// Maximum video frame rate from the source probe. Apple requires this on
    /// every video variant in a multivariant playlist.
    pub frame_rate: Option<f64>,
}

impl HlsContext {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        self.codecs
            .capacity()
            .checked_add(
                self.supplemental_codecs
                    .as_ref()
                    .map_or(0, String::capacity),
            )?
            .checked_add(
                self.codec_facts
                    .as_ref()
                    .map_or(Some(0), FrozenHlsCodecFacts::requested_heap_bytes)?,
            )
    }
}

/// The frozen component facts of a session's output, separate from the
/// legacy diagnostic string. They are part of the producer identity and carry
/// the retained-output bandwidth. Missing audio is not evidence of a
/// video-only rendition.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FrozenHlsCodecFacts {
    video: Option<(String, CodecVideoOrigin)>,
    audio: CodecAudioFact,
    #[serde(skip_serializing_if = "Option::is_none")]
    retained_output: Option<RetainedOutputFacts>,
}

impl FrozenHlsCodecFacts {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    fn requested_heap_bytes(&self) -> Option<usize> {
        self.video
            .as_ref()
            .map_or(0, |(codec, _)| codec.capacity())
            .checked_add(match &self.audio {
                CodecAudioFact::ResolvedOutput(codec) => codec.capacity(),
                _ => 0,
            })?
            .checked_add(self.retained_output.as_ref().map_or(Some(0), |output| {
                output
                    .artifact_id
                    .capacity()
                    .checked_add(output.output_identity.capacity())
            })?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedOutputFacts {
    pub artifact_id: String,
    pub output_identity: String,
    pub average_bps: u64,
    pub peak_bps: u64,
}

impl RetainedOutputFacts {
    pub fn valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.artifact_id).is_ok()
            && self.output_identity.len() == 64
            && self
                .output_identity
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit())
            && self.average_bps > 0
            && self.peak_bps > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
enum CodecVideoOrigin {
    QualifiedEncoder,
    OutputInit,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
enum CodecAudioFact {
    Unknown,
    Absent,
    ResolvedOutput(String),
    LegacyAacEncode,
}

impl FrozenHlsCodecFacts {
    pub fn encoded(plan: &plurx_core::transcode::ResolvedTranscode) -> Self {
        let mut facts = Self::audio(
            plan.options().audio.as_ref(),
            plan.options().input_has_audio,
            true,
        );
        facts.video = plan
            .output_contract()
            .sdr_avc()
            .map(|proof| (proof.codec().to_owned(), CodecVideoOrigin::QualifiedEncoder));
        facts
    }

    pub fn audio(
        delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
        has_audio: bool,
        legacy_aac_encode: bool,
    ) -> Self {
        use plurx_core::playback::audio::AudioAction;
        let audio = match delivery {
            Some(delivery) if !delivery.valid_snapshot() => CodecAudioFact::Unknown,
            Some(delivery) if matches!(delivery.action, AudioAction::None) => {
                CodecAudioFact::Absent
            }
            // The copied name does not distinguish AAC-LC from HE-AAC;
            // this path has no frozen output AudioSpecificConfig yet.
            Some(delivery) if matches!(&delivery.action, AudioAction::Copy { codec, .. } if codec == "aac") => {
                CodecAudioFact::Unknown
            }
            Some(delivery) => audio_sample_type(delivery.codec())
                .map(|codec| CodecAudioFact::ResolvedOutput(codec.to_owned()))
                .unwrap_or(CodecAudioFact::Unknown),
            None if !has_audio => CodecAudioFact::Absent,
            None if legacy_aac_encode => CodecAudioFact::LegacyAacEncode,
            None => CodecAudioFact::Unknown,
        };
        Self {
            video: None,
            audio,
            retained_output: None,
        }
    }

    /// The producer encodes the audio with the legacy AAC arguments: no typed
    /// delivery, and the input has audio.
    pub fn legacy_aac_encode(&self) -> bool {
        matches!(self.audio, CodecAudioFact::LegacyAacEncode)
    }

    pub fn with_retained_output(mut self, facts: Option<RetainedOutputFacts>) -> Self {
        self.retained_output = facts;
        self
    }

    pub fn retained_bandwidth(&self) -> Option<plurx_core::transcode::OutputBandwidth> {
        self.retained_output
            .as_ref()
            .map(|facts| plurx_core::transcode::OutputBandwidth {
                average_bps: facts.average_bps,
                peak_bps: facts.peak_bps,
            })
    }

    pub fn bind_output_avc_init(&mut self, codec: String) {
        self.video = Some((codec, CodecVideoOrigin::OutputInit));
    }

    pub fn bind_output_hevc_init(&mut self, codec: String) {
        self.video = Some((codec, CodecVideoOrigin::OutputInit));
    }
}

#[derive(Debug, Clone, Copy)]
pub struct CopySessionOptions {
    pub transcode_audio: bool,
    pub preserve_dolby_vision: bool,
    /// Rewrite Profile 7 RPUs to Profile 8.1 in the fragments the copy pipe
    /// writes. Only ever set beside `preserve_dolby_vision`.
    pub convert_dolby_vision: bool,
    /// See `SessionKind::Copy::dual_layer_as_copied`.
    pub dual_layer_as_copied: bool,
    /// The stripped copy should carry the title's generated HDR10+: the
    /// request's display reported no peak to target
    /// (`hdr10plus_copy_serving::wants_generated`). The start still needs a
    /// current scan and a proved clock before it carries it.
    pub hdr10plus_generated: bool,
}

pub fn audio_sample_type(codec: Option<&str>) -> Option<&'static str> {
    match codec {
        Some("aac") => Some("mp4a.40.2"),
        Some("ac3" | "ac-3") => Some("ac-3"),
        Some("eac3" | "eac-3" | "ec-3") => Some("ec-3"),
        Some("mp3") => Some("mp4a.40.34"),
        Some("alac") => Some("alac"),
        Some("flac") => Some("fLaC"),
        // ISO/IEC 23003-5 integer PCM: the object render's 7.1.4 s24le.
        Some("pcm_s24le") => Some("ipcm"),
        Some("truehd") => Some("mlpa"),
        Some("dts") => Some("mp4a.A9"),
        _ => None,
    }
}

/// The variant bandwidth of a copy whose audio is the object render. The
/// render is 12-channel 24-bit PCM, 13.824 Mb/s, several times the TrueHD it
/// replaces, so the source's container rate (the legacy copy declaration)
/// would understate the variant and AVPlayer would plan its buffer for a
/// fraction of the real rate. The probe has no per-track rate to take the
/// replaced TrueHD off, so the declaration adds the render to the container
/// rate and errs high. `None` for every other delivery keeps its existing
/// declaration.
pub fn object_render_bandwidth(
    file: &plurx_core::domain::MediaFile,
    delivery: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> Option<plurx_core::transcode::OutputBandwidth> {
    let rendered = delivery
        .filter(|delivery| delivery.is_object_render())?
        .bitrate_kbps()?;
    let bps = u64::try_from(file.bitrate?)
        .ok()?
        .saturating_add(u64::from(rendered) * 1_000);
    Some(plurx_core::transcode::OutputBandwidth {
        average_bps: bps,
        peak_bps: bps,
    })
}

fn audio_track(
    file: &plurx_core::domain::MediaFile,
    selected: Option<i64>,
) -> Option<&plurx_core::domain::AudioStream> {
    selected
        .and_then(|index| file.audio_streams.iter().find(|track| track.index == index))
        .or_else(|| file.audio_streams.iter().find(|track| track.default))
        .or_else(|| file.audio_streams.first())
}

/// RFC 6381 sample type for audio that is being *copied* into the HLS
/// rendition.
///
/// Unknown copied formats stay unknown; they are never labelled AAC.
fn copied_audio_codec(
    file: &plurx_core::domain::MediaFile,
    selected: Option<i64>,
) -> Option<&'static str> {
    let codec = audio_track(file, selected).map(|track| track.codec.as_str());
    // TrueHD and DTS need a frozen typed delivery to establish the muxed entry.
    audio_sample_type(codec.filter(|codec| !matches!(*codec, "truehd" | "dts")))
}

/// What a copy with no post-mux converter can actually deliver, given what
/// the decision asked for.
///
/// The takeover muxer and the structural legacy fallback run one ffmpeg and
/// have nowhere to put the RPU rewrite, so a decision that asked for a
/// conversion has to give up its **preservation** here, not just its
/// conversion. A fresh GOP-aware copy does have that rewrite and deliberately
/// bypasses this narrowing for a conversion request.
///
/// The failure that closes: `decide` answers `preserve = true` for every
/// converting client, because the RPUs must survive the bitstream filter for
/// the conversion to have anything to rewrite. Carrying that `true` onto a
/// path with no conversion in it keeps the Profile 7 RPUs *and* the type-63
/// enhancement layer and copies the source's own Profile 7 configuration
/// record through — handing dual-layer Dolby Vision to a client whose caps say
/// it decodes 8 and not 7. That is a black screen, where the strip this
/// produces is the HDR10 base the same client was getting before the
/// conversion existed and can certainly play.
///
/// Dropping the conversion flag matters for a different reason and both are
/// load-bearing: it is what the playlist and the create response's badge are
/// computed from, so leaving it set advertises `dvh1.08.LL` and badges
/// `dolby_vision` over a stream this path stripped to HDR10.
///
/// **The conversion flag is not the whole question, and keying only on it left
/// the guard blind.** It asks "was a conversion requested?" when what this path
/// has to answer is "can what it is about to emit be decoded?" — and those come
/// apart whenever `preserve` arrives without `convert`. Every way that pair can
/// be split ends here: a session built by an older node during a rolling
/// upgrade, an operator with the conversion turned off, a row whose Dolby
/// Vision columns are missing so [`plurx_core::playback::file_can_convert_to_p81`]
/// refuses it, a future caller that sets one field and not the other. In each
/// of them `preserve && !convert` is `true`, and on a path with no RPU rewrite
/// in it that means the source's own configuration record, its RPUs and its
/// type-63 enhancement layer, handed over intact.
///
/// So the second half of the guard asks the **file**, which this path always
/// has and can never be wrong about, rather than a flag that travelled: a
/// dual-layer source is not preserved by a copy that will not convert it —
/// unless the reviewed plan says the client enumerated that very profile
/// (`dual_layer_as_copied`, derived by `apply_plan_review` from the client's
/// own capabilities, never echoed). plurx Player is such a client: it composes
/// the enhancement layer itself, and narrowing it to the base layer took its
/// Dolby Vision away on every Profile 7 title.
///
/// A separate value rather than a mutation, so the caller keeps the decision's
/// answer to log the difference.
pub fn served_copy_options(
    file: &plurx_core::domain::MediaFile,
    options: CopySessionOptions,
) -> CopySessionOptions {
    let preserve_dolby_vision = options.preserve_dolby_vision
        && !options.convert_dolby_vision
        && (!plurx_core::playback::dolby_vision_is_dual_layer(file)
            || options.dual_layer_as_copied);
    CopySessionOptions {
        preserve_dolby_vision,
        convert_dolby_vision: false,
        dual_layer_as_copied: options.dual_layer_as_copied && preserve_dolby_vision,
        ..options
    }
}

pub fn copied_hls_codecs(
    file: &plurx_core::domain::MediaFile,
    audio_index: Option<i64>,
    options: CopySessionOptions,
    probe_json: Option<&str>,
) -> (String, Option<String>) {
    let mut supplemental = None;
    let video = match file.video_codec.as_deref() {
        // A converting copy is described by what it PRODUCES, not by what the
        // source's own ffprobe record says. The source is Profile 7, so every
        // arm below would answer `dvh1.07.06` — advertising the one profile
        // this client's caps said it cannot decode, over media whose sample
        // entry is `hvc1` and whose configuration record plurx wrote as
        // profile 8. Two lies at once, to the only client class that ever
        // reaches this branch.
        Some("hevc" | "h265") if options.convert_dolby_vision => {
            let level = file.dolby_vision.level.unwrap_or(6);
            // The compatibility id says what a non-Dolby-Vision client sees of
            // the base layer, and 8.1 is the HDR10 spelling — which is what
            // `file_can_convert_to_p81` required to route here at all.
            supplemental = Some(format!("dvh1.08.{level:02}/db1p"));
            // …and the base entry stays `hvc1`, because Profile 8.1 is a
            // backward-compatible enhancement of HDR10 and Apple's contract
            // requires a compatible stream to keep it. The profile is declared
            // by SUPPLEMENTAL-CODECS above, which is a codec string rather
            // than a sample-entry fourcc.
            hevc_hls_codec(probe_json).unwrap_or_else(|| "hvc1".to_owned())
        }
        Some("hevc" | "h265")
            if options.preserve_dolby_vision && file.hdr.as_deref() == Some("dolby_vision") =>
        {
            match dolby_vision_hls_config(probe_json) {
                Some(config) if config.profile == 8 && config.compatibility_id == Some(1) => {
                    supplemental = Some(format!("{}/db1p", config.codec));
                    hevc_hls_codec(probe_json).unwrap_or_else(|| "hvc1".to_owned())
                }
                Some(config) if config.profile == 8 && config.compatibility_id == Some(4) => {
                    supplemental = Some(format!("{}/db4h", config.codec));
                    hevc_hls_codec(probe_json).unwrap_or_else(|| "hvc1".to_owned())
                }
                Some(config) => config.codec,
                None => "dvh1".to_owned(),
            }
        }
        Some("hevc" | "h265") => hevc_hls_codec(probe_json).unwrap_or_else(|| "hvc1".to_owned()),
        Some("h264" | "avc") => avc_hls_codec(probe_json).unwrap_or_else(|| "avc1".to_owned()),
        _ => "unknown".to_owned(),
    };
    let audio = if options.transcode_audio {
        (!file.audio_streams.is_empty()).then_some("mp4a.40.2")
    } else {
        copied_audio_codec(file, audio_index)
    };
    (
        audio.map_or_else(|| video.clone(), |audio| format!("{video},{audio}")),
        supplemental,
    )
}

/// AVPlayer accepts a media playlist without codec metadata, but a
/// multivariant playlist has to describe Dolby Vision with its RFC 6381
/// profile and level. A bare `dvh1` makes an otherwise playable copied stream
/// fail during asset preparation. The scanner keeps ffprobe's DOVI
/// configuration record verbatim, so use the exact values that are also
/// carried by the remuxed sample entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DolbyVisionHlsConfig {
    codec: String,
    profile: u64,
    compatibility_id: Option<u64>,
}

fn video_probe_stream(probe_json: Option<&str>) -> Option<serde_json::Value> {
    let probe: serde_json::Value = serde_json::from_str(probe_json?).ok()?;
    probe
        .get("streams")?
        .as_array()?
        .iter()
        .find(|stream| stream.get("codec_type").and_then(|value| value.as_str()) == Some("video"))
        .cloned()
}

fn dolby_vision_hls_config(probe_json: Option<&str>) -> Option<DolbyVisionHlsConfig> {
    let video = video_probe_stream(probe_json)?;
    let dovi = video
        .get("side_data_list")?
        .as_array()?
        .iter()
        .find(|side| {
            side.get("side_data_type")
                .and_then(|value| value.as_str())
                .is_some_and(|kind| kind.contains("DOVI") || kind.contains("Dolby Vision"))
        })?;
    let profile = dovi.get("dv_profile")?.as_u64()?;
    let level = dovi.get("dv_level")?.as_u64()?;
    Some(DolbyVisionHlsConfig {
        codec: format!("dvh1.{profile:02}.{level:02}"),
        profile,
        compatibility_id: dovi
            .get("dv_bl_signal_compatibility_id")
            .and_then(serde_json::Value::as_u64),
    })
}

/// RFC 6381 HEVC identifier for the HDR10/HLG base layer used by a
/// backward-compatible Dolby Vision stream. The sources plurx copies are
/// Main/Main10, and ffprobe's numeric `level` is already the value RFC 6381
/// places after the tier letter (for example 150 for HEVC level 5.0).
fn hevc_hls_codec(probe_json: Option<&str>) -> Option<String> {
    let video = video_probe_stream(probe_json)?;
    let (profile, compatibility) = match video.get("profile")?.as_str()? {
        // RFC 6381 writes HEVC compatibility flags in reverse bit order.
        // Apple's HLS appendix consequently spells these `1.6` and `2.4`,
        // not the raw ffprobe/HEVC bit masks `60000000` and `20000000`.
        "Main" => (1, "6"),
        "Main 10" => (2, "4"),
        _ => return None,
    };
    let level = video.get("level")?.as_u64()?;
    let tier = if video.get("tier").and_then(serde_json::Value::as_str) == Some("High") {
        'H'
    } else {
        'L'
    };
    Some(format!("hvc1.{profile}.{compatibility}.{tier}{level}.B0"))
}

fn avc_hls_codec(probe_json: Option<&str>) -> Option<String> {
    let video = video_probe_stream(probe_json)?;
    let profile = match video.get("profile")?.as_str()? {
        "Baseline" | "Constrained Baseline" => 66_u8,
        "Main" => 77,
        "High" => 100,
        _ => return None,
    };
    let level = video.get("level")?.as_u64()?;
    let level = u8::try_from(level).ok()?;
    Some(format!("avc1.{profile:02x}00{level:02x}"))
}

#[cfg(test)]
mod object_render_tests {
    use super::*;
    use plurx_core::playback::audio::AudioDelivery;

    fn file(bitrate: Option<i64>) -> plurx_core::domain::MediaFile {
        plurx_core::domain::MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path: "/m/film.mkv".into(),
            size: 1,
            mtime: 1,
            duration_ms: Some(1_000),
            container: Some("matroska".into()),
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
            bitrate,
            audio_streams: Vec::new(),
            subtitle_streams: Vec::new(),
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        }
    }

    fn delivery(action: serde_json::Value) -> AudioDelivery {
        serde_json::from_value(serde_json::json!({"action": action, "reason": "test"}))
            .expect("delivery")
    }

    #[test]
    fn the_object_render_adds_its_pcm_rate_to_the_copy_declaration() {
        let render = delivery(serde_json::json!({
            "kind": "encode", "codec": "pcm_s24le", "channels": 12, "layout": "7.1.4",
            "bitrate_kbps": 13824, "sample_rate": 48000
        }));
        let bandwidth = object_render_bandwidth(&file(Some(4_719_706)), Some(&render))
            .expect("render bandwidth");
        assert_eq!(bandwidth.average_bps, 18_543_706);
        assert_eq!(bandwidth.peak_bps, 18_543_706);
        assert_eq!(audio_sample_type(Some("pcm_s24le")), Some("ipcm"));

        // Every other delivery, or an unknown source rate, keeps the legacy
        // declaration.
        let flac = delivery(serde_json::json!({
            "kind": "encode", "codec": "flac", "channels": 8, "layout": "7.1",
            "bitrate_kbps": 9216, "sample_rate": 48000
        }));
        assert_eq!(
            object_render_bandwidth(&file(Some(4_719_706)), Some(&flac)),
            None
        );
        assert_eq!(object_render_bandwidth(&file(None), Some(&render)), None);
        assert_eq!(object_render_bandwidth(&file(Some(1)), None), None);
    }
}
