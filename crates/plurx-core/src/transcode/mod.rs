//! Transcode pipeline: pick an encoder, build the ffmpeg argument graph.
//!
//! The verdict of whether to transcode comes from [`crate::playback`]; this
//! module turns "transcode this file for that profile" into a concrete ffmpeg
//! invocation that produces HLS. Hardware *encode* is the big CPU win and is
//! selected per detected capability (NVENC/QSV/VAAPI/VideoToolbox), with a
//! software x264 fallback; HDR→SDR tone-mapping and subtitle burn-in run as
//! filters (ARCHITECTURE §3).
//!
//! The video path between decode and encode is a [`Pipeline`] — either the CPU
//! chain that downloads every frame to tone-map it in float, or one of the
//! graphs that keeps frames on the GPU. Which a node uses is decided by probe,
//! not by version (PERF-PLAN §5).

pub mod audio_packets;
mod avc_qualification;
pub mod burn_color;
mod decode;
pub mod decoder_inventory;
mod dolby;
pub mod dv_ext_blocks;
pub mod dv_fel_qualification;
pub mod dv_m7_receipt;
pub mod dv_m7_scoring;
pub mod dv_processing;
pub mod dv_refit;
pub mod dv_refit_quick;
pub mod dv_refit_serve;
pub mod dv_refit_title;
pub mod dvconvert;
mod encoder;
mod enhancement_rate;
pub mod hdr10plus_scan;
pub mod health;
pub mod hevc_census;
mod hevc_scan;
mod macos;
pub mod manifest;
mod pipeline;
pub mod progress;
mod recipe;
pub mod rolling_hdr10plus;
pub mod split_master;
pub mod truehd;
mod vod;
mod vod_copy_layout;
pub mod vod_hdr10plus;

pub use avc_qualification::QualifiedSdrAvc;
pub use decode::{
    continuous_avc_envelope_accepts, plan_can_name_decoder, resolve_transcode,
    ArtifactQualification, AttemptRestrictions, AutoQualityRateProfile, CapabilityStatus,
    CompletedReconstructedOutputPlan, DecodeBackend, DecodeCacheIdentity, DecodeCapabilities,
    DecodeCapability, DecodeCapabilitySnapshotIdentity, DecodeCatalogMetadata, DecodeEvidence,
    DecodeFacts, DecodePlanPolicy, DecodePolicySnapshot, DecodeReason, DecodeSourceIdentity,
    DecodeSurfaceContract, Deinterlace, DynamicRangeClass, FrameDomain, FrameRate,
    FrameRateProvenance, InterlaceVerdict, NormalizedGeometry, OutputBandwidth,
    OutputMetadataPolicy, OutputWidthRule, PlanError, PlanSourceBinding, PresentationContract,
    Rational, ResolvedDecode, ResolvedTranscode, SoftwareDecoder, StreamSelectionProvenance,
    SubtitleRendering, ToneMapPeakSource, TranscodeMediaOptions, TranscodeRequest,
    VideoSampleEnvelope, HEALTH_QUALIFIED_ARTIFACT_NAMESPACE, HEVC_SCAN_PROBE_KEY,
    RESOLVED_TRANSCODE_PLAN_VERSION, UNQUALIFIED_ARTIFACT_NAMESPACE,
};
pub use dolby::{
    LinuxDolbyContext, LinuxDolbyExecutionBinding, LinuxDolbyIdentity, LinuxDolbyObservation,
    LinuxExecutionObject, LinuxExecutionObjectKind, LinuxSourceClockAssociation,
    StrictDolbyImplementation, StrictDolbyPolicy,
};
pub use encoder::{
    benchmark_encoder, detect_encoders, detect_video_decoders, hevc_level_for,
    reconstructed_p81_video_kbps, reconstructed_p81_window_encode_args,
    source_copy_hdr10_video_kbps, vaapi_device, validate_quality_rate_control,
    validate_quality_rate_control_yielding, vbv_maxrate_bps, vbv_maxrate_kbps,
    CompletedReconstructedOutputContract, EffectiveRateControl, Encoder, EncoderCaps,
    EncoderDeviceBinding, GraphicsDevice, OutputCodecContract, OutputGrade,
    QualityRateControlValidation, QualityRc, RateMode, VaapiHdrPolicy, VideoCodec,
    RECONSTRUCTED_P81_RECIPE,
};
pub use enhancement_rate::{
    enhancement_source_budget, enhancement_stream_rate, source_hevc_level_idc,
    validate_encoded_enhancement_envelope, EnhancementRateEnvelope, EnhancementRateLimits,
    EnhancementRateProvenance,
};
pub use macos::{
    MacosProcessingAvailability, MacosProcessingContext, MacosProcessingGraph,
    MacosProcessingIdentity, MacosProcessingSelection, MACOS_PROCESSING_GRAPH_REVISION,
};
pub use pipeline::{Pipeline, ReconstructedPqInput, CANDIDATES as PIPELINE_CANDIDATES};
pub use recipe::{PipelineDigest, Recipe, CACHE_RECIPE_VERSION};
pub(crate) use vod::VOD_AAC_MAX_SEGMENT_TICKS;
pub use vod::{
    vod_audio_anchor, vod_completed_reconstructed_pipe_args, vod_pipe_args,
    vod_pipe_args_with_reorder, vod_pipe_args_with_source_clock, vod_reconstructed_pipe_args,
    vod_reconstructed_video_origin, vod_shared_audio_args, vod_shared_audio_plan,
    vod_split_media_playlist, VodCopyVideoRendition, VodFrameGrid, VodPresentationFamily,
    VodRenditionBandwidth, VodSharedAudioRecipe, VodSharedAudioRendition, VodSourceAudio,
    VodSourceClock, VodSplitCopyFamily, VodSplitSoundtrack, VodVideoFamily, VodVideoRung,
    VOD_AAC_FRAME_SAMPLES, VOD_AUDIO_RATE, VOD_HEVC_SAMPLE_ENTRY, VOD_SHARED_AUDIO_CPU_THREADS,
};

pub use vod_copy_layout::{VodCopyLayout, VodSoundtrackIdentity, VodSplitVideoIdentity};

use crate::domain::MediaFile;
use std::path::PathBuf;

/// Segment length for on-the-fly HLS, in seconds. Keyframes are forced to
/// align to this so segments are independently decodable.
///
/// This is the floor under time-to-first-frame, and it is a hard one: a player
/// cannot start on half a segment, so nothing plays until one whole segment
/// exists. At 4 s a session that encodes at 1× spent four seconds producing
/// the thing the viewer is waiting for, before any of the rest of the start
/// path even begins. Two halves that (PERF-PLAN §4.4).
///
/// The costs are real and small: twice the playlist churn and segment
/// requests (nothing at these sizes), a denser forced-keyframe grid worth a
/// few percent of compression at a given bitrate, and double the per-segment
/// mux overhead. The copy path cannot force keyframes at all — there
/// `hls_time` is only a floor and real segmentation follows the source's GOP —
/// so 2 s helps copy when the source GOP is short and never hurts it.
///
/// It is also the unit of every boundary the cluster failover contract talks
/// about (`docs/cluster/PHASE3-SPIKE.md`): a session restarted on another node resumes
/// at `N * SEGMENT_SECONDS`. Nothing may hardcode the number — the spike
/// measured 4, this is now 2, and the property holds for any fixed length. A
/// second copy of the value is a failover bug waiting for the day it changes
/// again.
pub const SEGMENT_SECONDS: u32 = 2;

/// Segment floor for the COPY path, and deliberately not [`SEGMENT_SECONDS`].
///
/// On a copy, `hls_time` is a floor under cuts that can only happen at source
/// keyframes — and every cut costs a frame. The one-stream experiment
/// (docs/streaming/STUTTER-4K.md §5.3ter) proved it: the same open-GOP bitstream plays
/// 1781 frames with ZERO drops as one continuous stream, and drops exactly
/// one leading picture per segment start when fragmented, in Chrome's MSE
/// and Safari's native player alike. Only the segment-START keyframe gets
/// the random-access treatment; keyframes inside a segment decode
/// continuously and keep their leading pictures. So boundary count is the
/// drop count, and a 6 s floor cuts it ~3.4× against the ~1.75 s GOP grid.
///
/// Why 6 and not more: hls.js fetches whole segments into MediaSource, and
/// at the ~100 Mb/s this path carries a segment must stay comfortably inside
/// the byte-budgeted forward buffer (`bufferTargets`) — 6 s at 69 Mb/s is
/// ~52 MB against a 96 MB forward budget; 10 s would make one segment the
/// entire buffer. Why the transcode path stays at 2: its encoder produces at
/// ~1×, so a viewer waits for the whole first segment (TTFF), and its closed
/// GOP has no leading pictures to lose. The copy path bursts the first 90 s
/// at disk speed, so a 6 s first segment still exists in well under a
/// second.
///
/// Safe to diverge from [`SEGMENT_SECONDS`]: copy sessions are live-only —
/// never cached (no recipe hash to collide with) and outside the Phase 3
/// failover contract, which is about transcode sessions.
pub const COPY_SEGMENT_SECONDS: u32 = 6;

/// Hard byte ceiling on one copy-path segment.
///
/// The segmenter (`crate::fmp4`) holds fragments back until it finds a
/// keyframe a player can start on without discarding a leading picture. On a
/// stretch of film that offers no such point, "hold back" has to stop
/// somewhere, and bytes are the binding constraint here long before seconds
/// are: at the ~60 Mb/s a 4K remux carries, a segment is 7.5 MB a second.
///
/// **This number is the search window, and it was measured twice.** It first
/// shipped at 48 MB, chosen as half of `bufferTargets`' 96 MB forward budget
/// so MSE could hold two whole segments. That reasoning was arithmetic, and
/// the arithmetic missed something: at 58 Mb/s a 48 MB ceiling arrives 6.6
/// seconds in, so past the six-second floor the segmenter had **0.6 seconds**
/// — less than one GOP — to find a clean keyframe in. On *reference film G* (2024),
/// whose clean points come every 2.3 s, that produced 5.9 dropped frames a
/// minute against ffmpeg's own muxer at 8.0: a segmenter barely beating the
/// thing it replaced, on a source full of the cut points it was looking for.
/// `scripts/gop-census --sweep` is the instrument that showed it.
///
/// 64 MB opens the window to 2.8 seconds — about three and a half GOPs — and
/// takes the same file to 1.9 drops a minute, 4.2x better than the muxer. The
/// ceiling on going further is the SourceBuffer quota, and it is a
/// measurement rather than a budget: a real hls.js in headless Chromium, fed
/// a 59.6 Mb/s stream cut at each size with the shipped `bufferTargets()`
/// numbers (13 s forward / 4 s back), reports zero quota events at 48 and 64
/// MB, and `bufferFullError` at 80 MB and above — repeatably, in every run.
/// Peak buffered bytes were identical (155 MB) in all four arms, so what
/// fails at 80 MB is not the total: it is the size of a single append, which
/// is a limit no byte budget on the client side can be traded against.
///
/// So 64 MB is the last rung that measured clean, and the "two whole
/// segments" framing it replaces was never the thing that mattered.
pub const COPY_SEGMENT_MAX_BYTES: usize = 64 * 1024 * 1024;

/// Duration floor for the FIRST copy segment, and only the first.
///
/// A player starting a live EVENT playlist has exactly one segment of runway,
/// because that is all the playlist holds when it loads it; its next chance to
/// learn any other segment exists is one `EXT-X-TARGETDURATION` away. So the
/// first segment being long is not a small cost — it is the whole startup
/// buffer. Two seconds means the first reload lands with time to spare, and
/// by then the session's burst has filled the playlist and the question never
/// arises again.
///
/// It also puts the first frame on screen sooner: nothing plays until one
/// whole segment exists.
///
/// Costs at most one extra boundary per session, and usually not even that —
/// the cut still has to land on a keyframe with nothing to discard, which on a
/// source with clean points every couple of seconds it will.
pub const COPY_FIRST_SEGMENT_SECONDS: u32 = 2;

/// Secondary ceiling, in seconds, for sources whose bytes never pile up.
///
/// A 3 Mb/s home video would reach [`COPY_SEGMENT_MAX_BYTES`] after two
/// minutes, and `EXT-X-TARGETDURATION` has to be declared up front and may
/// never decrease — so without a duration ceiling the playlist would have to
/// promise something absurd on session one to stay honest on session two.
/// Fifteen seconds keeps the tag believable and still leaves the floor plenty
/// of room to find a clean point on any normal GOP grid.
///
/// The two ceilings meet at about 34 Mb/s (64 MB ÷ 15 s), and they meet
/// rather than cross: below that the duration ceiling binds and a segment is
/// under 64 MB, above it the byte ceiling binds and a segment is under 15 s.
/// So one published segment is at most [`COPY_SEGMENT_MAX_BYTES`] plus the
/// fragment that crossed it, at any bitrate — which is the property the
/// SourceBuffer measurement was taken against.
///
/// It spent a day at 6 s, chasing a once-per-film freeze, and came back. The
/// freeze was the client starting at the live edge and catching the producer
/// — shrinking segments only scaled it down (8.8 s frozen at 9.2 s in became
/// 5.5 s at 6.0 s), because the freeze length *is* one segment's production
/// time. The publish gate ([`COPY_PUBLISH_GATE_SEGMENTS`]) removes it
/// outright, at which point a 6 s ceiling was pure cost: boundaries on every
/// low-bitrate source, each one a dropped frame on an open-GOP disc, buying
/// nothing.
pub const COPY_SEGMENT_MAX_SECS: u32 = 15;

/// Immutable `EXT-X-TARGETDURATION` for an unfinished rolling presentation.
///
/// [`COPY_SEGMENT_MAX_SECS`] remains the preferred place to cut. This is a
/// separate hard presentation contract: every advertised `EXTINF` must fit it
/// exactly, including a fragment that crosses the preferred cut and an
/// audio-only tail at end of stream. Keeping the values separate prevents an
/// unknown GOP from being treated as if it were the one-second difference.
pub const ROLLING_PRESENTATION_TARGET_SECS: u32 = 16;

/// The copy writer exposes its first complete segment and verified init.
/// Rolling publication owns the bootstrap and replenishment phase; collecting
/// a second duration cushion here would charge startup twice. Zero removes
/// only the duration gate: no partial fragment or unvalidated init is served.
pub const COPY_PUBLISH_GATE_SECS: u32 = 0;

/// The bitstream filter every copied HEVC stream gets before a client sees it.
///
/// Two kinds of NAL unit ride inside a `-c:v copy` that have no business on
/// this wire. In-band parameter sets (VPS/SPS/PPS, types 32–34): a
/// Blu-ray-lineage stream repeats all three at every IRAP and copy preserves
/// them, but the `hvc1` sample entry tagged just above *promises they are not
/// there* (ISO 14496-15 — parameter sets live in the sample entry only, which
/// ffmpeg's hvcC already carries). So every fragment used to open with a spec
/// violation, at exactly the boundary cadence of the 4K stutter this exists
/// to fix (docs/streaming/STUTTER-4K.md §5.0). And Dolby Vision's EL/RPU units (62/63):
/// tagging `hvc1` rather than `dvh1`/`dvhe` already forecloses any client
/// engaging DV on this path, so those units are dead weight in every access
/// unit — the browser's parser steps over them, and the base layer is
/// HDR10-compatible on its own.
///
/// Removing them is not a transcode. Verified 2026-07-29 on a repeat-headers
/// open-GOP fixture: `framemd5` of the decoded output is bit-identical with
/// and without, HDR10 static metadata (SEI, type 39) survives, and hvcC in
/// the init segment is untouched. A measured side effect worth having:
/// routing copy through a bitstream filter makes ffmpeg re-derive packet
/// timing through the parser, so sample durations land exactly on the frame
/// grid (1001/24000 at 23.976) instead of carrying the MKV's millisecond
/// rounding — which also zeroes the sub-frame presentation overlap the plain
/// copy left at every segment join.
///
/// One more thing a Dolby Vision source has to shed, learned from Safari on
/// an M3 Max (docs/streaming/STUTTER-4K.md): the *container signaling*. Stripping the
/// RPU/EL NAL units leaves the stream's DOVI configuration side data intact,
/// and the muxer writes it out as a `dvcC` box — a stream that DECLARES
/// Dolby Vision Profile 7 (the dual-layer Blu-ray profile no browser and no
/// Apple device supports) while carrying none of its data. Chrome ignores
/// the box; VideoToolbox honours it, and Safari answered with a software
/// decode of 4K10 HEVC on hardware that has a dedicated HEVC block. The
/// `dovi_rpu=strip=1` filter (ffmpeg ≥ 7.1) removes the RPUs *and* the DOVI
/// side data, so nothing is left to write a `dvcC` from and the stream is
/// signalled as what it now is: plain HDR10.
pub fn hevc_copy_bsf(hdr: Option<&str>, have_dovi_bsf: bool) -> String {
    hevc_copy_bsf_for_client(hdr, have_dovi_bsf, false)
}

/// Client-aware form of [`hevc_copy_bsf`]. A player that explicitly supports
/// this Dolby Vision profile receives its RPU/EL units unchanged; other
/// clients receive only the compatible HDR base.
pub fn hevc_copy_bsf_for_client(
    hdr: Option<&str>,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
) -> String {
    hevc_copy_bsf_for_copy(hdr, have_dovi_bsf, preserve_dolby_vision, false)
}

/// [`hevc_copy_bsf_for_client`] for a source whose in-band parameter sets
/// must reach the decoder (see [`hevc_copy_bsf_for_copy_retaining`]).
pub fn hevc_copy_bsf_for_client_retaining(
    hdr: Option<&str>,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    retain_parameter_sets: bool,
) -> String {
    hevc_copy_bsf_for_copy_retaining(
        hdr,
        have_dovi_bsf,
        preserve_dolby_vision,
        false,
        retain_parameter_sets,
    )
}

/// The same choice, told whether this copy also converts Profile 7 to 8.1.
///
/// A converting copy drops NAL type 63 — the enhancement layer, which Profile
/// 8.1 does not have and which no consumer decoder was ever going to use —
/// while keeping type 62, because the RPUs are what plurx rewrites after the
/// muxer. Every other Dolby Vision branch here keeps both or removes both,
/// since every other path is preserving the stream or stripping it; the
/// conversion is the only caller that wants exactly one.
///
/// Leaving the enhancement layer in would ship orphan type-63 units behind
/// RPUs that no longer reference them: a stream declaring single-layer
/// Profile 8.1 while carrying a second layer's data, which is bytes on the
/// wire that nothing will ever read.
pub fn hevc_copy_bsf_for_copy(
    hdr: Option<&str>,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    convert_dolby_vision: bool,
) -> String {
    hevc_copy_bsf_for_copy_retaining(
        hdr,
        have_dovi_bsf,
        preserve_dolby_vision,
        convert_dolby_vision,
        false,
    )
}

/// The same choice, told whether the source's in-band parameter sets have to
/// survive the copy.
///
/// Every branch of the historical filter deletes VPS/SPS/PPS (types 32-34),
/// which is only lossless when the in-band sets repeat the sample entry's
/// record. A chunk-encoded source that redefines them between shots decodes
/// against the record's stale definitions once they are gone — pink and green
/// blotches over a picture whose samples were copied unchanged. For such a
/// source ([`hevc_census`]) this keeps types 32-34 and changes nothing else:
/// the Dolby Vision layers are kept, dropped or partly dropped exactly as
/// before. A filter that would otherwise have nothing left to do is `null`
/// rather than absent, so the packets take the same bitstream-filter path
/// they always have.
pub fn hevc_copy_bsf_for_copy_retaining(
    hdr: Option<&str>,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    convert_dolby_vision: bool,
    retain_parameter_sets: bool,
) -> String {
    if retain_parameter_sets {
        return if hdr == Some("dolby_vision") && convert_dolby_vision {
            "filter_units=remove_types=63"
        } else if hdr == Some("dolby_vision") && preserve_dolby_vision {
            "null"
        } else if hdr == Some("dolby_vision") && have_dovi_bsf {
            "dovi_rpu=strip=1,filter_units=remove_types=62-63"
        } else if hdr == Some("dolby_vision") {
            "filter_units=remove_types=62-63"
        } else {
            "null"
        }
        .to_owned();
    }
    if hdr == Some("dolby_vision") && convert_dolby_vision {
        "filter_units=remove_types=32-34|63".to_owned()
    } else if hdr == Some("dolby_vision") && preserve_dolby_vision {
        "filter_units=remove_types=32-34".to_owned()
    } else if hdr == Some("dolby_vision") {
        if have_dovi_bsf {
            "dovi_rpu=strip=1,filter_units=remove_types=32-34|62-63".to_owned()
        } else {
            // Removes the layers but not the claim. See
            // `copy_leaves_a_stale_dolby_vision_record`: the caller has to
            // delete the record from the muxer's init afterwards, or this
            // filter reintroduces the exact stutter it exists to prevent.
            "filter_units=remove_types=32-34|62-63".to_owned()
        }
    } else {
        "filter_units=remove_types=32-34".to_owned()
    }
}

/// Whether the filter [`hevc_copy_bsf_for_copy`] just chose leaves the muxer
/// writing a Dolby Vision configuration record over a stream that no longer
/// has one.
///
/// True for exactly one branch: a Dolby Vision source being stripped on an
/// ffmpeg without `dovi_rpu`. `filter_units` removes the RPU and
/// enhancement-layer NAL units *by type*, and knows nothing about the DOVI
/// side data ffmpeg copied out of the source container — so movenc writes that
/// side data out as a `dvcC` declaring Profile 7 with `el_present_flag = 1`,
/// in front of a stream carrying neither layer.
///
/// That is not a cosmetic mismatch. Chrome ignores the box; VideoToolbox
/// honours it, and Safari answers a 4K10 HEVC stream so labelled with a
/// *software* decode on hardware that has a dedicated block for it — the
/// stutter `docs/streaming/STUTTER-4K.md` exists to fix, reintroduced by the filter
/// meant to prevent it. The half-strip is worse than either whole answer, so
/// the init must have the record removed
/// (`crate::fmp4::remove_dolby_vision_record`) before a client sees it.
///
/// It is reachable. The automatic ladder never picks this branch —
/// `dv_handling` gates a strip on `node.dv_strippable`, which is this same
/// `dovi_rpu` probe, and re-encodes instead. But forced Original means "no
/// video re-encode" whatever the ladder said, so it serves the copy, and the
/// comment claiming the client's error path rescues it assumed a client that
/// refuses the stream. Safari does not refuse it. It plays it, badly.
///
/// Derived from the same four inputs as the filter and deliberately in the
/// same function's module: the two answers are one decision, and a caller
/// reading them from different places could compensate for a filter it did not
/// get.
pub fn copy_leaves_a_stale_dolby_vision_record(
    hdr: Option<&str>,
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    convert_dolby_vision: bool,
) -> bool {
    hdr == Some("dolby_vision") && !convert_dolby_vision && !preserve_dolby_vision && !have_dovi_bsf
}

