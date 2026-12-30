//! Facts from the immutable attached recipe, not current node preferences.
use super::*;

use crate::playback_control::{SampleAspectRatio, StreamFormat};

pub(super) fn for_rendition(rendition: &Rendition) -> Option<StreamFormat> {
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
        return Some(StreamFormat {
            rendition_id: rendition.key.clone(),
            video_codec: contract.output_codec().to_owned(),
            width: contract.effective_width(),
            height: contract.effective_height(),
            video_action: "encode",
            dimensions_basis: "recipe",
            sample_aspect_ratio: contract
                .normalized_geometry()
                .map(|geometry| SampleAspectRatio {
                    numerator: geometry.sample_aspect_ratio.numerator(),
                    denominator: geometry.sample_aspect_ratio.denominator(),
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
    Some(StreamFormat {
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

/// The shared description of what this session sends
/// ([`plurx_core::playback::sent_stream`]), from the attached renditions'
/// immutable recipes. Every value here is the plan; a copied track states the
/// copy and repeats only what the copy was planned to change.
///
/// `audio` is the rendition that carries the session's soundtrack: the
/// primary itself, or the split presentation's default soundtrack
/// ([`default_soundtrack`]). `companion_of` is the viewer's own track when
/// that rendition carries the one track sent beside an encoded picture
/// (`EncodedCompanionV1`), which can be another track of the same program.
pub(super) fn sent_stream(
    session_id: &str,
    primary: &Rendition,
    audio: Option<&Rendition>,
    companion_of: Option<i64>,
) -> plurx_core::playback::sent_stream::SentStream {
    use plurx_core::playback::sent_stream::{
        Packaging, Reading, SentContainer, SentSessionKind, SentStream,
    };
    let mut sent = SentStream::new(SentSessionKind::Hls, session_id, Packaging::Hls);
    sent.rendition = Some(primary.key.clone());
    // Every VOD rendition is an fMP4 init plus fragments.
    sent.container = Some(Reading::planned(SentContainer::Fmp4));
    sent.video = sent_video(primary);
    sent.audio = audio.and_then(|audio| sent_audio(audio, companion_of));
    sent
}

/// The soundtrack a split presentation's master marks `DEFAULT=YES`: the
/// requested track when one of the soundtracks carries it, otherwise the
/// first soundtrack in attachment order, the rule `split_copy_presentation`
/// applies. A player may switch to another soundtrack; the description then
/// names a different `source_index` from the client's selection, which is
/// how a client tells that this one is not what it is playing.
pub(super) fn default_soundtrack<'a>(
    children: impl IntoIterator<Item = &'a std::sync::Arc<Rendition>>,
    requested: Option<i64>,
) -> Option<&'a std::sync::Arc<Rendition>> {
    let soundtracks = children
        .into_iter()
        .filter(|child| {
            child
                .recipe
                .encoding
                .as_ref()
                .is_some_and(|encoding| encoding.shared_audio.is_some())
        })
        .collect::<Vec<_>>();
    requested
        .and_then(|index| {
            soundtracks
                .iter()
                .copied()
                .find(|child| child.recipe.audio_index == Some(index))
        })
        .or_else(|| soundtracks.first().copied())
}

fn sent_video(rendition: &Rendition) -> Option<plurx_core::playback::sent_stream::SentVideo> {
    use plurx_core::playback::sent_stream::{Reading, SentFrameRate, SentVideo, TrackAction};
    let Some(encoding) = rendition.recipe.encoding.as_ref() else {
        // A copy sends the source's picture, but the copy's bitstream filter
        // decides its signalling: Dolby Vision kept, stripped to its base,
        // or converted from Profile 7 to 8.1. Report that, and nothing else.
        let file = &rendition.recipe.file;
        file.video_codec
            .as_ref()
            .filter(|codec| !codec.is_empty())?;
        let video = rendition.recipe.video;
        let preserve = video.preserves_dolby_vision();
        let dynamic_range = plurx_core::playback::delivered_dynamic_range(
            file,
            plurx_core::playback::PlaybackMethod::Remux,
            preserve,
            plurx_core::transcode::OutputGrade::Sdr,
        );
        return Some(SentVideo::planned_copy(
            dynamic_range,
            plurx_core::playback::delivered_dolby_vision_profile(
                file,
                plurx_core::playback::PlaybackMethod::Remux,
                preserve,
                video.converts_dolby_vision(),
            ),
            plurx_core::playback::hdr10plus_rows::delivered_hdr10plus(
                plurx_core::playback::delivery_counts_hdr10plus(
                    file,
                    dynamic_range == "dolby_vision",
                ),
                if video.hdr10plus_generated().is_some() {
                    plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivery::CopiedGenerated
                } else {
                    plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivery::Copied
                },
            ),
        ));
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
        // The grade the start response, the master and the encoded split
        // report: a Dolby Vision processing plan to SDR overrides the
        // pipeline's grade, and one to Profile 8.1 authors Dolby Vision.
        dynamic_range: Some(Reading::planned(
            if encoding.preserves_processed_dv() {
                "dolby_vision"
            } else {
                encoding.delivered_output_grade().delivered_dynamic_range()
            }
            .to_owned(),
        )),
        dolby_vision_profile: encoding
            .preserves_processed_dv()
            .then(|| Reading::planned(8)),
        hdr10plus: vod_sent_hdr10plus(&rendition.recipe.file, encoding).map(Reading::planned),
        bitrate_bps: (encoding.options.video_bitrate_kbps > 0)
            .then(|| Reading::planned(u64::from(encoding.options.video_bitrate_kbps) * 1000)),
        frame_rate: SentFrameRate::new(encoding.grid.numerator, encoding.grid.denominator)
            .map(Reading::planned),
        ..SentVideo::action(Reading::planned(TrackAction::Encode))
    })
}

/// What a VOD re-encode's picture does with HDR10+, from the encoding the
/// rendition was built with: the same facts the start response's row reads.
fn vod_sent_hdr10plus(
    file: &plurx_core::domain::MediaFile,
    encoding: &crate::vodencode::Encoding,
) -> Option<plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivered> {
    use plurx_core::playback::hdr10plus_rows::{delivered_hdr10plus, Hdr10PlusDelivery as D};
    // A processed Profile 8.1 encode is Dolby Vision, not HDR10.
    if encoding.preserves_processed_dv() {
        return None;
    }
    let sdr = encoding.delivered_output_grade() == plurx_core::transcode::OutputGrade::Sdr;
    let delivery = if sdr {
        D::ToneMappedSdr
    } else if encoding.hdr10plus_generated.is_some() {
        D::ReEncodedGenerated
    } else if encoding.hdr10plus.is_some() {
        D::ReEncodedCarried
    } else {
        D::ReEncodedNotCarried
    };
    delivered_hdr10plus(plurx_core::playback::is_hdr10plus(file), delivery)
}

fn sent_audio(
    rendition: &Rendition,
    companion_of: Option<i64>,
) -> Option<plurx_core::playback::sent_stream::SentAudio> {
    use plurx_core::playback::sent_stream::{Reading, SentAudio, TrackAction};
    let recipe = &rendition.recipe;
    if recipe.audio_excluded || recipe.file.audio_streams.is_empty() {
        return None;
    }
    let streams = &recipe.file.audio_streams;
    // A request that names no track means the first one, as the resolver reads it.
    let selected = recipe
        .audio_index
        .or_else(|| streams.first().map(|stream| stream.index));
    // A split soundtrack's own recipe says what it sends. Its request's
    // audio delivery was the provisional AAC plan, which a prepared source
    // copy (or a prepared TrueHD copy) replaces.
    if let Some((encoding, shared)) = recipe
        .encoding
        .as_ref()
        .and_then(|encoding| Some((encoding, encoding.shared_audio.as_ref()?)))
    {
        #[cfg(unix)]
        let prepared_copy = encoding.prepared_truehd.is_some();
        #[cfg(not(unix))]
        let prepared_copy = false;
        let mut audio = if shared.is_source_copy() || prepared_copy {
            SentAudio::action(Reading::planned(TrackAction::Copy))
        } else {
            SentAudio {
                codec: Some(Reading::planned("aac".to_owned())),
                channels: (shared.audio_channels() > 0)
                    .then(|| Reading::planned(shared.audio_channels())),
                bitrate_bps: (shared.audio_bitrate_kbps() > 0)
                    .then(|| Reading::planned(u64::from(shared.audio_bitrate_kbps()) * 1000)),
                ..SentAudio::action(Reading::planned(TrackAction::Encode))
            }
        };
        // The master names this soundtrack by its recipe's stream
        // (`split_copy_presentation`). Clients compare the description with
        // their selection, so a companion is described as sent for it.
        audio.set_track(companion_of.or(selected), selected, streams);
        return Some(audio);
    }
    if let Some(delivery) = recipe.audio_delivery.as_ref() {
        return SentAudio::planned_from_delivery(delivery, selected, streams);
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
    audio.set_track(selected, None, streams);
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
