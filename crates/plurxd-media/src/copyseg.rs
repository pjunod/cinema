//! Split-track projection for an already-authored rolling copy.

use plurx_core::fmp4::{self, Init, SegmentCounts};
use plurx_core::transcode::CopyVideoOptions;

#[cfg(unix)]
mod picture_clock;
mod presentation;
mod split;

#[cfg(unix)]
pub use picture_clock::{
    CopyPicturePipe, NativeCraResume, RollingCopySourceClock, COPY_PICTURE_LIMIT,
};
pub use presentation::{init_object_name, is_init_object, Hdr10Discontinuities, RollingHlsLayout};
pub use split::{
    NativeSplitAuthor, NativeSplitInitIds, NativeSplitSegment, RollingSplitAuthor,
    RollingSplitVideoFacts,
};

/// The encoded soundtrack a split rendition carries beside its video.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SplitAudioEncode {
    #[default]
    Aac,
    Eac3 {
        channels: u16,
    },
    Flac {
        channels: u16,
    },
    /// The live object render, as packed 24-bit PCM.
    Pcm {
        channels: u16,
    },
}

/// `None` for sound this writer cannot carry as its own rendition. FLAC keeps
/// the two speaker maps whose encode is qualified in fragmented MP4; the split
/// moves those packets unchanged. It is qualified beside the native Dolby
/// Vision splice alone, so any other split start keeps that sound muxed. The
/// object render's PCM follows the same rule.
pub fn selected_split_audio(
    delivery: &plurx_core::playback::audio::AudioDelivery,
    native_splice: bool,
) -> Option<SplitAudioEncode> {
    if native_splice && delivery.is_object_render() {
        return Some(SplitAudioEncode::Pcm {
            channels: u16::from(plurx_core::playback::audio::OBJECT_RENDER_CHANNELS),
        });
    }
    let plurx_core::playback::audio::AudioAction::Encode {
        codec,
        channels,
        layout,
        sample_rate,
        ..
    } = &delivery.action
    else {
        return None;
    };
    let channels = u16::from(*channels);
    match (codec.as_str(), sample_rate, layout.as_deref(), channels) {
        ("aac", ..) => Some(SplitAudioEncode::Aac),
        ("eac3", 48_000, ..) => Some(SplitAudioEncode::Eac3 { channels }),
        ("flac", 48_000, Some("5.1(side)"), 6) | ("flac", 48_000, Some("7.1"), 8)
            if native_splice =>
        {
            Some(SplitAudioEncode::Flac { channels })
        }
        _ => None,
    }
}

#[derive(Clone, Copy)]
pub struct SplitAudioFacts {
    pub codec: &'static str,
    pub channels: u16,
}

pub fn project_split_tracks(
    init: Init,
    audio: SplitAudioEncode,
) -> Result<(fmp4::track_projection::CopyTrackProjection, SplitAudioFacts), fmp4::Fmp4Error> {
    use fmp4::track_projection::CopyTrackProjection;

    let (tracks, codec, channels) = match audio {
        SplitAudioEncode::Eac3 { channels } => {
            let (tracks, facts) = CopyTrackProjection::new_with_eac3(init, channels)?;
            (tracks, facts.codec, facts.channels)
        }
        SplitAudioEncode::Flac { channels } => (
            CopyTrackProjection::new_with_flac(init, channels)?,
            "fLaC",
            channels,
        ),
        SplitAudioEncode::Pcm { channels } => (
            CopyTrackProjection::new_with_pcm(init, channels)?,
            "ipcm",
            channels,
        ),
        SplitAudioEncode::Aac => {
            let tracks = CopyTrackProjection::new(init)?;
            let facts = fmp4::aac_lc_sample_entry_facts(tracks.audio_init())?;
            (tracks, facts.codec, facts.channels)
        }
    };
    Ok((tracks, SplitAudioFacts { codec, channels }))
}

pub struct UnprocessedSplitAuthor {
    tracks: fmp4::track_projection::CopyTrackProjection,
    video_format: Option<std::sync::Arc<fmp4::video_splice::SpliceVideoFormat>>,
    audio_facts: SplitAudioFacts,
    audio_end: Option<u64>,
    video_end: Option<u64>,
    source_frames: u64,
}

impl UnprocessedSplitAuthor {
    pub fn new(
        init: Init,
        audio: SplitAudioEncode,
        in_band_hdr10: bool,
    ) -> Result<Self, fmp4::Fmp4Error> {
        let (tracks, audio_facts) = project_split_tracks(init, audio)?;
        let video_format = in_band_hdr10
            .then(|| fmp4::video_splice::SpliceVideoFormat::new_hdr10(tracks.video_init()))
            .transpose()?
            .map(std::sync::Arc::new);
        Ok(Self {
            tracks,
            video_format,
            audio_facts,
            audio_end: None,
            video_end: None,
            source_frames: 0,
        })
    }

    pub fn inits(&self) -> (&Init, &Init, SplitAudioFacts) {
        (
            self.video_format
                .as_ref()
                .map_or(self.tracks.video_init(), |format| format.init()),
            self.tracks.audio_init(),
            self.audio_facts,
        )
    }

    pub fn video_format(&self) -> Option<&std::sync::Arc<fmp4::video_splice::SpliceVideoFormat>> {
        self.video_format.as_ref()
    }

