//! Bounded arguments for ordinary adaptive recipe refinement. The movie
//! policy subframe is decoded by its owner. Probe facts travel separately.
use std::borrow::Cow;
use std::io::{self, Write};

use plurx_core::domain::{AudioStream, MediaFile};
use plurx_core::playback::audio::{AudioClaim, AudioDelivery};
use plurx_core::playback::candidate::CandidateId;
use plurx_core::transcode::{
    AutoQualityRateProfile, EffectiveRateControl, Pipeline, ToneMap, TranscodeOptions,
    VideoSampleEnvelope,
};
use serde::{Deserialize, Serialize};

use crate::transcode::{Presentation, SessionRequest};

const MAGIC: &[u8; 4] = b"RPI1";
const HEADER_BYTES: usize = 12;
const PAYLOAD_MAX_BYTES: usize = 32 * 1024;
const MOVIE_MAX_BYTES: usize = 32 * 1024;
const OPTIONS_MAX_BYTES: usize = 4 * 1024;
const TRACKS_MAX: usize = 128;
const TEXT_MAX_BYTES: usize = 512;

pub(in crate::transcode) const MAX_BYTES: usize =
    HEADER_BYTES + PAYLOAD_MAX_BYTES + MOVIE_MAX_BYTES;

pub(in crate::transcode) struct RecipeInput<'a> {
    pub(in crate::transcode) request: RecipeRequest<'a>,
    pub(in crate::transcode) file: MediaFile,
    pub(in crate::transcode) options: TranscodeOptions,
    pub(in crate::transcode) reorder_frames: bool,
    pub(in crate::transcode) movie_policy: &'a [u8],
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::transcode) struct RecipeRequest<'a> {
    pub(in crate::transcode) audio_index: Option<i64>,
    pub(in crate::transcode) audio_claim: Option<Cow<'a, AudioClaim>>,
    pub(in crate::transcode) audio_delivery: Option<Cow<'a, AudioDelivery>>,
    pub(in crate::transcode) presentation: Presentation,
    pub(in crate::transcode) vod_only: bool,
    pub(in crate::transcode) passive_vod: bool,
    pub(in crate::transcode) finite_bitrate_limit_bps: Option<u32>,
    pub(in crate::transcode) candidate: Option<RecipeCandidate>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::transcode) struct RecipeCandidate {
    candidate_id: [u8; 16],
    pub(in crate::transcode) recipe_digest: [u8; 32],
    pub(in crate::transcode) normalized_geometry: bool,
    rate_profile: bool,
    pub(in crate::transcode) processed_dv: bool,
}

impl RecipeCandidate {
    pub(in crate::transcode) fn candidate_id(&self) -> CandidateId {
        CandidateId(self.candidate_id)
    }

    pub(in crate::transcode) fn profile(&self) -> Option<AutoQualityRateProfile> {
        self.rate_profile
            .then_some(AutoQualityRateProfile::H264Sdr1440P30V1)
    }
}