/// The timescale FFmpeg's MP4 muxer gives the copied video track.
///
/// Every copy recipe passes `-copytb 1`, so the muxed stream keeps the
/// source stream's time base and `movenc` takes its denominator, doubled
/// until it reaches 10000 (a Matroska 1/1000 becomes 16000). The stream is
/// the one `-map 0:v:0` selects: the first video stream, attached picture or
/// not. `None` when the stored probe names no usable video time base.
pub fn copy_mp4_video_timescale(probe_json: Option<&str>) -> Option<u32> {
    let probe = serde_json::from_str::<serde_json::Value>(probe_json?).ok()?;
    let stream = probe.get("streams")?.as_array()?.iter().find(|stream| {
        stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
    })?;
    let (num, den) = stream.get("time_base")?.as_str()?.split_once('/')?;
    let (num, mut den) = (
        num.trim().parse::<u32>().ok()?,
        den.trim().parse::<u32>().ok()?,
    );
    if num == 0 || den == 0 {
        return None;
    }
    while den < 10_000 {
        den = den.checked_mul(2)?;
    }
    Some(den)
}

/// Whether the stored probe describes HEVC with the smallest legal hvcC
/// record: the 23-byte fixed header followed by zero parameter-set arrays.
///
/// These Matroska files carry VPS/SPS/PPS only in-band. Removing NAL types
/// 32–34 before the fragmented-MP4 muxer sees them makes ffmpeg emit an empty
/// hvcC record, which neither our fragment reader nor a player can initialize
/// from. The copy path converts those packets through Annex B so ffmpeg's
/// `extract_extradata` filter can rebuild a complete hvcC before muxing.
pub fn hevc_parameter_set_promotion_required(source: &MediaFile, probe_json: Option<&str>) -> bool {
    hevc_parameter_set_promotion(CopyVideoProbeSource::from(source), probe_json)
}

fn hevc_parameter_set_promotion(source: CopyVideoProbeSource, probe_json: Option<&str>) -> bool {
    if !source.is_hevc {
        return false;
    }
    let Ok(probe) = serde_json::from_str::<serde_json::Value>(probe_json.unwrap_or_default())
    else {
        return false;
    };
    probe
        .get("streams")
        .and_then(serde_json::Value::as_array)
        .and_then(|streams| {
            streams.iter().find(|stream| {
                stream.get("codec_type").and_then(serde_json::Value::as_str) == Some("video")
                    && stream
                        .get("disposition")
                        .and_then(|value| value.get("attached_pic"))
                        .and_then(serde_json::Value::as_i64)
                        != Some(1)
            })
        })
        .and_then(|stream| stream.get("extradata_size"))
        .and_then(|size| {
            size.as_u64()
                .or_else(|| size.as_str().and_then(|value| value.parse().ok()))
        })
        == Some(23)
}

/// Scanner fields needed to resolve stored copy-video probe facts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyVideoProbeSource {
    pub is_hevc: bool,
    pub size: i64,
    pub mtime: i64,
}

impl From<&MediaFile> for CopyVideoProbeSource {
    fn from(source: &MediaFile) -> Self {
        Self {
            is_hevc: matches!(source.video_codec.as_deref(), Some("hevc" | "h265")),
            size: source.size,
            mtime: source.mtime,
        }
    }
}

/// Probe-derived fields of the copy-video recipe, independent of node policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyVideoProbeFacts {
    pub promotes_parameter_sets: bool,
    pub retains_parameter_sets: bool,
    pub packet_clock_timescale: Option<u32>,
    /// The stream that holds this source's enhancement layer and RPUs, when
    /// they are not in the picture's own stream.
    pub enhancement_track: Option<u8>,
}

impl CopyVideoProbeFacts {
    pub fn from_probe(source: CopyVideoProbeSource, probe_json: Option<&str>) -> Self {
        Self {
            promotes_parameter_sets: hevc_parameter_set_promotion(source, probe_json),
            retains_parameter_sets: hevc_census::in_band_parameter_sets_vary_for(
                source, probe_json,
            ),
            packet_clock_timescale: copy_mp4_video_timescale(probe_json),
            enhancement_track: probe_json
                .and_then(crate::scan::dv_layers::playable_enhancement_track),
        }
    }
}

/// Facts that determine the copied video byte stream.
///
/// Keeping this as one value prevents the index, production segmenter, and
/// cache identity from accidentally choosing different HEVC normalization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CopyVideoOptions {
    have_dovi_bsf: bool,
    preserve_dolby_vision: bool,
    promote_hevc_parameter_sets: bool,
    dv_convert: bool,
    dv_refit_digest: Option<[u8; 32]>,
    hdr10plus_generated_digest: Option<[u8; 32]>,
    retain_hevc_parameter_sets: bool,
    hevc_parameter_sets_vary: bool,
    packet_clock_timescale: Option<u32>,
    enhancement_track: Option<u8>,
    drop_dolby_vision_after_mux: bool,
}

impl CopyVideoOptions {
    pub const fn new(have_dovi_bsf: bool, preserve_dolby_vision: bool) -> Self {
        Self {
            have_dovi_bsf,
            preserve_dolby_vision,
            promote_hevc_parameter_sets: false,
            dv_convert: false,
            dv_refit_digest: None,
            hdr10plus_generated_digest: None,
            retain_hevc_parameter_sets: false,
            hevc_parameter_sets_vary: false,
            packet_clock_timescale: None,
            enhancement_track: None,
            drop_dolby_vision_after_mux: false,
        }
    }

    /// Let the reader of the pipe drop the Dolby Vision layers a stripping
    /// copy removes, instead of FFmpeg's bitstream filters.
    ///
    /// Any FFmpeg filter that parses HEVC units (`dovi_rpu`, `filter_units`)
    /// has two costs. It rebuilds every packet, which took ten times as long
    /// as the copy itself on a 50 Mb/s film. And with an `hvc1` tag the MOV
    /// muxer then deletes the in-band VPS/SPS/PPS, even the ones
    /// [`Self::with_parameter_set_retention`] asked to keep.
    ///
    /// Only for a pipe read by [`crate::copy_segmenter`], which does the drop.
    /// FFmpeg's own HLS writer and the fragment index have no such reader, so
    /// their argument builders turn this off again.
    pub const fn with_dolby_vision_dropped_after_mux(mut self, drop: bool) -> Self {
        self.drop_dolby_vision_after_mux = drop;
        self
    }

    /// Whether the pipe still carries Dolby Vision layers its reader must drop.
    ///
    /// A promoting copy needs its filter chain anyway, and a copy that does
    /// not retain parameter sets relies on the filter to delete them.
    pub fn drops_dolby_vision_after_mux(self, source: &MediaFile) -> bool {
        self.drop_dolby_vision_after_mux
            && self.retain_hevc_parameter_sets
            && !self.promote_hevc_parameter_sets
            && !self.preserve_dolby_vision
            && !self.dv_convert
            && source.hdr.as_deref() == Some("dolby_vision")
            && matches!(source.video_codec.as_deref(), Some("hevc" | "h265"))
    }

    /// Where a converting copy finds its RPUs, for a source that keeps them
    /// in a track of their own. A copy that does not convert never reads it.
    pub const fn with_enhancement_track(mut self, track: Option<u8>) -> Self {
        self.enhancement_track = track;
        self
    }

    /// The canonical MP4 track's timescale, in which the packet clock is
    /// written ([`copy_pipe_args_with_index_and_packet_clock`]).
    ///
    /// FFmpeg rounds a timestamp it synthesizes (Matroska stores none for
    /// decode) into each output's own time base, so a clock in the source's
    /// 1/1000 differs from the 1/16000 MP4 by a fraction of a millisecond and
    /// no sample can be associated with it. It is not part of the copied
    /// bytes or of `copy_video_args`, so it leaves the argv fingerprint alone.
    pub const fn with_packet_clock_timescale(mut self, timescale: Option<u32>) -> Self {
        self.packet_clock_timescale = timescale;
        self
    }

    pub const fn packet_clock_timescale(self) -> Option<u32> {
        self.packet_clock_timescale
    }

    /// Keep the source's in-band VPS/SPS/PPS in the copied stream.
    ///
    /// Set by [`CopyVideoOptions::from_probe`] from the source's stored
    /// [`hevc_census`] when its in-band parameter sets redefine what the
    /// sample entry says. It reaches the bitstream filter and therefore the
    /// argv fingerprint, so a retaining copy has its own fragment-index
    /// identity; a source whose in-band sets only repeat the record keeps the
    /// historical argv, bytes and identity unchanged. The segmenter reads it
    /// too ([`crate::fmp4::Segmenter::retaining_hevc_parameter_sets`]), or the
    /// merge would delete the very units the filter kept.
    pub const fn with_parameter_set_retention(mut self, retain: bool) -> Self {
        self.retain_hevc_parameter_sets = retain;
        self
    }

    /// Whether this copy keeps its in-band HEVC parameter sets.
    pub const fn retains_hevc_parameter_sets(self) -> bool {
        self.retain_hevc_parameter_sets
    }

    /// Whether the source's in-band parameter sets redefine the record, or, on
    /// a rolling copy, may do so because nobody has measured it yet
    /// ([`Self::with_rolling_census`]). A rolling copy keeps the sets of every title, so
    /// there retention alone does not say this. It decides from which point the
    /// rolling copy writes sets into bare keyframes, so it is in no argv, and
    /// a VOD copy, which reads the whole film first, does not ask it.
    pub const fn hevc_parameter_sets_vary(self) -> bool {
        self.hevc_parameter_sets_vary
    }

    /// What a rolling copy's writer assumes about the source's parameter sets,
    /// from the census in the catalog's stored probe.
    ///
    /// A start may plan from a probe it has just taken of the source, which
    /// has the media facts but not that record, so the record is read here.
    /// A revision with no record is copied like a varying one: the start does
    /// not wait for the census, and writing sets a constant title only repeats
    /// costs bytes, while leaving out sets a varying title redefines breaks a
    /// seek back.
    pub fn with_rolling_census(mut self, source: &MediaFile, stored_probe: Option<&str>) -> Self {
        self.hevc_parameter_sets_vary |=
            hevc_census::in_band_parameter_sets_vary(source, stored_probe)
                || hevc_census::needs_census(source, stored_probe);
        self
    }

    pub const fn with_parameter_set_promotion(mut self, required: bool) -> Self {
        self.promote_hevc_parameter_sets = required;
        self
    }

    /// Convert this source's Dolby Vision Profile 7 RPUs to Profile 8.1 on the
    /// way through (PLAYBACK-CAPS-V2-PLAN §4.8).
    ///
    /// Set by the decider when the source is Profile 7 with a compatible base
    /// and the client takes 8 but not 7 — which is every consumer Dolby Vision
    /// decoder, since dual-layer has never shipped outside Blu-ray hardware.
    ///
    /// It is a field of `CopyVideoOptions` for one reason beyond tidiness: the
    /// options render into `copy_video_args`, and the argv is what the
    /// fragment index is keyed by. A converted stream is a different stream
    /// and must get its own index identity, or a client would be served
    /// segments cut for the unconverted one.
    ///
    /// **Converting implies preserving**, and this method enforces it rather
    /// than trusting the caller. The decider reaches the conversion by way of
    /// a client that refuses Profile 7 — which is exactly the client `decide`
    /// answers `preserve_dolby_vision = false` for. That answer renders
    /// `dovi_rpu=strip=1,filter_units=remove_types=32-34|62-63`, which deletes
    /// the type-62 units this conversion exists to rewrite. The stage would
    /// then report `rpus: 0` and pass plain HDR10 through while the badge, the
    /// playlist and the configuration record all claimed Profile 8.1. There is
    /// no argv shape where a converting copy wants a stripping bitstream
    /// filter, so the invariant lives here and not in each caller (plan §4.8).
    pub const fn with_dolby_vision_conversion(mut self, convert: bool) -> Self {
        self.dv_convert = convert;
        if !convert {
            self.dv_refit_digest = None;
        }
        if convert {
            self.preserve_dolby_vision = true;
            self.hdr10plus_generated_digest = None;
        }
        self
    }

    /// Whether this copy converts Profile 7 to Profile 8.1.
    pub const fn converts_dolby_vision(self) -> bool {
        self.dv_convert
    }

    /// A fitted table is an output-affecting part of a converting copy.
    pub const fn with_dolby_vision_refit(mut self, digest: Option<[u8; 32]>) -> Self {
        self.dv_refit_digest = if self.dv_convert { digest } else { None };
        self
    }

    pub const fn dolby_vision_refit(self) -> Option<[u8; 32]> {
        self.dv_refit_digest
    }

    /// Write the per-shot HDR10+ a Dolby Vision title's scan generated
    /// (`store::hdr10plus_generated`) into a stripped copy's samples, for a
    /// display with no known peak. Only a stripping copy takes it: one that
    /// keeps or converts the RPUs is Dolby Vision, not HDR10. Like the refit
    /// digest it is an output-affecting fact, so it reaches the index
    /// identity and gives the carrying copy its own index.
    pub const fn with_hdr10plus_generated(mut self, digest: Option<[u8; 32]>) -> Self {
        self.hdr10plus_generated_digest = if self.preserve_dolby_vision || self.dv_convert {
            None
        } else {
            digest
        };
        self
    }

    pub const fn hdr10plus_generated(self) -> Option<[u8; 32]> {
        self.hdr10plus_generated_digest
    }

    pub fn from_probe(
        source: &MediaFile,
        probe_json: Option<&str>,
        have_dovi_bsf: bool,
        preserve_dolby_vision: bool,
    ) -> Self {
        Self::new(have_dovi_bsf, preserve_dolby_vision)
            .with_probe_facts(CopyVideoProbeFacts::from_probe(source.into(), probe_json))
    }

    pub const fn with_probe_facts(mut self, facts: CopyVideoProbeFacts) -> Self {
        self.hevc_parameter_sets_vary = facts.retains_parameter_sets;
        self.with_parameter_set_promotion(facts.promotes_parameter_sets)
            .with_parameter_set_retention(facts.retains_parameter_sets)
            .with_packet_clock_timescale(facts.packet_clock_timescale)
            .with_enhancement_track(facts.enhancement_track)
    }

    pub const fn promotes_parameter_sets(self) -> bool {
        self.promote_hevc_parameter_sets
    }

    pub const fn preserves_dolby_vision(self) -> bool {
        self.preserve_dolby_vision
    }

    /// Whether this copy's bitstream filter removes the Dolby Vision layers
    /// while leaving the muxer a record that still declares them.
    ///
    /// See [`copy_leaves_a_stale_dolby_vision_record`], which this is the
    /// options-shaped spelling of. It is a method rather than four arguments
    /// at each call site because the three flags it reads are private, and
    /// keeping them private is what stops a caller compensating for a filter
    /// it did not get.
    pub fn leaves_a_stale_dolby_vision_record(self, source: &MediaFile) -> bool {
        copy_leaves_a_stale_dolby_vision_record(
            source.hdr.as_deref(),
            self.have_dovi_bsf,
            self.preserve_dolby_vision,
            self.dv_convert,
        ) || self.drops_dolby_vision_after_mux(source)
    }
}

/// Historical name retained for callers that only configure Dolby Vision.
pub type DolbyVisionCopyOptions = CopyVideoOptions;

/// HEVC sample-entry tag for the copy output.
///
/// Dolby Vision Profiles 8.1 and 8.4 are backward-compatible enhancements of
/// HDR10 and HLG. Apple's HLS/ISOBMFF contract requires those streams to keep
/// the compatible `hvc1` base sample entry; the Dolby Vision profile is
/// advertised separately by `SUPPLEMENTAL-CODECS`. Non-compatible Dolby
/// Vision (such as Profile 5) remains `dvh1` when it is preserved.
pub fn hevc_copy_tag(hdr: Option<&str>, preserve_dolby_vision: bool) -> &'static str {
    hevc_copy_tag_for_format(hdr, None, preserve_dolby_vision)
}

/// Format-aware sample-entry choice for segmented copies, whose source model
/// includes the richer HDR compatibility label.
///
/// Prefer [`hevc_copy_tag_for_source`] where a whole `MediaFile` is in hand:
/// the label is the fallback answer, not the authoritative one.
pub fn hevc_copy_tag_for_format(
    hdr: Option<&str>,
    hdr_format: Option<&str>,
    preserve_dolby_vision: bool,
) -> &'static str {
    tag_for(
        hdr,
        compatible_base_from_label(hdr_format),
        preserve_dolby_vision,
    )
}

/// The sample-entry choice made from everything the source row knows.
pub fn hevc_copy_tag_for_source(source: &MediaFile, preserve_dolby_vision: bool) -> &'static str {
    tag_for(
        source.hdr.as_deref(),
        dolby_vision_has_compatible_base(source),
        preserve_dolby_vision,
    )
}

fn tag_for(hdr: Option<&str>, compatible_base: bool, preserve_dolby_vision: bool) -> &'static str {
    if hdr == Some("dolby_vision") && preserve_dolby_vision && !compatible_base {
        "dvh1"
    } else {
        "hvc1"
    }
}

/// Does this Dolby Vision source have a base layer a non-DV client can watch?
///
/// The stored compatibility id answers it directly — 1 and 6 are HDR10, 4 is
/// HLG, 2 is SDR, 0 is none — and the label parse is the fallback for rows
/// scanned before M2 populated the column. This is deliberately the same
/// precedence [`crate::playback`] uses, and it has to be: the two decide the
/// same question about the same row, and a row where they disagree is one
/// where the decider routes a copy that the argv builder then renders for a
/// different stream. A column-only row (the columns populated, no label
/// written) took the Profile 5 branch here while the decider called its base
/// HDR10-compatible — `-tag:v dvh1`, and no `-bsf:v` at all, so NAL types
/// 32-34 went unfiltered and the `hvc1` boundary-stutter fix was silently off.
fn dolby_vision_has_compatible_base(source: &MediaFile) -> bool {
    if let Some(compat) = source.dolby_vision.bl_compat_id {
        return matches!(compat, 1 | 4 | 6);
    }
    compatible_base_from_label(source.hdr_format.as_deref())
}

fn compatible_base_from_label(hdr_format: Option<&str>) -> bool {
    hdr_format.is_some_and(|format| {
        format.contains("HDR10-compatible") || format.contains("HLG-compatible")
    })
}

/// Whether this ffmpeg has the `dovi_rpu` bitstream filter (landed in 7.1).
///
/// Parsed from the version line the daemon already collects at boot
/// ("ffmpeg version 7.1.4-Jellyfin …"). Unknown parses answer `false`: the
/// fallback path merely leaves the `dvcC` box behind, while passing an
/// unknown filter to an older ffmpeg is a hard exit for the whole session.
pub fn ffmpeg_has_dovi_bsf(version_line: &str) -> bool {
    // The first token carrying a digit is the version, wherever the build put
    // it: "7.1.4-Jellyfin", "n7.1.2", "6.1.1-3ubuntu5" all qualify.
    let v = version_line
        .split_whitespace()
        .find(|w| w.chars().any(|c| c.is_ascii_digit()))
        .unwrap_or("");
    let mut parts = v.split(|c: char| !c.is_ascii_digit()).filter_map(|p| {
        if p.is_empty() {
            None
        } else {
            p.parse::<u32>().ok()
        }
    });
    match (parts.next(), parts.next()) {
        (Some(major), _) if major > 7 => true,
        (Some(7), Some(minor)) => minor >= 1,
        (Some(7), None) => false,
        _ => false,
    }
}

/// How fast ffmpeg may read a session's input, as data.
///
/// The daemon resolves this — it is the half that knows what the ffmpeg build
/// supports (`-readrate` landed in 5.1, `-readrate_initial_burst` in 6.1, and
/// passing either to an older build is a hard exit rather than a warning) and
/// what the admin configured. The builders here stay pure functions of it.
///
/// Why pacing exists at all: an unpaced `-c copy` is a disk-to-socket pipe
/// that will write a whole 4K film into the session directory as fast as the
/// NAS will serve it. Why it is not simply `1x`: a session paced at exactly
/// realtime can never build a buffer, so the player's runway is whatever it
/// managed to fetch before playback started and every jitter after that is a
/// visible stall. The shape that satisfies both is burst-then-hold — fill a
/// comfortable buffer immediately, then settle to a small multiple of realtime
/// and let the ahead-window suspend (`TranscodeManager`) bound the rest.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Pacing {
    /// Multiple of realtime to read the input at. `None` leaves it unpaced.
    pub readrate: Option<f64>,
    /// Seconds delivered flat-out before the rate engages. `None` omits the
    /// clause (an ffmpeg between 5.1 and 6.1 has the rate but not the burst).
    pub initial_burst: Option<f64>,
    /// Use bare `-re` instead: exactly 1x, no burst, and the only pacing an
    /// ffmpeg older than 5.1 understands. The degradation path, not a choice.
    pub legacy_re: bool,
}

impl Pacing {
    /// No pacing at all — the input is read as fast as it can be.
    pub fn unpaced() -> Pacing {
        Pacing::default()
    }