    pub fn segment(
        &mut self,
        bytes: &[u8],
        sequence: u32,
    ) -> Result<RollingSplitMedia, fmp4::Fmp4Error> {
        let media = self.tracks.segment(bytes, sequence)?;
        let audio = &media.audio.tracks[0];
        let video = &media.video.tracks[0];
        let error = || {
            fmp4::Fmp4Error::Malformed("rolling split has discontinuous track timestamps".into())
        };
        if self
            .audio_end
            .is_some_and(|end| end != audio.base_decode_time)
            || self
                .video_end
                .is_some_and(|end| end != video.base_decode_time)
            || video
                .runs
                .iter()
                .flat_map(|run| &run.samples)
                .next()
                .is_none_or(|sample| !sample.is_sync())
        {
            return Err(error());
        }
        self.audio_end = Some(
            audio
                .base_decode_time
                .checked_add(audio.duration())
                .ok_or_else(error)?,
        );
        self.video_end = Some(
            video
                .base_decode_time
                .checked_add(video.duration())
                .ok_or_else(error)?,
        );
        let samples = video.sample_count() as u64;
        let first_source_frame = self.source_frames;
        self.source_frames = first_source_frame.checked_add(samples).ok_or_else(error)?;
        Ok(RollingSplitMedia {
            first_source_frame,
            samples,
            audio: media.audio,
            video: media.video,
        })
    }
}

pub struct RollingSplitMedia {
    pub video: fmp4::Fragment,
    pub audio: fmp4::Fragment,
    pub first_source_frame: u64,
    pub samples: u64,
}

pub fn native_fel_windows(
    first_source_frame: u64,
    frames: u64,
    grid: plurx_core::transcode::VodFrameGrid,
    rolling_window_base: Option<u32>,
) -> Result<Vec<plurx_core::segplan::PlanEntry>, String> {
    use plurx_core::segplan::{PlanCut, PlanEntry, PlanEntryKind};
    let per_window = u64::from(grid.frames_per_segment).min(64);
    if per_window == 0 || frames < 2 {
        return Err("rolling segment cannot provide a complete FEL witness".into());
    }
    let last = first_source_frame
        .checked_add(frames)
        .ok_or("source frame overflow")?;
    let step = u64::from(grid.denominator);
    // The rolling owner already proved this segment's first picture.
    // Begin with a full private window at that cut so the helper can reuse
    // the same frame cap through the segment. The film-head producer uses
    // its original grid boundaries when preparing indexed reusable media.
    let origin = rolling_window_base.map_or(0, |_| first_source_frame);
    let mut first = first_source_frame;
    let mut entries = Vec::new();
    while first < last {
        let count = (per_window - (first - origin) % per_window).min(last - first);
        let index = if let Some(base) = rolling_window_base {
            u32::try_from(entries.len())
                .ok()
                .and_then(|offset| base.checked_add(offset))
        } else {
            u32::try_from(first / per_window).ok()
        }
        .ok_or("private FEL index overflow")?;
        entries.push(PlanEntry {
            index,
            kind: PlanEntryKind::Video,
            start_ticks: first
                .checked_mul(step)
                .ok_or("first FEL source tick overflow")?,
            duration_ticks: count
                .checked_mul(step)
                .ok_or("private FEL duration overflow")?,
            est_bytes: 0,
            cut: PlanCut::Clean,
            fragments: 0,
        });
        first += count;
    }
    Ok(entries)
}

/// Rolling copies retain HEVC parameter sets by default, avoiding deletion
/// without a whole-film stability proof. An incomplete dvh1 muxer claim is the
/// narrow exception: copyseg proves every sample against the repaired init
/// before buffering it, then strips only identical definitions. A contradiction
/// terminates that stream before the unsafe fragment can be published.
/// Non-HEVC sources and VOD's whole-source admission are unaffected.
pub fn rolling_copy_video_options(
    file: &plurx_core::domain::MediaFile,
    probe_json: Option<&str>,
    have_dovi: bool,
    preserve_dolby_vision: bool,
    convert_dolby_vision: bool,
) -> CopyVideoOptions {
    let options = CopyVideoOptions::from_probe(file, probe_json, have_dovi, preserve_dolby_vision)
        .with_dolby_vision_conversion(convert_dolby_vision);
    if matches!(file.video_codec.as_deref(), Some("hevc" | "h265")) {
        // The segmenter reads every rolling pipe, so it can drop the layers
        // itself. FFmpeg's filter would delete the sets retained here.
        options
            .with_parameter_set_retention(true)
            .with_dolby_vision_dropped_after_mux(true)
    } else {
        options
    }
}

/// The end-of-session line `scripts/perf-report` greps.
///
/// One line, one session, every number the cut policy produced — including the
/// ones that are bad news. A ceiling cut still costs the leading picture, and
/// a residual nobody counts is a residual nobody fixes.
pub fn summary(counts: &SegmentCounts) -> String {
    format!(
        "copy segmenter: segments {} · clean cuts {} · ceiling cuts {} · \
         fragments {} · unparseable {} · repaired joins {}",
        counts.segments,
        counts.clean_cuts,
        counts.ceiling_cuts,
        counts.fragments,
        counts.unparseable,
        counts.tfdt_adjustments,
    )
}

/// Whether the segmenter can be attempted for a source at all.
///
/// The classifier reads HEVC and H.264 keyframes; anything else would be
/// `Unparseable` on every fragment, which works (nothing is ever cut in front
/// of an unparseable fragment) but would spend every session running the byte
/// ceiling. Better to not start.
pub fn supports(video_codec: Option<&str>) -> bool {
    matches!(video_codec, Some("hevc" | "h265" | "h264" | "avc"))
}
