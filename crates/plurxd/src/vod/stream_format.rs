//! Facts from the immutable attached recipe, not current node preferences.
use super::*;

#[derive(Debug, Clone, serde::Serialize)]
pub struct StreamFormat {
    pub rendition_id: String,
    pub video_codec: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_action: &'static str,
    pub dimensions_basis: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_aspect_ratio: Option<SampleAspectRatio>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub encoder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pipeline_label: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dynamic_range: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ffmpeg_build: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SampleAspectRatio {
    pub numerator: u32,
    pub denominator: u32,
}

impl StreamFormat {
    pub(super) fn for_rendition(rendition: &Rendition) -> Option<Self> {
        if let Some(encoding) = rendition.recipe.encoding.as_ref() {
            // A shared soundtrack has no video descriptor of its own.
            if encoding.shared_audio.is_some() {
                return None;
            }
            let plan = &encoding.plan;
            let contract = plan.output_contract();
            let pipeline = plan.options().pipeline;
            let pipeline_label = if pipeline == plurx_core::transcode::Pipeline::Cpu
                && !(plan.input_is_hdr()
                    && contract.output_grade() == plurx_core::transcode::OutputGrade::Sdr)
            {
                "CPU video processing"
            } else {
                pipeline.label()
            };
            return Some(Self {
                rendition_id: rendition.key.clone(),
                video_codec: contract.output_codec().to_owned(),
                width: contract.effective_width(),
                height: contract.effective_height(),
                video_action: "encode",
                dimensions_basis: "recipe",
                sample_aspect_ratio: contract.normalized_geometry().map(|geometry| {
                    SampleAspectRatio {
                        numerator: geometry.sample_aspect_ratio.numerator(),
                        denominator: geometry.sample_aspect_ratio.denominator(),
                    }
                }),
                // The encoder that makes the bytes. A processing graph's plan
                // is resolved with the software source decoder; its windows
                // are encoded by the graph's admitted encoder.
                encoder: Some(encoding.delivered_output_encoder()),
                pipeline: Some(pipeline.name()),
                pipeline_label: Some(pipeline_label),
                // The frozen encoder contract describes the PQ base. A
                // permitted processing plan may additionally author P81 in
                // that same HEVC carrier; report the attached result, just as
                // its start response and native HLS master do.
                dynamic_range: Some(
                    if encoding.preserves_processed_dv() {
                        "dolby_vision"
                    } else {
                        contract.output_dynamic_range()
                    }
                    .to_owned(),
                ),
                ffmpeg_build: Some(encoding.ffmpeg_build.clone()),
            });
        }
        let source = &rendition.recipe.file;
        let codec = source
            .video_codec
            .as_ref()
            .filter(|codec| !codec.is_empty())?;
        Some(Self {
            rendition_id: rendition.key.clone(),
            video_codec: codec.clone(),
            width: source
                .width
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| *value > 0),
            height: source
                .height
                .and_then(|value| u32::try_from(value).ok())
                .filter(|value| *value > 0),
            video_action: "copy",
            dimensions_basis: "source_copy",
            sample_aspect_ratio: None,
            encoder: Some("copy".into()),
            pipeline: None,
            pipeline_label: Some("Stream copy"),
            // Copy can change DV signaling; source HDR labels cannot answer
            // for its delivered grade. Existing negotiation retains that fact.
            dynamic_range: None,
            ffmpeg_build: None,
        })
    }
}

/// The shared description of what this session sends
/// ([`plurx_core::playback::sent_stream`]), from the attached renditions'
/// immutable recipes. Every value here is the plan; a copied track states the
/// copy and repeats none of the source's values.
///
/// `audio` is the rendition that carries the session's soundtrack: the
/// primary itself, or the shared soundtrack child of a split presentation.
pub(super) fn sent_stream(
    session_id: &str,
    primary: &Rendition,
    audio: Option<&Rendition>,
) -> plurx_core::playback::sent_stream::SentStream {
    use plurx_core::playback::sent_stream::{
        Packaging, Reading, SentContainer, SentSessionKind, SentStream,
    };
    let mut sent = SentStream::new(SentSessionKind::Hls, session_id, Packaging::Hls);
    sent.rendition = Some(primary.key.clone());
    // Every VOD rendition is an fMP4 init plus fragments.
    sent.container = Some(Reading::planned(SentContainer::Fmp4));
    sent.video = sent_video(primary);
    sent.audio = audio.and_then(sent_audio);
    sent
}