    /// The flags for **one** input. Must be placed before that input's `-i`,
    /// like `-ss`: these are input options, and a second input left unpaced
    /// drags the whole pipeline back to flat-out because the muxer interleaves
    /// them.
    ///
    /// Public because the progressive remux (`/stream.mp4`) builds a
    /// `Command` rather than an argument vector and needs the same flags —
    /// one place decides their shape, so the two delivery paths cannot drift.
    pub fn args(&self) -> Vec<String> {
        let mut args = Vec::new();
        self.push(&mut args);
        args
    }

    fn push(&self, args: &mut Vec<String>) {
        if self.legacy_re {
            args.push("-re".into());
            return;
        }
        let Some(rate) = self.readrate.filter(|r| *r > 0.0) else {
            return;
        };
        if let Some(burst) = self.initial_burst.filter(|b| *b > 0.0) {
            args.push("-readrate_initial_burst".into());
            args.push(format!("{burst:.1}"));
        }
        args.push("-readrate".into());
        args.push(format!("{rate:.2}"));
    }
}

/// How HDR→SDR tone-mapping is performed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToneMap {
    /// CPU zscale+tonemap — always available, no GPU needed (the default).
    Zscale,
    /// libplacebo (Vulkan) — higher quality on a capable GPU; opt-in.
    Libplacebo,
    /// Jellyfin FFmpeg's SIMD software mapper, used for Dolby Vision RPU
    /// reshaping when a non-compatible Dolby Vision profile requires it.
    Tonemapx,
    /// No tone-mapping: pass HDR through to 8-bit (looks washed on an SDR
    /// screen, but plays). An escape hatch + a diagnostic — if a file that
    /// grayed out now plays, the tone-map was the culprit.
    None,
}

/// What to burn into the video (image subs must be burned; text subs can be).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubtitleBurn {
    /// 0-based index among the file's subtitle streams.
    pub subtitle_index: i64,
    /// Whether the sub is a bitmap format (PGS/VobSub/DVB) → overlay, vs text.
    pub bitmap: bool,
    /// The viewer says a PGS track's palette is BT.2020/PQ; nothing in the
    /// stream does. It changes the graph, so a stream is never reused across
    /// it, but not the plan: a quality candidate stays the same candidate.
    pub pq_palette: bool,
}

/// A burn was asked for a subtitle no filter graph can draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndeliverableSubtitle {
    /// The scanned codec name, for the refusal's message.
    pub codec: String,
}

impl std::fmt::Display for UndeliverableSubtitle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the selected subtitle ({}) cannot be shown: this server has no decoder for it",
            self.codec
        )
    }
}

impl SubtitleBurn {
    /// The one way production code turns a selected track into a burn.
    ///
    /// The graph is chosen by the shared [`crate::tracks::SubtitleKind`]:
    /// bitmaps (PGS included) are composited with `overlay`, text is drawn
    /// with libass, and a codec of neither kind is refused here — once — so
    /// no caller can build a libass filter over an image stream or a graph
    /// over a stream nothing decodes.
    pub fn for_codec(subtitle_index: i64, codec: &str) -> Result<Self, UndeliverableSubtitle> {
        use crate::tracks::SubtitleKind;
        let bitmap = match crate::tracks::subtitle_kind(codec) {
            SubtitleKind::Pgs | SubtitleKind::Bitmap => true,
            SubtitleKind::NativeText | SubtitleKind::Text | SubtitleKind::StyledText => false,
            SubtitleKind::Undeliverable => {
                return Err(UndeliverableSubtitle {
                    codec: codec.to_owned(),
                })
            }
        };
        Ok(Self {
            subtitle_index,
            bitmap,
            pq_palette: false,
        })
    }

    /// Only PGS beside an HDR picture is ever authored for HDR; any other
    /// track keeps its colours, so the viewer's switch may stay on.
    #[must_use]
    pub fn with_pq_palette(mut self, file: &MediaFile, pq: bool) -> Self {
        self.pq_palette = pq
            && file.hdr.is_some()
            && usize::try_from(self.subtitle_index)
                .ok()
                .and_then(|index| file.subtitle_streams.get(index))
                .is_some_and(|stream| crate::tracks::is_pgs_subtitle(&stream.codec));
        self
    }
}

/// Everything needed to build a transcode command.
#[derive(Debug, Clone, PartialEq)]
pub struct TranscodeOptions {
    /// Negotiated output codec; absent preserves the incumbent grade-based recipe.
    pub output_codec: Option<VideoCodec>,
    /// Frozen strict Profile5 provenance, retained through all media retries.
    pub strict_dolby: Option<StrictDolbyPolicy>,
    /// Explicit immutable video sample recipe; ordinary encodes preserve defaults.
    pub video_sample_envelope: VideoSampleEnvelope,
    /// Conditional candidate semantics; absent preserves the legacy recipe.
    pub auto_quality_rate_profile: Option<AutoQualityRateProfile>,
    pub normalized_geometry: bool,
    pub target_height: i64,
    pub video_bitrate_kbps: u32,
    /// Validated rate control. Requested settings never reach this struct: a
    /// refused quality mode is represented as VBR before args or identity are
    /// built.
    pub effective_rate_control: EffectiveRateControl,
    /// Audio: output channel count (2 = stereo downmix) and bitrate.
    pub audio_channels: u32,
    pub audio_bitrate_kbps: u32,
    /// Server-resolved route delivery. Absent retains the legacy scalar
    /// builder during the add-before-remove migration of those fields.
    pub audio: Option<crate::playback::audio::AudioDelivery>,
    /// 0-based index among the file's audio streams (default track otherwise).
    pub audio_index: Option<i64>,
    /// Start offset in seconds (resume / session start).
    pub start_seconds: f64,
    /// First immutable HLS object number. Ordinary sessions start at zero;
    /// a fenced takeover resumes above the predecessor's published prefix.
    pub start_number: i64,
    pub tone_map: ToneMap,
    /// The video path this session should use. Chosen per node by probe (see
    /// [`Pipeline`]); [`Pipeline::Cpu`] is the always-available default and
    /// what a GPU graph falls back to when it fails at runtime.
    pub pipeline: Pipeline,
    pub subtitle_burn: Option<SubtitleBurn>,
    /// Cached simple-text subtitle sidecar used by libass. `None` means the
    /// subtitle is bitmap, absent, or a styled embedded source retained for
    /// compatibility.
    /// Not part of the recipe: the selected stream identifies the pixels;
    /// this only avoids reopening and scanning the full media file.
    pub subtitle_file: Option<PathBuf>,
    /// Pass the encoder's forced-IDR option, so `-force_key_frames` produces
    /// key frames the HLS muxer can actually cut at (see
    /// [`Encoder::forced_idr_flag`]). Set from the startup probe, which is
    /// what establishes that this build accepts it.
    ///
    /// Deliberately NOT part of the cache recipe: it changes where segments
    /// begin, not what any frame looks like, and an entry produced before this
    /// existed decodes to the same picture.
    pub force_idr: bool,
    /// Explicit thread budget for the software encoder, from the admission
    /// pool's permit (plurxd's `Workload::software_threads`). `None` lets
    /// x264 pick — which is cores x 1.5, a fine answer for exactly one
    /// session and an oversubscription for two. Ignored by hardware
    /// encoders: their parallelism lives in silicon, not in threads.
    ///
    /// Also deliberately NOT part of the cache recipe, for force_idr's
    /// reason: it changes how fast frames are made, not what they look like
    /// to a viewer — and on any one box the same workload computes the same
    /// budget anyway.
    pub software_threads: Option<u32>,
}

impl TranscodeOptions {
    /// Requested capacities of path/string values retained by the options.
    pub fn requested_heap_bytes(&self) -> Option<usize> {
        let mut bytes = self
            .subtitle_file
            .as_ref()
            .map_or(0, std::path::PathBuf::capacity);
        if let Some(audio) = &self.audio {
            bytes = bytes.checked_add(audio.requested_heap_bytes()?)?;
        }
        if let Some(policy) = &self.strict_dolby {
            bytes = bytes.checked_add(policy.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }
}

/// Attempt-local values consumed by the HLS command builder after semantic
/// planning is complete. Construction copies only execution fields from the
/// legacy aggregate; decoder, renderer, encoder, tracks, and output grade come
/// exclusively from [`ResolvedTranscode`].
#[derive(Debug, thiserror::Error, Clone, Copy, PartialEq, Eq)]
pub enum TranscodeExecutionError {
    #[error("invalid transcode execution: {0}")]
    Invalid(&'static str),
}

#[derive(Debug, Clone)]
pub struct TranscodeExecution {
    pub source_path: PathBuf,
    pub start_seconds: f64,
    pub start_number: i64,
    pub subtitle_file: Option<PathBuf>,
    pub force_idr: bool,
    pub software_threads: Option<u32>,
    pub pacing: Pacing,
    pub out_dir: String,
    /// How much this attempt asks the child to say about itself.
    ///
    /// Execution context rather than plan: the same semantic plan run on a
    /// node whose diagnostics are qualified and on one whose are not is the
    /// same work and must resolve to the same artifact identity. Only the
    /// flags differ.
    pub diagnostics: DiagnosticLogging,
}

/// The `-loglevel` contract between the daemon and one child.
///
/// §7.1 requires `repeat+level+error` for a build whose grammar is qualified:
/// `level` supplies the severity labels the contract matches on, and `repeat`
/// stops FFmpeg compressing repeated messages into a summary whose timestamps
/// the sliding window cannot honestly evaluate.
///
/// It is not the default, and that is deliberate rather than cautious. A node
/// asks for the qualified flags only when a retained contract covers the exact
/// binary it is about to run — so a fleet with no qualified build emits the
/// arguments it has always emitted, and the frozen argv baselines keep
/// describing what ships.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DiagnosticLogging {
    #[default]
    Legacy,
    Qualified,
}

impl DiagnosticLogging {
    pub fn flags(self) -> &'static str {
        match self {
            Self::Legacy => "error",
            Self::Qualified => "repeat+level+error",
        }
    }
}

impl TranscodeExecution {
    pub fn from_options(
        source: &MediaFile,
        options: &TranscodeOptions,
        pacing: Pacing,
        out_dir: &str,
    ) -> Result<Self, TranscodeExecutionError> {
        if source.path.as_os_str().is_empty() {
            return Err(TranscodeExecutionError::Invalid("source path is empty"));
        }
        if out_dir.is_empty() {
            return Err(TranscodeExecutionError::Invalid(
                "output directory is empty",
            ));
        }
        if !options.start_seconds.is_finite() || options.start_seconds < 0.0 {
            return Err(TranscodeExecutionError::Invalid(
                "start offset must be finite and nonnegative",
            ));
        }
        if options.start_number < 0 {
            return Err(TranscodeExecutionError::Invalid(
                "HLS start number must be nonnegative",
            ));
        }
        if options.software_threads == Some(0) {
            return Err(TranscodeExecutionError::Invalid(
                "software thread budget must be positive",
            ));
        }
        if pacing
            .readrate
            .is_some_and(|rate| !rate.is_finite() || rate <= 0.0)
            || pacing
                .initial_burst
                .is_some_and(|burst| !burst.is_finite() || burst <= 0.0)
        {
            return Err(TranscodeExecutionError::Invalid(
                "pacing values must be finite and positive",
            ));
        }
        Ok(Self {
            source_path: source.path.clone(),
            start_seconds: options.start_seconds,
            start_number: options.start_number,
            subtitle_file: options.subtitle_file.clone(),
            force_idr: options.force_idr,
            software_threads: options.software_threads,
            pacing,
            out_dir: out_dir.to_owned(),
            diagnostics: DiagnosticLogging::Legacy,
        })
    }

    /// Ask this attempt's child for the diagnostics a qualified grammar reads.
    ///
    /// Only a caller holding a contract that covers the exact binary it is
    /// about to run may say yes. Asking for `repeat+level+error` from a build
    /// nobody has qualified buys nothing — there is no grammar to read the
    /// severities it would add — and changes the arguments that ship.
    pub fn observing_qualified_grammar(mut self, qualified: bool) -> Self {
        self.diagnostics = if qualified {
            DiagnosticLogging::Qualified
        } else {
            DiagnosticLogging::Legacy
        };
        self
    }
}

/// The AAC bitrate every HLS transcode uses unless asked otherwise — public
/// because the quality ladder's advertised totals must include the audio a
/// session will actually carry, from the same constant rather than a copy.
pub const AUDIO_BITRATE_KBPS_DEFAULT: u32 = 160;

impl Default for TranscodeOptions {
    fn default() -> Self {
        TranscodeOptions {
            video_sample_envelope: VideoSampleEnvelope::EncoderDefault,
            auto_quality_rate_profile: None,
            normalized_geometry: false,
            output_codec: None,
            strict_dolby: None,
            target_height: 1080,
            video_bitrate_kbps: 8000,
            effective_rate_control: EffectiveRateControl::Vbr,
            audio_channels: 2,
            audio_bitrate_kbps: AUDIO_BITRATE_KBPS_DEFAULT,
            audio: None,
            audio_index: None,
            start_seconds: 0.0,
            start_number: 0,
            tone_map: ToneMap::Zscale,
            pipeline: Pipeline::Cpu,
            subtitle_burn: None,
            subtitle_file: None,
            force_idr: false,
            software_threads: None,
        }
    }
}

impl TranscodeOptions {
    pub fn audio_budget_kbps(&self) -> u32 {
        self.audio
            .as_ref()
            .map_or(self.audio_bitrate_kbps, |audio| audio.budget_kbps())
    }

