//! Track projection and init attestation for rolling copy renditions.

#[cfg(target_os = "linux")]
use super::native_fel_windows;
use super::{project_split_tracks, RollingSplitMedia, SplitAudioFacts, UnprocessedSplitAuthor};
use plurx_core::fmp4::{self, Init};

/// Project the existing copy mux, keeping the copy child's audio clock
/// and the rolling segment's extent. Prepared FEL may replace a video object
/// only within that same extent before publication.
pub struct NativeSplitAuthor {
    tracks: fmp4::track_projection::CopyTrackProjection,
    /// The projected soundtrack's proved sample entry. The split master
    /// writes CODECS and CHANNELS from it, never from a constant.
    audio_facts: SplitAudioFacts,
    video: std::sync::Arc<fmp4::video_splice::SpliceVideoFormat>,
    audio_end: Option<u64>,
    video_end: Option<u64>,
    source_frames: u64,
}

pub struct NativeSplitSegment {
    pub audio: fmp4::Fragment,
    pub ordinary: fmp4::Fragment,
    pub public_video: fmp4::Fragment,
    pub first_source_frame: u64,
}

impl NativeSplitAuthor {
    pub fn new(init: Init) -> Result<Self, fmp4::Fmp4Error> {
        Self::with_selected_audio(init, None)
    }

    pub fn with_selected_audio(
        init: Init,
        eac3_channels: Option<u16>,
    ) -> Result<Self, fmp4::Fmp4Error> {
        Self::with_video_format(
            init,
            eac3_channels,
            fmp4::video_splice::SpliceVideoFormat::new,
        )
    }

    fn with_video_format(
        init: Init,
        eac3_channels: Option<u16>,
        format: fn(&Init, u32) -> Result<fmp4::video_splice::SpliceVideoFormat, fmp4::Fmp4Error>,
    ) -> Result<Self, fmp4::Fmp4Error> {
        let (tracks, audio_facts) = project_split_tracks(init, eac3_channels)?;
        let video = std::sync::Arc::new(format(tracks.video_init(), 48_000)?);
        Ok(Self {
            tracks,
            audio_facts,
            video,
            audio_end: None,
            video_end: None,
            source_frames: 0,
        })
    }

    pub fn audio_init(&self) -> &Init {
        self.tracks.audio_init()
    }

    pub fn ordinary_video_init(&self) -> &Init {
        self.tracks.video_init()
    }

    pub fn video_format(&self) -> &fmp4::video_splice::SpliceVideoFormat {
        &self.video
    }

    /// The caller owns the unpublished copy artifact and the next sequence.
    /// State advances once both projected tracks have passed all checks.
    pub fn segment(
        &mut self,
        multiplexed: &[u8],
        sequence: u32,
    ) -> Result<NativeSplitSegment, fmp4::Fmp4Error> {
        use fmp4::video_splice::{SpliceBoundary, VideoSpliceClock};
        let error = |what: &str| fmp4::Fmp4Error::Unsupported(what.to_owned());
        let split = self.tracks.segment(multiplexed, sequence)?;
        let audio = &split.audio.tracks[0];
        let ordinary = &split.video.tracks[0];
        let scale = u128::from(self.ordinary_video_init().tracks[0].timescale);
        let output_scale = u128::from(self.video.init().tracks[0].timescale);
        let output_start = u128::from(ordinary.base_decode_time) * output_scale;
        if !output_start.is_multiple_of(scale) {
            return Err(error(
                "ordinary decode time falls between splice clock ticks",
            ));
        }
        let output_start = u64::try_from(output_start / scale)
            .map_err(|_| error("ordinary decode time exceeds the splice clock"))?;
        if self
            .audio_end
            .is_some_and(|end| end != audio.base_decode_time)
            || self.video_end.is_some_and(|end| end != output_start)
        {
            return Err(error("split rendition has a discontinuous decode clock"));
        }
        let video = self.video.admit(self.ordinary_video_init())?.fragment(
            &split.video,
            VideoSpliceClock {
                input_presentation_anchor: 0,
                output_presentation_anchor: 0,
                output_decode_start: output_start,
            },
            sequence,
            // The ordinary copy may carry leading pictures at a CRA.
            // It keeps its existing access semantics until a proved cut.
            SpliceBoundary::Fragment,
        )?;
        let audio_end = audio
            .base_decode_time
            .checked_add(audio.duration())
            .ok_or_else(|| error("split audio decode end overflows"))?;
        let output_video = &video.tracks[0];
        let video_end = output_video
            .base_decode_time
            .checked_add(output_video.duration())
            .ok_or_else(|| error("split video decode end overflows"))?;
        let next_source_frame = self
            .source_frames
            .checked_add(ordinary.sample_count() as u64)
            .ok_or_else(|| error("split source frame count overflows"))?;
        let first_source_frame = self.source_frames;
        self.source_frames = next_source_frame;
        self.audio_end = Some(audio_end);
        self.video_end = Some(video_end);
        Ok(NativeSplitSegment {
            audio: split.audio,
            ordinary: split.video,
            public_video: video,
            first_source_frame,
        })
    }
}