fn sent_video(rendition: &Rendition) -> Option<plurx_core::playback::sent_stream::SentVideo> {
    use plurx_core::playback::sent_stream::{Reading, SentFrameRate, SentVideo, TrackAction};
    let Some(encoding) = rendition.recipe.encoding.as_ref() else {
        // A copy: the picture is the source's. Say so, and nothing more.
        return rendition
            .recipe
            .file
            .video_codec
            .as_ref()
            .filter(|codec| !codec.is_empty())
            .map(|_| SentVideo::action(Reading::planned(TrackAction::Copy)));
    };
    // A shared soundtrack has no picture of its own.
    if encoding.shared_audio.is_some() {
        return None;
    }
    let contract = encoding.plan.output_contract();
    Some(SentVideo {
        codec: Some(Reading::planned(contract.output_codec().to_owned())),
        profile: contract
            .output_profile()
            .filter(|profile| !profile.is_empty())
            .map(|profile| Reading::planned(profile.to_owned())),
        width: contract.effective_width().map(Reading::planned),
        height: contract.effective_height().map(Reading::planned),
        // The same answer `StreamFormat` and the native HLS master give.
        dynamic_range: Some(Reading::planned(
            if encoding.preserves_processed_dv() {
                "dolby_vision"
            } else {
                contract.output_dynamic_range()
            }
            .to_owned(),
        )),
        bitrate_bps: (encoding.options.video_bitrate_kbps > 0)
            .then(|| Reading::planned(u64::from(encoding.options.video_bitrate_kbps) * 1000)),
        frame_rate: SentFrameRate::new(encoding.grid.numerator, encoding.grid.denominator)
            .map(Reading::planned),
        ..SentVideo::action(Reading::planned(TrackAction::Encode))
    })
}

fn sent_audio(rendition: &Rendition) -> Option<plurx_core::playback::sent_stream::SentAudio> {
    use plurx_core::playback::sent_stream::{Reading, SentAudio, TrackAction};
    let recipe = &rendition.recipe;
    if recipe.audio_excluded || recipe.file.audio_streams.is_empty() {
        return None;
    }
    let language_of = |index: i64| {
        recipe
            .file
            .audio_streams
            .iter()
            .find(|stream| stream.index == index)
            .and_then(|stream| stream.language.clone())
    };
    if let Some(delivery) = recipe.audio_delivery.as_ref() {
        return SentAudio::planned_from_delivery(delivery, recipe.audio_index, language_of);
    }
    // Without a typed delivery an encoded recipe does not say what it makes
    // of the audio here; leave it out rather than guess.
    if recipe.encoding.is_some() {
        return None;
    }
    let mut audio = if recipe.aac {
        SentAudio {
            codec: Some(Reading::planned("aac".to_owned())),
            ..SentAudio::action(Reading::planned(TrackAction::Encode))
        }
    } else {
        SentAudio::action(Reading::planned(TrackAction::Copy))
    };
    audio.set_track(recipe.audio_index, language_of);
    Some(audio)
}

/// Whether this rendition's picture is tone-mapped (HDR input, SDR output),
/// on any pipeline. Copy renditions never are.
pub(super) fn tone_mapped(rendition: &Rendition) -> bool {
    rendition
        .recipe
        .encoding
        .as_ref()
        .is_some_and(|encoding| encoding.plan.tone_maps_to_sdr())
}

/// The explicit peak a tone-mapped rendition's graph was given, when its
/// graph takes one (zscale, CUDA, OpenCL, Metal). Optional detail beside
/// [`tone_mapped`].
pub(super) fn tone_map_peak(rendition: &Rendition) -> Option<(u32, &'static str)> {
    let plan = &rendition.recipe.encoding.as_ref()?.plan;
    if !plan.tone_maps_to_sdr() {
        return None;
    }
    let options = plan.options();
    let explicit = if options.pipeline == plurx_core::transcode::Pipeline::Cpu {
        options.tone_map == plurx_core::transcode::ToneMap::Zscale
    } else {
        options
            .pipeline
            .tone_map_peak_option(plan.routing_dynamic_range(), options.tone_map_peak_nits)
            .is_some()
    };
    explicit.then_some((
        options.tone_map_peak_nits,
        options.tone_map_peak_source.name(),
    ))
}