    /// Keep the transitional scalar readers in step with the one typed
    /// decision; no second caller chooses channels or bitrate independently.
    pub fn set_audio_delivery(&mut self, audio: crate::playback::audio::AudioDelivery) {
        match audio.action {
            crate::playback::audio::AudioAction::Encode {
                channels,
                bitrate_kbps,
                ..
            } => {
                self.audio_channels = u32::from(channels);
                self.audio_bitrate_kbps = bitrate_kbps;
            }
            crate::playback::audio::AudioAction::Copy { channels, .. } => {
                self.audio_channels = u32::from(channels);
                self.audio_bitrate_kbps = audio.budget_kbps();
            }
            crate::playback::audio::AudioAction::None => {}
        }
        self.audio = Some(audio);
    }
}

/// Label the burned video carries out of `-filter_complex`.
const BURNED_VIDEO_LABEL: &str = "[vout]";

/// The exact frame size a session will produce: the target height, never above
/// the source's, with an even width at the source's aspect.
///
/// Worth computing rather than leaving to `scale=-2:...` because a bitmap
/// subtitle has to be scaled to *match* it, and "whatever the scaler decided"
/// is not something a second filter can be told. `None` when the source was
/// never probed — an unprobed file has no aspect to preserve, and guessing one
/// would misshape the picture rather than the subtitle.
pub fn output_size(source: &MediaFile, target_height: i64) -> Option<(i64, i64)> {
    let (sw, sh) = (source.width?, source.height?);
    if sw <= 0 || sh <= 0 {
        return None;
    }
    let h = target_height.min(sh).max(2);
    // Even dimensions: yuv420p has half-resolution chroma, so an odd side is
    // not representable and every encoder rejects it.
    let w = ((sw * h + sh / 2) / sh).max(2);
    Some((w & !1, h & !1))
}

/// The `-filter_complex` fragment that renders a bitmap subtitle to the size
/// of the output frame, ready to composite. `None` when nothing is burned, the
/// burn is text (which the chain handles inline), or the source was never
/// probed.
///
/// The scaling is the whole subtlety, and getting it wrong is not subtle at
/// all. A PGS stream carries its own canvas size and positions its bitmaps
/// against that canvas — and on a UHD Blu-ray the canvas is very often 1920×1080
/// while the video is 3840×2160. Composited as-is, every subtitle lands at
/// quarter size in the upper-left quadrant. Scaling the subtitle plane to the
/// output frame first puts it back where it was authored, whichever way the
/// two sizes differ.
fn bitmap_overlay(source: &MediaFile, opts: &TranscodeOptions) -> Option<String> {
    bitmap_overlay_for_size(output_size(source, opts.target_height), opts)
}

fn bitmap_overlay_for_size(
    output_size: Option<(i64, i64)>,
    opts: &TranscodeOptions,
) -> Option<String> {
    let burn = opts.subtitle_burn.as_ref().filter(|b| b.bitmap)?;
    let (w, h) = output_size?;
    let idx = burn.subtitle_index;
    if burn.pq_palette {
        // FFmpeg's decoder has already read the palette as limited-range
        // BT.709. Undoing that gives back the disc's own code values, which
        // only then are named for what they are.
        let plane = format!(
            "[0:s:{idx}]format=rgba,split[scolor][salpha];[salpha]alphaextract[smask];\
             [scolor]format=gbrp,zscale=rin=full:min=gbr:tin=bt709:pin=bt709:\
             t=bt709:p=bt709:m=bt709:r=limited,format=yuv444p10le,\
             setparams=range=tv:colorspace=bt2020nc:color_primaries=bt2020:\
             color_trc=smpte2084"
        );
        return Some(if opts.pipeline.output_grade() == OutputGrade::Hdr10 {
            format!(
                "{plane}[spq];[spq][smask]alphamerge,scale={w}:{h}:flags=bicubic,\
                 format=yuva420p10le[sburn]"
            )
        } else {
            format!(
                "{plane},zscale=t=linear:npl={white},format=gbrpf32le,\
                 zscale=min=gbr:p=bt709:m=gbr:t=iec61966-2-1:r=full,format=gbrp[ssdr];\
                 [ssdr][smask]alphamerge,scale={w}:{h}[sburn]",
                white = burn_color::REFERENCE_WHITE_NITS,
            )
        });
    }
    if opts.pipeline.output_grade() == OutputGrade::Hdr10 {
        // sRGB to PQ/BT.2020 at the subtitle's own canvas size, before the
        // resize. The alpha plane goes round the conversion: zscale scales
        // colour by a translucent alpha, and PQ code values are not light.
        return Some(format!(
            "[0:s:{idx}]format=rgba,split[scolor][salpha];[salpha]alphaextract[smask];\
             [scolor]format=gbrp,zscale=rin=full:min=gbr:tin=iec61966-2-1:pin=bt709:\
             t=smpte2084:p=bt2020:m=bt2020nc:r=limited:npl={white},format=yuv444p10le[spq];\
             [spq][smask]alphamerge,scale={w}:{h}:flags=bicubic,format=yuva420p10le[sburn]",
            white = burn_color::REFERENCE_WHITE_NITS,
        ));
    }
    Some(format!("[0:s:{idx}]scale={w}:{h}[sburn]"))
}

/// Build the video filter chain: deinterlace (when required) → scale
/// (never upscale) → tone-map (if the source is HDR) → subtitle burn-in.
/// Returns `None` when no filtering is needed (rare for transcode, but keeps
/// the caller simple).
fn video_filters(source: &MediaFile, opts: &TranscodeOptions, source_path: &str) -> String {
    let (peak_nits, peak_source) = source.max_cll.map_or_else(
        || {
            source
                .mastering_max_luminance
                .map_or((1000, ToneMapPeakSource::Default), |value| {
                    (
                        u32::try_from(value).unwrap_or(1000),
                        ToneMapPeakSource::Mdcv,
                    )
                })
        },
        |value| (u32::try_from(value).unwrap_or(1000), ToneMapPeakSource::Cll),
    );
    video_filters_for_contract(
        (output_size(source, opts.target_height), None),
        (
            source.hdr.as_deref(),
            source.hdr.is_some(),
            routing_hdr(source),
        ),
        Deinterlace::for_scan_type(crate::domain::ScanType::from_field_order(
            source.field_order.as_deref(),
        )),
        (peak_nits, peak_source),
        opts,
        source_path,
    )
}

// The three dynamic-range facts travel as one tuple for the same reason the
// tone-map peak does: they are read together and never apart, and clippy caps
// this signature at seven. What the source declares, whether that counts as
// HDR, and what the route will carry are one question asked three ways.
fn video_filters_for_contract(
    geometry: (Option<(i64, i64)>, Option<NormalizedGeometry>),
    dynamic_range: (Option<&str>, bool, Option<&str>),
    deinterlace: Deinterlace,
    tone_map_peak: (u32, ToneMapPeakSource),
    opts: &TranscodeOptions,
    source_path: &str,
) -> String {
    let (input_dynamic_range, input_is_hdr, routing_dynamic_range) = dynamic_range;
    let (output_size, normalization) = geometry;
    let mut chain: Vec<String> = Vec::new();
    if let Some(rate) = normalization.and_then(|geometry| geometry.frame_rate) {
        chain.push(format!("fps={}/{}", rate.numerator(), rate.denominator()));
    }

    // A GPU pipeline owns scale and tone-map together: they are one pass on
    // the video-processing block, and splitting them would put the download
    // this exists to remove back in the middle. It is only ever selected for
    // sessions it can handle — `Pipeline::for_session` has already routed HLG
    // and unsupported Dolby Vision to the CPU chain. Subtitle burns ride the
    // GPU graph too: scale + tone-map happen first, then vendor surfaces come
    // down to system memory exactly once for libass/overlay. What stays off
    // the CPU is the float tone-map — the cost that put a 4K burn under
    // realtime while the GPU graph measured 4.9× (PERF-PLAN §5).
    let bitmap_burn = opts.subtitle_burn.as_ref().is_some_and(|b| b.bitmap);
    let text_burn = opts.subtitle_burn.as_ref().is_some_and(|b| !b.bitmap);
    // Always give GPU scalers the same explicit even, no-upscale dimensions
    // the CPU path promises. `w=-1` can resolve to an odd NV12 width.
    let gpu_size = output_size;
    if let Some(mut gpu) = opts.pipeline.filters_at_peak(
        gpu_size.map(|(w, _)| w),
        gpu_size.map_or(opts.target_height, |(_, h)| h),
        input_dynamic_range,
        Some(tone_map_peak.0),
    ) {
        // The exact Mac interlace tuple retains file send-frame cadence and
        // progressive bypass. Deinterlace the full raster before scaling;
        // native BWDIF is independently observed, never inferred from scaling.
        if deinterlace == Deinterlace::BwdifSendFrame
            && matches!(
                opts.pipeline,
                Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal
            )
        {
            gpu.insert_str(
                0,
                "bwdif_videotoolbox=mode=send_frame:parity=auto:deint=interlaced,",
            );
        }
        // The Dolby Vision and HDR10 software renderers own their entire
        // colour graph, so they do not fall through to the generic CPU chain
        // below. Insert bwdif immediately before their scale step: Dolby
        // Vision still reshapes before resizing, while every special graph
        // actually applies the deinterlace decision carried by the plan.
        if deinterlace == Deinterlace::BwdifSendFrame
            && matches!(
                opts.pipeline,
                Pipeline::DoviTonemapx | Pipeline::DoviPassthrough | Pipeline::Hdr10Passthrough
            )
        {
            let scale = gpu
                .find("scale=")
                .expect("special software renderers always contain a scale step");
            gpu.insert_str(scale, "bwdif=mode=send_frame:parity=auto:deint=interlaced,");
        }
        if let Some(normalization) = normalization {
            if let Some(rotation) = normalization.rotation_filter() {
                // Dolby RPU processing precedes spatial transformation. These
                // software graphs have one scale step after reshape/tonemap.
                let scale = gpu
                    .find("scale=")
                    .expect("normalized software renderer has scale");
                gpu.insert_str(scale, &format!("{rotation},"));
            }
            gpu.push_str(",setsar=1");
        }
        if (bitmap_burn || text_burn) && opts.pipeline.keeps_frames_off_the_cpu() {
            // These graphs end in vendor surfaces (their encoders read them
            // directly); the composite cannot. Libplacebo and OpenCL already
            // finish with their own download, so they need nothing here.
            chain.push(format!("{gpu},hwdownload,format=nv12"));
        } else {
            chain.push(gpu);
        }
        return with_subtitles(chain, opts, source_path);
    }

    if deinterlace == Deinterlace::BwdifSendFrame {
        chain.push("bwdif=mode=send_frame:parity=auto:deint=interlaced".to_owned());
    }
    if let Some(normalization) = normalization {
        if let Some(rotation) = normalization.rotation_filter() {
            chain.push(rotation.to_owned());
        }
        let (width, height) = output_size.expect("normalized plan has exact raster");
        chain.push(format!("scale={width}:{height},setsar=1"));
    } else {
        // Preserve the shipping argument/identity contract for legacy routes.
        chain.push(format!("scale=-2:'min({h},ih)'", h = opts.target_height));
    }

    // HDR → SDR tone-map when the source carries HDR.
    if input_is_hdr && opts.tone_map != ToneMap::None {
        match opts.tone_map {
            ToneMap::None => {} // guarded out above; format normalize happens below
            ToneMap::Libplacebo => chain.push(
                "libplacebo=tonemapping=bt.2390:colorspace=bt709:color_primaries=bt709:\
                 color_trc=bt709:format=yuv420p"
                    .to_owned(),
            ),
            ToneMap::Tonemapx => chain.push(dovi_tonemapx_sdr_filter()),
            ToneMap::Zscale => {
                // Declare the input transfer/primaries/matrix explicitly instead
                // of letting zscale read them off the frame. Hardware decode
                // (QSV/VAAPI) frequently drops color metadata across the
                // hwdownload, so an inferred `t=linear` mis-maps the PQ signal to
                // a flat gray picture — the exact 4K-HDR/DV symptom. HDR is
                // BT.2020; PQ (HDR10/HDR10+/DV) vs HLG differ only in transfer.
                let tin = if routing_dynamic_range == Some("hlg") {
                    "arib-std-b67"
                } else {
                    "smpte2084"
                };
                chain.push(zscale_tone_map_filter(tin, tone_map_peak.0));
            }
        }
    } else {
        // Normalize to a browser-safe pixel format.
        chain.push("format=yuv420p".to_owned());
    }

    if output_metadata_policy_for(opts.pipeline, opts.tone_map, input_is_hdr).is_some() {
        // zscale/tonemap consume these HDR facts but preserve AVFrame/link
        // side data. Remove only the consumed static HDR types at the actual
        // SDR boundary; caption and unrelated presentation data remain intact.
        chain.push("sidedata=mode=delete:type=MASTERING_DISPLAY_METADATA".to_owned());
        chain.push("sidedata=mode=delete:type=CONTENT_LIGHT_LEVEL".to_owned());
    }
    with_subtitles(chain, opts, source_path)
}

fn output_metadata_policy_for(
    pipeline: Pipeline,
    tone_map: ToneMap,
    input_is_hdr: bool,
) -> Option<OutputMetadataPolicy> {
    (pipeline == Pipeline::Cpu && tone_map == ToneMap::Zscale && input_is_hdr)
        .then_some(OutputMetadataPolicy::ConsumedHdrStaticV1)
}

/// Subtitle burn-in, last, so subs render at output resolution in the output
/// color space. Text/ASS is rendered with libass (covers the styled
/// anime-subtitle case, REQ-SUB-2). Bitmap subs are not here at all: they are
/// a second stream composited over this chain's output by [`bitmap_overlay`],
/// which `-vf` cannot express.
///
/// Shared by both branches above because it is genuinely the same step. On a
/// vendor GPU path the frame is downloaded immediately before this filter and
/// uploaded immediately after it; scale + tone-map remain on the GPU.
fn with_subtitles(mut chain: Vec<String>, opts: &TranscodeOptions, source_path: &str) -> String {
    // macOS libass defaults to CoreText. The application freezes Fontconfig
    // rules and faces, so its renderer must explicitly use that authority.
    // Other platforms keep their existing automatic provider selection.
    let provider = if cfg!(target_os = "macos") {
        ":font_provider=fontconfig"
    } else {
        ""
    };
    if let Some(burn) = &opts.subtitle_burn {
        // A bitmap burn is not part of this chain: it is a second stream
        // composited over the chain's output, built by `bitmap_overlay`.
        if !burn.bitmap {
            if opts.pipeline.output_grade() == OutputGrade::Hdr10 {
                // The file holds PQ/BT.2020 colours (`burn_color`). libass
                // turns them into YUV with the frame's own matrix, and a
                // hardware download leaves that unset.
                chain.push(
                    "setparams=range=tv:color_primaries=bt2020:color_trc=smpte2084:\
                     colorspace=bt2020nc"
                        .to_owned(),
                );
            }
            if let Some(path) = &opts.subtitle_file {
                let escaped = escape_filter_path(&path.to_string_lossy());
                chain.push(format!("subtitles='{escaped}'{provider}"));
            } else {
                let escaped = escape_filter_path(source_path);
                chain.push(format!(
                    "subtitles='{escaped}':si={idx}{provider}",
                    idx = burn.subtitle_index
                ));
            }
        }
    }
    chain.join(",")
}

/// The 8-bit pixel formats this crate's filter chains ever name. Listed
/// rather than inferred so a new spelling has to be added deliberately.
const EIGHT_BIT_FORMATS: &[&str] = &["yuv420p", "yuvj420p", "nv12", "yuv422p", "yuv444p"];

/// The CPU HDR→SDR tone map: linearise, convert BT.2020 → BT.709 primaries,
/// apply the Hable curve against an explicit peak, return to 8-bit BT.709
/// limited range with error-diffusion dither.
///
/// `transfer_in` is the source transfer (`smpte2084` or `arib-std-b67`) and
/// `peak_nits` the stated or policy peak; `tonemap` takes it in hundreds of
/// nits. This is the one spelling of the chain: the boot probe measures
/// every GPU graph against exactly this string, so it must not be copied.
///
/// The gamut conversion rides on the linearising `zscale` (`p=bt709`) rather
/// than on a separate pass ahead of `tonemap`. zimg converts primaries in
/// linear light either way, still before the curve, so the output is
/// bit-identical to a standalone `zscale=p=bt709` — and one float32 pass
/// cheaper. Naming the output primaries there matters on its own too: with
/// `pin=` but no `p=`, zimg takes the *output* primaries from the frame, so a
/// decoded frame that arrives without a primaries tag fails the graph with
/// "no path between colorspaces" and produces nothing.
pub fn zscale_tone_map_filter(transfer_in: &str, peak_nits: u32) -> String {
    format!(
        "zscale=tin={transfer_in}:min=bt2020nc:pin=bt2020:t=linear:p=bt709:npl=100,\
         format=gbrpf32le,\
         tonemap=tonemap=hable:desat=0:peak={peak},\
         zscale=t=bt709:m=bt709:r=tv:dither=error_diffusion,format=yuv420p",
        peak = f64::from(peak_nits) / 100.0,
    )
}

/// The Dolby Vision reshape + SDR tone map: `tonemapx` applies the RPU
/// (`apply_dovi=1`) and maps to 8-bit BT.709 limited range with bt2390.
///
/// The one spelling of it. The renderer graph
/// ([`Pipeline::DoviTonemapx`]), the CPU-pipeline `ToneMap::Tonemapx` arm and
/// the daemon's boot probe of the renderer all build their filter from this,
/// so the graph a node proves at boot is the graph its sessions run. Every
/// colour term comes from [`OutputGrade::Sdr`], the same value the encoder's
/// tags come from.
pub fn dovi_tonemapx_sdr_filter() -> String {
    let grade = OutputGrade::Sdr;
    format!(
        "tonemapx=tonemap=bt2390:transfer={transfer}:matrix={matrix}:\
         primaries={primaries}:range=tv:format={format}:apply_dovi=1",
        transfer = grade.transfer(),
        matrix = grade.matrix(),
        primaries = grade.primaries(),
        format = grade.pixel_format(),
    )
}

/// Refuse to hand ffmpeg a filter that asks for a PQ **output** transfer at an
/// 8-bit output depth.
///
/// This is not a style check. `tonemapx` with `transfer=smpte2084` and an
/// 8-bit output format does not return an error and does not print a
/// diagnostic: it hits
/// `Assertion 0 failed at libavfilter/vf_tonemapx.c:1475` and calls
/// `abort()` — SIGABRT, exit 134, measured on jellyfin-ffmpeg7 7.1.4-3. A
/// process kill is not something the session-level fallback machinery can
/// tell apart from an OOM kill or an operator's `kill -9`, so the
/// combination has to be impossible to *emit*, not merely recoverable from.
///
/// [`OutputGrade`] makes it impossible to construct in the first place —
/// transfer and pixel format come out of one value. This is the second line:
/// filter chains are also assembled as text (subtitle burns, the bitmap
/// overlay's `-filter_complex`, `hwdownload` prefixes, and anything a future
/// change concatenates), and text does not typecheck.
///
/// Judged **per filter**, and on the `transfer=` key specifically. The
/// distinction is load-bearing in both directions:
///
/// - `zscale=tin=smpte2084:…:t=bt709,format=yuv420p` is the SDR tone-map, and
///   it is correct. `tin=` declares the *input* transfer; a chain-wide search
///   for the string `smpte2084` condemns it.
/// - `tonemapx=transfer=smpte2084:format=yuv420p10le,scale=…,format=yuv420p`
///   would be a legitimate 10-bit map followed by an 8-bit downconvert done
///   by swscale, which does not abort. Only the filter that declares the PQ
///   output has to be 10-bit.
///
/// Panics rather than returning an error because there is no recovery and no
/// caller who could choose one: every reachable path builds the chain from an
/// `OutputGrade`, so a violation is a bug in this file that a test must catch
/// before a viewer's ffmpeg does.
pub fn assert_no_pq_at_8_bit(chain: &str) {
    // `,` separates filters, `;` separates the branches of a filter_complex.
    for filter in chain.split([',', ';']) {
        let options: Vec<&str> = filter.split(':').collect();
        let declares_pq = options.iter().any(|option| {
            option
                .rsplit('=')
                .next()
                .is_some_and(|value| value == "smpte2084")
                && option.contains("transfer=")
        });
        if !declares_pq {
            continue;
        }
        let offender = options.iter().find_map(|option| {
            let value = option.strip_prefix("format=")?;
            EIGHT_BIT_FORMATS.contains(&value).then_some(value)
        });
        assert!(
            offender.is_none(),
            "filter `{filter}` pairs a PQ output transfer with the 8-bit format \
             `{}`, which aborts ffmpeg (SIGABRT, vf_tonemapx.c:1475) rather than \
             failing: {chain}",
            offender.unwrap_or_default(),
        );
    }
}

/// Escape a path for use inside an ffmpeg filter argument (colons, quotes,
/// backslashes, commas are special).
fn escape_filter_path(path: &str) -> String {
    path.replace('\\', "\\\\")
        .replace(':', "\\:")
        .replace('\'', "\\'")
}

/// Decode-side flags, plus an optional filter-chain prefix.
///
/// The heavy case — HEVC that is 4K and/or HDR/Dolby Vision — is hardware-decoded
/// on Intel (QSV/VAAPI) as well, not just NVIDIA. Software-decoding a 4K 10-bit
/// HEVC/DV stream pins the CPU near 100% per core (the "~1000% CPU" symptom) and
/// is far too slow to finish even the first HLS segment, so the player sits on a
/// gray screen until the idle reaper kills the session. GPU-decoded frames arrive
/// as hardware surfaces, so a matching `hwdownload` (to the source's pixel format)
/// leads the CPU scale/tonemap chain before the encoder re-uploads them.
///
/// Lighter sources keep software decode: it's the most compatible path and is
/// already fast enough, so we don't risk the GPU decode/filter handoff where it
/// isn't needed.
/// The HDR format a session should be ROUTED by, as opposed to what the file
/// is.
///
/// A Dolby Vision source whose base layer is HDR10-compatible (Profiles 7/8
/// with the cross-compatible id — the probe's rich label says so) decodes to
/// ordinary PQ surfaces carrying HDR10 static metadata: exactly what an hdr10
/// file decodes to, because the BL *is* a compliant HDR10 stream by
/// construction. Neither tone-map chain reads the RPU dynamic metadata — the
/// CPU chain declares `tin=smpte2084` and maps statically, and the vendor
/// graphs do the same from surface metadata — so for graph selection this IS
/// an hdr10 source, and declining the 4.9× GPU tone-map for it (PERF-PLAN §5)
/// bought no correctness. Profiles without that base (5: IPTPQc2) keep
/// routing as `dolby_vision`, which the vendor graphs correctly decline.
///
/// Routing only: everything that *builds* filters keeps the file's real
/// `hdr` ("dolby_vision" still picks `tin=smpte2084`, still strips RPUs on
/// the copy path), and the cache digest keys on the pipeline that actually
/// ran, so entries made under either routing stay distinct and honest.
pub fn routing_hdr(file: &MediaFile) -> Option<&str> {
    match file.hdr.as_deref() {
        Some("dolby_vision")
            if file
                .hdr_format
                .as_deref()
                .is_some_and(|f| f.contains("HDR10-compatible")) =>
        {
            Some("hdr10")
        }
        Some("dolby_vision")
            if file
                .hdr_format
                .as_deref()
                .is_some_and(|f| f.contains("HLG-compatible")) =>
        {
            Some("hlg")
        }
        other => other,
    }
}

fn heavy_hevc_source(
    codec: Option<&str>,
    hdr: bool,
    width: Option<u32>,
    height: Option<u32>,
) -> bool {
    matches!(codec, Some("hevc" | "h265" | "hevc10"))
        && (hdr
            || width.is_some_and(|width| width >= 3840)
            || height.is_some_and(|height| height >= 2160))
}

/// Is this the kind of source that justifies hardware decode — and, with it,
/// a GPU filter graph?
///
/// The distinction is the whole reason light sources still take the software
/// path: the GPU decode/filter handoff is a real risk (driver bugs, surface
/// format mismatches, Dolby Vision profiles that decode to garbage), and it is
/// worth taking only where the CPU cannot cope. A 1080p H.264 scale is not a
/// problem anyone has. Software-decoding 4K 10-bit HEVC pins a core at 100%
/// and cannot finish the first segment, which is a gray screen.
///
/// Shared with [`Pipeline::for_session`] so the decode choice and the filter
/// choice are made against one definition — a GPU graph selected for a source
/// that decodes in software would be a graph with nothing on the GPU to work
/// on.
pub fn heavy_source(source: &MediaFile) -> bool {
    heavy_hevc_source(
        source.video_codec.as_deref(),
        source.hdr.is_some(),
        source.width.and_then(|width| u32::try_from(width).ok()),
        source.height.and_then(|height| u32::try_from(height).ok()),
    )
}

#[cfg(test)]
fn compatibility_value_forces_software_decode(value: Option<&str>) -> bool {
    matches!(value, Some("off" | "0" | "false" | "no"))
}

fn decode_setup_with_compatibility(
    encoder: Encoder,
    source: &MediaFile,
    force_software_decode: bool,
) -> (Vec<String>, Option<String>) {
    let arg = |x: &str| x.to_owned();
    // Escape hatch: force software decode (still hardware-encodes). Set when a
    // GPU decodes a stream to garbage — some Dolby Vision profiles — so you can
    // fall back without giving up the hardware encoder.
    if force_software_decode {
        return (Vec::new(), None);
    }
    let heavy = heavy_source(source);
    // 10-bit (HDR/DV) surfaces download as p010le; 8-bit as nv12.
    //
    // An HDR source counts as 10-bit whatever the column says. `bit_depth` is
    // nullable and is `None` for any row whose probe carried no `pix_fmt`, and
    // guessing 8 there means downloading a PQ signal through `nv12` — an
    // 8-bit quantisation, re-padded to 10 bits by the chain that follows and
    // encoded Main10 with a PQ tag. Every gradient bands, at exit 0. There is
    // no HDR flavour that is genuinely 8-bit, so the flag is the safer input.
    let ten_bit = source.bit_depth.unwrap_or(0) >= 10 || source.hdr.is_some();
    let dl = if ten_bit { "p010le" } else { "nv12" };
    match encoder {
        // These families decode into system memory implicitly — no hwdownload.
        Encoder::Nvenc => (vec![arg("-hwaccel"), arg("cuda")], None),
        Encoder::VideoToolbox => (vec![arg("-hwaccel"), arg("videotoolbox")], None),
        // Intel: keep frames on the GPU through decode, then hwdownload for the
        // CPU filters. Only for the heavy case that actually needs it.
        Encoder::Qsv if heavy => (
            vec![
                arg("-hwaccel"),
                arg("qsv"),
                arg("-hwaccel_output_format"),
                arg("qsv"),
            ],
            Some(format!("hwdownload,format={dl}")),
        ),
        Encoder::Vaapi if heavy => (
            vec![
                arg("-hwaccel"),
                arg("vaapi"),
                arg("-hwaccel_output_format"),
                arg("vaapi"),
            ],
            Some(format!("hwdownload,format={dl}")),
        ),
        // Software, and the light QSV/VAAPI cases: software decode.
        _ => (Vec::new(), None),
    }
}

/// The current playback's A/V-sync correction as an audio filter, for a session whose
/// audio is being ENCODED anyway. Same sign convention as the `-itsoffset`
/// input it replaces: positive = delay audio.
///
/// The two-input technique — the same file opened again, shifted, used only
/// for its audio — exists because a COPIED audio stream cannot take a
/// filter: copy moves packets and filters need frames. But every encoded
/// path was paying its price too: a second demuxer reading the whole source
/// again, which on NAS media doubles the read traffic and competes with the
/// video path for the same spindle (review §3.4). Where the audio is
/// encoded, the correction is a one-line filter on the single input:
/// `adelay` to push audio later, `atrim` + `asetpts` to pull it earlier
/// (the trimmed head is exactly what fell before the video's start under
/// `-itsoffset`, capped by the ±15s the API allows). Copy semantics keep
/// the second input, and nothing else does.
pub fn audio_offset_filter(offset_ms: i64) -> Option<String> {
    match offset_ms.cmp(&0) {
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => Some(format!("adelay={offset_ms}:all=1")),
        std::cmp::Ordering::Less => Some(format!(
            "atrim=start={:.3},asetpts=PTS-STARTPTS",
            -offset_ms as f64 / 1000.0
        )),
    }
}

/// The one audio `-af` an encode carries: the delivery's measured downmix,
/// then the per-file A/V correction. ffmpeg keeps only the last `-af` it is
/// given, so the two must travel as one chain or the second silently erases
/// the first.
pub fn audio_filter_chain(
    audio: Option<&crate::playback::audio::AudioDelivery>,
    offset: Option<String>,
) -> Option<String> {
    let chain: Vec<String> = audio
        .and_then(|audio| audio.downmix_filter())
        .into_iter()
        .chain(offset)
        .collect();
    (!chain.is_empty()).then(|| chain.join(","))
}

/// Build the full ffmpeg argument vector to transcode `source` into HLS in
/// `out_dir` (which must exist). Produces `index.m3u8` + `seg%05d.ts`.
#[cfg(test)]
fn hls_args(
    source: &MediaFile,
    encoder: Encoder,
    opts: &TranscodeOptions,
    pacing: Pacing,
    out_dir: &str,
) -> Vec<String> {
    hls_args_with_compatibility(source, encoder, opts, pacing, out_dir, false)
}

/// Retained HLS keyframe policy, shared by producers and their sample scorer.
pub fn hls_keyframe_args() -> Vec<String> {
    vec![
        "-force_key_frames".into(),
        format!("expr:gte(t,n_forced*{SEGMENT_SECONDS})"),
    ]
}

/// Build a movie HLS command exclusively from one validated semantic plan and
/// its attempt-local execution context.
#[cfg(not(test))]
pub fn hls_args(plan: &ResolvedTranscode, execution: &TranscodeExecution) -> Vec<String> {
    hls_args_for_plan(plan, execution)
}

/// Explicit name retained so core unit tests can exercise the plan builder
/// while their baseline-only helper keeps freezing the pre-M2 token vectors.
pub fn hls_args_for_plan(plan: &ResolvedTranscode, execution: &TranscodeExecution) -> Vec<String> {
    rolling_args_for_plan(plan, execution, RollingMuxer::Hls)
}

/// The rolling fMP4 re-encode recipe for a fixture title, without a resolved
/// plan: the same builder, the same timestamps and muxer flags.
#[cfg(any(test, feature = "fixtures"))]
pub fn fixture_rolling_fmp4_args(
    source: &MediaFile,
    encoder: Encoder,
    options: &TranscodeOptions,
) -> Vec<String> {
    hls_args_inner(
        Some(source),
        &source.path.to_string_lossy(),
        encoder,
        options,
        Pacing::unpaced(),
        "unused",
        Some(false),
        None,
        DiagnosticLogging::Legacy,
        RollingMuxer::FragmentedMp4,
    )
}

/// Preserve the admitted movie graph and keyframe cadence while sending whole
/// fMP4 fragments to the rolling writer, which owns HLS publication.
pub fn rolling_fmp4_pipe_args(
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
) -> Vec<String> {
    rolling_args_for_plan(plan, execution, RollingMuxer::FragmentedMp4)
}

#[derive(Clone, Copy)]
enum RollingMuxer {
    Hls,
    FragmentedMp4,
}

fn rolling_args_for_plan(
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
    muxer: RollingMuxer,
) -> Vec<String> {
    let media = plan.options();
    let options = TranscodeOptions {
        output_codec: media.output_codec,
        strict_dolby: media.strict_dolby.clone(),
        video_sample_envelope: media.video_sample_envelope,
        auto_quality_rate_profile: None,
        normalized_geometry: false,
        target_height: media.target_height,
        video_bitrate_kbps: media.video_bitrate_kbps,
        effective_rate_control: media.effective_rate_control,
        audio_channels: media.audio_channels,
        audio_bitrate_kbps: media.audio_bitrate_kbps,
        audio: media.audio.clone(),
        audio_index: media.audio_index,
        start_seconds: execution.start_seconds,
        start_number: execution.start_number,
        tone_map: media.tone_map,
        pipeline: media.pipeline,
        subtitle_burn: media.subtitle_burn.clone(),
        subtitle_file: execution.subtitle_file.clone(),
        force_idr: execution.force_idr,
        software_threads: execution.software_threads,
    };
    hls_args_inner(
        None,
        &execution.source_path.to_string_lossy(),
        plan.encoder(),
        &options,
        execution.pacing,
        &execution.out_dir,
        None,
        Some(plan),
        execution.diagnostics,
        muxer,
    )
}

#[cfg(test)]
fn hls_args_with_compatibility(
    source: &MediaFile,
    encoder: Encoder,
    opts: &TranscodeOptions,
    pacing: Pacing,
    out_dir: &str,
    force_software_decode: bool,
) -> Vec<String> {
    hls_args_inner(
        Some(source),
        &source.path.to_string_lossy(),
        encoder,
        opts,
        pacing,
        out_dir,
        Some(force_software_decode),
        None,
        DiagnosticLogging::Legacy,
        RollingMuxer::Hls,
    )
}

#[allow(clippy::too_many_arguments)]
fn hls_args_inner(
    legacy_source: Option<&MediaFile>,
    source_path: &str,
    encoder: Encoder,
    opts: &TranscodeOptions,
    pacing: Pacing,
    out_dir: &str,
    legacy_force_software_decode: Option<bool>,
    plan: Option<&ResolvedTranscode>,
    diagnostics: DiagnosticLogging,
    muxer: RollingMuxer,
) -> Vec<String> {
    let source_path = source_path.to_owned();
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        diagnostics.flags().into(),
    ];