impl NativeSplitSegment {
    /// Plan private encode windows on the source frame grid. The caller has
    /// a continuous film-head copy and verifies every observed picture
    /// against this exact ordinary segment when packaging the result.
    #[cfg(target_os = "linux")]
    pub fn fel_windows(
        &self,
        grid: plurx_core::transcode::VodFrameGrid,
    ) -> Result<Vec<plurx_core::segplan::PlanEntry>, String> {
        native_fel_windows(
            self.first_source_frame,
            self.ordinary.tracks[0].sample_count() as u64,
            grid,
            None,
        )
    }
}

pub enum RollingSplitAuthor {
    NativeFel(NativeSplitAuthor),
    Unprocessed(UnprocessedSplitAuthor),
}

impl RollingSplitAuthor {
    pub fn new(
        init: Init,
        unprocessed: bool,
        eac3_channels: Option<u16>,
    ) -> Result<Self, fmp4::Fmp4Error> {
        if unprocessed {
            Self::new_unprocessed(init, eac3_channels, false)
        } else {
            NativeSplitAuthor::with_selected_audio(init, eac3_channels).map(Self::NativeFel)
        }
    }

    /// Author the pair a takeover has to reproduce. A session issued before
    /// the shared picture constraints keeps the video init its viewer opened,
    /// and only when that init is exactly the issued one.
    pub fn new_for_issued(
        init: Init,
        unprocessed: bool,
        eac3_channels: Option<u16>,
        issued_video: Option<&str>,
    ) -> Result<(NativeSplitInitIds, Self), fmp4::Fmp4Error> {
        let author = Self::new(init.clone(), unprocessed, eac3_channels)?;
        let ids = author.init_ids()?;
        if unprocessed || issued_video.is_none_or(|issued| issued == ids.video) {
            return Ok((ids, author));
        }
        let earlier = Self::NativeFel(NativeSplitAuthor::with_video_format(
            init,
            eac3_channels,
            fmp4::video_splice::SpliceVideoFormat::with_ordinary_constraints,
        )?);
        let earlier_ids = earlier.init_ids()?;
        if issued_video == Some(earlier_ids.video.as_str()) {
            return Ok((earlier_ids, earlier));
        }
        Ok((ids, author))
    }

    pub fn new_unprocessed(
        init: Init,
        eac3_channels: Option<u16>,
        in_band_hdr10: bool,
    ) -> Result<Self, fmp4::Fmp4Error> {
        UnprocessedSplitAuthor::new(init, eac3_channels, in_band_hdr10).map(Self::Unprocessed)
    }

    pub fn inits(&self) -> (&Init, &Init, SplitAudioFacts) {
        match self {
            Self::NativeFel(author) => {
                (author.video.init(), author.audio_init(), author.audio_facts)
            }
            Self::Unprocessed(author) => author.inits(),
        }
    }

    pub fn init_ids(&self) -> Result<NativeSplitInitIds, fmp4::Fmp4Error> {
        match self {
            Self::NativeFel(author) => NativeSplitInitIds::of(author),
            Self::Unprocessed(_) => {
                let (video, audio, audio_facts) = self.inits();
                Ok(NativeSplitInitIds::from_pair(
                    video,
                    audio,
                    audio_facts,
                    Some(RollingSplitVideoFacts::of(video)?),
                ))
            }
        }
    }

    pub fn video_format(&self) -> Option<&std::sync::Arc<fmp4::video_splice::SpliceVideoFormat>> {
        match self {
            Self::NativeFel(author) => Some(&author.video),
            Self::Unprocessed(author) => author.video_format(),
        }
    }