impl RecipeRequest<'_> {
    fn valid(&self) -> bool {
        bounded_audio(self.audio_delivery.as_deref())
            && self.audio_claim.as_deref().is_none_or(bounded_claim)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireSource<'a> {
    id: i64,
    size: i64,
    mtime: i64,
    width: Option<i64>,
    height: Option<i64>,
    video_codec: Option<Cow<'a, str>>,
    hdr: Option<Cow<'a, str>>,
    max_cll: Option<i64>,
    mastering_max_luminance: Option<i64>,
    audio_offset_ms: i64,
    audio_tracks: Vec<WireTrack<'a>>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireTrack<'a> {
    index: i64,
    codec: Cow<'a, str>,
    channels: Option<i64>,
    sample_rate: Option<i64>,
    channel_layout: Option<Cow<'a, str>>,
}

impl<'a> WireSource<'a> {
    fn project(file: &'a MediaFile) -> io::Result<Self> {
        if !file.dolby_vision.is_empty() || file.audio_streams.len() > TRACKS_MAX {
            return Err(invalid());
        }
        Ok(Self {
            id: file.id,
            size: file.size,
            mtime: file.mtime,
            width: file.width,
            height: file.height,
            video_codec: file.video_codec.as_deref().map(Cow::Borrowed),
            hdr: file.hdr.as_deref().map(Cow::Borrowed),
            max_cll: file.max_cll,
            mastering_max_luminance: file.mastering_max_luminance,
            audio_offset_ms: file.audio_offset_ms,
            audio_tracks: file
                .audio_streams
                .iter()
                .map(|stream| WireTrack {
                    index: stream.index,
                    codec: Cow::Borrowed(&stream.codec),
                    channels: stream.channels,
                    sample_rate: stream.sample_rate,
                    channel_layout: stream.channel_layout.as_deref().map(Cow::Borrowed),
                })
                .collect(),
        })
    }

    fn valid(&self) -> bool {
        let dimension =
            |value: Option<i64>| value.is_some_and(|n| (1..=i64::from(i32::MAX)).contains(&n));
        self.id > 0
            && dimension(self.width)
            && dimension(self.height)
            && bounded_text(self.video_codec.as_deref())
            && bounded_text(self.hdr.as_deref())
            && self.audio_tracks.len() <= TRACKS_MAX
            && self.audio_tracks.iter().all(|track| {
                bounded_text(Some(track.codec.as_ref()))
                    && bounded_text(track.channel_layout.as_deref())
            })
    }

    fn into_file(self) -> MediaFile {
        MediaFile {
            id: self.id,
            item_id: 0,
            path: Default::default(),
            size: self.size,
            mtime: self.mtime,
            duration_ms: None,
            container: None,
            video_codec: self.video_codec.map(Cow::into_owned),
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: self.width,
            height: self.height,
            bit_depth: None,
            hdr: self.hdr.map(Cow::into_owned),
            hdr_format: None,
            max_cll: self.max_cll,
            max_fall: None,
            mastering_max_luminance: self.mastering_max_luminance,
            luminance_source: None,
            hdr10plus_authored: None,
            dolby_vision: Default::default(),
            bitrate: None,
            audio_streams: self
                .audio_tracks
                .into_iter()
                .map(|track| AudioStream {
                    index: track.index,
                    codec: track.codec.into_owned(),
                    channels: track.channels,
                    sample_rate: track.sample_rate,
                    channel_layout: track.channel_layout.map(Cow::into_owned),
                    ..AudioStream::default()
                })
                .collect(),
            // The worker resolves only the encoded VOD route, which seals the
            // selected index and never copies a measured companion, so the
            // equivalence facts would not change its answer.
            audio_equivalence: Vec::new(),
            subtitle_streams: Vec::new(),
            downloaded_subtitles: Vec::new(),
            scanned_at: 0,
            audio_offset_ms: self.audio_offset_ms,
            probed: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Pipeline", rename_all = "snake_case")]
enum PipelineWire {
    VtScaleSdr,
    VtToneMapMetal,
    VtScaleHdr10,
    DoviStrictTonemapx,
    VtDoviTonemapx,
    VtDoviMetal,
    DoviMetal,
    TonemapCuda,
    VppQsv,
    TonemapVaapi,
    LibplaceboVaapi,
    Libplacebo,
    LibplaceboSoftware,
    TonemapOpencl,
    DoviTonemapx,
    DoviPassthrough,
    Hdr10Passthrough,
    Cpu,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "ToneMap", rename_all = "snake_case")]
enum ToneMapWire {
    Zscale,
    Libplacebo,
    Tonemapx,
    None,
}

#[derive(Serialize, Deserialize)]
#[serde(
    remote = "EffectiveRateControl",
    rename_all = "snake_case",
    deny_unknown_fields
)]
enum RateControlWire {
    Vbr,
    Qvbr { quality: u8 },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireOptions<'a> {
    rate_profile: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    constrained_baseline: bool,
    normalized_geometry: bool,
    target_height: i64,
    video_bitrate_kbps: u32,
    #[serde(with = "RateControlWire")]
    effective_rate_control: EffectiveRateControl,
    audio_channels: u32,
    audio_bitrate_kbps: u32,
    audio: Option<Cow<'a, AudioDelivery>>,
    audio_index: Option<i64>,
    #[serde(with = "ToneMapWire")]
    tone_map: ToneMap,
    #[serde(with = "PipelineWire")]
    pipeline: Pipeline,
    force_idr: bool,
    software_threads: Option<u32>,
}

impl<'a> WireOptions<'a> {
    fn project(options: &'a TranscodeOptions) -> io::Result<Self> {
        if options.strict_dolby.is_some()
            || options.output_codec.is_some()
            || options.subtitle_file.is_some()
            || options.subtitle_burn.is_some()
            || options.start_seconds != 0.0
            || options.start_number != 0
            || options.video_sample_envelope == VideoSampleEnvelope::ContinuousAvcHigh50
        {
            return Err(invalid());
        }
        Ok(Self {
            rate_profile: options.auto_quality_rate_profile.is_some(),
            constrained_baseline: options.video_sample_envelope
                == VideoSampleEnvelope::AvcConstrainedBaseline,
            normalized_geometry: options.normalized_geometry,
            target_height: options.target_height,
            video_bitrate_kbps: options.video_bitrate_kbps,
            effective_rate_control: options.effective_rate_control,
            audio_channels: options.audio_channels,
            audio_bitrate_kbps: options.audio_bitrate_kbps,
            audio: options.audio.as_ref().map(Cow::Borrowed),
            audio_index: options.audio_index,
            tone_map: options.tone_map,
            pipeline: options.pipeline,
            force_idr: options.force_idr,
            software_threads: options.software_threads,
        })
    }

    fn valid(&self) -> bool {
        (2..=i64::from(i32::MAX)).contains(&self.target_height)
            && self.video_bitrate_kbps > 0
            && self.audio_channels > 0
            && self.audio_bitrate_kbps > 0
            && self.audio_index.is_none_or(|index| index >= 0)
            && bounded_audio(self.audio.as_deref())
    }

    fn into_options(self) -> TranscodeOptions {
        TranscodeOptions {
            video_sample_envelope: if self.constrained_baseline {
                VideoSampleEnvelope::AvcConstrainedBaseline
            } else {
                VideoSampleEnvelope::EncoderDefault
            },
            auto_quality_rate_profile: self
                .rate_profile
                .then_some(AutoQualityRateProfile::H264Sdr1440P30V1),
            normalized_geometry: self.normalized_geometry,
            target_height: self.target_height,
            video_bitrate_kbps: self.video_bitrate_kbps,
            effective_rate_control: self.effective_rate_control,
            audio_channels: self.audio_channels,
            audio_bitrate_kbps: self.audio_bitrate_kbps,
            audio: self.audio.map(Cow::into_owned),
            audio_index: self.audio_index,
            tone_map: self.tone_map,
            pipeline: self.pipeline,
            force_idr: self.force_idr,
            software_threads: self.software_threads,
            ..TranscodeOptions::default()
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WireInput<'a> {
    request: RecipeRequest<'a>,
    source: WireSource<'a>,
    options: WireOptions<'a>,
    reorder_frames: bool,
}

impl WireInput<'_> {
    fn valid(&self) -> bool {
        self.request.valid()
            && self.source.valid()
            && self.options.valid()
            && self.request.audio_index == self.options.audio_index
            && self.request.audio_index.is_none_or(|index| {
                usize::try_from(index).is_ok_and(|index| index < self.source.audio_tracks.len())
            })
    }
}

pub(in crate::transcode) fn encode(
    request: &SessionRequest,
    file: &MediaFile,
    options: &TranscodeOptions,
    reorder_frames: bool,
    movie_policy: &[u8],
) -> io::Result<Vec<u8>> {
    if request.file_id != file.id
        || request.subtitle_burn.is_some()
        || request.continuous_media.is_some()
        || request.dv_processing_destination.is_some()
    {
        return Err(invalid());
    }
    let wire = WireInput {
        request: RecipeRequest {
            audio_index: request.audio_index,
            audio_claim: request.audio_claim.as_ref().map(Cow::Borrowed),
            audio_delivery: request.audio_delivery.as_ref().map(Cow::Borrowed),
            presentation: request.presentation,
            vod_only: request.vod_only,
            passive_vod: request.passive_vod,
            finite_bitrate_limit_bps: request.finite_bitrate_limit_bps,
            candidate: request
                .candidate_context
                .as_ref()
                .map(|candidate| RecipeCandidate {
                    candidate_id: candidate.candidate_id.0,
                    recipe_digest: candidate.recipe_digest,
                    normalized_geometry: candidate.normalized_geometry,
                    rate_profile: candidate.profile.is_some()
                        && options.video_sample_envelope
                            != VideoSampleEnvelope::AvcConstrainedBaseline,
                    processed_dv: candidate.selected_candidate.processed_dv,
                }),
        },
        source: WireSource::project(file)?,
        options: WireOptions::project(options)?,
        reorder_frames,
    };
    encode_frame(&wire, movie_policy)
}

fn encode_frame(wire: &WireInput<'_>, movie_policy: &[u8]) -> io::Result<Vec<u8>> {
    if !wire.valid() || movie_policy.is_empty() || movie_policy.len() > MOVIE_MAX_BYTES {
        return Err(invalid());
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(MAX_BYTES)
        .map_err(io::Error::other)?;
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&0_u32.to_le_bytes());
    bytes.extend_from_slice(&(movie_policy.len() as u32).to_le_bytes());
    write_json(&mut bytes, wire, PAYLOAD_MAX_BYTES)?;
    let payload_bytes = (bytes.len() - HEADER_BYTES) as u32;
    bytes[4..8].copy_from_slice(&payload_bytes.to_le_bytes());
    bytes.extend_from_slice(movie_policy);
    Ok(bytes)
}

pub(in crate::transcode) fn decode(frame: &[u8]) -> io::Result<RecipeInput<'_>> {
    if frame.len() < HEADER_BYTES || frame.len() > MAX_BYTES || &frame[..4] != MAGIC {
        return Err(invalid());
    }
    let payload_len = u32::from_le_bytes(
        frame[4..8]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    let movie_len = u32::from_le_bytes(
        frame[8..12]
            .try_into()
            .expect("checked planner frame field length"),
    ) as usize;
    if payload_len > PAYLOAD_MAX_BYTES
        || movie_len == 0
        || movie_len > MOVIE_MAX_BYTES
        || HEADER_BYTES + payload_len + movie_len != frame.len()
    {
        return Err(invalid());
    }
    let (payload, movie_policy) = frame[HEADER_BYTES..].split_at(payload_len);
    let wire: WireInput<'_> = serde_json::from_slice(payload).map_err(|_| invalid())?;
    if !wire.valid() {
        return Err(invalid());
    }
    Ok(RecipeInput {
        request: wire.request,
        file: wire.source.into_file(),
        options: wire.options.into_options(),
        reorder_frames: wire.reorder_frames,
        movie_policy,
    })
}

pub(in crate::transcode) fn encode_options(options: &TranscodeOptions) -> io::Result<Vec<u8>> {
    let wire = WireOptions::project(options)?;
    if !wire.valid() {
        return Err(invalid());
    }
    let mut out = Vec::new();
    out.try_reserve_exact(OPTIONS_MAX_BYTES)
        .map_err(io::Error::other)?;
    write_json(&mut out, &wire, OPTIONS_MAX_BYTES)?;
    Ok(out)
}

pub(in crate::transcode) fn decode_options(bytes: &[u8]) -> io::Result<TranscodeOptions> {
    if bytes.len() > OPTIONS_MAX_BYTES {
        return Err(invalid());
    }
    let wire: WireOptions<'_> = serde_json::from_slice(bytes).map_err(|_| invalid())?;
    if !wire.valid() {
        return Err(invalid());
    }
    Ok(wire.into_options())
}

fn bounded_audio(audio: Option<&AudioDelivery>) -> bool {
    audio.is_none_or(|audio| {
        audio
            .requested_heap_bytes()
            .is_some_and(|bytes| bytes <= OPTIONS_MAX_BYTES)
            && audio.valid_snapshot()
    })
}

fn bounded_claim(claim: &AudioClaim) -> bool {
    claim
        .requested_heap_bytes()
        .is_some_and(|bytes| bytes <= OPTIONS_MAX_BYTES)
        && claim.valid_snapshot()
}

fn bounded_text(value: Option<&str>) -> bool {
    value.is_none_or(|value| value.len() <= TEXT_MAX_BYTES)
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid planner recipe frame")
}

fn write_json(output: &mut Vec<u8>, value: &impl Serialize, remaining: usize) -> io::Result<()> {
    struct CappedWriter<'a> {
        output: &'a mut Vec<u8>,
        remaining: usize,
    }

    impl Write for CappedWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.remaining = self
                .remaining
                .checked_sub(bytes.len())
                .ok_or_else(invalid)?;
            self.output.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    serde_json::to_writer(CappedWriter { output, remaining }, value).map_err(|_| invalid())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recipe_frame_preserves_used_values_and_rejects_trailing_bytes() {
        let options = TranscodeOptions {
            pipeline: Pipeline::LibplaceboSoftware,
            effective_rate_control: EffectiveRateControl::Qvbr { quality: 17 },
            software_threads: Some(3),
            ..TranscodeOptions::default()
        };
        let wire = WireInput {
            request: RecipeRequest {
                audio_index: None,
                audio_claim: None,
                audio_delivery: None,
                presentation: Presentation::Vod,
                vod_only: true,
                passive_vod: true,
                finite_bitrate_limit_bps: Some(2_000_000),
                candidate: None,
            },
            source: WireSource {
                id: 3,
                size: 8,
                mtime: -9,
                width: Some(1920),
                height: Some(1080),
                video_codec: Some(Cow::Borrowed("hevc")),
                hdr: None,
                max_cll: None,
                mastering_max_luminance: None,
                audio_offset_ms: 69,
                audio_tracks: Vec::new(),
            },
            options: WireOptions::project(&options).expect("valid planner regression fixture"),
            reorder_frames: true,
        };
        let mut bytes = encode_frame(&wire, b"movie").expect("valid planner regression fixture");
        let decoded = decode(&bytes).expect("valid planner regression fixture");
        assert_eq!(decoded.file.mtime, -9);
        assert_eq!(decoded.file.audio_offset_ms, 69);
        assert!(decoded.file.path.as_os_str().is_empty());
        assert_eq!(decoded.request.finite_bitrate_limit_bps, Some(2_000_000));
        assert_eq!(decoded.movie_policy, b"movie");
        assert!(decoded.reorder_frames);
        assert_eq!(decoded.options, options);
        assert_eq!(
            decode_options(&encode_options(&options).expect("valid planner regression fixture"))
                .expect("valid planner regression fixture"),
            options
        );
        let constrained = TranscodeOptions {
            video_sample_envelope: VideoSampleEnvelope::AvcConstrainedBaseline,
            effective_rate_control: EffectiveRateControl::Vbr,
            normalized_geometry: true,
            ..options
        };
        assert_eq!(
            decode_options(&encode_options(&constrained).expect("constrained AVC options"))
                .expect("constrained AVC options"),
            constrained
        );
        bytes.push(0);
        assert!(decode(&bytes).is_err());
    }
}