    // Hardware device init (VAAPI/QSV) must precede the input, and so must a
    // filter device the pipeline brings of its own (Vulkan for libplacebo,
    // OpenCL for tonemap_opencl).
    if plan.is_some_and(|plan| plan.options().strict_dolby.is_some()) {
        args.push("-xerror".into());
    }
    args.extend(
        plan.and_then(|plan| plan.options().strict_dolby.as_ref())
            .and_then(|policy| policy.linux_encoder_init_args(encoder))
            .unwrap_or_else(|| opts.pipeline.device_args(encoder)),
    );

    // Fast input seek for resume/session start.
    if opts.start_seconds > 0.0 {
        args.push("-ss".into());
        args.push(format!("{:.3}", opts.start_seconds));
    }

    // Hardware-accelerated decode (GPU decode for the heavy HEVC/4K/HDR case on
    // Intel too; see decode_setup). `hwdownload` leads the filter chain when the
    // decoder hands back hardware surfaces.
    // A vendor GPU pipeline claims the decoder itself — it needs hardware
    // surfaces of its own family to work on, and cannot start from frames that
    // were never on the GPU. Everything else keeps `decode_setup`'s answer,
    // which knows things the pipeline doesn't (source codec, bit depth, and
    // the `PLURX_HWDECODE=off` escape hatch for Dolby Vision profiles that
    // hardware-decode to garbage).
    let pipeline_decode = opts.pipeline.decode_args();
    let (decode_args, hwdownload) =
        if let Some(plan) = plan.filter(|plan| plan.options().strict_dolby.is_some()) {
            (
                plan.options()
                    .pipeline
                    .strict_dolby_input_args_for_backend(plan.decode().backend())
                    .expect("resolved strict renderer has decoder enforcement"),
                (plan.decode().backend() == DecodeBackend::Vaapi)
                    .then(|| "hwdownload,format=p010le,setparams=colorspace=unknown".to_owned()),
            )
        } else if let Some(plan) = plan {
            let decode = plan.decode();
            let mut args = decode.backend().input_args(
                matches!(
                    decode.surface().decode_domain(),
                    FrameDomain::Cuda | FrameDomain::VideoToolbox
                ) || matches!(
                    decode.backend(),
                    DecodeBackend::Qsv | DecodeBackend::Vaapi | DecodeBackend::V4l2Request
                ),
            );
            if decode.backend() == DecodeBackend::Software {
                if let Some(implementation) = decode.software_decoder() {
                    args.extend(["-c:v".to_owned(), implementation.to_owned()]);
                }
            }
            let download = decode
                .surface()
                .decoder_download_format()
                .map(|format| format!("hwdownload,format={format}"));
            (args, download)
        } else if opts.pipeline.requires_software_decode() {
            (Vec::new(), None)
        } else if pipeline_decode.is_empty() {
            decode_setup_with_compatibility(
                encoder,
                legacy_source.expect("legacy argument construction has source metadata"),
                legacy_force_software_decode.unwrap_or(false),
            )
        } else {
            (pipeline_decode, None)
        };
    args.extend(decode_args);
    if let Some(identity) = plan
        .filter(|plan| plan.decode().backend() == DecodeBackend::Vaapi)
        .and_then(|plan| plan.options().strict_dolby.as_ref())
        .and_then(StrictDolbyPolicy::linux_identity)
    {
        args.extend([
            "-hwaccel_device".to_owned(),
            identity.device_path().to_owned(),
        ]);
    }
    if plan.is_some_and(|plan| plan.output_contract().normalized_geometry().is_some()) {
        // Clearing the INPUT matrix prevents it surviving manual pixel rotation
        // into MP4 (output rotate tags alone do not remove this side data).
        // Exact worker qualification must prove this option/graph on its build.
        args.extend([
            "-noautorotate".to_owned(),
            "-display_rotation".to_owned(),
            "0".to_owned(),
        ]);
    }

    // Pace this input (see [`Pacing`]). An encode that runs faster than
    // realtime otherwise writes the whole film ahead of a playhead that will
    // never reach most of it.
    pacing.push(&mut args);
    args.push("-i".into());
    args.push(source_path.clone());

    // A per-file A/V sync correction. The audio on this path is ALWAYS
    // re-encoded (AAC below), so the correction is an audio filter on the one
    // input — the second `-itsoffset` input this used to open read the whole
    // source again for nothing but its audio (review §3.4). Guarded on the
    // file actually having audio: a simple `-af` with no audio stream to
    // attach to is a hard ffmpeg error, where the old optional map was inert.
    let audio_offset = plan.map_or_else(
        || {
            let source = legacy_source.expect("legacy argument construction has source metadata");
            (!source.audio_streams.is_empty())
                .then(|| audio_offset_filter(source.audio_offset_ms))
                .flatten()
        },
        |plan| {
            plan.options()
                .input_has_audio
                .then(|| audio_offset_filter(plan.options().audio_offset_ms))
                .flatten()
        },
    );

    // Video filter chain: [hwdownload for GPU-decoded frames →] scale / tonemap /
    // subs [→ GPU upload suffix for VAAPI/QSV] → encoder.
    //
    // A vendor GPU pipeline skips both ends. Its output is already a surface
    // of its encoder's own family, so the upload suffix would be uploading
    // something that never came down — which is not a wasted copy but a broken
    // graph. The neutral pipelines download explicitly inside their own chain
    // and then take the suffix like the CPU path does. Any subtitle burn on a
    // vendor pipeline is the exception both ways: `video_filters` appended a
    // download for libass/overlay, so the encoder's upload IS owed again.
    let subtitle_burn = opts.subtitle_burn.is_some();
    // Only an observed, identity-bound Mac burn graph owns GPU composition.
    // Legacy and other vendor paths keep their incumbent CPU subtitle step.
    let macos_gpu_burn = subtitle_burn
        && plan.is_some_and(|plan| plan.macos_processing_identity().is_some())
        && matches!(
            opts.pipeline,
            Pipeline::VtScaleSdr | Pipeline::VtToneMapMetal
        )
        && opts.pipeline.output_grade() == OutputGrade::Sdr;
    let vendor_gpu = opts.pipeline.keeps_frames_off_the_cpu() && (!subtitle_burn || macos_gpu_burn);
    let mut main_options;
    let filter_options = if macos_gpu_burn {
        main_options = opts.clone();
        main_options.subtitle_burn = None;
        &main_options
    } else {
        opts
    };
    let suffix = opts.pipeline.encoder_handoff(encoder, !vendor_gpu);
    let mut vf = String::new();
    if let Some(prefix) = &hwdownload {
        vf.push_str(prefix);
        vf.push(',');
    }
    let planned_output_size = plan.and_then(|plan| {
        Some((
            i64::from(plan.output_contract().effective_width()?),
            i64::from(plan.output_contract().effective_height()?),
        ))
    });
    let filters = plan.map_or_else(
        || {
            video_filters(
                legacy_source.expect("legacy argument construction has source metadata"),
                filter_options,
                &source_path,
            )
        },
        |plan| {
            video_filters_for_contract(
                (
                    planned_output_size,
                    plan.output_contract().normalized_geometry(),
                ),
                (
                    plan.input_hdr_format(),
                    plan.input_is_hdr(),
                    plan.routing_dynamic_range(),
                ),
                plan.deinterlace(),
                (
                    plan.options().tone_map_peak_nits,
                    plan.options().tone_map_peak_source,
                ),
                filter_options,
                &source_path,
            )
        },
    );
    vf.push_str(&filters);

    // A bitmap subtitle is a picture, so burning one is a *composite* — two
    // streams into one filter — and that needs `-filter_complex` and a mapped
    // output label rather than the single-stream `-vf`. Everything above stays
    // the chain it was; this only wraps it.
    let overlay = plan.map_or_else(
        || {
            bitmap_overlay(
                legacy_source.expect("legacy argument construction has source metadata"),
                opts,
            )
        },
        |_| bitmap_overlay_for_size(planned_output_size, opts),
    );
    // Map the chosen (or default) audio, and video from wherever it now comes.
    args.push("-map".into());
    let selected_video = plan.map_or_else(
        || "0:v:0".to_owned(),
        |plan| format!("0:{}", plan.decode().input_video_stream()),
    );
    args.push(if macos_gpu_burn || overlay.is_some() {
        BURNED_VIDEO_LABEL.to_owned()
    } else {
        selected_video.clone()
    });
    let encode_audio = plan.is_none_or(|plan| plan.options().input_has_audio);
    if encode_audio {
        args.push("-map".into());
        let delivered = opts.audio.as_ref().map_or(opts.audio_index, |audio| {
            audio.delivered_index(opts.audio_index)
        });
        match delivered {
            Some(i) => args.push(format!("0:a:{i}?")),
            None => args.push("0:a:0?".to_owned()),
        }
    } else {
        args.push("-an".into());
    }

    if macos_gpu_burn {
        let filter_input = plan.map_or_else(
            || "0:v".to_owned(),
            |plan| format!("0:{}", plan.decode().input_video_stream()),
        );
        let complex = if let Some(sub) = overlay {
            let prepared = sub.replace("[sburn]", ",format=yuva420p[sburn]");
            format!(
                "[{filter_input}]{vf}[vburn];{prepared};[vburn][sburn]overlay_videotoolbox=bitmap=1:eof_action=pass{BURNED_VIDEO_LABEL}"
            )
        } else {
            let prepared = with_subtitles(Vec::new(), opts, &source_path).replacen(
                "subtitles=",
                "subtitles_vt_images=",
                1,
            );
            format!(
                "[{filter_input}]{vf},split[vburn][sclock];[sclock]{prepared}[sburn];[vburn][sburn]overlay_videotoolbox=ass=1:eof_action=pass{BURNED_VIDEO_LABEL}"
            )
        };
        assert_no_pq_at_8_bit(&complex);
        args.push("-filter_complex".into());
        args.push(complex);
    } else {
        match overlay {
            Some(sub) => {
                // The upload suffix comes AFTER the composite. `overlay` draws in
                // system memory; a chain that uploads first hands it a hardware
                // surface it cannot read. It used to be appended to the [vburn]
                // half of this very graph — upload, then overlay — which is that
                // broken order exactly, hidden by the tests only ever burning
                // with the suffix-less software encoder.
                let up = suffix.map(|s| format!(",{s}")).unwrap_or_default();
                // `overlay`'s output format defaults to 8-bit `yuv420`, and ffmpeg
                // satisfies that by auto-inserting a downconvert on the main
                // input — silently, at exit 0. On a 10-bit chain that produces
                // HEVC **Main**, 8-bit, under a playlist advertising Main10 PQ:
                // banding across every shadow gradient, and a hard decode refusal
                // on players that check the advertised profile. Naming the format
                // is the only thing that stops it.
                let overlay_format = match opts.pipeline.output_grade() {
                    OutputGrade::Hdr10 => ":format=yuv420p10",
                    OutputGrade::Sdr => "",
                };
                let filter_input = plan.map_or_else(
                    || "0:v".to_owned(),
                    |plan| format!("0:{}", plan.decode().input_video_stream()),
                );
                let complex = format!(
                    "[{filter_input}]{vf}[vburn];{sub};\
                 [vburn][sburn]overlay=eof_action=pass{overlay_format}{up}{BURNED_VIDEO_LABEL}"
                );
                assert_no_pq_at_8_bit(&complex);
                args.push("-filter_complex".into());
                args.push(complex);
            }
            None => {
                if let Some(s) = suffix {
                    vf.push(',');
                    vf.push_str(s);
                }
                assert_no_pq_at_8_bit(&vf);
                args.push("-vf".into());
                args.push(vf);
            }
        }
    }
    // The grade is read off the pipeline rather than carried beside it, so a
    // session cannot encode HEVC Main10 through a chain that ended in BT.709,
    // or the reverse.
    args.extend(encoder.encode_args_for_codec(
        plan.map_or_else(
            || {
                opts.output_codec
                    .unwrap_or(if opts.pipeline.output_grade() == OutputGrade::Hdr10 {
                        VideoCodec::Hevc
                    } else {
                        VideoCodec::H264
                    })
            },
            |plan| plan.codec_contract().codec,
        ),
        opts.pipeline.output_grade(),
        opts.video_bitrate_kbps,
        opts.effective_rate_control,
        opts.force_idr,
        opts.software_threads,
    ));
    if plan.is_some_and(|plan| plan.macos_processing_identity().is_some()) {
        // The captured Mac output contract fixes codec and grade signaling.
        // Rolling and immutable VOD consume this same recipe.
        args.extend([
            "-allow_sw".into(),
            "0".into(),
            "-color_primaries".into(),
            opts.pipeline.output_grade().primaries().into(),
            "-color_trc".into(),
            opts.pipeline.output_grade().transfer().into(),
            "-colorspace".into(),
            if opts.pipeline.output_grade() == OutputGrade::Hdr10 {
                "bt2020nc"
            } else {
                "bt709"
            }
            .into(),
            "-color_range".into(),
            "tv".into(),
        ]);
    }
    if let Some(policy) = plan.and_then(|plan| plan.output_contract().vaapi_hdr_policy()) {
        args.extend(policy.flags().map(str::to_owned));
    }
    if let Some(proof) = plan.and_then(|plan| plan.output_contract().sdr_avc()) {
        args.extend(proof.flags());
    }

    if plan.is_some_and(|plan| {
        plan.options().video_sample_envelope == VideoSampleEnvelope::AvcConstrainedBaseline
    }) {
        // Allow libx264 to signal the level this rendition actually needs.
        // The planner bounds the top of the ladder at Level 4.0; a smaller
        // rendition must still work for a decoder below that level.
        args.extend(["-profile:v", "baseline", "-bf", "0"].map(str::to_owned));
    }

    if plan
        .and_then(|plan| plan.output_contract().normalized_geometry())
        .and_then(|geometry| geometry.rate_profile)
        .is_some()
        || plan.is_some_and(|plan| {
            plan.options().video_sample_envelope == VideoSampleEnvelope::ContinuousAvcHigh50
        })
    {
        // Hardware encoders consume level_idc (50). In particular VAAPI
        // treats the unrecognized decimal alias "5.0" as integer 5, producing
        // an invalid SPS. x264 owns a string-valued level option instead.
        // Clear only the newer constraint-set bits: constrained High remains
        // valid High, and every family member must publish avc1.640032.
        args.extend([
            "-profile:v".to_owned(),
            "high".to_owned(),
            "-level:v".to_owned(),
            if encoder == Encoder::Software {
                "5.0"
            } else {
                "50"
            }
            .to_owned(),
            "-bsf:v".to_owned(),
            "h264_metadata=zero_new_constraint_set_flags=1".to_owned(),
        ]);
    }

    // Segment-aligned keyframes so each segment is independently decodable.
    args.extend(hls_keyframe_args());

    // Audio: downmix + AAC (browser-universal), with the A/V correction as
    // a filter on the same input rather than a second read of the source.
    if encode_audio {
        if let Some(af) = audio_filter_chain(opts.audio.as_ref(), audio_offset) {
            args.push("-af".into());
            args.push(af);
        }
        if let Some(audio) = &opts.audio {
            push_audio_delivery_args(&mut args, audio, false);
        } else {
            args.push("-c:a".into());
            args.push("aac".into());
            args.push("-ac".into());
            args.push(opts.audio_channels.to_string());
            args.push("-b:a".into());
            args.push(format!("{}k", opts.audio_bitrate_kbps));
            args.push("-ar".into());
            args.push(crate::playback::audio::AUDIO_SAMPLE_RATE.to_string());
        }
    }

    if matches!(muxer, RollingMuxer::FragmentedMp4) {
        // A rolling child begins at the held seek's decode origin. Each
        // projected track inherits that clock, with no per-track edit list.
        args.extend(
            [
                "-use_editlist",
                "0",
                "-movflags",
                "+empty_moov+delay_moov+default_base_moof+frag_keyframe+write_colr",
                "-f",
                "mp4",
                "pipe:1",
            ]
            .map(str::to_owned),
        );
        return args;
    }

    // Start the MPEG-TS timeline at zero.
    //
    // ffmpeg's mpegts muxer defaults to `muxpreload 0.5` + `muxdelay 0.7`, so
    // the first video PTS in segment 0 lands at ~1.4 s (measured, this exact
    // argument list, ffmpeg 6.1: 1.480 PTS / 1.400 DTS before, 0.080 / 0.000
    // after). Nothing in the video path cared — the player seeks by playlist
    // time — but the native subtitle slicer anchors each WebVTT segment with
    // `X-TIMESTAMP-MAP=MPEGTS:{segment_start × 90000}`, i.e. it asserts that
    // segment 0 begins at PTS 0. That assertion was false by 1.4 s, and every
    // native cue on a transcode session rendered 1.4 s early. Fixing the map
    // instead would encode a muxer default into the subtitle path; making the
    // assertion true is the smaller, truer change.
    args.push("-muxdelay".into());
    args.push("0".into());
    args.push("-muxpreload".into());
    args.push("0".into());