    pub fn segment(
        &mut self,
        bytes: &[u8],
        sequence: u32,
    ) -> Result<RollingSplitMedia, fmp4::Fmp4Error> {
        match self {
            Self::NativeFel(author) => {
                let media = author.segment(bytes, sequence)?;
                Ok(RollingSplitMedia {
                    video: media.public_video,
                    audio: media.audio,
                    first_source_frame: media.first_source_frame,
                    samples: media.ordinary.tracks[0].sample_count() as u64,
                })
            }
            Self::Unprocessed(author) => author.segment(bytes, sequence),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSplitInitIds {
    pub video: String,
    pub audio: String,
    /// RFC 6381 codec and channel count proved by the audio init.
    pub audio_codec: &'static str,
    pub audio_channels: u16,
    pub video_facts: Option<RollingSplitVideoFacts>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollingSplitVideoFacts {
    pub codec: String,
    pub supplemental_codecs: Option<String>,
    pub range: plurx_core::transcode::split_master::VideoRange,
    pub width: u16,
    pub height: u16,
}

impl RollingSplitVideoFacts {
    pub fn of(init: &Init) -> Result<Self, fmp4::Fmp4Error> {
        use plurx_core::transcode::split_master::VideoRange;
        let facts = fmp4::copy_video_sample_entry_facts(init)?;
        let error = || {
            fmp4::Fmp4Error::Unsupported(
                "rolling split cannot attest the video sample entry".into(),
            )
        };
        let sample_entry = std::str::from_utf8(&facts.sample_entry).map_err(|_| error())?;
        let codec = match facts.codec {
            fmp4::VideoCodec::H264 => fmp4::avc_rfc6381_codec(init)?,
            fmp4::VideoCodec::Hevc => {
                plurx_core::fmp4::hevc_codec_from_init(&init.bytes, sample_entry)
            }
        }
        .ok_or_else(error)?;
        let range = facts
            .color
            .and_then(|(_, transfer, _, _)| VideoRange::from_transfer(transfer));
        let range = match (facts.codec, facts.bit_depth, range) {
            (fmp4::VideoCodec::H264, 8, None | Some(VideoRange::Sdr)) => VideoRange::Sdr,
            (fmp4::VideoCodec::Hevc, 10, Some(VideoRange::Pq | VideoRange::Hlg))
            | (fmp4::VideoCodec::Hevc, 8 | 10, Some(VideoRange::Sdr)) => range.ok_or_else(error)?,
            _ => return Err(error()),
        };
        if fmp4::dolby_vision_record(init)?.is_some() {
            return Err(error());
        }
        Ok(Self {
            codec,
            supplemental_codecs: None,
            range,
            width: facts.width,
            height: facts.height,
        })
    }

    fn of_native(author: &NativeSplitAuthor) -> Result<Self, fmp4::Fmp4Error> {
        use plurx_core::transcode::split_master::VideoRange;
        let geometry = fmp4::hevc_hdr10_sample_entry_facts(author.ordinary_video_init())?;
        let init = author.video.init();
        let error =
            || fmp4::Fmp4Error::Unsupported("rolling FEL cannot attest the projected init".into());
        let codec =
            plurx_core::fmp4::hevc_codec_from_init(&init.bytes, "hev1").ok_or_else(error)?;
        let dolby = fmp4::dolby_vision_record(init)?
            .filter(|record| record.profile == 8 && record.level != 0)
            .ok_or_else(error)?;
        Ok(Self {
            codec,
            supplemental_codecs: Some(format!("dvhe.08.{:02}/db1p", dolby.level)),
            range: VideoRange::Pq,
            width: geometry.width,
            height: geometry.height,
        })
    }
}

impl NativeSplitInitIds {
    pub fn of(author: &NativeSplitAuthor) -> Result<Self, fmp4::Fmp4Error> {
        Ok(Self::from_pair(
            author.video.init(),
            author.audio_init(),
            author.audio_facts,
            Some(RollingSplitVideoFacts::of_native(author)?),
        ))
    }

    fn from_pair(
        video: &Init,
        audio: &Init,
        facts: SplitAudioFacts,
        video_facts: Option<RollingSplitVideoFacts>,
    ) -> Self {
        use sha2::Digest;
        Self {
            video: hex::encode(sha2::Sha256::digest(&video.bytes)),
            audio: hex::encode(sha2::Sha256::digest(&audio.bytes)),
            audio_codec: facts.codec,
            audio_channels: facts.channels,
            video_facts,
        }
    }

    pub fn for_role(&self, role: &str) -> Option<&str> {
        match role {
            "video" => Some(&self.video),
            "audio" => Some(&self.audio),
            _ => None,
        }
    }
}
