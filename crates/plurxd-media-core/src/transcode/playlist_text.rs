use plurx_core::domain::MediaFile;
pub(crate) use plurxd_media::playlist_text::*;

/// Build the rolling master from the codec, color and raster of the
/// committed projected inits. Both roles share one producer budget.
pub fn native_split_presentation(
    file: &MediaFile,
    context: &crate::transcode::HlsContext,
    ids: &crate::copyseg::NativeSplitInitIds,
    audio_index: Option<i64>,
) -> plurx_core::transcode::split_master::SplitPresentation {
    use plurx_core::transcode::split_master::{
        SplitAudio, SplitBandwidth, SplitBudget, SplitPresentation, SplitVideo, VideoRange,
    };
    // Safari plays the copied HEVC only under its in-band parameter-set
    // sample entries, so the master names those.
    let codec = context
        .codecs
        .split(',')
        .next()
        .unwrap_or_default()
        .replacen("hvc1.", "hev1.", 1);
    let fallback = file.bitrate.unwrap_or(25_000_000).max(128_000) as u64;
    let (peak_bps, average_bps) = context.bandwidth.map_or((fallback, fallback), |budget| {
        (budget.peak_bps, budget.average_bps)
    });
    let stream = audio_index
        .and_then(|index| {
            file.audio_streams
                .iter()
                .find(|stream| stream.index == index)
        })
        .or_else(|| file.audio_streams.first());
    // RESOLUTION is written only as a proved pair.
    let raster = file
        .width
        .zip(file.height)
        .and_then(|(width, height)| Some((u32::try_from(width).ok()?, u32::try_from(height).ok()?)))
        .filter(|(width, height)| *width > 0 && *height > 0);
    let (codec, supplemental_codecs, raster, video_range) = match &ids.video_facts {
        Some(facts) => (
            facts.codec.clone(),
            facts.supplemental_codecs.clone(),
            Some((u32::from(facts.width), u32::from(facts.height))),
            facts.range,
        ),
        None => (
            codec,
            context
                .supplemental_codecs
                .as_ref()
                .map(|codecs| codecs.replacen("dvh1.", "dvhe.", 1)),
            raster,
            VideoRange::Pq,
        ),
    };
    SplitPresentation {
        variants: vec![SplitVideo {
            rendition_id: ids.video.clone(),
            codec,
            supplemental_codecs,
            width: raster.map(|(width, _)| width),
            height: raster.map(|(_, height)| height),
            frame_rate: context
                .frame_rate
                .filter(|rate| rate.is_finite() && *rate > 0.0),
            video_range,
            budget: None,
        }],
        audio: vec![SplitAudio {
            rendition_id: ids.audio.clone(),
            source_index: stream.map_or(audio_index.unwrap_or(0), |stream| stream.index),
            title: stream.and_then(|stream| stream.title.clone()),
            language: stream.and_then(|stream| stream.language.clone()),
            default: true,
            channels: Some(ids.audio_channels),
            // The native split projection refuses a JOC init, so its one
            // rendition is always channel-based.
            joc_complexity: None,
            codec: ids.audio_codec.to_owned(),
            budget: None,
        }],
        bandwidth: SplitBandwidth::Combined(SplitBudget {
            peak_bps,
            average_bps: Some(average_bps),
        }),
        subtitles: String::new(),
        independent_segments: false,
    }
}