    // HLS muxer.
    args.extend(
        [
            "-f",
            "hls",
            "-hls_time",
            &SEGMENT_SECONDS.to_string(),
            "-hls_playlist_type",
            "event",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.extend(hls_write_args(out_dir, &["independent_segments"]));
    args.extend(
        [
            "-hls_segment_type",
            "mpegts",
            "-hls_segment_filename",
            &format!("{out_dir}/seg%05d.ts"),
            "-start_number",
            &opts.start_number.max(0).to_string(),
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(format!("{out_dir}/index.m3u8"));
    args
}

/// Whether an HLS output base is an upload endpoint rather than a directory.
///
/// A rolling session hands FFmpeg `http://127.0.0.1:<port>/<token>/<lane>`
/// so every object its muxer writes passes the daemon's scratch grant before
/// it reaches the disk (`plurxd::scratch_put`).
pub fn hls_output_is_upload(out_dir: &str) -> bool {
    out_dir.starts_with("http://")
}

/// The muxer's write-mode options for one output base.
///
/// A directory keeps `temp_file`, so a reader sees an object either absent
/// or complete. An upload endpoint gets `-method PUT` instead, and no
/// `temp_file`: FFmpeg cannot rename over HTTP and warns that it will not,
/// and the receiver renames each object into place itself. The other flags
/// are the same either way, so the objects FFmpeg produces are too.
fn hls_write_args(out_dir: &str, flags: &[&str]) -> Vec<String> {
    let mut args = Vec::new();
    if hls_output_is_upload(out_dir) {
        if !flags.is_empty() {
            args.push("-hls_flags".to_owned());
            args.push(flags.join("+"));
        }
        args.push("-method".to_owned());
        args.push("PUT".to_owned());
    } else {
        let mut flags = flags.to_vec();
        flags.push("temp_file");
        args.push("-hls_flags".to_owned());
        args.push(flags.join("+"));
    }
    args
}

/// Shared resolved source selection, decode, filters, and encoder recipe used
/// by immutable VOD before it appends its own timestamp, keyframe, and muxer
/// contracts. Semantic choices come only from `plan`; the execution carries
/// attempt-local paths, offsets, thread caps, and diagnostics.
fn encode_input_args_for_plan(
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
) -> Vec<String> {
    let mut args = hls_args_for_plan(plan, execution);
    let presentation = args
        .iter()
        .position(|argument| argument == "-muxdelay")
        .expect("the shared encode recipe precedes the HLS presentation");
    args.truncate(presentation);
    args
}

/// Everything a copy session's ffmpeg does *before* the muxer: input seek,
/// pacing, stream mapping, the video copy with its bitstream hygiene, and the
/// audio decision.
///
/// Shared by [`hls_copy_args`] (ffmpeg's HLS muxer writes the segments) and
/// [`copy_pipe_args`] (plurx cuts the segments itself, `crate::fmp4`). The two
/// paths deliver the same bitstream by different routes, and every argument up
/// to the muxer has to be identical for that to be true — a second copy of
/// this list is a divergence waiting for the day one of them is edited.
///
/// A copied video can only begin at the preceding keyframe. When audio is
/// encoded, ffmpeg's default accurate input seek discards audio up to the
/// requested timestamp while retaining that video preroll, leaving the two
/// tracks out of sync. Copy sessions therefore use `-noaccurate_seek` so both
/// tracks retain the same preroll and `-avoid_negative_ts make_zero` can shift
/// them onto one shared output timeline.
/// ffmpeg arguments that answer the one question a copy session cannot
/// answer from its own request: **where does its timeline actually begin in
/// the source?**
///
/// A copy session seeks with `-noaccurate_seek` (see below), so its picture
/// starts at a keyframe near the requested offset, up to a full GOP away, and
/// the audio it keeps usually starts before that picture.
///
/// The probe *is* the session: the same input, seek, track selection, audio
/// offset and audio encoder, stopped at the first picture, with every packet
/// up to it printed by `framecrc`. Three things follow that a separate ffprobe
/// seek got wrong:
///
/// - FFmpeg reads `-ss` on the source timeline (relative to the container's
///   format start), while ffprobe's `-read_intervals` reads the raw container
///   clock. On an MPEG-TS whose format start is 11.4 s those are 11.4 s apart.
/// - Without `-copyts`, FFmpeg offsets the input by `-(format start + seek)`,
///   so a packet's timestamp plus the seek is its position on the source
///   timeline, the clock subtitle cues and `media_origin_ms` use. No format
///   start has to be read or subtracted.
/// - A stream copy drops leading non-keyframes. A demuxer whose seek lands
///   mid-GOP (MPEG-TS) therefore begins at the *next* keyframe, after the
///   requested start; the one video packet printed is that keyframe.
pub fn copy_origin_probe_args(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    audio: Option<&crate::playback::audio::AudioDelivery>,
) -> Vec<String> {
    let mut args = copy_input_args(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        Pacing::unpaced(),
        CopyVideoOptions::new(false, false),
        audio,
    );
    args.insert(0, "-nostdin".to_owned());
    args.extend(
        [
            // The session's video filters rewrite bytes, never timestamps.
            "-bsf:v",
            "null",
            // Stop every track at the first picture. A limit on the audio too
            // would end the output at that earlier packet, before the picture.
            "-frames:v",
            "1",
            "-shortest",
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "framecrc",
            "-",
        ]
        .into_iter()
        .map(String::from),
    );
    args
}

/// Shared canonical index recipe, before codec-specific output transforms.
pub fn indexed_copy_video_args(source: &MediaFile, options: CopyVideoOptions) -> Vec<String> {
    let mut args = copy_video_args(source, options.with_dolby_vision_dropped_after_mux(false));
    if options.dolby_vision_refit().is_none() && options.hdr10plus_generated().is_none() {
        args.push(format!(
            "--plurx-copy-landing-clock={}",
            crate::segplan::COPY_LANDING_CLOCK_REVISION
        ));
    }
    if options.enhancement_track.is_some()
        && options.dv_convert
        && source.hdr.as_deref() == Some("dolby_vision")
    {
        args.push(TWO_TRACK_SEAL_MARKER.into());
    }
    args
}

/// Index identity of a conversion whose RPUs come from a track of their own.
/// An index sealed without it promises an init no generation serves (the seal
/// promoted an init that was already promoted), so it must never be selected.
/// Other recipes keep their identity: the same second promotion changed one of
/// them only where a single SEI NAL carries HDR10 metadata and another message,
/// and re-keying them all would read every HEVC title again.
const TWO_TRACK_SEAL_MARKER: &str = "--plurx-two-track-init-seal=1";

/// The arguments that decide the **video** bytes of a copy pipe.
///
/// Extracted so the index pipe and the production pipe cannot drift: an index
/// is a list of output byte counts, and the landing matcher compares them, so
/// an index built by a subtly different video branch is not merely stale — it
/// is confidently wrong. Sharing the code is stronger than a test asserting
/// the two agree.
///
/// This is also what [`crate::segplan::argv_fingerprint`] is fed, which is why
/// it deliberately excludes the input path: a moved file is caught by its
/// identity, and re-indexing every file after a library move would be a cost
/// with no finding behind it.
pub fn copy_video_args(source: &MediaFile, options: CopyVideoOptions) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    args.push("-c:v".into());
    args.push("copy".into());
    // Keep the sample-entry contract shared by HLS admission and its CODECS
    // declaration. Retaining source updates does not authorize hev1/dvhe on
    // a client that only admits hvc1/dvh1; strict init validation still
    // refuses a retaining stream that cannot satisfy this contract.
    if matches!(source.video_codec.as_deref(), Some("hevc" | "h265")) {
        args.push("-tag:v".into());
        args.push(hevc_copy_tag_for_source(source, options.preserve_dolby_vision).into());
        // FFmpeg's MOV muxer guards dvcC/dvvC behind `unofficial`. Without
        // this, it keeps the Dolby Vision RPUs and writes a `dvh1` sample
        // entry but silently omits the decoder configuration box. A media
        // playlist can then appear to play through the HDR10 base layer,
        // while an HLS master that correctly advertises `dvh1.08.06` fails
        // AVPlayer with CoreMedia -12927. The strictness option is scoped to
        // preserved DV; ordinary HEVC and stripped HDR10 copies do not need
        // an experimental muxer feature.
        if source.hdr.as_deref() == Some("dolby_vision") && options.preserve_dolby_vision {
            args.push("-strict".into());
            args.push("unofficial".into());
            // FFmpeg 8 drops dvcC/dvvC when the muxer's colour tags conflict
            // with the record's compatible base. The scanned compatibility
            // id defines that base even when container colour tags are absent
            // or wrong. Freeze the same output tags in every copy recipe so
            // cold/indexed/local/shared copies and their identities agree.
            let transfer = match source.dolby_vision.bl_compat_id {
                Some(1 | 6) => Some("smpte2084"),
                Some(4) => Some("arib-std-b67"),
                _ => None,
            };
            if let Some(transfer) = transfer {
                args.extend([
                    "-color_primaries".into(),
                    "bt2020".into(),
                    "-color_trc".into(),
                    transfer.into(),
                    "-colorspace".into(),
                    "bt2020nc".into(),
                ]);
            }
        }
        // A non-backward-compatible Dolby Vision stream is tagged `dvh1`, so
        // its VPS/SPS/PPS must be present in hvcC before AVPlayer opens the
        // first fragment. Some WEB-DL Matroska files carry a minimal, empty
        // hvcC and repeat those parameter sets only in-band. Merely retaining
        // the sets is insufficient: FFmpeg's MOV muxer consumes them while
        // still emitting the source's 23-byte hvcC. Convert the packets to
        // Annex B and extract their parameter sets first, which gives the
        // muxer complete codec extradata and keeps the served `hvc1`/`dvh1`
        // promise honest.
        let promote_profile5_parameter_sets = source.hdr.as_deref() == Some("dolby_vision")
            && options.preserve_dolby_vision
            && !dolby_vision_has_compatible_base(source);
        if options.promote_hevc_parameter_sets {
            let mut filters = Vec::new();
            if source.hdr.as_deref() == Some("dolby_vision")
                && !options.preserve_dolby_vision
                && options.have_dovi_bsf
            {
                filters.push("dovi_rpu=strip=1");
            }
            filters.push("hevc_mp4toannexb");
            filters.push("extract_extradata");
            if source.hdr.as_deref() == Some("dolby_vision") && !options.preserve_dolby_vision {
                filters.push("filter_units=remove_types=62-63");
            } else if source.hdr.as_deref() == Some("dolby_vision") && options.dv_convert {
                // The enhancement layer goes here too. This branch rebuilds
                // the hvcC for a source whose parameter sets live only in
                // band, and it is reached by a Profile 7 title with a 23-byte
                // hvcC like any other — leaving type 63 in would ship orphan
                // enhancement-layer units behind RPUs that no longer
                // reference them, while the configuration record plurx writes
                // says `el_present = false`. Type 62 stays: those are what the
                // rewrite after the muxer converts.
                filters.push("filter_units=remove_types=63");
            }
            args.push("-bsf:v".into());
            args.push(filters.join(","));
        } else if options.drops_dolby_vision_after_mux(source) {
            args.push("-bsf:v".into());
            args.push("null".into());
            args.push(DV_DROP_AFTER_MUX_MARKER.into());
        } else if !promote_profile5_parameter_sets {
            args.push("-bsf:v".into());
            args.push(hevc_copy_bsf_for_copy_retaining(
                source.hdr.as_deref(),
                options.have_dovi_bsf,
                options.preserve_dolby_vision,
                options.dv_convert,
                options.retain_hevc_parameter_sets,
            ));
        }
    }
    // The conversion is not an ffmpeg argument — it happens after this child,
    // in `transcode::dvconvert`, on the fragments the muxer wrote — but it has
    // to appear here, and this is the honest place for it.
    //
    // `copy_video_args` is what the fragment index fingerprints. A converted
    // stream has different bytes and therefore different segment boundaries,
    // so it needs its own index identity; without a token in the argv it would
    // silently share the unconverted stream's, and a client would be handed a
    // playlist whose cut points describe different media. The token is
    // stripped before exec by [`strip_plurx_markers`].
    //
    // Outside the HEVC branch, and gated on the source actually being Dolby
    // Vision, for the two reasons those are not the same reason: a non-HEVC
    // source with the flag set would otherwise fingerprint identically to one
    // without it, so a converted index could alias an unconverted one; and a
    // plain HDR10 HEVC source with the flag set would otherwise earn a third
    // index identity for a pipeline byte-identical to the second. Both are
    // unreachable through today's decider, which is exactly why the argv
    // builder should not depend on that.
    if options.dv_convert && source.hdr.as_deref() == Some("dolby_vision") {
        // RPUs that live in another track travel beside the picture as a
        // second video track holding nothing else. `fmp4::FragmentReader`
        // folds it into the picture, so the conversion sees one stream.
        if let Some(track) = options.enhancement_track {
            args.extend([
                "-map".into(),
                format!("0:{track}"),
                "-bsf:v:1".into(),
                "filter_units=pass_types=62".into(),
            ]);
            // A seek lands on the picture's keyframe, which the enhancement
            // track need not share. FFmpeg would drop that track up to its own
            // next keyframe, and with it the RPUs of the first pictures. An RPU
            // needs no keyframe. The MP4 demuxer starts the track at an earlier
            // keyframe itself, so those recipes keep their identity.
            if !starts_each_track_at_a_keyframe(source) {
                args.push("-copyinkf:v:1".into());
            }
        }
        args.push(DV_CONVERT_MARKER.into());
    }
    // Retention changes the bytes on every branch, including the two that
    // emit no 32-34 filter at all (Profile 5 preservation and empty-hvcC
    // promotion): there it is the segmenter's merge that stops stripping.
    // The filter string cannot carry that, so the recipe does.
    if options.retain_hevc_parameter_sets
        && matches!(source.video_codec.as_deref(), Some("hevc" | "h265"))
    {
        args.push(HEVC_RETAIN_PARAMETER_SETS_MARKER.into());
    }
    args
}

/// Whether FFmpeg's demuxer moves every track of this source back to a keyframe
/// of its own on a seek. Only the MP4 one does.
fn starts_each_track_at_a_keyframe(source: &MediaFile) -> bool {
    source.container.as_deref().is_some_and(|container| {
        ["mp4", "m4v", "mov"]
            .iter()
            .any(|name| container.eq_ignore_ascii_case(name))
    })
}

/// The marker `copy_video_args` carries for a copy that keeps its in-band HEVC
/// parameter sets ([`CopyVideoOptions::retains_hevc_parameter_sets`]).
///
/// Like [`DV_CONVERT_MARKER`], fingerprinted and then removed before exec.
pub const HEVC_RETAIN_PARAMETER_SETS_MARKER: &str = "--plurx-hevc-parameter-sets=retain";

/// The marker `copy_video_args` carries for a Profile 7 → 8.1 conversion.
///
/// Deliberately not a valid ffmpeg option: it exists to be fingerprinted and
/// then removed, and anything that reached an exec would fail loudly rather
/// than being interpreted.
pub const DV_CONVERT_MARKER: &str = "--plurx-dv-convert=p7-to-p81";

/// The argv token for Dolby Vision layers that plurx drops after the muxer
/// ([`CopyVideoOptions::with_dolby_vision_dropped_after_mux`]).
const DV_DROP_AFTER_MUX_MARKER: &str = "--plurx-dv-drop=after-mux";

/// Remove plurx's own markers from an argv before it is executed.
///
/// The argv is two things at once: the recipe the fragment index is keyed by,
/// and the command line ffmpeg receives. Where those disagree — a stage plurx
/// runs itself, on the far side of the muxer — the recipe carries a token and
/// the command line does not.
pub fn strip_plurx_markers(args: &[String]) -> Vec<String> {
    args.iter()
        .filter(|arg| !arg.starts_with("--plurx-"))
        .cloned()
        .collect()
}

/// Where a copy session begins, on the source timeline, read from
/// [`copy_origin_probe_args`] output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CopyOrigin {
    /// The seek itself, which FFmpeg's output clock counts from unless a track
    /// starts earlier.
    pub seek: f64,
    /// The earliest packet of any track, by decode time.
    pub earliest: f64,
    /// When the first picture is decoded.
    pub first_decode: f64,
    /// When the first picture is shown. Native HLS players call this zero.
    pub first_picture: f64,
    /// Whether that picture is a keyframe.
    pub keyframe: bool,
}

/// `None` means the probe saw no picture, and the caller should fall back to
/// the requested start, which is the behaviour without a probe.
pub fn parse_copy_origin(stdout: &str, start_seconds: f64) -> Option<CopyOrigin> {
    let seek = copy_seek_seconds(start_seconds);
    let mut time_bases = std::collections::BTreeMap::new();
    let mut video = None;
    let mut first_decode = std::collections::BTreeMap::new();
    let mut picture = None;
    for line in stdout.lines().map(str::trim) {
        if let Some((stream, base)) = line
            .strip_prefix("#tb ")
            .and_then(|rest| rest.split_once(':'))
        {
            let (num, den) = base.trim().split_once('/')?;
            let (num, den) = (
                num.trim().parse::<i64>().ok()?,
                den.trim().parse::<i64>().ok()?,
            );
            if num > 0 && den > 0 {
                time_bases.insert(stream.trim().to_owned(), num as f64 / den as f64);
            }
            continue;
        }
        if let Some((stream, kind)) = line
            .strip_prefix("#media_type ")
            .and_then(|rest| rest.split_once(':'))
        {
            if kind.trim() == "video" {
                video = Some(stream.trim().to_owned());
            }
            continue;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // stream, dts, pts, duration, size, checksum[, flags, side data...]
        let fields: Vec<&str> = line.split(',').map(str::trim).collect();
        let stream = (*fields.first()?).to_owned();
        if first_decode.contains_key(&stream) {
            continue;
        }
        let time_base = *time_bases.get(&stream)?;
        let time = |at: usize| {
            fields
                .get(at)
                .and_then(|field| field.parse::<i64>().ok())
                .filter(|ticks| *ticks != i64::MIN)
                .map(|ticks| seek + ticks as f64 * time_base)
                .filter(|seconds| seconds.is_finite())
        };
        // A demuxer may report only one of the two.
        let decode = time(1).or_else(|| time(2))?;
        if video.as_ref() == Some(&stream) {
            // framecrc prints `F=0x..` only when the flags are not exactly "key".
            let keyframe = fields
                .iter()
                .find_map(|field| field.strip_prefix("F=0x"))
                .is_none_or(|flags| {
                    i64::from_str_radix(flags, 16).is_ok_and(|flags| flags & 1 == 1)
                });
            picture = Some((decode, time(2).unwrap_or(decode), keyframe));
        }
        first_decode.insert(stream, decode);
    }
    let (first, first_picture, keyframe) = picture?;
    Some(CopyOrigin {
        seek,
        earliest: first_decode.values().copied().fold(first, f64::min),
        first_decode: first,
        first_picture,
        keyframe,
    })
}

/// The seek, in seconds, exactly as [`copy_input_seek_args`] hands it to FFmpeg.
fn copy_seek_seconds(start_seconds: f64) -> f64 {
    if start_seconds <= 0.0 {
        return 0.0;
    }
    format!("{start_seconds:.3}")
        .parse()
        .unwrap_or(start_seconds)
}

pub fn copy_input_seek_args(start_seconds: f64) -> Vec<String> {
    if start_seconds <= 0.0 {
        return Vec::new();
    }
    vec![
        "-noaccurate_seek".into(),
        "-ss".into(),
        format!("{start_seconds:.3}"),
    ]
}

fn copy_audio_channels(source: &MediaFile, audio_index: Option<i64>) -> Option<i64> {
    match audio_index {
        Some(index) => source
            .audio_streams
            .iter()
            .find(|stream| stream.index == index),
        None => source.audio_streams.first(),
    }
    .and_then(|stream| stream.channels)
}

/// One typed delivery builds the same audio tokens on encoded and copy-video
/// paths. The historical copy-video AAC conversion omits `-ac` and places
/// its explicit 5.1 layout after the bitrate; retain that exact shape.
pub fn push_audio_delivery_args(
    args: &mut Vec<String>,
    audio: &crate::playback::audio::AudioDelivery,
    legacy_copy_conversion: bool,
) {
    use crate::playback::audio::AudioAction;
    match &audio.action {
        AudioAction::None => args.push("-an".into()),
        AudioAction::Copy { .. } => args.extend(["-c:a".into(), "copy".into()]),
        AudioAction::Encode {
            codec,
            channels,
            layout,
            bitrate_kbps,
            sample_rate,
        } => {
            args.extend(["-c:a".into(), codec.clone()]);
            // PCM (the object render's rendered input, written as `ipcm`) and
            // the lossless codecs have no target rate; the bitrate is only a
            // planning budget.
            let lossless = matches!(codec.as_str(), "flac" | "alac")
                || codec == crate::playback::audio::OBJECT_RENDER_CODEC;
            if lossless || !legacy_copy_conversion {
                args.extend(["-ac".into(), channels.to_string()]);
                if let Some(layout) = layout {
                    args.extend(["-channel_layout:a".into(), layout.clone()]);
                }
            }
            // A lossless encoder has no target rate; its bitrate is only a
            // planning budget.
            if codec == crate::playback::audio::OBJECT_RENDER_CODEC {
                // 24-bit by codec; nothing to choose.
            } else if lossless {
                args.extend(["-bits_per_raw_sample:a".into(), "24".into()]);
                // FLAC otherwise takes its block size from the decoder's
                // frames: TrueHD's are 40 samples, and Apple's FLAC decoder
                // refuses such a stream outright (AVFoundation -12848 on the
                // Bedroom Apple TV, E-292F8E56AD). 4096 is the reference
                // encoder's block at 48 kHz.
                if codec == "flac" {
                    args.extend(["-frame_size:a".into(), "4096".into()]);
                }
            } else {
                args.extend(["-b:a".into(), format!("{bitrate_kbps}k")]);
            }
            if legacy_copy_conversion && !lossless {
                if let Some(layout) = layout {
                    args.extend(["-channel_layout:a".into(), layout.clone()]);
                }
            }
            args.extend(["-ar".into(), sample_rate.to_string()]);
            // A measured downmix is a filter, emitted by the caller's single
            // `-af` (see `audio_filter_chain`); `-ac` above is then a no-op
            // confirmation of the stereo the chain already produced. The
            // incumbent `RequiresLayoutMeasurement` fold has no filter and
            // is performed by `-ac` alone, exactly as before.
        }
    }
}

fn copy_input_args(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
) -> Vec<String> {
    copy_input_args_with_offset_mode(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        CopyAudioOffsetMode::LegacySecondInput,
    )
}

/// The descriptor on which a producer receives the object render's PCM
/// (`plurx-object-render`): raw s24le, 48 kHz, 7.1.4 in FFmpeg order, whose
/// first frame is the source instant the producer's input seek names (the
/// renderer applies the file's A/V offset itself), or, for a native FEL splice,
/// the first copied picture ([`place_object_render`]; no offset). A producer that plans an
/// object render without wiring this descriptor fails to open it, so an
/// unwired path refuses rather than upmixing the bed. Descriptors 6 and 7 are
/// the copy measurement outputs and 8 is a copy range child's HEVC source
/// tap, so the render has its own descriptor and never collides with them.
pub const OBJECT_RENDER_INPUT_FD: i32 = 9;

/// Input options for the object render's PCM on [`OBJECT_RENDER_INPUT_FD`].
pub fn object_render_input_args() -> Vec<String> {
    use crate::playback::audio::{
        OBJECT_RENDER_CHANNELS, OBJECT_RENDER_LAYOUT, OBJECT_RENDER_SAMPLE_RATE,
    };
    debug_assert_eq!(OBJECT_RENDER_CHANNELS, 12);
    vec![
        "-f".into(),
        "s24le".into(),
        "-sample_rate".into(),
        OBJECT_RENDER_SAMPLE_RATE.to_string(),
        "-ch_layout".into(),
        OBJECT_RENDER_LAYOUT.into(),
        "-i".into(),
        format!("pipe:{OBJECT_RENDER_INPUT_FD}"),
    ]
}

fn is_object_render_input(arg: &str) -> bool {
    arg.strip_prefix("pipe:")
        .and_then(|descriptor| descriptor.parse().ok())
        == Some(OBJECT_RENDER_INPUT_FD)
}

/// Give the object render's first frame its own output time, in 48 kHz samples.
///
/// The raw input has no clock, so FFmpeg starts it at zero whatever the
/// video's first packet says, and ignores `-itsoffset` once it is decoded. A
/// fragmented muxer without edit lists then stretches the first sample of the
/// later track back to zero. A stretched PCM sample claims more time than it
/// has sound, so a split rendition starts the render on the video's first
/// decode time instead.
pub fn place_object_render(args: &mut Vec<String>, first_sample: i64) -> Result<(), &'static str> {
    if !args.iter().any(|arg| is_object_render_input(arg)) {
        return Err("copy arguments have no object render input");
    }
    let mut codecs = args
        .iter()
        .enumerate()
        .filter_map(|(at, arg)| (arg == "-c:a").then_some(at));
    let (Some(at), None) = (codecs.next(), codecs.next()) else {
        return Err("copy arguments have no single object render output");
    };
    if args.iter().any(|arg| arg == "-af") {
        return Err("copy arguments already filter the object render");
    }
    args.splice(at..at, ["-af".into(), format!("asetpts=N{first_sample:+}")]);
    Ok(())
}

/// One framehash row for the first video packet a copy from `start_seconds`
/// writes, on the source's own clock.
pub fn copy_opening_clock_args(source: &MediaFile, start_seconds: f64) -> Vec<String> {
    let mut args: Vec<String> = ["-nostdin", "-hide_banner", "-loglevel", "error", "-copyts"]
        .map(str::to_owned)
        .into();
    args.extend(copy_input_seek_args(start_seconds));
    args.extend(["-i".to_owned(), source.path.to_string_lossy().into_owned()]);
    args.extend(copy_picture_clock_output_args().map(str::to_owned));
    args.extend(["1".to_owned(), "pipe:1".to_owned()]);
    args
}

/// The picture clock's output, up to the value of `-frames:v`.
fn copy_picture_clock_output_args() -> [&'static str; 17] {
    [
        "-map",
        "0:v:0?",
        "-an",
        "-sn",
        "-c:v",
        "copy",
        "-bsf:v",
        "filter_units=pass_types=0-31",
        "-copytb",
        "1",
        "-avoid_negative_ts",
        "disabled",
        "-f",
        "framehash",
        "-hash",
        "sha256",
        "-frames:v",
    ]
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CopyAudioOffsetMode {
    LegacySecondInput,
    SingleInputPacketTimestamps,
}

#[allow(clippy::too_many_arguments)]
fn copy_input_args_with_offset_mode(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    offset_mode: CopyAudioOffsetMode,
) -> Vec<String> {
    let transcode_audio = audio.map_or(transcode_audio, |audio| audio.transcodes());
    // A delivery may carry a proven same-program companion's bytes instead
    // of the selected stream's: map, and size, the stream it delivers.
    let audio_index = audio.map_or(audio_index, |audio| audio.delivered_index(audio_index));
    let source_path = source.path.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];

    // Fast input seek for resume/session start. The non-accurate mode keeps
    // encoded audio aligned with the keyframe preroll of the copied video.
    args.extend(copy_input_seek_args(start_seconds));
    // Copy runs as fast as the disk allows, so it has to be paced — but *not*
    // at 1x, which is what a bare `-re` here used to do. Realtime pacing meant
    // the segments existed exactly as fast as they were consumed, so a 4K
    // session's runway was whatever the player fetched before it started and
    // never grew: the "starts fine, buffers ten seconds in" report, and the
    // reason an Apple TV (which wants ~3 segments before it plays) took a
    // dozen seconds to start. The disk is bounded by the ahead-window suspend
    // and the behind-playhead GC now, not by starving the viewer.
    pacing.push(&mut args);
    args.push("-i".into());
    args.push(source_path.clone());

    // A per-file A/V sync correction (positive = audio later). COPIED audio
    // cannot take a filter — copy moves packets, filters need frames — so
    // legacy mode keeps the second `-itsoffset`'d input of the same file,
    // used only for audio. The measured mode shifts packet clocks below. Audio that is being transcoded anyway takes the
    // correction as a filter on the one input instead: the second demuxer
    // read the whole source again — on NAS media, double the read traffic in
    // exactly the sessions that need the disk most (review §3.4).
    // The object render is its own input: the renderer reads the source's
    // objects and applies the file's offset, so neither a second source
    // input nor an offset filter applies to it.
    let object_render = audio.is_some_and(crate::playback::audio::AudioDelivery::is_object_render);
    let has_offset =
        source.audio_offset_ms != 0 && !source.audio_streams.is_empty() && !object_render;
    let copied_packet_offset = offset_mode == CopyAudioOffsetMode::SingleInputPacketTimestamps
        && has_offset
        && !transcode_audio
        && audio.is_none_or(|delivery| {
            !matches!(delivery.action, crate::playback::audio::AudioAction::None)
        });
    let audio_input = if object_render {
        args.extend(object_render_input_args());
        1
    } else if has_offset
        && !transcode_audio
        && offset_mode == CopyAudioOffsetMode::LegacySecondInput
    {
        args.extend(copy_input_seek_args(start_seconds));
        pacing.push(&mut args);
        args.push("-itsoffset".into());
        args.push(format!("{:.3}", source.audio_offset_ms as f64 / 1000.0));
        args.push("-i".into());
        args.push(source_path.clone());
        1
    } else {
        0
    };

    // Copy video when present; map the chosen (or first) audio; drop subs.
    // The optional video map is what lets the same established remux path
    // deliver an audio-only audiobook whose codec needs conversion to AAC.
    //
    // And drop CHAPTERS, which `-map` does not govern. ffmpeg's mp4 muxer
    // writes a source's chapters as a QuickTime `text` track plus a `chpl`
    // box, with `tref` links from the real tracks — a third track, in the
    // init and in every fragment, that nothing asked for. ffmpeg's own HLS
    // muxer never carried it, so the copy path never had it; the segmenter
    // reads a plain `-f mp4` pipe, which does. Safari refused the resulting
    // stream outright (`MEDIA_ERR_DECODE`, 708 ms in) and the player's error
    // fallback re-encoded a 4K remux down to 1080p. Chrome ignored the extra
    // track entirely, which is why only real hardware found it — and every
    // disc remux has chapters while no synthetic fixture does.
    //
    // Nothing is lost: plurx serves chapter markers from ffprobe at playback
    // start (ARCHITECTURE §7 decision 6), never from the media stream.
    args.push("-map_chapters".into());
    args.push("-1".into());
    args.push("-map".into());
    args.push("0:v:0?".into());
    args.push("-map".into());
    match audio_index {
        // The render input carries one stream, and it must be there.
        _ if object_render => args.push(format!("{audio_input}:a:0")),
        Some(i) => args.push(format!("{audio_input}:a:{i}?")),
        None => args.push(format!("{audio_input}:a:0?")),
    }
    args.push("-sn".into());

    args.extend(strip_plurx_markers(&copy_video_args(source, video)));

    if let Some(audio) = audio {
        let offset = if has_offset && transcode_audio {
            audio_offset_filter(source.audio_offset_ms)
        } else {
            None
        };
        if let Some(af) = audio_filter_chain(Some(audio), offset) {
            args.extend(["-af".into(), af]);
        }
        // Preserve the incumbent copy conversion's exact spelling when its
        // byte semantics match. Explanatory reason text must never select
        // argv, because it is deliberately excluded from recipe identity.
        let legacy_conversion = match &audio.action {
            crate::playback::audio::AudioAction::Encode {
                codec,
                channels,
                layout,
                bitrate_kbps,
                sample_rate,
            } => {
                codec == "aac"
                    && copy_audio_channels(source, audio_index) == Some(i64::from(*channels))
                    && *bitrate_kbps == if *channels == 6 { 320 } else { 256 }
                    && layout.as_deref() == if *channels == 6 { Some("5.1") } else { None }
                    && *sample_rate == 48_000
                    && audio.downmix.is_none()
            }
            _ => false,
        };
        push_audio_delivery_args(&mut args, audio, legacy_conversion);
    } else if transcode_audio {
        // The correction rides the encode as a filter — same input, no
        // second read.
        if has_offset {
            if let Some(af) = audio_offset_filter(source.audio_offset_ms) {
                args.push("-af".into());
                args.push(af);
            }
        }
        // e.g. DTS/TrueHD → AAC. Six-channel disc audio is commonly tagged
        // `5.1(side)`. ffmpeg's AAC encoder represents that layout with an
        // in-band Program Config Element (channel_configuration=0), while its
        // fragmented-MP4 sample entry still declares two channels. AVPlayer
        // rejects that contradictory initialization record with CoreMedia
        // -12848 before it opens the video. Standardize six-channel output on
        // AAC's channel_configuration=6 layout; the rematrix only moves the
        // surround pair from side to back labels and preserves 5.1 playback.
        args.push("-c:a".into());
        args.push("aac".into());
        args.push("-b:a".into());
        if copy_audio_channels(source, audio_index) == Some(6) {
            // Apple's HLS authoring recommendation for 5.1 AAC is 320 kbit/s.
            args.push("320k".into());
            args.push("-channel_layout:a".into());
            args.push("5.1".into());
        } else {
            args.push("256k".into());
        }
        args.push("-ar".into());
        args.push(crate::playback::audio::AUDIO_SAMPLE_RATE.to_string());
    } else {
        args.push("-c:a".into());
        args.push("copy".into());
    }
    if copied_packet_offset {
        // setts evaluates these in the audio input TB and rounds to packet
        // ticks. Keep absent timestamps absent; never force DTS equal to PTS.
        // n8.0/libavcodec/bsf/setts.c uses double eval + llrint, so this is not
        // an arbitrary-i64 rational-timestamp equivalence proof.
        let offset = source.audio_offset_ms;
        args.extend([
            "-bsf:a".into(),
            format!("setts=pts='if(eq(PTS,NOPTS),NOPTS,PTS+({offset})/(1000*TB))':dts='if(eq(DTS,NOPTS),NOPTS,DTS+({offset})/(1000*TB))'"),
        ]);
    }
    args
}

/// Build the **index** pipe: the production copy pipe, video only, from the
/// start of the file, unpaced.
///
/// This is what builds a file's fragment index ([`crate::segplan`]). Three
/// deliberate differences from the production pipe, each with its reason:
///
/// - **video only** (`-an`, no audio map). The fragment *sequence* is
///   identical for every audio selection — count, verdicts, durations and
///   output byte counts matched on 9 of 9 M0 fixtures — so one index serves
///   them all. The *timeline* is not: the production pipe's DTS grid sits a
///   constant, audio-branch-dependent offset ahead of this one, which is why
///   nothing downstream addresses fragments by timestamp.
/// - **from zero**, never `-ss`. An index describes the whole file.
/// - **unpaced.** Pacing rate-limits the input to protect a live session's
///   supply; an index build is background work with no viewer behind it, and
///   throttling it would only make it take longer.
pub fn copy_index_pipe_args(source: &MediaFile, video: CopyVideoOptions) -> Vec<String> {
    copy_index_pipe_args_with_input(source, &source.path.to_string_lossy(), video)
}

/// The index pipe with an explicitly named input. Cluster index workers use a
/// fixed inherited descriptor here, keeping the file they attested attached
/// to ffmpeg even if the pathname is replaced before the child opens it.
///
/// This argv is an identity, not just a command: `pipeline_digest_for_transform`
/// hashes it into every cluster cache key. It is the one-identity case of
/// [`copy_index_shared_args_with_input`], and a test holds the two equal.
pub fn copy_index_pipe_args_with_input(
    source: &MediaFile,
    input: &str,
    video: CopyVideoOptions,
) -> Vec<String> {
    copy_index_shared_args_with_input(source, input, &[video])
}

/// One index pass that writes several copy identities from one read of the
/// input: the global options and `-i` once, then one output block per
/// identity. `videos[0]` writes to `pipe:1`; `videos[i]` writes to
/// `pipe:{3 + i}` — fds 4, 5, …
///
/// Every option after `-i` is an output option, so each block is byte for
/// byte what the one-identity argv emits after `-i`, with only its URL
/// changed. No block traces its headers: the proof reads the source's
/// packets from [`hevc_source_tap_args`], an output the pass appends after
/// these blocks. HEVC keeps `-loglevel info`
/// so the damaged-read scan (`hevc_configuration::SourceFaults`) sees what it
/// did.
pub fn copy_index_shared_args_with_input(
    source: &MediaFile,
    input: &str,
    videos: &[CopyVideoOptions],
) -> Vec<String> {
    let hevc = matches!(source.video_codec.as_deref(), Some("hevc" | "h265"));
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        if hevc { "info" } else { "error" }.into(),
    ];
    // Match ordinary copy playback: the muxer may repair a reordered DTS
    // head. Treating every muxer diagnostic as fatal makes those playable
    // titles permanently unindexable. HEVC trace parsing, parameter-set
    // validation and complete-video coverage still decide artifact validity.
    args.push("-i".into());
    args.push(input.to_owned());
    for (at, video) in videos.iter().enumerate() {
        let url = if at == 0 {
            "pipe:1".to_owned()
        } else {
            format!("pipe:{}", 3 + at)
        };
        args.extend(copy_index_output_args(source, *video, &url));
    }
    args
}

/// The index pass's source tap: the source's video copied, as fragmented
/// MP4 to `url`, for `hevc_configuration::Scan`.
///
/// The proof is about the source's own decoder configuration, so it reads
/// the packets before any copy filter: most recipes delete in-band parameter
/// sets (`filter_units=remove_types=32-34`), and a promoting one rebuilds
/// `hvcC`, either of which would hide what the proof must see. The tap's one
/// filter, `hevc_mp4toannexb`, only adds: it writes the record's sets in
/// band before each keyframe, and when a demuxer switches sample
/// description mid-stream (MP4 `stsd`, delivered as new-extradata side
/// data that the MOV muxer drops) it writes the new record's sets, so the
/// switch reaches the scan as a parameter-set change. It never deletes a
/// unit and passes Annex B sources through. `hev1` keeps the MOV muxer from
/// filtering parameter sets out of the samples (it does that only for
/// `hvc1`), and the record it writes is rebuilt from the source's
/// extradata sets. `frag_duration` bounds a fragment when a source has a
/// single keyframe, because nothing else in the pass bounds this output.
/// Its packets are framed, so plurx reads them with the index's own
/// `fmp4::BoundedFragmentReader` and reads nothing from FFmpeg's log. See
/// `docs/streaming/HEVC-PACKET-CONFIGURATION-PROOF.md`.
///
/// Appended outside `copy_index_pipe_args*`, like the subtitle ride-along:
/// it is evidence about the output, not part of what the output is.
pub fn hevc_source_tap_args(url: &str) -> Vec<String> {
    source_tap_args(url, "frag_keyframe+empty_moov+default_base_moof+delay_moov")
}

/// The source tap of a live copy's range child: [`hevc_source_tap_args`]
/// with one packet per fragment (`frag_every_frame`), so each packet's
/// inspection reaches the copy as the packet does and the copy holds at most
/// one unframed packet of it, never a two-second fragment.
/// `hevc_configuration::RangeTap` reads it.
pub fn hevc_range_source_tap_args(url: &str) -> Vec<String> {
    source_tap_args(
        url,
        "frag_every_frame+empty_moov+default_base_moof+delay_moov",
    )
}

fn source_tap_args(url: &str, movflags: &str) -> Vec<String> {
    [
        "-map",
        "0:v:0",
        "-c:v",
        "copy",
        "-bsf:v",
        "hevc_mp4toannexb",
        "-tag:v",
        "hev1",
        "-an",
        "-sn",
        "-dn",
        "-map_chapters",
        "-1",
        "-frag_duration",
        HEVC_SOURCE_TAP_FRAGMENT_MICROSECONDS,
        "-movflags",
        movflags,
        "-f",
        "mp4",
        url,
    ]
    .iter()
    .map(|arg| (*arg).to_owned())
    .collect()
}

/// Two seconds: a tap fragment of a 100 Mbit/s source stays near 25 MB.
const HEVC_SOURCE_TAP_FRAGMENT_MICROSECONDS: &str = "2000000";

#[derive(Clone, Copy)]
enum CopyMp4Timeline {
    /// Existing copy/index consumers expect a zero-based muxed presentation.
    Rebased,
    /// Clocked companions compare exact samples and retain track start offsets.
    SourceClock,
    /// [`Self::SourceClock`] with film time zero at a known output second.
    FilmZeroAt(u32),
}

/// Where a rolling copy from the start of the film puts film time zero in its
/// output, in seconds. `None` for a copy from anywhere else.
///
/// A film's first packets lie before its zero: B-frames decode ahead of the
/// first picture and an AAC encoder primes its first packet. The muxer has to
/// shift those onto a clock that starts at zero, by an amount its output does
/// not show. Moving film zero further than any such packet reaches leaves it
/// nothing to shift, so every sample's film time can be read from the output.
///
/// Ten seconds covers the deepest reorder H.264 and HEVC allow (16 pictures) at
/// 2 fps. Copied sound moved earlier by a sync correction starts that much
/// before zero, so it moves the point with it.
pub fn rolling_copy_film_zero_seconds(source: &MediaFile, start_seconds: f64) -> Option<u32> {
    const FILM_ZERO_SECONDS: u32 = 10;
    if start_seconds > 0.0 || source.video_codec.is_none() {
        return None;
    }
    let earlier_ms = u32::try_from(source.audio_offset_ms.min(0).unsigned_abs()).ok()?;
    FILM_ZERO_SECONDS.checked_add(earlier_ms.div_ceil(1_000))
}

/// [`CopyMp4Timeline::FilmZeroAt`] for FFmpeg's own HLS muxer.
///
/// Its fragments start at zero whatever the output offset is, which it writes
/// as an edit list that hls.js does not read. The nested MP4 muxer needs the
/// pipe's options for the offset to reach the fragments.
///
/// No segmenter follows it to hold a late first picture from film zero
/// (`fmp4::Segmenter::placing_film_zero`), so the first packet is moved there
/// instead. The muxer gives it the time up to the second. Nor does anything
/// drop the sound a correction moved ahead of the film, so the command does.
pub fn place_hls_film_zero(args: &mut Vec<String>, seconds: u32) {
    // Held no longer than a segment has room for beside a ten-second group of
    // pictures: a session ends on a segment over sixteen seconds.
    const HOLD: &str = "setts=pts='if(eq(N,0)*lte(PTS*TB,6),min(PTS,0),PTS)':\
                        dts='if(eq(N,0)*lte(PTS*TB,6),DTS-max(PTS,0),DTS)'";
    const DROP: &str = "noise=drop='lt(pts*tb,-0.1)'";
    const TIMELINE: &str =
        "avoid_negative_ts=make_non_negative:movflags=+frag_discont:use_editlist=0";
    place_film_zero(args, seconds);
    append_bitstream_filter(args, "-bsf:v", HOLD);
    append_bitstream_filter(args, "-bsf:a", DROP);
    // A repeated option replaces the first, so join the one TrueHD sets.
    if let Some(at) = args.iter().position(|arg| arg == "-hls_segment_options") {
        args[at + 1] = format!("{}:{TIMELINE}", args[at + 1]);
    } else {
        let output = args.len().saturating_sub(1);
        args.splice(
            output..output,
            ["-hls_segment_options".to_owned(), TIMELINE.to_owned()],
        );
    }
}

/// Run `filter` after the bitstream filters `option` already names, in an FFmpeg
/// command whose last argument is its output. A repeated option would replace
/// them.
fn append_bitstream_filter(args: &mut Vec<String>, option: &str, filter: &str) {
    if let Some(at) = args.iter().rposition(|arg| arg == option) {
        args[at + 1] = format!("{},{filter}", args[at + 1]);
    } else {
        let output = args.len().saturating_sub(1);
        args.splice(output..output, [option.to_owned(), filter.to_owned()]);
    }
}

/// Keep a progressive copy that starts at `seconds` inside the film, in an
/// FFmpeg command whose last argument is its output.
///
/// B-frames decode before the film's first picture, AAC primes before it, and
/// a correction can move sound before it. Players disagree about such packets,
/// and an origin before the film cannot be named. So decode times are packed a
/// tick apart from film zero, and sound that ends before it is not sent. The
/// pictures keep their times. A seek to a later group of pictures is unchanged.
///
/// From the start, a first picture that comes well after the first sound is
/// held from zero, as copied HLS holds it: AVPlayer honours that gap only in an
/// edit list, and Media3 only outside one. A lead under a quarter second may be
/// an open group's leading pictures and is left alone.
///
/// A source whose clock has no room for the packed ticks, down to one tick a
/// frame, keeps its decode times.
pub fn keep_progressive_within_film(args: &mut Vec<String>, seconds: f64) {
    let start = seconds.max(0.0);
    let late = if start > 0.0 {
        "0"
    } else {
        "eq(N,0)*gt(PTS*TB,0.25)"
    };
    append_bitstream_filter(
        args,
        "-bsf:v",
        &format!(
            "setts=pts='if({late},0,PTS)':\
             dts='if(gt(TB,0.001)+eq(DTS,NOPTS),DTS-if({late},PTS,0),\
             if({late},0,max(DTS,N-{start}/TB)))'"
        ),
    );
    append_bitstream_filter(
        args,
        "-bsf:a",
        &format!(
            "noise=drop='lte((pts+duration)*tb,-{start})',\
             setts=ts='if(eq(TS,NOPTS),TS,max(TS,-{start}/TB))'"
        ),
    );
}

/// Put film zero at `seconds` in an FFmpeg command whose last argument is its
/// output.
fn place_film_zero(args: &mut Vec<String>, seconds: u32) {
    let output = args.len().saturating_sub(1);
    args.splice(
        output..output,
        ["-output_ts_offset".to_owned(), seconds.to_string()],
    );
}

/// One identity's output block of the index pipe, writing to `url`.
pub fn copy_index_output_args(
    source: &MediaFile,
    video: CopyVideoOptions,
    url: &str,
) -> Vec<String> {
    copy_index_output_args_with_timeline(source, video, url, CopyMp4Timeline::Rebased)
}

fn copy_index_output_args_with_timeline(
    source: &MediaFile,
    video: CopyVideoOptions,
    url: &str,
    timeline: CopyMp4Timeline,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-map_chapters".into(),
        "-1".into(),
        "-map".into(),
        "0:v:0?".into(),
        "-an".into(),
        "-sn".into(),
    ];
    args.extend(strip_plurx_markers(&copy_video_args(
        source,
        video.with_dolby_vision_dropped_after_mux(false),
    )));
    append_copy_mp4_output_with_timeline(&mut args, url, timeline);
    args
}

/// The common fragmented MP4 mux contract for playback and index outputs.
fn append_copy_mp4_output(args: &mut Vec<String>, url: &str) {
    append_copy_mp4_output_with_timeline(args, url, CopyMp4Timeline::Rebased);
}

fn append_copy_mp4_output_with_timeline(
    args: &mut Vec<String>,
    url: &str,
    timeline: CopyMp4Timeline,
) {
    let (negative_ts, movflags) = match timeline {
        CopyMp4Timeline::Rebased => (
            "make_zero",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
        ),
        // MAKE_ZERO plus no edit list makes MOV stretch a late track's first
        // sample to start at zero. AAC priming then changes only the AV
        // companion's first video duration. Shift negative input clocks as a
        // group, and retain one common track origin via the initial discont;
        // without discont, MOV independently rebases each track and loses its
        // A/V start offset. No sample or edit-list repair is needed in Rust.
        CopyMp4Timeline::SourceClock | CopyMp4Timeline::FilmZeroAt(_) => (
            "make_non_negative",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov+frag_discont",
        ),
    };
    args.extend(
        [
            "-avoid_negative_ts",
            negative_ts,
            "-movflags",
            movflags,
            "-use_editlist",
            "0",
            "-f",
            "mp4",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(url.to_owned());
    if let CopyMp4Timeline::FilmZeroAt(seconds) = timeline {
        place_film_zero(args, seconds);
    }
}

/// Build ffmpeg args for a copy session that plurx segments itself.
///
/// One continuous fragmented MP4 down stdout — `frag_keyframe` puts one
/// fragment per GOP on the wire, `delay_moov` lets the `moov` describe the
/// real stream instead of a guess, and `default_base_moof` keeps every sample
/// offset relative to its own `moof` so a reader that has never seen the file
/// start can resolve them. `crates/plurx-core/src/fmp4.rs` reads that stream
/// and decides where the segment boundaries go; the point of moving the cut
/// out of ffmpeg is that a boundary can then be placed only in front of a
/// keyframe no player will discard a leading picture at.
///
/// `-avoid_negative_ts make_zero` comes from the progressive remux, for its
/// reasons: an input seek leaves the first packet's timestamp wherever the
/// keyframe was, and a fragmented MP4 whose timeline does not start at zero is
/// a stream players disagree about.
///
/// Apple HLS deliberately does not use edit lists for fragmented MP4
/// compatibility. Generic MP4 muxing otherwise writes `edts`/`elst` boxes to
/// express the seek preroll; AVPlayer accepts that file directly but rejects
/// the same rendition during multivariant HLS validation. Keep the normalized
/// fragment decode times and suppress those movie-level edits.
/// Whether a copy's fragmented MP4 output can carry `codec`'s packets as they
/// are. FFmpeg's MP4 muxer has no sample entry for MLP and writes TrueHD only
/// under `-strict experimental`, which the copy never passes, so either one
/// fails the output's header and must be converted instead.
pub fn copy_mp4_carries_audio_codec(codec: &str) -> bool {
    !matches!(codec.to_ascii_lowercase().as_str(), "truehd" | "mlp")
}

fn truehd_copy(audio: Option<&crate::playback::audio::AudioDelivery>) -> bool {
    audio.and_then(crate::playback::audio::AudioDelivery::muxed_fmp4_copy_codec) == Some("truehd")
}

pub fn copy_pipe_args(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    have_dovi_bsf: bool,
) -> Vec<String> {
    copy_pipe_args_with_dolby_vision(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        CopyVideoOptions::new(have_dovi_bsf, false),
    )
}

pub fn copy_pipe_args_with_dolby_vision(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
) -> Vec<String> {
    copy_pipe_args_with_audio_delivery(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn copy_pipe_args_with_audio_delivery(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
) -> Vec<String> {
    copy_pipe_args_with_timeline(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        CopyMp4Timeline::Rebased,
    )
}

#[allow(clippy::too_many_arguments)]
fn copy_pipe_args_with_timeline(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    timeline: CopyMp4Timeline,
) -> Vec<String> {
    let mut args = copy_input_args(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
    );
    if truehd_copy(audio) {
        args.extend(["-strict".to_owned(), "experimental".to_owned()]);
    }
    append_copy_mp4_output_with_timeline(&mut args, "pipe:1", timeline);
    args
}

/// [`copy_pipe_args_with_audio_delivery`] for a rolling session that serves
/// picture and sound muxed together.
///
/// A copy seek keeps the audio that precedes the first keyframe, so the two
/// tracks rarely start together. The rebased mux starts both at zero by
/// stretching the later track's first sample: a first picture held for the
/// length of the audio lead, or a hole after the first sound. This one keeps
/// each track's real start. With a single track there is nothing to stretch,
/// and rebasing removes the leading gap, so such a source keeps that mux.
///
/// Fragment indexes, VOD generations, split renditions and `-copyts` picture
/// clocks are cut or placed against the rebased timeline and must not use it.
///
/// A copy from the start of the film also puts film zero at a known point
/// ([`rolling_copy_film_zero_seconds`]). Its position is zero without a probe,
/// which the selected Linux path may not run; the segmenter reads the rest from
/// the output (`fmp4::Segmenter::placing_film_zero`).
#[allow(clippy::too_many_arguments)]
pub fn rolling_copy_pipe_args(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
) -> Vec<String> {
    let timeline = if let Some(seconds) = rolling_copy_film_zero_seconds(source, start_seconds) {
        CopyMp4Timeline::FilmZeroAt(seconds)
    } else if rolling_copy_keeps_track_starts(source, start_seconds, audio) {
        CopyMp4Timeline::SourceClock
    } else {
        CopyMp4Timeline::Rebased
    };
    copy_pipe_args_with_timeline(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        timeline,
    )
}

/// Whether [`rolling_copy_pipe_args`] keeps each track's real start after a
/// seek to `start_seconds`. Whoever reports the session's position asks the same question.
pub fn rolling_copy_keeps_track_starts(
    source: &MediaFile,
    start_seconds: f64,
    audio: Option<&crate::playback::audio::AudioDelivery>,
) -> bool {
    start_seconds > 0.0
        && source.video_codec.is_some()
        && !source.audio_streams.is_empty()
        && audio.is_none_or(|delivery| {
            !matches!(delivery.action, crate::playback::audio::AudioAction::None)
        })
}

/// The shared video of a split copy presentation: the ordinary copy input,
/// seek, pacing and video bitstream handling, with no audio track at all.
/// Language, audio offset and audio delivery are not inputs, so every
/// soundtrack and viewer of one source shares the same packaged video.
pub fn copy_video_only_pipe_args(
    source: &MediaFile,
    start_seconds: f64,
    pacing: Pacing,
    video: CopyVideoOptions,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
    args.extend(copy_input_seek_args(start_seconds));
    pacing.push(&mut args);
    args.push("-i".into());
    args.push(source.path.to_string_lossy().into_owned());
    for arg in ["-map_chapters", "-1", "-map", "0:v:0", "-an", "-sn"] {
        args.push(arg.into());
    }
    args.extend(strip_plurx_markers(&copy_video_args(source, video)));
    append_copy_mp4_output(&mut args, "pipe:1");
    args
}

/// Keep the ordinary muxed playback output and observe only a bounded
/// prefix of the selected video on a second, inherited pipe. The SHA-256
/// output removes non-picture NALs so the receiver can identify the same
/// picture after the MP4 mux changes HEVC framing or parameter sets.
#[allow(clippy::too_many_arguments)]
pub fn copy_pipe_args_with_picture_clock(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    clock_url: &str,
    picture_limit: std::num::NonZeroUsize,
) -> Result<Vec<String>, &'static str> {
    if inherited_copy_pipe_descriptor(clock_url).is_none() {
        return Err("picture clock requires an inherited pipe descriptor >= 3");
    }
    if !matches!(source.video_codec.as_deref(), Some("hevc" | "h265")) {
        return Err("picture clock requires selected HEVC video");
    }
    let mut args = copy_pipe_args_with_audio_delivery(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
    );
    // The object render's PCM is not a second reader of the source.
    let sources = args
        .windows(2)
        .filter(|pair| pair[0] == "-i" && !is_object_render_input(&pair[1]))
        .count();
    if sources != 1 {
        return Err("picture clock requires a single production input");
    }
    args.insert(0, "-copyts".to_owned());
    args.extend(copy_picture_clock_output_args().map(str::to_owned));
    args.push(picture_limit.to_string());
    args.push(clock_url.to_owned());
    Ok(args)
}

fn inherited_copy_pipe_descriptor(url: &str) -> Option<i32> {
    url.strip_prefix("pipe:")
        .filter(|value| !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit()))
        .and_then(|value| value.parse::<i32>().ok())
        .filter(|descriptor| *descriptor >= 3)
}

/// One production playback output plus canonical video-only measurement,
/// sharing the input and selected video recipe. The caller must inherit and
/// concurrently drain `measurement_url` (a `pipe:N` descriptor with N >= 3).
/// An HEVC source logs at `info`, so `hevc_configuration::SourceFaults` sees
/// FFmpeg's warnings of a damaged read; its configuration is inspected from
/// a source tap ([`copy_pipe_args_with_index_packet_clock_and_source_tap`]),
/// never from that log.
///
/// Copied audio offsets use a distinct one-input packet-timestamp recipe;
/// legacy playback APIs retain their second offset input unchanged. This argv
/// alone does not qualify seeked measurements as equal to the whole-file index.
#[allow(clippy::too_many_arguments)]
pub fn copy_pipe_args_with_index_measurement(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    measurement_url: &str,
) -> Result<Vec<String>, &'static str> {
    copy_pipe_args_with_index_measurement_timeline(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        measurement_url,
        CopyMp4Timeline::Rebased,
    )
}

#[allow(clippy::too_many_arguments)]
fn copy_pipe_args_with_index_measurement_timeline(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    measurement_url: &str,
    timeline: CopyMp4Timeline,
) -> Result<Vec<String>, &'static str> {
    if inherited_copy_pipe_descriptor(measurement_url).is_none() {
        return Err("index measurement requires an inherited pipe descriptor >= 3");
    }
    let mut args = copy_input_args_with_offset_mode(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        CopyAudioOffsetMode::SingleInputPacketTimestamps,
    );
    if truehd_copy(audio) {
        args.extend(["-strict".to_owned(), "experimental".to_owned()]);
    }
    append_copy_mp4_output_with_timeline(&mut args, "pipe:1", timeline);
    if args.iter().filter(|arg| arg.as_str() == "-i").count() != 1 {
        return Err("index measurement requires a single production input");
    }
    if copy_inspects_hevc(source) {
        // This is a global option; change the existing option before the
        // input rather than appending another loglevel between outputs.
        // `corrupt input packet` and its kind are warnings.
        if let Some(level) = args.iter().position(|arg| arg == "-loglevel") {
            args[level + 1] = "info".to_owned();
        }
    }
    args.extend(copy_index_output_args_with_timeline(
        source,
        video,
        measurement_url,
        timeline,
    ));
    Ok(args)
}

/// Whether a copy of `source` inspects its HEVC: its range child writes a
/// source tap and its mux reads one. One predicate for both, so a tap is
/// never written that nothing reads, or awaited that nothing writes.
pub fn copy_inspects_hevc(source: &MediaFile) -> bool {
    matches!(source.video_codec.as_deref(), Some("hevc" | "h265"))
}

/// [`copy_pipe_args_with_index_and_packet_clock`] and, for an HEVC source,
/// one more output: the source tap ([`hevc_range_source_tap_args`]) on
/// `tap_url`, from which the copy inspects every packet's decoder
/// configuration. It is the source's own packets before any filter of the
/// recipe, 1:1 with the canonical and clock outputs' packets: the scan
/// refuses a packet with no slice, the only kind the recipe's filters drop.
/// Without HEVC the argv has no tap and `tap_url` is not written.
#[allow(clippy::too_many_arguments)]
pub fn copy_pipe_args_with_index_packet_clock_and_source_tap(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    measurement_url: &str,
    clock_url: &str,
    tap_url: &str,
) -> Result<Vec<String>, &'static str> {
    let tap_descriptor = inherited_copy_pipe_descriptor(tap_url)
        .ok_or("source tap requires an inherited pipe descriptor >= 3")?;
    if [measurement_url, clock_url]
        .into_iter()
        .any(|url| inherited_copy_pipe_descriptor(url) == Some(tap_descriptor))
    {
        return Err("source tap requires its own descriptor");
    }
    let mut args = copy_pipe_args_with_index_and_packet_clock(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        measurement_url,
        clock_url,
    )?;
    if copy_inspects_hevc(source) {
        args.extend(hevc_range_source_tap_args(tap_url));
    }
    Ok(args)
}

/// Add a selected-video packet-clock observation output to the one-input
/// playback/canonical-measurement recipe. Clock packets retain source decode
/// timestamps with `-copyts`. Both MP4 outputs preserve sample durations and
/// track start offsets: only negative timestamps are shifted, and the initial
/// fragment has a common track origin. Per-output MAKE_ZERO would stretch a
/// late track's first sample differently when only the AV mux carries audio.
/// Seeked measurements still require qualification before binding a range.
///
/// Sizes/checksums describe packets after FFmpeg filters and before any Rust
/// Dolby Vision rewrite. The caller must correlate packet order with samples
/// and drain all three outputs concurrently. No trace filter runs on clocks.
#[allow(clippy::too_many_arguments)]
pub fn copy_pipe_args_with_index_and_packet_clock(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    video: CopyVideoOptions,
    audio: Option<&crate::playback::audio::AudioDelivery>,
    measurement_url: &str,
    clock_url: &str,
) -> Result<Vec<String>, &'static str> {
    let clock_descriptor = inherited_copy_pipe_descriptor(clock_url)
        .ok_or("packet clock requires an inherited pipe descriptor >= 3")?;
    let mut args = copy_pipe_args_with_index_measurement_timeline(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        video,
        audio,
        measurement_url,
        CopyMp4Timeline::SourceClock,
    )?;
    let measurement_descriptor = measurement_url[5..]
        .parse::<i32>()
        .map_err(|_| "invalid measurement descriptor")?;
    if clock_descriptor == measurement_descriptor {
        return Err("packet clock and measurement require different descriptors");
    }
    args.insert(0, "-copyts".to_owned());
    args.extend(["-map", "0:v:0?", "-an", "-sn"].map(str::to_owned));
    // The clock observes the picture's own packets, never a metadata track.
    let mut clock_video =
        strip_plurx_markers(&copy_video_args(source, video.with_enhancement_track(None)));
    if let Some(timescale) = video.packet_clock_timescale() {
        // The clock is written in the MP4 track's own time base, so a
        // timestamp FFmpeg synthesizes is rounded identically in both.
        let setts = format!("setts=time_base=1/{timescale}:pts=PTS:dts=DTS");
        match clock_video.iter().rposition(|arg| arg == "-bsf:v") {
            Some(at) if at + 1 < clock_video.len() => {
                clock_video[at + 1] = format!("{},{setts}", clock_video[at + 1]);
            }
            _ => clock_video.extend(["-bsf:v".to_owned(), setts]),
        }
    }
    args.extend(clock_video);
    args.extend(
        [
            "-copytb",
            "1",
            "-avoid_negative_ts",
            "disabled",
            "-f",
            "framecrc",
            clock_url,
        ]
        .map(str::to_owned),
    );
    Ok(args)
}

/// A bounded head census using the identical measured recipe. All three
/// outputs stop at one selected video packet; the caller independently caps
/// source bytes/time and joins the actual child and every drain. The artificial
/// one-packet MP4 fragment is metadata, never canonical row coverage.
pub fn copy_head_census_args(
    source: &MediaFile,
    video: CopyVideoOptions,
    measurement_url: &str,
    clock_url: &str,
) -> Result<Vec<String>, &'static str> {
    let mut args = copy_pipe_args_with_index_and_packet_clock(
        source,
        0.0,
        None,
        false,
        Pacing::unpaced(),
        video,
        None,
        measurement_url,
        clock_url,
    )?;
    for output in ["pipe:1", measurement_url, clock_url] {
        let index = args
            .iter()
            .rposition(|arg| arg == output)
            .ok_or("head census output missing")?;
        let mut limit = vec!["-frames:v".to_owned(), "1".to_owned()];
        if output == "pipe:1" {
            limit.insert(0, "-an".to_owned());
        }
        args.splice(index..index, limit);
    }
    Ok(args)
}

/// Build ffmpeg args to *copy* the source video into HLS (fMP4 segments) with
/// ffmpeg's own HLS muxer doing the cutting, transcoding only the audio when
/// the client can't take the source codec.
///
/// This is "remux, packaged as HLS". Safari's `<video>` will not play a
/// progressive fragmented MP4 (the `/stream.mp4` remux) — it only accepts
/// fragmented content via HLS — but it decodes HEVC/HDR natively through HLS.
/// So for those clients we keep the original 4K video stream untouched and
/// repackage it as HLS, instead of letting the player's error-fallback
/// re-encode the whole thing down to 720p. fMP4 segments (not MPEG-TS) are
/// required: Apple does not support HEVC in a TS container.
///
/// Since the GOP-aware segmenter this is the FALLBACK path — taken for a
/// source whose keyframes `crate::fmp4` cannot read, and for a stream it
/// turned out not to be able to follow. It cuts wherever it finds a keyframe
/// past the floor, which on an open-GOP source costs one frame per boundary
/// (docs/streaming/STUTTER-4K.md §5.6). That is the behaviour the segmenter exists to
/// improve on, and the behaviour anything unexpected degrades back to.
pub fn hls_copy_args(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    have_dovi_bsf: bool,
    out_dir: &str,
) -> Vec<String> {
    hls_copy_args_with_dolby_vision(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        DolbyVisionCopyOptions::new(have_dovi_bsf, false),
        out_dir,
    )
}

pub fn hls_copy_args_with_dolby_vision(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    dolby_vision: DolbyVisionCopyOptions,
    out_dir: &str,
) -> Vec<String> {
    hls_copy_args_with_sequence(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        dolby_vision,
        0,
        "init.mp4",
        out_dir,
    )
}

/// Build copy-HLS arguments for a fenced successor generation. The init name
/// and segment number are generation-specific so a stable capability URL can
/// never make a previously cached URI name different bytes after takeover.
#[allow(clippy::too_many_arguments)]
pub fn hls_copy_args_with_sequence(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    dolby_vision: DolbyVisionCopyOptions,
    start_number: i64,
    init_filename: &str,
    out_dir: &str,
) -> Vec<String> {
    hls_copy_args_with_audio_delivery(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        dolby_vision,
        start_number,
        init_filename,
        out_dir,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn hls_copy_args_with_audio_delivery(
    source: &MediaFile,
    start_seconds: f64,
    audio_index: Option<i64>,
    transcode_audio: bool,
    pacing: Pacing,
    dolby_vision: DolbyVisionCopyOptions,
    start_number: i64,
    init_filename: &str,
    out_dir: &str,
    audio: Option<&crate::playback::audio::AudioDelivery>,
) -> Vec<String> {
    let mut args = copy_input_args(
        source,
        start_seconds,
        audio_index,
        transcode_audio,
        pacing,
        // FFmpeg writes these segments itself, so nothing reads them after it.
        dolby_vision.with_dolby_vision_dropped_after_mux(false),
        audio,
    );

    if truehd_copy(audio) {
        args.extend([
            "-hls_segment_options".to_owned(),
            "strict=experimental".to_owned(),
        ]);
    }

    // fMP4 HLS. Segments split at existing keyframes (copy can't force them), so
    // a normally-GOP'd source segments cleanly; the init segment is `init.mp4`.
    //
    // NO `independent_segments` here, and the omission is the point. That tag
    // declares every segment independently decodable, which is TRUE for the
    // transcode path (closed GOP, forced IDR) and FALSE for a copy of an
    // open-GOP source: each segment opens with a CRA whose RASL leading
    // picture needs the previous segment's frames. A player that believes the
    // tag may treat every segment start as a random-access point, and the
    // HEVC spec's instruction at random access is to DISCARD the leading
    // pictures — one dropped frame per segment boundary, which is exactly
    // the measured residual stutter (22 drops in 45s, 15/23 within 150ms of
    // a boundary, docs/streaming/STUTTER-4K.md §5.5). The claim was a lie on this path;
    // whether any given player acts on it, a lie in a spec tag is not a
    // thing to keep shipping.
    args.extend(
        [
            "-f",
            "hls",
            "-hls_time",
            &COPY_SEGMENT_SECONDS.to_string(),
            "-hls_playlist_type",
            "event",
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.extend(hls_write_args(out_dir, &[]));
    args.extend(
        [
            "-hls_segment_type",
            "fmp4",
            "-hls_fmp4_init_filename",
            init_filename,
            "-hls_segment_filename",
            &format!("{out_dir}/seg%05d.m4s"),
            "-start_number",
            &start_number.max(0).to_string(),
        ]
        .iter()
        .map(|s| s.to_string()),
    );
    args.push(format!("{out_dir}/index.m3u8"));
    args
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod index_pipe_tests;

#[cfg(test)]
mod upload_output_tests;
