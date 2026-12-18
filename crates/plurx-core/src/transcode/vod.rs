//! Immutable encoded media: one frame grid owns the plan and every restart.

use crate::domain::MediaFile;
use crate::segplan::{PlanCut, PlanEntry, PlanEntryKind, SegmentPlan, SEGPLAN_VERSION};

use super::{ResolvedTranscode, TranscodeExecution, BURNED_VIDEO_LABEL};

/// The demuxer's source origin, frozen from the held source operation.
/// Absence means AV_NOPTS_VALUE, whose pinned producer seek origin is zero;
/// it is distinct from a reporter explicitly observing zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VodSourceClock {
    ReportedOrigin(i64),
    ProducerDefaultZero,
}

impl VodSourceClock {
    pub fn from_probe_start_time(value: Option<&str>) -> Result<Self, &'static str> {
        let Some(value) = value.filter(|value| *value != "N/A") else {
            return Ok(Self::ProducerDefaultZero);
        };
        if value.len() > 64 {
            return Err("source origin exceeds its decimal bound");
        }
        let (negative, magnitude) = match value.strip_prefix('-') {
            Some(value) => (true, value),
            None => (false, value),
        };
        let (whole, fraction) = magnitude.split_once('.').unwrap_or((magnitude, ""));
        if whole.is_empty()
            || !whole.bytes().all(|b| b.is_ascii_digit())
            || !fraction.bytes().all(|b| b.is_ascii_digit())
        {
            return Err("source origin is not a finite decimal");
        }
        let whole = whole
            .parse::<i128>()
            .map_err(|_| "source origin overflows")?;
        let mut micros = whole
            .checked_mul(1_000_000)
            .ok_or("source origin overflows")?;
        let mut scale = 100_000_i128;
        for byte in fraction.bytes().take(6) {
            micros = micros
                .checked_add(i128::from(byte - b'0') * scale)
                .ok_or("source origin overflows")?;
            scale /= 10;
        }
        if fraction.as_bytes().get(6).is_some_and(|byte| *byte >= b'5') {
            micros = micros.checked_add(1).ok_or("source origin overflows")?;
        }
        if negative {
            micros = -micros;
        }
        let micros = i64::try_from(micros).map_err(|_| "source origin overflows")?;
        // The input offset is the negation, which must also be representable.
        micros
            .checked_neg()
            .ok_or("source origin offset overflows")?;
        Ok(Self::ReportedOrigin(micros))
    }

    pub fn identity(self) -> [u8; 10] {
        let mut bytes = [0; 10];
        bytes[0] = 1; // film-origin policy version
        bytes[1] = u8::from(matches!(self, Self::ReportedOrigin(_)));
        bytes[2..].copy_from_slice(&self.origin_microseconds().to_le_bytes());
        bytes
    }

    pub fn origin_microseconds(self) -> i64 {
        match self {
            Self::ReportedOrigin(value) => value,
            Self::ProducerDefaultZero => 0,
        }
    }

    /// The `-itsoffset` that puts this origin at film zero.
    pub fn input_offset(self) -> String {
        let value = -i128::from(self.origin_microseconds());
        let sign = if value < 0 { "-" } else { "" };
        let value = value.abs();
        format!("{sign}{}.{:06}", value / 1_000_000, value % 1_000_000)
    }
}

pub const VOD_AUDIO_RATE: u32 = 48_000;
pub const VOD_AAC_FRAME_SAMPLES: u64 = 1_024;
/// The copy plan's 15-second ceiling plus allowance for rounding at both
/// ends. The publisher also enforces its separate interval byte limit.
pub(crate) const VOD_AAC_MAX_SEGMENT_TICKS: u64 =
    VOD_AUDIO_RATE as u64 * super::COPY_SEGMENT_MAX_SECS as u64 + VOD_AAC_FRAME_SAMPLES;
/// The sample entry promised by encoded HEVC HLS presentations. The fMP4
/// normalizer already promotes/removes in-band parameter sets for this entry.
pub const VOD_HEVC_SAMPLE_ENTRY: &str = "hvc1";

/// Two seconds of AAC encoder preroll, starting on the film-global AAC
/// sample lattice. Video is trimmed later, at the requested plan boundary.
pub fn vod_audio_anchor(start_seconds: f64) -> u64 {
    let samples = ((start_seconds - 2.0).max(0.0) * f64::from(VOD_AUDIO_RATE)).floor() as u64;
    samples / VOD_AAC_FRAME_SAMPLES * VOD_AAC_FRAME_SAMPLES
}

/// Generation-local video origin on the same AAC preroll lattice used by
/// the ordinary publisher. Source presentation keys remain in their clock.
pub fn vod_reconstructed_video_origin(
    grid: super::VodFrameGrid,
    first_frame: u64,
) -> Result<u64, &'static str> {
    let ticks = u128::from(first_frame)
        .checked_mul(u128::from(grid.denominator))
        .ok_or("video origin overflow")?;
    if grid.numerator == 0 {
        return Err("invalid video clock");
    }
    // Preserve the incumbent publisher's rounding at AAC frame boundaries.
    // Independently rounded integer anchors can differ by one AAC frame.
    let anchor = u128::from(vod_audio_anchor(ticks as f64 / f64::from(grid.numerator)));
    let anchor_ticks = (anchor * u128::from(grid.numerator)).div_ceil(u128::from(VOD_AUDIO_RATE));
    u64::try_from(
        ticks
            .checked_sub(anchor_ticks)
            .ok_or("negative video origin")?,
    )
    .map_err(|_| "video origin overflow")
}

/// Shared AAC has its own clock: each ordinary interval contains 94 complete
/// AAC frames (2.005333 seconds), with only the final packet duration trimmed.
/// Video rung boundaries never duplicate or reset these audio intervals.
pub fn vod_shared_audio_plan(duration_ms: i64, bitrate_kbps: u32) -> SegmentPlan {
    let duration = (duration_ms.max(0) as u64).saturating_mul(u64::from(VOD_AUDIO_RATE)) / 1_000;
    shared_audio_plan_ticks(duration, bitrate_kbps)
}

fn shared_audio_plan_ticks(duration: u64, bitrate_kbps: u32) -> SegmentPlan {
    let span = 94 * VOD_AAC_FRAME_SAMPLES;
    let mut entries = Vec::new();
    let mut start = 0;
    while start < duration {
        let ticks = span.min(duration - start);
        entries.push(PlanEntry {
            index: entries.len() as u32,
            kind: PlanEntryKind::AudioTail,
            start_ticks: start,
            duration_ticks: ticks,
            est_bytes: shared_audio_entry_bytes(bitrate_kbps, ticks),
            cut: if start + ticks == duration {
                PlanCut::EndOfStream
            } else {
                PlanCut::Clean
            },
            fragments: 0,
        });
        start += ticks;
    }
    SegmentPlan {
        version: SEGPLAN_VERSION,
        timescale: VOD_AUDIO_RATE,
        target_duration: if entries.is_empty() { 0 } else { 3 },
        entries,
    }
}

fn shared_audio_entry_bytes(bitrate_kbps: u32, ticks: u64) -> u64 {
    u64::from(bitrate_kbps)
        .saturating_mul(1_000)
        .saturating_mul(ticks)
        .saturating_mul(3)
        / (u64::from(VOD_AUDIO_RATE) * 16)
}

fn shared_audio_plan_aligned_to_video(
    video: &SegmentPlan,
    end_ticks: u64,
    bitrate_kbps: u32,
) -> Option<SegmentPlan> {
    shared_audio_plan_aligned_to_video_with_width(
        video,
        end_ticks,
        bitrate_kbps,
        VOD_AAC_FRAME_SAMPLES,
        VOD_AUDIO_RATE,
    )
}

fn shared_audio_plan_aligned_to_video_with_width(
    video: &SegmentPlan,
    end_ticks: u64,
    bitrate_kbps: u32,
    packet_ticks: u64,
    sample_rate: u32,
) -> Option<SegmentPlan> {
    let first = video.entries.first()?;
    if first.start_ticks != 0 || video.timescale == 0 || video.len() > 100_000 {
        return None;
    }
    let frame_denominator = u128::from(video.timescale) * u128::from(packet_ticks);
    let mut plan = SegmentPlan {
        version: SEGPLAN_VERSION,
        timescale: sample_rate,
        entries: Vec::with_capacity(video.len()),
        target_duration: 0,
    };
    let mut start = 0_u64;
    for boundary in video.entries.iter().skip(1).map(|entry| entry.start_ticks) {
        // Round each absolute time once. A tie goes to the later packet.
        let numerator = u128::from(boundary) * u128::from(sample_rate);
        let frame = (numerator + frame_denominator / 2) / frame_denominator;
        let end = u64::try_from(frame * u128::from(packet_ticks)).ok()?;
        if end >= end_ticks {
            return None;
        }
        push_shared_audio_interval(&mut plan, bitrate_kbps, start, end, PlanCut::Clean)?;
        start = end;
    }
    push_shared_audio_interval(
        &mut plan,
        bitrate_kbps,
        start,
        end_ticks,
        PlanCut::EndOfStream,
    )?;
    Some(plan)
}

fn push_shared_audio_interval(
    plan: &mut SegmentPlan,
    bitrate_kbps: u32,
    start: u64,
    end: u64,
    cut: PlanCut,
) -> Option<()> {
    let ticks = end
        .checked_sub(start)
        .filter(|ticks| (1..=VOD_AAC_MAX_SEGMENT_TICKS).contains(ticks))?;
    let seconds = u32::try_from(ticks.div_ceil(u64::from(plan.timescale))).ok()?;
    plan.target_duration = plan.target_duration.max(seconds);
    plan.entries.push(PlanEntry {
        index: u32::try_from(plan.entries.len()).ok()?,
        kind: PlanEntryKind::AudioTail,
        start_ticks: start,
        duration_ticks: ticks,
        est_bytes: shared_audio_entry_bytes(bitrate_kbps, ticks),
        cut,
        fragments: 0,
    });
    Some(())
}

/// The declared OUTPUT cadence, not a claim that the input is constant-rate.
/// FFmpeg's fps filter samples the source clock onto this grid, including VFR.
/// The nearest whole number of frames to two seconds forms a closed GOP:
/// 24000/1001 retains its cadence with 48 frames per 2.002-second entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VodFrameGrid {
    pub numerator: u32,
    pub denominator: u32,
    pub frames_per_segment: u32,
}

impl VodFrameGrid {
    pub fn new(numerator: u32, denominator: u32) -> Option<Self> {
        if numerator == 0 || denominator == 0 {
            return None;
        }
        let mut a = numerator;
        let mut b = denominator;
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let numerator = numerator / a;
        let denominator = denominator / a;
        // Reject nonsensical/unbounded probe values instead of guessing a
        // cadence whose output cannot satisfy the already published plan.
        if denominator > 1_000_000
            || numerator > 1_000_000
            || numerator < denominator
            || u64::from(numerator) > 240 * u64::from(denominator)
        {
            return None;
        }
        let frames_per_segment = ((2 * u64::from(numerator) + u64::from(denominator) / 2)
            / u64::from(denominator)) as u32;
        Some(Self {
            numerator,
            denominator,
            frames_per_segment,
        })
    }

    pub fn frame_rate(self) -> String {
        format!("{}/{}", self.numerator, self.denominator)
    }

    pub fn segment_ticks(self) -> u64 {
        u64::from(self.frames_per_segment) * u64::from(self.denominator)
    }

    /// End of the last advertised video frame, in ticks of this grid.
    /// Computing the boundary does not require building segment entries.
    pub fn duration_ticks(self, duration_ms: i64) -> u64 {
        let frames = (duration_ms.max(0) as u64)
            .saturating_mul(u64::from(self.numerator))
            .div_ceil(1_000 * u64::from(self.denominator));
        frames.saturating_mul(u64::from(self.denominator))
    }

    /// Shared audio covers the last whole video frame. Round across clocks
    /// once, outward to one audio sample, rather than adding an AAC interval.
    pub fn shared_audio_end_ticks(self, duration_ms: i64) -> u64 {
        let samples = (u128::from(self.duration_ticks(duration_ms)) * u128::from(VOD_AUDIO_RATE))
            .div_ceil(u128::from(self.numerator));
        u64::try_from(samples).unwrap_or(u64::MAX)
    }

    /// Round the final frame outward. Every advertised interval then has a
    /// whole number of output frames, including a short final entry.
    pub fn plan(self, duration_ms: i64, bits_per_second: u64) -> SegmentPlan {
        let duration_ticks = self.duration_ticks(duration_ms);
        let mut entries = Vec::new();
        let mut start_ticks = 0;
        while start_ticks < duration_ticks {
            let span = self.segment_ticks().min(duration_ticks - start_ticks);
            entries.push(PlanEntry {
                index: entries.len() as u32,
                kind: PlanEntryKind::Video,
                start_ticks,
                duration_ticks: span,
                // Video and audio both count toward working-set admission.
                // Nominal rate is an estimate, never a publication refusal.
                est_bytes: bits_per_second.saturating_mul(span).saturating_mul(3)
                    / (u64::from(self.numerator) * 8 * 2),
                cut: if start_ticks + span == duration_ticks {
                    PlanCut::EndOfStream
                } else {
                    PlanCut::Clean
                },
                fragments: 0,
            });
            start_ticks += span;
        }
        let target_duration = entries
            .iter()
            .map(|entry| entry.duration_ticks.div_ceil(u64::from(self.numerator)) as u32)
            .max()
            .unwrap_or(0);
        SegmentPlan {
            version: SEGPLAN_VERSION,
            timescale: self.numerator,
            entries,
            target_duration,
        }
    }
}

/// A video-only rendition with actual init facts matched to its resolved plan.
/// Membership describes a compatible media shape, not a platform join receipt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodVideoRung {
    rendition_id: String,
    init_id: String,
    compatibility_id: String,
    source_object_version: String,
    shared_audio_recipe_id: Option<String>,
    facts: crate::fmp4::AvcSampleEntryFacts,
    grid: VodFrameGrid,
    video_bitrate_kbps: u32,
}

impl VodVideoRung {
    /// The caller still owns source continuity and the exact encoder receipt.
    /// Dimensions/color come from the init; the recipe URI is supplied by the
    /// existing immutable rendition registry, never chosen by a client.
    pub fn from_verified_init(
        source: &MediaFile,
        plan: &ResolvedTranscode,
        init: &crate::fmp4::Init,
        grid: VodFrameGrid,
        rendition_id: &str,
        source_object_version: &str,
        shared_audio_recipe_id: Option<&str>,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        use sha2::{Digest, Sha256};
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "rendition does not match the initial continuous H.264 SDR family".into(),
            )
        };
        let digest_id = |id: &str| {
            id.len() == 64
                && id
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        };
        let contract = plan.output_contract();
        if !digest_id(rendition_id)
            || source_object_version.is_empty()
            || source_object_version.len() > 512
            || source_object_version
                .bytes()
                .any(|byte| byte.is_ascii_control())
            || shared_audio_recipe_id.is_some_and(|id| !digest_id(id))
            || source.audio_streams.is_empty() != shared_audio_recipe_id.is_none()
            || plan.cache_identity() != &super::DecodeCacheIdentity::from_media_file(source)
            || plan.options().video_sample_envelope
                != super::VideoSampleEnvelope::ContinuousAvcHigh50
            || plan.options().input_has_audio
            || plan.options().subtitle_burn.is_some()
            || contract.normalized_geometry().is_none()
            || contract.output_grade() != super::OutputGrade::Sdr
            || contract.output_codec() != "h264"
            || contract.output_pixel_format() != "yuv420p"
            || init.tracks.len() != 1
            || init
                .video()
                .is_none_or(|video| video.timescale != grid.numerator)
            || VodFrameGrid::new(grid.numerator, grid.denominator) != Some(grid)
        {
            return Err(refuse());
        }
        let facts = crate::fmp4::avc_sample_entry_facts(init)?.ok_or_else(refuse)?;
        if !super::decode::continuous_avc_envelope_accepts(
            u32::from(facts.width),
            u32::from(facts.height),
            grid.numerator,
            grid.denominator,
            plan.options().video_bitrate_kbps,
        ) || facts.codec != "avc1.640032"
            || contract.effective_width() != Some(u32::from(facts.width))
            || contract.effective_height() != Some(u32::from(facts.height))
            || facts.color_primaries != 1
            || facts.color_transfer != 1
            || facts.color_matrix != 1
            || facts.full_range
        {
            return Err(refuse());
        }
        let mut family = Sha256::new();
        for value in [
            "continuous-h264-sdr-family-v1".to_owned(),
            source_object_version.to_owned(),
            plan.cache_identity().as_str().to_owned(),
            plan.source_facts_digest().to_owned(),
            facts.codec.clone(),
            grid.frame_rate(),
            grid.frames_per_segment.to_string(),
            "bt709-limited-yuv420p".to_owned(),
            "external-subtitles".to_owned(),
            shared_audio_recipe_id.unwrap_or("silent").to_owned(),
            plan.options()
                .audio_index
                .map_or_else(|| "default".to_owned(), |index| index.to_string()),
            plan.options().audio_offset_ms.to_string(),
            plan.options().audio_channels.to_string(),
            plan.options().audio_bitrate_kbps.to_string(),
        ] {
            family.update((value.len() as u64).to_le_bytes());
            family.update(value.as_bytes());
        }
        Ok(Self {
            rendition_id: rendition_id.to_owned(),
            init_id: hex::encode(Sha256::digest(&init.bytes)),
            compatibility_id: hex::encode(family.finalize()),
            source_object_version: source_object_version.to_owned(),
            shared_audio_recipe_id: shared_audio_recipe_id.map(str::to_owned),
            facts,
            grid,
            video_bitrate_kbps: plan.options().video_bitrate_kbps,
        })
    }

    pub fn rendition_id(&self) -> &str {
        &self.rendition_id
    }
    pub fn init_id(&self) -> &str {
        &self.init_id
    }
    pub fn source_object_version(&self) -> &str {
        &self.source_object_version
    }
    pub fn compatibility_id(&self) -> &str {
        &self.compatibility_id
    }
    pub fn facts(&self) -> &crate::fmp4::AvcSampleEntryFacts {
        &self.facts
    }
    pub fn grid(&self) -> VodFrameGrid {
        self.grid
    }
    pub fn video_bitrate_kbps(&self) -> u32 {
        self.video_bitrate_kbps
    }

    pub fn media_playlist(&self, plan: &SegmentPlan) -> Result<String, crate::fmp4::Fmp4Error> {
        continuous_media_playlist(
            plan,
            &self.init_id,
            self.grid.numerator,
            self.grid.segment_ticks(),
            u64::from(self.grid.denominator),
            PlanEntryKind::Video,
        )
    }
}

/// A stable set of verified rungs. Controlled attachment can demand one at a
/// time; native autonomous attachment must reserve its advertised pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodVideoFamily {
    id: String,
    rungs: Vec<VodVideoRung>,
}

impl VodVideoFamily {
    pub fn new(rungs: Vec<VodVideoRung>) -> Result<Self, crate::fmp4::Fmp4Error> {
        Self::build(rungs, 2)
    }
    /// A controlled attachment can publish its primary before its optional rung.
    pub fn continuous(rungs: Vec<VodVideoRung>) -> Result<Self, crate::fmp4::Fmp4Error> {
        Self::build(rungs, 1)
    }
    fn build(mut rungs: Vec<VodVideoRung>, minimum: usize) -> Result<Self, crate::fmp4::Fmp4Error> {
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "continuous rungs do not form one verified family".into(),
            )
        };
        if !(minimum..=8).contains(&rungs.len()) {
            return Err(refuse());
        }
        let id = rungs[0].compatibility_id.clone();
        if rungs.iter().any(|rung| rung.compatibility_id != id) {
            return Err(refuse());
        }
        rungs.sort_by_key(|rung| (rung.facts.height, rung.facts.width, rung.video_bitrate_kbps));
        let mut ids = std::collections::BTreeSet::new();
        let mut shapes = std::collections::BTreeSet::new();
        for rung in &rungs {
            if !ids.insert(&rung.rendition_id)
                || !shapes.insert((rung.facts.width, rung.facts.height))
            {
                return Err(refuse());
            }
        }
        Ok(Self { id, rungs })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn rungs(&self) -> &[VodVideoRung] {
        &self.rungs
    }
}

/// A materialized soundtrack whose actual init matches its frozen recipe.
/// Its immutable rendition identity is independent of every video rung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodSharedAudioRendition {
    rendition_id: String,
    init_id: String,
    recipe_id: String,
    source_object_version: String,
    facts: VodAudioSampleEntryFacts,
    bitrate_kbps: u32,
    aligned_plan: Option<std::sync::Arc<SegmentPlan>>,
}

impl VodSharedAudioRendition {
    pub fn from_verified_init(
        plan: &ResolvedTranscode,
        recipe: &VodSharedAudioRecipe,
        init: &crate::fmp4::Init,
        rendition_id: &str,
        source_object_version: &str,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        use sha2::{Digest, Sha256};
        if rendition_id.len() != 64
            || !rendition_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || source_object_version.is_empty()
            || source_object_version.len() > 512
            || source_object_version
                .bytes()
                .any(|byte| byte.is_ascii_control())
            || VodSharedAudioRecipe::from_plan(plan).is_none_or(|base| base.digest != recipe.digest)
        {
            return Err(crate::fmp4::Fmp4Error::Unsupported(
                "soundtrack does not match its source-bound recipe".into(),
            ));
        }
        Ok(Self {
            rendition_id: rendition_id.to_owned(),
            init_id: hex::encode(Sha256::digest(&init.bytes)),
            recipe_id: recipe.digest().to_owned(),
            source_object_version: source_object_version.to_owned(),
            facts: recipe.verify_init(init)?,
            bitrate_kbps: recipe.audio_bitrate_kbps,
            aligned_plan: recipe
                .alignment
                .as_ref()
                .map(|alignment| alignment.plan.clone()),
        })
    }
    /// Describe the sample table from its exact prepared TrueHD manifest.
    /// The caller has matched init bytes to that witness and pins its spool.
    pub fn from_prepared_truehd(
        init: &crate::fmp4::Init,
        rendition_id: &str,
        source_object_version: &str,
        witness: &str,
        aligned_plan: std::sync::Arc<SegmentPlan>,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        use sha2::{Digest, Sha256};
        if rendition_id.len() != 64
            || source_object_version.is_empty()
            || source_object_version.len() > 512
            || witness.len() != 134
            || !witness.starts_with("thd1:")
            || aligned_plan.timescale != 48_000
        {
            return Err(crate::fmp4::Fmp4Error::Unsupported(
                "invalid prepared TrueHD soundtrack identity".into(),
            ));
        }
        let channels = crate::fmp4::truehd_audio_channels(init)?;
        Ok(Self {
            rendition_id: rendition_id.to_owned(),
            init_id: hex::encode(Sha256::digest(&init.bytes)),
            recipe_id: hex::encode(Sha256::digest(witness)),
            source_object_version: source_object_version.to_owned(),
            facts: VodAudioSampleEntryFacts {
                codec: "mlpa",
                channels,
                joc_complexity: None,
                sample_rate: 48_000,
                samples_per_frame: 40,
            },
            bitrate_kbps: 18_000,
            aligned_plan: Some(aligned_plan),
        })
    }

    pub fn rendition_id(&self) -> &str {
        &self.rendition_id
    }
    pub fn init_id(&self) -> &str {
        &self.init_id
    }
    pub fn recipe_id(&self) -> &str {
        &self.recipe_id
    }
    pub fn source_object_version(&self) -> &str {
        &self.source_object_version
    }
    pub fn facts(&self) -> &VodAudioSampleEntryFacts {
        &self.facts
    }
    pub fn bitrate_kbps(&self) -> u32 {
        self.bitrate_kbps
    }

    pub fn media_playlist(&self, plan: &SegmentPlan) -> Result<String, crate::fmp4::Fmp4Error> {
        if let Some(aligned) = self.aligned_plan.as_deref() {
            if aligned != plan {
                return Err(crate::fmp4::Fmp4Error::Unsupported(
                    "split soundtrack plan differs from its verified recipe".into(),
                ));
            }
            return Ok(vod_split_media_playlist(plan, &self.init_id));
        }
        continuous_media_playlist(
            plan,
            &self.init_id,
            VOD_AUDIO_RATE,
            94 * VOD_AAC_FRAME_SAMPLES,
            VOD_AAC_FRAME_SAMPLES,
            PlanEntryKind::AudioTail,
        )
    }
}

/// Every role owns its own exact clock; segment ordinals do not pair audio
/// and video. Init maps retain the verified immutable artifact identity.
fn continuous_media_playlist(
    plan: &SegmentPlan,
    init_id: &str,
    timescale: u32,
    span: u64,
    frame_ticks: u64,
    kind: PlanEntryKind,
) -> Result<String, crate::fmp4::Fmp4Error> {
    validate_continuous_media_plan(plan, timescale, span, frame_ticks, kind)?;
    Ok(vod_split_media_playlist(plan, init_id))
}

pub fn vod_split_media_playlist(plan: &SegmentPlan, init_id: &str) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(256 + plan.entries.len() * 48);
    out.push_str("#EXTM3U\n#EXT-X-VERSION:7\n");
    let _ = writeln!(out, "#EXT-X-TARGETDURATION:{}", plan.target_duration);
    out.push_str("#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n");
    let _ = writeln!(out, "#EXT-X-MAP:URI=\"init/{init_id}.mp4\"");
    for entry in &plan.entries {
        let _ = writeln!(
            out,
            "#EXTINF:{:.6},\nsegment/{}.m4s",
            entry.seconds(plan.timescale),
            entry.index
        );
    }
    out.push_str("#EXT-X-ENDLIST\n");
    out
}

fn validate_continuous_media_plan(
    plan: &SegmentPlan,
    timescale: u32,
    span: u64,
    frame_ticks: u64,
    kind: PlanEntryKind,
) -> Result<(), crate::fmp4::Fmp4Error> {
    let refuse = || {
        crate::fmp4::Fmp4Error::Unsupported(
            "continuous media plan does not match its verified rendition clock".into(),
        )
    };
    if plan.version != SEGPLAN_VERSION
        || plan.timescale != timescale
        || plan.entries.is_empty()
        || plan.entries.len() > 100_000
        || !(1..=3).contains(&plan.target_duration)
    {
        return Err(refuse());
    }
    for (ordinal, entry) in plan.entries.iter().enumerate() {
        let last = ordinal + 1 == plan.entries.len();
        if entry.index as usize != ordinal
            || entry.kind != kind
            || (ordinal as u64).checked_mul(span) != Some(entry.start_ticks)
            || entry.duration_ticks == 0
            || entry.duration_ticks > span
            || (!last && entry.duration_ticks != span)
            || ((!last || kind == PlanEntryKind::Video)
                && !entry.duration_ticks.is_multiple_of(frame_ticks))
            || entry.duration_ticks.div_ceil(u64::from(timescale)) > u64::from(plan.target_duration)
        {
            return Err(refuse());
        }
    }
    Ok(())
}

/// Server-owned delivery budgets for one immutable rendition, including its
/// container overhead. An average is optional while a JIT film is incomplete.
///
/// `peak_bps` is the per-object publication ceiling: an object over it is
/// refused, never served. It bounds one short object's worst case, so it is
/// several times the rate the rendition actually needs over a link.
/// `sustained_bps` is that rate: the encoder's configured rate cap (its VBV
/// maxrate), the figure the candidate catalog already advertises for an
/// encode route. Link decisions compare a measured link
/// against it; publication enforcement never reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodRenditionBandwidth {
    pub rendition_id: String,
    pub peak_bps: u64,
    pub average_bps: Option<u64>,
    pub sustained_bps: Option<u64>,
}
impl VodRenditionBandwidth {
    fn valid(&self) -> bool {
        self.peak_bps > 0
            && self
                .average_bps
                .is_none_or(|average| average > 0 && average <= self.peak_bps)
            && self
                .sustained_bps
                .is_none_or(|sustained| sustained > 0 && sustained <= self.peak_bps)
    }

    fn split_budget(&self) -> super::split_master::SplitBudget {
        super::split_master::SplitBudget {
            peak_bps: self.peak_bps,
            average_bps: self.average_bps,
        }
    }
}

/// Pair video with exactly the soundtrack included in its family identity.
/// A silent source has no soundtrack; an audio-bearing family never silently
/// drops audio or substitutes a soundtrack from another source object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodPresentationFamily {
    id: String,
    video: VodVideoFamily,
    audio: Option<VodSharedAudioRendition>,
}
impl VodPresentationFamily {
    pub fn new(
        video: VodVideoFamily,
        audio: Option<VodSharedAudioRendition>,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        if video.rungs.iter().any(|rung| {
            rung.shared_audio_recipe_id.as_deref()
                != audio.as_ref().map(|audio| audio.recipe_id.as_str())
                || audio.as_ref().is_some_and(|audio| {
                    audio.source_object_version != rung.source_object_version
                        || audio.rendition_id == rung.rendition_id
                        || audio.init_id == rung.init_id
                })
        }) {
            return Err(crate::fmp4::Fmp4Error::Unsupported(
                "video family and shared soundtrack do not name the same source and recipe".into(),
            ));
        }
        // Compatibility is a join class, not an attachment authority. Bind
        // the exact advertised set and actual init objects so another set of
        // compatible recipes cannot inherit this family's ledger authority.
        use sha2::{Digest, Sha256};
        let mut identity = Sha256::new();
        identity.update(b"plurx-vod-presentation-family-v1\0");
        identity.update(video.id.as_bytes());
        identity.update([video.rungs.len() as u8]);
        for rung in &video.rungs {
            identity.update(rung.rendition_id.as_bytes());
            identity.update(rung.init_id.as_bytes());
        }
        identity.update([u8::from(audio.is_some())]);
        if let Some(audio) = audio.as_ref() {
            identity.update(audio.rendition_id.as_bytes());
            identity.update(audio.init_id.as_bytes());
            identity.update(audio.recipe_id.as_bytes());
        }
        Ok(Self {
            id: hex::encode(identity.finalize()),
            video,
            audio,
        })
    }
    /// Stable controlled attachment authority is anchored to its verified primary
    /// and soundtrack. Optional membership is an additive durable descriptor.
    pub fn continuous(
        video: VodVideoFamily,
        audio: Option<VodSharedAudioRendition>,
        primary: &str,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        let anchor = video
            .rungs()
            .iter()
            .find(|rung| rung.rendition_id() == primary)
            .ok_or_else(|| {
                crate::fmp4::Fmp4Error::Unsupported("continuous primary missing".into())
            })?
            .clone();
        let identity = Self::new(VodVideoFamily::continuous(vec![anchor])?, audio.clone())?;
        let mut family = Self::new(video, audio)?;
        family.id = identity.id;
        Ok(family)
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn video(&self) -> &VodVideoFamily {
        &self.video
    }
    pub fn audio(&self) -> Option<&VodSharedAudioRendition> {
        self.audio.as_ref()
    }

    /// Derive shared AAC dependencies from the parent's immutable plans.
    /// Half-open sample ranges, not matching ordinals or floating seconds,
    /// decide which audio intervals a video interval must retain.
    pub fn shared_audio_dependencies(
        &self,
        rendition_id: &str,
        video_plan: &SegmentPlan,
        video_index: u32,
        audio_plan: Option<&SegmentPlan>,
    ) -> Result<Vec<u32>, crate::fmp4::Fmp4Error> {
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "shared soundtrack does not cover the exact planned video interval".into(),
            )
        };
        let rung = self
            .video
            .rungs
            .iter()
            .find(|rung| rung.rendition_id == rendition_id)
            .ok_or_else(refuse)?;
        validate_continuous_media_plan(
            video_plan,
            rung.grid.numerator,
            rung.grid.segment_ticks(),
            u64::from(rung.grid.denominator),
            PlanEntryKind::Video,
        )?;
        let video = video_plan.entry(video_index).ok_or_else(refuse)?;
        let Some(_) = self.audio.as_ref() else {
            return if audio_plan.is_none() {
                Ok(Vec::new())
            } else {
                Err(refuse())
            };
        };
        let audio_plan = audio_plan.ok_or_else(refuse)?;
        validate_continuous_media_plan(
            audio_plan,
            VOD_AUDIO_RATE,
            94 * VOD_AAC_FRAME_SAMPLES,
            VOD_AAC_FRAME_SAMPLES,
            PlanEntryKind::AudioTail,
        )?;
        let video_scale = u128::from(video_plan.timescale);
        let audio_scale = u128::from(audio_plan.timescale);
        let video_end =
            u128::from(video_plan.entries.last().ok_or_else(refuse)?.end_ticks()) * audio_scale;
        let audio_end =
            u128::from(audio_plan.entries.last().ok_or_else(refuse)?.end_ticks()) * video_scale;
        if audio_end < video_end || audio_end - video_end >= video_scale {
            return Err(refuse());
        }
        let from = u128::from(video.start_ticks) * audio_scale;
        let through = u128::from(video.end_ticks()) * audio_scale;
        let first = audio_plan
            .entries
            .partition_point(|entry| u128::from(entry.end_ticks()) * video_scale <= from);
        let mut dependencies = Vec::with_capacity(3);
        let mut covered = from;
        for entry in &audio_plan.entries[first..] {
            let start = u128::from(entry.start_ticks) * video_scale;
            if start >= through {
                break;
            }
            if start > covered || dependencies.len() == 3 {
                return Err(refuse());
            }
            covered = u128::from(entry.end_ticks()) * video_scale;
            dependencies.push(entry.index);
        }
        if dependencies.is_empty() || covered < through {
            return Err(refuse());
        }
        Ok(dependencies)
    }

    /// Describe only verified media identities for the one split master
    /// writer. The owner must independently retain admission and a bounded
    /// serving path for every advertised URI. Relative paths keep each
    /// rendition under the existing parent capability.
    pub fn presentation(
        &self,
        video_budgets: &[VodRenditionBandwidth],
        audio_budget: Option<&VodRenditionBandwidth>,
        audio_source: Option<&super::split_master::SplitAudioSource>,
    ) -> Result<super::split_master::SplitPresentation, crate::fmp4::Fmp4Error> {
        use super::split_master::{
            SplitAudio, SplitBandwidth, SplitPresentation, SplitVideo, VideoRange,
        };
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "continuous master has incomplete or conflicting rendition budgets".into(),
            )
        };
        let budgets: std::collections::BTreeMap<_, _> = video_budgets
            .iter()
            .map(|budget| (budget.rendition_id.as_str(), budget))
            .collect();
        if video_budgets.len() != self.video.rungs.len()
            || budgets.len() != video_budgets.len()
            || video_budgets.iter().any(|budget| !budget.valid())
            || self
                .video
                .rungs
                .iter()
                .any(|rung| !budgets.contains_key(rung.rendition_id()))
            || match (&self.audio, audio_budget) {
                (None, None) => false,
                (Some(audio), Some(budget)) => {
                    !budget.valid() || budget.rendition_id != audio.rendition_id
                }
                _ => true,
            }
        {
            return Err(refuse());
        }
        let variants = self
            .video
            .rungs
            .iter()
            .map(|rung| {
                let budget = budgets[rung.rendition_id()];
                SplitVideo {
                    rendition_id: rung.rendition_id.clone(),
                    codec: rung.facts.codec.clone(),
                    supplemental_codecs: None,
                    width: Some(u32::from(rung.facts.width)),
                    height: Some(u32::from(rung.facts.height)),
                    frame_rate: Some(
                        f64::from(rung.grid.numerator) / f64::from(rung.grid.denominator),
                    ),
                    video_range: VideoRange::of_avc(rung.facts.color_transfer),
                    budget: Some(budget.split_budget()),
                }
            })
            .collect();
        let audio = match (&self.audio, audio_budget) {
            (Some(audio), Some(budget)) => {
                let source = audio_source.ok_or_else(refuse)?;
                vec![SplitAudio {
                    rendition_id: audio.rendition_id.clone(),
                    source_index: source.source_index,
                    title: source.title.clone(),
                    language: source.language.clone(),
                    default: true,
                    channels: Some(audio.facts.channels),
                    joc_complexity: audio.facts.joc_complexity,
                    codec: audio.facts.codec.to_owned(),
                    budget: Some(budget.split_budget()),
                }]
            }
            _ => Vec::new(),
        };
        Ok(SplitPresentation {
            variants,
            audio,
            bandwidth: SplitBandwidth::PerRole,
            subtitles: String::new(),
            // Init verification alone cannot attest every fragment join.
            independent_segments: false,
        })
    }

    #[cfg(test)]
    fn master_playlist(
        &self,
        video_budgets: &[VodRenditionBandwidth],
        audio_budget: Option<&VodRenditionBandwidth>,
    ) -> Result<String, crate::fmp4::Fmp4Error> {
        let source = super::split_master::SplitAudioSource {
            source_index: 1,
            title: None,
            language: Some("eng".into()),
        };
        self.presentation(video_budgets, audio_budget, Some(&source))?
            .master_text()
            .map_err(|error| crate::fmp4::Fmp4Error::Unsupported(error.to_string()))
    }
}

/// A video-only rendition copied from the source and cut on its own keyframe
/// grid. Unlike `VodVideoRung` it has no encoded constant frame grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodCopyVideoRendition {
    rendition_id: String,
    init_id: String,
    source_object_version: String,
    facts: crate::fmp4::AvcSampleEntryFacts,
    frame_rate: Option<(u32, u32)>,
}

impl VodCopyVideoRendition {
    pub fn from_verified_init(
        init: &crate::fmp4::Init,
        rendition_id: &str,
        source_object_version: &str,
        frame_rate: Option<(u32, u32)>,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        use sha2::{Digest, Sha256};
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "copy rendition is not a verified single-track AVC init".into(),
            )
        };
        if rendition_id.len() != 64
            || !rendition_id
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            || source_object_version.is_empty()
            || source_object_version.len() > 512
            || source_object_version
                .bytes()
                .any(|byte| byte.is_ascii_control())
            || init.tracks.len() != 1
        {
            return Err(refuse());
        }
        let facts = crate::fmp4::avc_copy_sample_entry_facts(init)?.ok_or_else(refuse)?;
        Ok(Self {
            rendition_id: rendition_id.to_owned(),
            init_id: hex::encode(Sha256::digest(&init.bytes)),
            source_object_version: source_object_version.to_owned(),
            facts,
            frame_rate: frame_rate.filter(|(num, den)| *num != 0 && *den != 0),
        })
    }
    pub fn rendition_id(&self) -> &str {
        &self.rendition_id
    }
    pub fn init_id(&self) -> &str {
        &self.init_id
    }
    pub fn source_object_version(&self) -> &str {
        &self.source_object_version
    }
    pub fn facts(&self) -> &crate::fmp4::AvcSampleEntryFacts {
        &self.facts
    }
    pub fn frame_rate(&self) -> Option<(u32, u32)> {
        self.frame_rate
    }
    /// The child media playlist over the copy's own immutable keyframe plan,
    /// addressed like every family child: `init/<id>.mp4`, `segment/<n>.m4s`.
    /// Refuses a plan that names anything but video.
    pub fn media_playlist(&self, plan: &SegmentPlan) -> Result<String, crate::fmp4::Fmp4Error> {
        use std::fmt::Write;
        if plan.entries.is_empty()
            || plan.timescale == 0
            || plan
                .entries
                .iter()
                .enumerate()
                .any(|(at, entry)| entry.index as usize != at || entry.kind != PlanEntryKind::Video)
        {
            return Err(crate::fmp4::Fmp4Error::Unsupported(
                "split copy video plan is empty, unordered or not video-only".into(),
            ));
        }
        let mut out = String::with_capacity(256 + plan.entries.len() * 48);
        out.push_str("#EXTM3U\n#EXT-X-VERSION:7\n");
        let _ = writeln!(out, "#EXT-X-TARGETDURATION:{}", plan.target_duration.max(1));
        out.push_str("#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-PLAYLIST-TYPE:VOD\n");
        let _ = writeln!(out, "#EXT-X-MAP:URI=\"init/{}.mp4\"", self.init_id);
        for entry in &plan.entries {
            let _ = writeln!(
                out,
                "#EXTINF:{:.6},\nsegment/{}.m4s",
                entry.seconds(plan.timescale),
                entry.index
            );
        }
        out.push_str("#EXT-X-ENDLIST\n");
        Ok(out)
    }
}

/// One shared AAC soundtrack for one source audio stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodSplitSoundtrack {
    pub audio: VodSharedAudioRendition,
    pub source_index: i64,
    pub language: Option<String>,
    /// The stream title; the master derives a unique NAME from it.
    pub title: Option<String>,
}

/// One copied video rendition plus a soundtrack per source language. The
/// identity excludes the default selection so viewers with different
/// defaults share one family.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodSplitCopyFamily {
    id: String,
    video: VodCopyVideoRendition,
    soundtracks: Vec<VodSplitSoundtrack>,
    default_source_index: i64,
}

impl VodSplitCopyFamily {
    pub fn new(
        video: VodCopyVideoRendition,
        mut soundtracks: Vec<VodSplitSoundtrack>,
        default_source_index: i64,
    ) -> Result<Self, crate::fmp4::Fmp4Error> {
        use sha2::{Digest, Sha256};
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "split copy family soundtracks do not name one source and distinct renditions"
                    .into(),
            )
        };
        soundtracks.sort_by_key(|track| track.source_index);
        // Two streams can have byte-identical decoder configuration. Their
        // init URLs are still distinct because each is under its rendition.
        let mut renditions = std::collections::BTreeSet::new();
        if soundtracks.is_empty()
            || soundtracks
                .windows(2)
                .any(|pair| pair[0].source_index == pair[1].source_index)
            || soundtracks.iter().any(|track| {
                track.audio.source_object_version != video.source_object_version
                    || track.audio.rendition_id == video.rendition_id
                    || track.audio.init_id == video.init_id
                    || !renditions.insert(track.audio.rendition_id.as_str())
            })
            || !soundtracks
                .iter()
                .any(|track| track.source_index == default_source_index)
        {
            return Err(refuse());
        }
        let mut identity = Sha256::new();
        identity.update(b"plurx-vod-split-copy-family-v1\0");
        identity.update(video.rendition_id.as_bytes());
        identity.update(video.init_id.as_bytes());
        identity.update((soundtracks.len() as u64).to_le_bytes());
        for track in &soundtracks {
            identity.update(track.source_index.to_le_bytes());
            identity.update(track.audio.rendition_id.as_bytes());
            identity.update(track.audio.init_id.as_bytes());
            identity.update(track.audio.recipe_id.as_bytes());
        }
        Ok(Self {
            id: hex::encode(identity.finalize()),
            video,
            soundtracks,
            default_source_index,
        })
    }
    pub fn id(&self) -> &str {
        &self.id
    }
    pub fn video(&self) -> &VodCopyVideoRendition {
        &self.video
    }
    pub fn soundtracks(&self) -> &[VodSplitSoundtrack] {
        &self.soundtracks
    }
    pub fn default_source_index(&self) -> i64 {
        self.default_source_index
    }
    pub fn soundtrack(&self, rendition_id: &str) -> Option<&VodSplitSoundtrack> {
        self.soundtracks
            .iter()
            .find(|track| track.audio.rendition_id == rendition_id)
    }

    /// Alternate-audio presentation: one video variant, one rendition per
    /// language, for the one split master writer. Budgets must cover exactly
    /// the advertised renditions.
    pub fn presentation(
        &self,
        video_budget: &VodRenditionBandwidth,
        audio_budgets: &[VodRenditionBandwidth],
        default_source_index: i64,
    ) -> Result<super::split_master::SplitPresentation, crate::fmp4::Fmp4Error> {
        use super::split_master::{
            SplitAudio, SplitBandwidth, SplitPresentation, SplitVideo, VideoRange,
        };
        let refuse = || {
            crate::fmp4::Fmp4Error::Unsupported(
                "split copy master has incomplete or conflicting rendition budgets".into(),
            )
        };
        let budgets: std::collections::BTreeMap<_, _> = audio_budgets
            .iter()
            .map(|budget| (budget.rendition_id.as_str(), budget))
            .collect();
        if !video_budget.valid()
            || video_budget.rendition_id != self.video.rendition_id
            || budgets.len() != audio_budgets.len()
            || audio_budgets.len() != self.soundtracks.len()
            || audio_budgets.iter().any(|budget| !budget.valid())
            || self
                .soundtracks
                .iter()
                .any(|track| !budgets.contains_key(track.audio.rendition_id.as_str()))
            || !self
                .soundtracks
                .iter()
                .any(|track| track.source_index == default_source_index)
        {
            return Err(refuse());
        }
        let video = SplitVideo {
            rendition_id: self.video.rendition_id.clone(),
            codec: self.video.facts.codec.clone(),
            supplemental_codecs: None,
            width: Some(u32::from(self.video.facts.width)),
            height: Some(u32::from(self.video.facts.height)),
            frame_rate: self
                .video
                .frame_rate
                .map(|(num, den)| f64::from(num) / f64::from(den)),
            video_range: VideoRange::of_avc(self.video.facts.color_transfer),
            budget: Some(video_budget.split_budget()),
        };
        let audio = self
            .soundtracks
            .iter()
            .map(|track| SplitAudio {
                rendition_id: track.audio.rendition_id.clone(),
                source_index: track.source_index,
                title: track.title.clone(),
                language: track.language.clone(),
                default: track.source_index == default_source_index,
                channels: Some(track.audio.facts.channels),
                joc_complexity: track.audio.facts.joc_complexity,
                codec: track.audio.facts.codec.to_owned(),
                budget: Some(budgets[track.audio.rendition_id.as_str()].split_budget()),
            })
            .collect();
        Ok(SplitPresentation {
            variants: vec![video],
            audio,
            bandwidth: SplitBandwidth::PerRole,
            subtitles: String::new(),
            // The copy video can cut on its ceiling, which breaks the claim.
            independent_segments: false,
        })
    }

    #[cfg(test)]
    fn master_playlist(
        &self,
        video_budget: &VodRenditionBandwidth,
        audio_budgets: &[VodRenditionBandwidth],
        default_source_index: i64,
    ) -> Result<String, crate::fmp4::Fmp4Error> {
        self.presentation(video_budget, audio_budgets, default_source_index)?
            .master_text()
            .map_err(|error| crate::fmp4::Fmp4Error::Unsupported(error.to_string()))
    }
}

/// AAC correction shared by muxed VOD and the single family soundtrack.
/// Seek and trim on the global sample lattice rather than restarting its phase.
struct AudioClock {
    target: f64,
    seek: f64,
    relative_target_samples: i64,
}

impl AudioClock {
    fn new(start_seconds: f64, offset_ms: i64) -> Self {
        let anchor = vod_audio_anchor(start_seconds) as f64 / f64::from(VOD_AUDIO_RATE);
        let target = anchor - offset_ms as f64 / 1_000.0;
        let target_samples = (target * f64::from(VOD_AUDIO_RATE)).round() as i64;
        let seek_samples = target_samples
            .saturating_sub(i64::from(VOD_AUDIO_RATE) * 2)
            .max(0) as u64
            / VOD_AAC_FRAME_SAMPLES
            * VOD_AAC_FRAME_SAMPLES;
        Self {
            target,
            seek: seek_samples as f64 / f64::from(VOD_AUDIO_RATE),
            relative_target_samples: target_samples
                .saturating_sub(i64::try_from(seek_samples).unwrap_or(i64::MAX)),
        }
    }

    fn filter(&self) -> String {
        format!(
            "asetpts=PTS-{:.9}/TB,aresample=48000:async=1:first_pts=0,atrim=start_sample={},asetpts=PTS-({}),aresample=48000:async=1:first_pts=0,apad",
            self.seek, self.relative_target_samples.max(0), self.relative_target_samples
        )
    }
}

/// Verified configuration of a split or continuous soundtrack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodAudioSampleEntryFacts {
    pub codec: &'static str,
    pub channels: u16,
    /// A copied E-AC-3 JOC soundtrack's complexity index, proved by its init.
    pub joc_complexity: Option<u8>,
    pub sample_rate: u32,
    pub samples_per_frame: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceAudioCodec {
    Aac,
    Ac3,
    Eac3,
    /// Muxed copies only; a split soundtrack uses the prepared TrueHD path.
    TrueHd,
}

/// Complete, contiguous source packet evidence. Hashes are ordered by film
/// sample clock so a seeked producer cannot substitute different packets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodSourceAudio {
    rate: u32,
    codec: SourceAudioCodec,
    channels: u16,
    clock_tolerance: u32,
    packets: std::sync::Arc<[([u8; 32], u32)]>,
}

impl VodSourceAudio {
    pub fn new(
        codec: &str,
        channels: u16,
        clock_tolerance: u32,
        packets: Vec<([u8; 32], u32)>,
    ) -> Option<Self> {
        Self::at_rate(codec, channels, VOD_AUDIO_RATE, clock_tolerance, packets)
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Reject impossible candidates before ranking. Packet timing, profile
    /// and the held source still need independent verification.
    pub fn supports_format(codec: &str, channels: u16, rate: u32) -> bool {
        (1..=8).contains(&channels)
            && match codec {
                "aac" => matches!(rate, VOD_AUDIO_RATE | 44100),
                "ac3" | "eac3" => rate == VOD_AUDIO_RATE,
                _ => false,
            }
    }

    pub fn at_rate(
        codec: &str,
        channels: u16,
        rate: u32,
        clock_tolerance: u32,
        packets: Vec<([u8; 32], u32)>,
    ) -> Option<Self> {
        if !Self::supports_format(codec, channels, rate) {
            return None;
        }
        let codec = match codec {
            "aac" => SourceAudioCodec::Aac,
            "ac3" => SourceAudioCodec::Ac3,
            "eac3" => SourceAudioCodec::Eac3,
            _ => return None,
        };
        Self::build(codec, channels, rate, clock_tolerance, packets)
    }

    /// Evidence for audio copied into the same fragments as copied video.
    /// Unlike a split soundtrack this admits TrueHD, whose 40-sample access
    /// units are shorter than a millisecond container clock tick.
    pub fn muxed_copy(
        codec: &str,
        channels: u16,
        rate: u32,
        clock_tolerance: u32,
        packets: Vec<([u8; 32], u32)>,
    ) -> Option<Self> {
        let codec = match codec {
            "truehd" if rate == VOD_AUDIO_RATE && (1..=8).contains(&channels) => {
                SourceAudioCodec::TrueHd
            }
            _ => return Self::at_rate(codec, channels, rate, clock_tolerance, packets),
        };
        Self::build(codec, channels, rate, clock_tolerance, packets)
    }

    fn build(
        codec: SourceAudioCodec,
        channels: u16,
        rate: u32,
        clock_tolerance: u32,
        packets: Vec<([u8; 32], u32)>,
    ) -> Option<Self> {
        if clock_tolerance > rate.div_ceil(1000)
            || packets.is_empty()
            || packets.iter().any(|(_, size)| !(1..=16_384).contains(size))
        {
            return None;
        }
        Some(Self {
            codec,
            channels,
            rate,
            clock_tolerance,
            packets: packets.into(),
        })
    }

    pub fn packet_evidence_bytes(&self) -> usize {
        std::mem::size_of_val(self.packets.as_ref())
    }

    pub fn packet_ticks(&self) -> u64 {
        match self.codec {
            SourceAudioCodec::Aac => VOD_AAC_FRAME_SAMPLES,
            SourceAudioCodec::Ac3 | SourceAudioCodec::Eac3 => 1536,
            SourceAudioCodec::TrueHd => 40,
        }
    }

    pub fn packet_count(&self) -> u64 {
        self.packets.len() as u64
    }

    /// Whether `bytes` are exactly the source packet at `ordinal`.
    pub(crate) fn matches_ordinal(&self, ordinal: u64, bytes: &[u8]) -> bool {
        use sha2::{Digest, Sha256};
        usize::try_from(ordinal)
            .ok()
            .and_then(|index| self.packets.get(index))
            .is_some_and(|(hash, size)| {
                usize::try_from(*size).ok() == Some(bytes.len())
                    && *hash == <[u8; 32]>::from(Sha256::digest(bytes))
            })
    }

    /// The sample flags of a verified packet, a function of its bytes alone.
    pub(crate) fn sample_flags(&self, bytes: &[u8]) -> u32 {
        match self.codec {
            SourceAudioCodec::TrueHd => super::truehd::access_unit_sample_flags(bytes),
            SourceAudioCodec::Aac | SourceAudioCodec::Ac3 | SourceAudioCodec::Eac3 => 0x0200_0000,
        }
    }

    pub(crate) fn clock_tolerance(&self) -> u64 {
        u64::from(self.clock_tolerance)
    }

    pub(crate) fn matches_packet(&self, tick: u64, bytes: &[u8]) -> bool {
        self.matches_ordinal(tick / self.packet_ticks(), bytes)
    }

    fn interval_bytes(&self, start: u64, end: u64) -> Option<u64> {
        let low = usize::try_from(start / self.packet_ticks()).ok()?;
        let high = usize::try_from(end / self.packet_ticks()).ok()?;
        let packets = self.packets.get(low..high)?;
        // Packet table and fixed fragment headers, rounded above merge's
        // serialized overhead. This cap also guides the immutable cache.
        let bytes = 2048
            + packets
                .iter()
                .map(|(_, size)| u64::from(*size) + 16)
                .sum::<u64>();
        (bytes <= 16 * 1024 * 1024).then_some(bytes)
    }

    fn end_ticks(&self) -> Option<u64> {
        u64::try_from(self.packets.len())
            .ok()?
            .checked_mul(self.packet_ticks())
    }
}

/// Frozen soundtrack semantics. Video shape, bitrate and encoder selection
/// never enter this digest, so all rungs reuse one audio recipe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VodSharedAudioRecipe {
    audio_index: i64,
    audio_offset_ms: i64,
    audio_channels: u32,
    audio_bitrate_kbps: u32,
    alignment: Option<CopySoundtrackAlignment>,
    source_copy: Option<VodSourceAudio>,
    digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct CopySoundtrackAlignment {
    plan: std::sync::Arc<SegmentPlan>,
    digest: String,
    source_rates: Option<(u64, u64)>,
}

/// One decoder, one filter worker and one AAC encoder worker are reserved.
pub const VOD_SHARED_AUDIO_CPU_THREADS: usize = 3;

impl VodSharedAudioRecipe {
    pub fn requested_heap_bytes(&self) -> usize {
        self.digest.capacity()
    }

    pub fn from_plan(plan: &ResolvedTranscode) -> Option<Self> {
        use sha2::{Digest, Sha256};
        let media = plan.options();
        if !media.input_has_audio
            || !(1..=8).contains(&media.audio_channels)
            || !(16..=1024).contains(&media.audio_bitrate_kbps)
        {
            return None;
        }
        let audio_index = media.audio_index.unwrap_or(0);
        let mut hash = Sha256::new();
        for value in [
            "continuous-shared-aac-lc-48k-v1".to_owned(),
            plan.cache_identity().as_str().to_owned(),
            plan.source_facts_digest().to_owned(),
            audio_index.to_string(),
            media.audio_offset_ms.to_string(),
            media.audio_channels.to_string(),
            media.audio_bitrate_kbps.to_string(),
        ] {
            hash.update((value.len() as u64).to_le_bytes());
            hash.update(value.as_bytes());
        }
        Some(Self {
            audio_index,
            audio_offset_ms: media.audio_offset_ms,
            audio_channels: media.audio_channels,
            audio_bitrate_kbps: media.audio_bitrate_kbps,
            alignment: None,
            source_copy: None,
            digest: hex::encode(hash.finalize()),
        })
    }

    pub fn digest(&self) -> &str {
        self.alignment
            .as_ref()
            .map_or(&self.digest, |alignment| &alignment.digest)
    }

    pub fn source_copy(&self) -> Option<&VodSourceAudio> {
        self.source_copy.as_ref()
    }

    /// Ordinal of the source audio stream this soundtrack carries (`a:N`).
    pub fn audio_index(&self) -> i64 {
        self.audio_index
    }

    /// Channel count of the AAC encode. A source copy keeps the source's.
    pub fn audio_channels(&self) -> u32 {
        self.audio_channels
    }

    /// Target bitrate of the AAC encode, kb/s. A source copy has none.
    pub fn audio_bitrate_kbps(&self) -> u32 {
        self.audio_bitrate_kbps
    }

    pub fn is_source_copy(&self) -> bool {
        self.source_copy.is_some()
    }

    pub fn select_source_copy(&mut self, source: VodSourceAudio) -> bool {
        if self.audio_offset_ms != 0
            || self.alignment.is_some()
            || source.codec == SourceAudioCodec::TrueHd
        {
            return false;
        }
        self.source_copy = Some(source);
        true
    }

    pub fn source_copy_rates(&self) -> Option<(u64, u64)> {
        self.alignment.as_ref()?.source_rates
    }

    pub fn discard_source_copy(&mut self) {
        self.source_copy = None;
    }

    /// Freeze a copy presentation's AAC cuts without changing the shared
    /// video's identity or the continuous-quality soundtrack's fixed grid.
    pub fn align_to_encoded_video(
        &mut self,
        video: &SegmentPlan,
        duration_ms: i64,
        grid: VodFrameGrid,
    ) -> Option<()> {
        use sha2::{Digest, Sha256};
        self.source_copy.as_ref()?;
        self.align_to_copy_video(video, duration_ms, grid)?;
        let alignment = self.alignment.as_mut()?;
        let mut hash = Sha256::new();
        hash.update(b"vod-encoded-companion-v1\0");
        hash.update(alignment.digest.as_bytes());
        hash.update(video.timescale.to_le_bytes());
        for entry in &video.entries {
            hash.update(entry.start_ticks.to_le_bytes());
            hash.update(entry.duration_ticks.to_le_bytes());
        }
        alignment.digest = hex::encode(hash.finalize());
        Some(())
    }

    pub fn align_to_copy_video(
        &mut self,
        video: &SegmentPlan,
        duration_ms: i64,
        grid: VodFrameGrid,
    ) -> Option<()> {
        use sha2::{Digest, Sha256};

        let mut hash = Sha256::new();
        let aligned = if let Some(source) = &self.source_copy {
            let end = source.end_ticks()?;
            let video_end = video.entries.last()?.end_ticks();
            let clock = u128::from(video.timescale);
            if (u128::from(end) * clock).abs_diff(u128::from(video_end) * u128::from(source.rate))
                > clock * u128::from(source.rate / 20)
            {
                return None;
            }
            hash.update(b"vod-copy-video-aligned-source-audio-v1\0");
            hash.update([match source.codec {
                SourceAudioCodec::Aac => 1,
                SourceAudioCodec::Ac3 => 2,
                SourceAudioCodec::Eac3 => 3,
                SourceAudioCodec::TrueHd => 4,
            }]);
            hash.update(source.channels.to_le_bytes());
            hash.update(source.clock_tolerance.to_le_bytes());
            for (digest, size) in source.packets.iter() {
                hash.update(digest);
                hash.update(size.to_le_bytes());
            }
            let mut aligned = shared_audio_plan_aligned_to_video_with_width(
                video,
                end,
                self.audio_bitrate_kbps,
                source.packet_ticks(),
                source.rate,
            )?;
            for entry in &mut aligned.entries {
                entry.est_bytes = source.interval_bytes(entry.start_ticks, entry.end_ticks())?;
            }
            aligned
        } else {
            hash.update(b"vod-copy-video-aligned-aac-v1\0");
            shared_audio_plan_aligned_to_video(
                video,
                grid.shared_audio_end_ticks(duration_ms),
                self.audio_bitrate_kbps,
            )?
        };
        hash.update(self.digest.as_bytes());
        hash.update(aligned.timescale.to_le_bytes());
        for entry in &aligned.entries {
            hash.update(entry.start_ticks.to_le_bytes());
            hash.update(entry.duration_ticks.to_le_bytes());
        }
        let source_rates = if self.source_copy.is_some() {
            Some(copy_soundtrack_rates(&aligned)?)
        } else {
            None
        };
        self.alignment = Some(CopySoundtrackAlignment {
            plan: std::sync::Arc::new(aligned),
            digest: hex::encode(hash.finalize()),
            source_rates,
        });
        Some(())
    }

    pub fn end_ticks_on_grid(&self, duration_ms: i64, grid: VodFrameGrid) -> u64 {
        self.alignment
            .as_ref()
            .and_then(|alignment| alignment.plan.entries.last())
            .map_or_else(
                || grid.shared_audio_end_ticks(duration_ms),
                PlanEntry::end_ticks,
            )
    }

    pub fn verify_init(
        &self,
        init: &crate::fmp4::Init,
    ) -> Result<VodAudioSampleEntryFacts, crate::fmp4::Fmp4Error> {
        if let Some(source) = &self.source_copy {
            // A copied JOC stream keeps its objects: the split master signals
            // them as `CHANNELS="{complexity}/JOC"` from this proved fact.
            let (codec, channels, joc_complexity) = match source.codec {
                SourceAudioCodec::Aac => {
                    let facts = crate::fmp4::source_aac_lc_sample_entry_facts(init, source.rate)?;
                    (facts.codec, facts.channels, None)
                }
                SourceAudioCodec::Ac3 | SourceAudioCodec::Eac3 => {
                    let facts = crate::fmp4::dolby_audio_sample_entry_facts(init)?;
                    (facts.codec, facts.channels, facts.joc_complexity)
                }
                SourceAudioCodec::TrueHd => {
                    return Err(crate::fmp4::Fmp4Error::Unsupported(
                        "a split soundtrack never copies TrueHD evidence".into(),
                    ))
                }
            };
            let expected_codec = match source.codec {
                SourceAudioCodec::Aac => "mp4a.40.2",
                SourceAudioCodec::Ac3 => "ac-3",
                SourceAudioCodec::Eac3 => "ec-3",
                SourceAudioCodec::TrueHd => unreachable!("refused above"),
            };
            if codec != expected_codec
                || channels != source.channels
                || init.tracks[0].timescale != source.rate
                || init.tracks[0].has_edit_list
            {
                return Err(crate::fmp4::Fmp4Error::Unsupported(
                    "copied audio init differs from its frozen source track".into(),
                ));
            }
            return Ok(VodAudioSampleEntryFacts {
                codec,
                channels,
                joc_complexity,
                sample_rate: source.rate,
                samples_per_frame: source.packet_ticks() as u16,
            });
        }
        let facts = crate::fmp4::aac_lc_sample_entry_facts(init)?;
        if u32::from(facts.channels) != self.audio_channels {
            return Err(crate::fmp4::Fmp4Error::Unsupported(
                "shared AAC output channels differ from the frozen recipe".into(),
            ));
        }
        Ok(VodAudioSampleEntryFacts {
            codec: facts.codec,
            channels: facts.channels,
            joc_complexity: None,
            sample_rate: facts.sample_rate,
            samples_per_frame: facts.samples_per_frame,
        })
    }

    pub fn plan(&self, duration_ms: i64) -> SegmentPlan {
        self.alignment.as_ref().map_or_else(
            || vod_shared_audio_plan(duration_ms, self.audio_bitrate_kbps),
            |alignment| alignment.plan.as_ref().clone(),
        )
    }

    /// A presentation's soundtrack shares its film end with the frozen video
    /// cadence while keeping independent, whole-AAC-frame interval boundaries.
    pub fn plan_on_grid(&self, duration_ms: i64, grid: VodFrameGrid) -> SegmentPlan {
        self.alignment.as_ref().map_or_else(
            || {
                shared_audio_plan_ticks(
                    grid.shared_audio_end_ticks(duration_ms),
                    self.audio_bitrate_kbps,
                )
            },
            |alignment| alignment.plan.as_ref().clone(),
        )
    }

    /// The publisher removes priming and restores the film-global clock.
    /// Each stage's explicit thread cap matches the admission reservation.
    pub fn args(
        &self,
        execution: &TranscodeExecution,
        duration_seconds: f64,
    ) -> Option<Vec<String>> {
        self.args_with_source_clock(
            execution,
            duration_seconds,
            VodSourceClock::ReportedOrigin(0),
        )
    }

    pub fn args_with_source_clock(
        &self,
        execution: &TranscodeExecution,
        duration_seconds: f64,
        source_clock: VodSourceClock,
    ) -> Option<Vec<String>> {
        if !duration_seconds.is_finite()
            || duration_seconds <= execution.start_seconds
            || !execution.start_seconds.is_finite()
            || execution.start_seconds < 0.0
        {
            return None;
        }
        if let Some(source) = &self.source_copy {
            // Select the first whole planned packet with an output seek. A
            // small preroll lets the demuxer seek independently. The writer
            // verifies the resulting packet against its absolute plan before
            // restoring the muxer's zero-based decode clock.
            let preroll = (execution.start_seconds - 2.0).max(0.0);
            let threshold = execution.start_seconds
                - source.packet_ticks() as f64 / (2.0 * f64::from(source.rate));
            let mut args = vec![
                "-copyts".into(),
                "-itsoffset".into(),
                source_clock.input_offset(),
                "-ss".into(),
                format!("{preroll:.9}"),
                "-threads".into(),
                "1".into(),
                "-i".into(),
                execution.source_path.to_string_lossy().into_owned(),
            ];
            if execution.start_seconds > 0.0 {
                args.extend(["-ss".into(), format!("{threshold:.9}")]);
            }
            args.extend([
                "-map".into(),
                format!("0:a:{}", self.audio_index),
                "-vn".into(),
                "-sn".into(),
                "-dn".into(),
                "-map_chapters".into(),
                "-1".into(),
                "-c:a".into(),
                "copy".into(),
                "-avoid_negative_ts".into(),
                "disabled".into(),
                "-use_editlist".into(),
                "0".into(),
                "-movflags".into(),
                "+empty_moov+delay_moov+default_base_moof".into(),
                "-frag_duration".into(),
                "2000000".into(),
                "-f".into(),
                "mp4".into(),
                "pipe:1".into(),
            ]);
            return Some(args);
        }
        let clock = AudioClock::new(execution.start_seconds, self.audio_offset_ms);
        let anchor = vod_audio_anchor(execution.start_seconds) as f64 / f64::from(VOD_AUDIO_RATE);
        Some(vec![
            "-copyts".into(),
            "-filter_threads".into(),
            "1".into(),
            "-noaccurate_seek".into(),
            "-itsoffset".into(),
            source_clock.input_offset(),
            "-ss".into(),
            format!("{:.9}", clock.seek),
            "-threads".into(),
            "1".into(),
            "-i".into(),
            execution.source_path.to_string_lossy().into_owned(),
            "-map".into(),
            format!("0:a:{}", self.audio_index),
            "-vn".into(),
            "-sn".into(),
            "-dn".into(),
            "-map_chapters".into(),
            "-1".into(),
            "-af".into(),
            clock.filter(),
            "-c:a".into(),
            "aac".into(),
            "-threads:a".into(),
            "1".into(),
            "-profile:a".into(),
            "aac_low".into(),
            "-ac".into(),
            self.audio_channels.to_string(),
            "-b:a".into(),
            format!("{}k", self.audio_bitrate_kbps),
            "-ar".into(),
            VOD_AUDIO_RATE.to_string(),
            "-t".into(),
            format!("{:.9}", duration_seconds - anchor),
            "-avoid_negative_ts".into(),
            "disabled".into(),
            "-use_editlist".into(),
            "0".into(),
            "-movflags".into(),
            "+empty_moov+delay_moov+default_base_moof".into(),
            "-frag_duration".into(),
            "2000000".into(),
            "-f".into(),
            "mp4".into(),
            "pipe:1".into(),
        ])
    }
}

fn copy_soundtrack_rates(plan: &SegmentPlan) -> Option<(u64, u64)> {
    let end = plan.entries.last()?.end_ticks();
    let mut total = 0_u128;
    let mut peak = 0_u128;
    for entry in &plan.entries {
        let bits_scaled = u128::from(entry.est_bytes) * 8 * u128::from(plan.timescale);
        total += bits_scaled;
        peak = peak.max(bits_scaled.div_ceil(u128::from(entry.duration_ticks)));
    }
    Some((
        u64::try_from(peak).ok()?,
        u64::try_from(total.div_ceil(u128::from(end))).ok()?,
    ))
}

/// Compatibility entry point for existing resolved VOD callers.
pub fn vod_shared_audio_args(
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
    duration_seconds: f64,
) -> Option<Vec<String>> {
    VodSharedAudioRecipe::from_plan(plan)?.args(execution, duration_seconds)
}

/// The production encoded fMP4 pipe. Source-clock filters run before the
/// final rebase, so libass and manual A/V correction retain film time after
/// seeking. The output frame grid and IDRs are identical on every restart.
pub fn vod_pipe_args(
    source: &MediaFile,
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
    grid: VodFrameGrid,
    duration_seconds: f64,
) -> Vec<String> {
    vod_pipe_args_with_reorder(source, plan, execution, grid, duration_seconds, false)
}

/// Optional software-H.264 reordered recipe. Hardware and other codecs keep
/// their existing recipe; readiness is advisory at the operator control.
pub fn vod_pipe_args_with_reorder(
    source: &MediaFile,
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
    grid: VodFrameGrid,
    duration_seconds: f64,
    reorder: bool,
) -> Vec<String> {
    vod_pipe_args_with_source_clock(
        source,
        plan,
        execution,
        grid,
        duration_seconds,
        reorder,
        VodSourceClock::ReportedOrigin(0),
    )
}

pub fn vod_pipe_args_with_source_clock(
    source: &MediaFile,
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
    grid: VodFrameGrid,
    duration_seconds: f64,
    reorder: bool,
    source_clock: VodSourceClock,
) -> Vec<String> {
    let media = plan.options();
    let continuous = media.video_sample_envelope == super::VideoSampleEnvelope::ContinuousAvcHigh50;
    let target = execution.start_seconds.max(0.0);
    let audio_anchor = vod_audio_anchor(target) as f64 / f64::from(VOD_AUDIO_RATE);
    let audio = AudioClock::new(target, media.audio_offset_ms);
    let audio_target = audio.target;
    let audio_seek = audio.seek;
    let mut input = execution.clone();
    // Decode a short preroll. Positive correction needs earlier audio;
    // negative correction is an absolute trim, not repeated per-seek silence.
    input.start_seconds = (target.min(audio_target) - 2.0).max(0.0);
    let mut args = super::encode_input_args_for_plan(plan, &input);
    // The VOD presentation owns a film-global sample-lattice correction
    // below. The shared plan builder must still own decoder/renderer/encoder
    // selection, but its ordinary one-input A/V filter would apply the same
    // semantic offset a second time. That `-af` also carries any measured
    // downmix; the lattice chain below re-adds it ahead of its own stages.
    if let Some(index) = args.iter().position(|argument| argument == "-af") {
        args.drain(index..=index + 1);
    }
    // Explicit film-clock trim below owns the accurate landing. Letting the
    // input seek also trim audio can discard a different partial packet on
    // each restart before its sample-clock correction sees the frame.
    args.splice(
        0..0,
        [
            "-copyts".to_owned(),
            "-noaccurate_seek".to_owned(),
            "-itsoffset".to_owned(),
            source_clock.input_offset(),
        ],
    );
    let has_audio = media.input_has_audio;
    if has_audio {
        let before_map = args
            .iter()
            .position(|arg| arg == "-map")
            .expect("video map");
        // The demux seek may land on either side of its requested timestamp.
        // Rebase the decoded PTS to the exact requested AAC lattice below,
        // then trim on a sample count; this keeps every generation on one
        // global phase without decoding the soundtrack from film zero.
        args.splice(
            before_map..before_map,
            [
                "-itsoffset".into(),
                source_clock.input_offset(),
                "-noaccurate_seek".into(),
                "-ss".into(),
                format!("{audio_seek:.9}"),
                "-i".into(),
                execution.source_path.to_string_lossy().into_owned(),
            ],
        );
        for argument in &mut args {
            if argument.starts_with("0:a:") {
                *argument = argument.replacen("0:a:", "1:a:", 1);
            }
        }
    }
    if media.subtitle_burn.as_ref().is_some_and(|burn| burn.bitmap) {
        if let Some(subtitle) = &execution.subtitle_file {
            let before_map = args
                .iter()
                .position(|arg| arg == "-map")
                .expect("video map");
            // A subtitle-only sidecar is cheap to read from zero and retains
            // display state whose cue started before the video's fast seek.
            // Both inputs retain their film timestamps under copyts, so no
            // per-input zero rebasing or synthetic sync offset is permitted.
            args.splice(
                before_map..before_map,
                ["-i".into(), subtitle.to_string_lossy().into_owned()],
            );
        }
    }
    let remaining = (duration_seconds - target).max(0.0);
    let frames =
        (remaining * f64::from(grid.numerator) / f64::from(grid.denominator)).round() as u64;
    // Discard decoded preroll before sampling the source clock. If fps runs
    // first, its start_time may stamp the first pre-target frame at `target`,
    // after which trim cannot distinguish relabelled old content from the
    // requested picture (most visible on a backward seek into VFR media).
    let first = format!(
        "trim=start={target:.9},fps={}:start_time={target:.9},",
        grid.frame_rate()
    );
    let color = if continuous {
        ",setparams=range=limited:color_primaries=bt709:color_trc=bt709:colorspace=bt709"
    } else {
        ""
    };
    let last = format!(
        ",tpad=stop_mode=clone:stop_duration={remaining:.9},trim=end_frame={frames},setpts=PTS-{audio_anchor:.9}/TB{color}"
    );
    // Use the same explicit even raster for CPU scale, GPU/bitmap scale,
    // identity and HLS facts; -2's independent aspect rounding can differ.
    let raster = if plan.output_contract().normalized_geometry().is_some()
        || plan.macos_processing_identity().is_some()
    {
        plan.output_contract()
            .effective_width()
            .zip(plan.output_contract().effective_height())
            .map(|(width, height)| (i64::from(width), i64::from(height)))
    } else {
        super::output_size(source, media.target_height)
    };
    if let Some((width, height)) = raster {
        let automatic = format!("scale=-2:'min({},ih)'", media.target_height);
        for flag in ["-vf", "-filter_complex"] {
            if let Some(index) = args.iter().position(|arg| arg == flag) {
                args[index + 1] =
                    args[index + 1].replace(&automatic, &format!("scale={width}:{height}"));
            }
        }
    }
    if let Some(index) = args.iter().position(|arg| arg == "-vf") {
        args[index + 1] = format!("{first}{}{last}", args[index + 1]);
    } else if let Some(index) = args.iter().position(|arg| arg == "-filter_complex") {
        let video_input = format!("[0:{}]", plan.decode().input_video_stream());
        let graph = args[index + 1].replacen(&video_input, &format!("{video_input}{first}"), 1);
        let graph = if let Some(burn) = media
            .subtitle_burn
            .as_ref()
            .filter(|burn| burn.bitmap && execution.subtitle_file.is_some())
        {
            graph.replace(
                &format!("[0:s:{}]", burn.subtitle_index),
                &format!("[{}:s:0]", if has_audio { 2 } else { 1 }),
            )
        } else {
            graph
        };
        let graph = graph
            .strip_suffix(BURNED_VIDEO_LABEL)
            .expect("the shared bitmap graph ends at its mapped video label");
        args[index + 1] = format!("{graph}{last}{BURNED_VIDEO_LABEL}");
    }
    if has_audio {
        // The fold runs first, on the decoded preroll, so the limiter's
        // look-ahead and release state are already settled when the sample
        // trim below reaches the generation's first kept sample: adjacent
        // generations then join on identical gain.
        let downmix = media
            .audio
            .as_ref()
            .and_then(|audio| audio.downmix_filter())
            .map(|filter| format!("{filter},"))
            .unwrap_or_default();
        args.extend(["-af".to_owned(), format!("{downmix}{}", audio.filter())]);
        args.extend([
            "-ar".to_owned(),
            VOD_AUDIO_RATE.to_string(),
            "-profile:a".to_owned(),
            "aac_low".to_owned(),
        ]);
    }
    if continuous {
        // The verified continuous family promises limited-range BT.709 SDR.
        // Do not inherit absent container tags from an otherwise valid source:
        // the encoder and MP4 muxer must publish the explicit output record.
        args.extend([
            "-color_primaries".to_owned(),
            "bt709".to_owned(),
            "-color_trc".to_owned(),
            "bt709".to_owned(),
            "-colorspace".to_owned(),
            "bt709".to_owned(),
            "-color_range".to_owned(),
            "tv".to_owned(),
        ]);
    }
    if let Some(index) = args.iter().position(|arg| arg == "-force_key_frames") {
        args[index + 1] = format!("expr:eq(mod(n,{}),0)", grid.frames_per_segment);
    }
    // MP4 defaults HEVC to hev1. Name the same out-of-band-parameter-set
    // contract that HLS advertises; this argument is part of VOD identity.
    if plan.output_contract().output_codec() == "hevc" {
        args.extend(["-tag:v".to_owned(), VOD_HEVC_SAMPLE_ENTRY.to_owned()]);
    }
    let reorder = reorder
        && media.video_sample_envelope != super::VideoSampleEnvelope::AvcConstrainedBaseline
        && args
            .windows(2)
            .any(|pair| pair[0] == "-c:v" && pair[1] == "libx264");
    args.extend([
        // Chapters are library metadata, not part of an immutable media
        // rendition. ffmpeg maps them independently of the explicit video
        // and audio stream maps; when a generation starts at a later film
        // offset, the remaining chapter table changes the `moov` bytes even
        // though the codec recipe is identical. Excluding them keeps init
        // identity strict while making it depend only on the media recipe.
        "-map_chapters".to_owned(),
        "-1".to_owned(),
        "-t".to_owned(),
        format!("{:.9}", (duration_seconds - audio_anchor).max(0.0)),
        // Signed CTOs preserve the presentation grid when reordering is selected.
        "-bf".to_owned(),
        if reorder { "2" } else { "0" }.to_owned(),
        "-flags".to_owned(),
        "+cgop".to_owned(),
        "-g".to_owned(),
        grid.frames_per_segment.to_string(),
        "-keyint_min".to_owned(),
        grid.frames_per_segment.to_string(),
        "-sc_threshold".to_owned(),
        "0".to_owned(),
        "-fps_mode:v".to_owned(),
        // The fps filter already made CFR. Output vsync must not duplicate
        // the first video frame across the audio-only encoder preroll.
        "passthrough".to_owned(),
        // A bare -enc_time_base also quantizes AAC to video ticks. Keep this
        // video-only; audio retains its sample clock and encoder priming.
        "-enc_time_base:v".to_owned(),
        format!("{}:{}", grid.denominator, grid.numerator),
        "-avoid_negative_ts".to_owned(),
        "disabled".to_owned(),
        "-use_editlist".to_owned(),
        "0".to_owned(),
        "-movflags".to_owned(),
        // The runner removes encoder priming and restores the film-global
        // audio lattice. Per-generation edit lists must not change the init
        // or apply a second priming shift after fragment publication.
        if continuous && reorder {
            "+empty_moov+delay_moov+default_base_moof+frag_keyframe+negative_cts_offsets+write_colr"
        } else if continuous {
            // Keep the verified continuous family's explicit color record.
            "+empty_moov+delay_moov+default_base_moof+frag_keyframe+write_colr"
        } else if reorder {
            "+empty_moov+delay_moov+default_base_moof+frag_keyframe+negative_cts_offsets"
        } else {
            "+empty_moov+delay_moov+default_base_moof+frag_keyframe"
        }
        .to_owned(),
        "-video_track_timescale".to_owned(),
        grid.numerator.to_string(),
        "-f".to_owned(),
        "mp4".to_owned(),
        "pipe:1".to_owned(),
    ]);
    args
}

/// Encode a reconstructed RGB48 NUT window once, preserving the ordinary VOD
/// soundtrack lattice and output codec contract. The caller independently
/// verifies one source picture per output-grid frame before publishing bytes.
/// No fps, clone padding or source video decoder may alter that association.
#[expect(
    clippy::too_many_arguments,
    reason = "the reconstructed recipe binds source, output, timing, both descriptors and the held source clock"
)]
pub fn vod_reconstructed_pipe_args(
    source: &MediaFile,
    plan: &ResolvedTranscode,
    execution: &TranscodeExecution,
    grid: VodFrameGrid,
    duration_seconds: f64,
    source_fd: &str,
    audio_fd: &str,
    source_clock: VodSourceClock,
) -> Result<Vec<String>, &'static str> {
    let output = plan
        .completed_reconstructed_output(plan.encoder())
        .ok_or("unsupported reconstructed output contract")?;
    vod_completed_reconstructed_pipe_args(
        source,
        &output,
        execution,
        grid,
        duration_seconds,
        source_fd,
        audio_fd,
        source_clock,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "the reconstructed recipe binds source, output, timing, both descriptors and the held source clock"
)]
pub fn vod_completed_reconstructed_pipe_args(
    source: &MediaFile,
    output: &super::CompletedReconstructedOutputPlan<'_>,
    execution: &TranscodeExecution,
    grid: VodFrameGrid,
    duration_seconds: f64,
    source_fd: &str,
    audio_fd: &str,
    source_clock: VodSourceClock,
) -> Result<Vec<String>, &'static str> {
    let plan = output.source_plan();
    if !matches!(
        plan.encoder(),
        super::Encoder::Software | super::Encoder::Nvenc
    ) || plan.output_contract().output_grade() != super::OutputGrade::Hdr10
        || plan.output_contract().output_codec() != "hevc"
        || plan.options().subtitle_burn.is_some()
        || plan.options().video_sample_envelope == super::VideoSampleEnvelope::ContinuousAvcHigh50
        || grid.frames_per_segment > 64
    {
        return Err("unsupported reconstructed VOD recipe");
    }
    let (width, height) = super::output_size(source, plan.options().target_height)
        .ok_or("reconstructed output raster unavailable")?;
    if let Some(envelope) = plan.enhancement_rate_envelope() {
        envelope.validate_picture(
            u32::try_from(width).map_err(|_| "enhancement width")?,
            u32::try_from(height).map_err(|_| "enhancement height")?,
            (grid.numerator, grid.denominator),
        )?;
    }
    // The source soundtrack keeps the held demux origin the Encoding froze,
    // exactly as on the ordinary route; the reconstructed video input that
    // replaces the source decoder below carries its own verified origin.
    let mut args = vod_pipe_args_with_source_clock(
        source,
        plan,
        execution,
        grid,
        duration_seconds,
        false,
        source_clock,
    );
    if args.iter().any(|arg| arg == "-filter_complex") {
        return Err("unsupported reconstructed filter graph");
    }
    let input = args
        .iter()
        .position(|arg| arg == "-i")
        .ok_or("reconstructed video input unavailable")?;
    // Replace all ordinary source-decoder options as a scope, rather than
    // leaving a hardware decoder or source seek applied to the RGB pipe.
    args.splice(
        0..input + 2,
        [
            "-hide_banner".into(),
            "-nostdin".into(),
            "-copyts".into(),
            "-filter_threads".into(),
            "1".into(),
            "-threads".into(),
            "1".into(),
            // Raw NUT has no per-packet duration, so the last picture of
            // every window would reach the muxer one tick long and fail the
            // window's own grid check. The input rate is exactly the grid's;
            // every picture keeps one frame of duration (setpts below still
            // restamps the presentation clock).
            "-r".into(),
            format!("{}/{}", grid.numerator, grid.denominator),
            "-i".into(),
            source_fd.into(),
        ],
    );
    if plan.options().input_has_audio {
        let input = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "-i")
            .nth(1)
            .map(|(i, _)| i)
            .ok_or("reconstructed audio input unavailable")?;
        args[input + 1] = audio_fd.into();
        args.splice(input..input, ["-threads".into(), "1".into()]);
    }
    let last_input = args
        .iter()
        .rposition(|arg| arg == "-i")
        .ok_or("reconstructed input unavailable")?
        + 2;
    let mut index = last_input;
    while index + 1 < args.len() {
        if matches!(
            args[index].as_str(),
            "-threads"
                | "-threads:v"
                | "-threads:a"
                | "-filter_threads"
                | "-filter_complex_threads"
        ) {
            args.drain(index..index + 2);
        } else {
            index += 1;
        }
    }
    for index in 0..args.len().saturating_sub(1) {
        if args[index] == "-map" && args[index + 1].starts_with("0:") {
            args[index + 1] = "0:v:0".into();
        }
    }
    let target = execution.start_seconds.max(0.0);
    let first_frame =
        (target * f64::from(grid.numerator) / f64::from(grid.denominator)).round() as u64;
    let origin = vod_reconstructed_video_origin(grid, first_frame)?;
    // The reconstructed filter assigns one timestamp per mapped picture on
    // this exact tick clock; retain it through encoding without touching AAC.
    let clock = args
        .iter()
        .position(|arg| arg == "-enc_time_base:v")
        .ok_or("reconstructed video encoder clock unavailable")?;
    args[clock + 1] = format!("1/{}", grid.numerator);
    // MOV otherwise subtracts each track's first DTS, erasing the explicit
    // video phase relative to the AAC preroll on nonzero windows.
    if let Some(index) = args.iter().position(|arg| arg == "-movflags") {
        args[index + 1].push_str("+frag_discont");
    }
    if plan.options().input_has_audio {
        let index = args
            .iter()
            .position(|arg| arg == "-af")
            .ok_or("reconstructed AAC has no sample-clock filter")?;
        // frag_discont also preserves AAC's negative encoder-priming DTS.
        // Give the incumbent publisher its zero-based AAC packet clock,
        // without changing the PCM samples or their source association.
        args[index + 1].push_str(",asettb=expr=1/48000,asetpts=PTS+1024");
        let end = args
            .iter()
            .rposition(|arg| arg == "-t")
            .ok_or("reconstructed AAC has no output bound")?;
        let duration = args[end + 1]
            .parse::<f64>()
            .map_err(|_| "invalid reconstructed output bound")?;
        args[end + 1] = format!(
            "{:.9}",
            duration + VOD_AAC_FRAME_SAMPLES as f64 / f64::from(VOD_AUDIO_RATE)
        );
    }
    let pixel_format = output.codec_contract().pixel_format();
    // The helper already delivers BT.2020 NCL limited 4:2:0 10-bit PQ at
    // the output raster: colour conversion and resampling happened on the
    // GPU. The encoder only repacks for its upload format and restamps.
    // Raw NUT carries no colour description, so the frames are tagged here
    // with what the helper produced; the encoder writes its VUI and the
    // sample entry's colr from these frame properties.
    let mut filter = format!(
        "setparams=range=tv:color_primaries={}:color_trc={}:colorspace={},format={pixel_format},settb=expr=1/{},setpts=N*{}+{origin}",
        output.input_contract().primaries(), output.input_contract().transfer(), output.input_contract().matrix(), grid.numerator, grid.denominator,
    );
    if output.encoder() == super::Encoder::Vaapi {
        filter.push_str(",hwupload=extra_hw_frames=4");
        args.splice(0..0, super::Encoder::Vaapi.init_args());
    }
    if let Some(index) = args.iter().position(|arg| arg == "-vf") {
        args[index + 1] = filter;
    } else {
        let at = args.len().saturating_sub(1);
        args.splice(at..at, ["-vf".into(), filter]);
    }
    if matches!(
        output.encoder(),
        super::Encoder::Nvenc | super::Encoder::Vaapi
    ) || plan.enhancement_rate_envelope().is_some()
    {
        let mut index = args
            .iter()
            .rposition(|arg| arg == "-i")
            .ok_or("reconstructed input unavailable")?
            + 2;
        while index + 1 < args.len() {
            if matches!(
                args[index].as_str(),
                "-c:v"
                    | "-preset"
                    | "-x265-params"
                    | "-profile:v"
                    | "-tier:v"
                    | "-level:v"
                    | "-b:v"
                    | "-maxrate"
                    | "-bufsize"
                    | "-color_primaries"
                    | "-color_trc"
                    | "-colorspace"
                    | "-color_range"
                    | "-forced-idr"
                    | "-pix_fmt"
                    | "-surfaces"
                    | "-idr_interval"
                    | "-bf"
            ) {
                args.drain(index..index + 2);
            } else {
                index += 1;
            }
        }
        let at = args.len().saturating_sub(1);
        let mut encode = output.encode_args(plan.options().video_bitrate_kbps, true);
        if output.encoder() == super::Encoder::Vaapi && plan.enhancement_rate_envelope().is_none() {
            // The shared VAAPI HDR10 recipe names level 4 (the ordinary
            // ladder's 1080p30 envelope). A reconstructed window carries the
            // level of its own raster and cadence, up to 4K60 and beyond.
            let level = super::hevc_level_for(
                u32::try_from(width).map_err(|_| "reconstructed raster overflow")?,
                u32::try_from(height).map_err(|_| "reconstructed raster overflow")?,
                grid.numerator,
                grid.denominator,
            )
            .ok_or("no HEVC level admits the reconstructed raster")?;
            let index = encode
                .iter()
                .position(|arg| arg == "-level:v")
                .ok_or("reconstructed VAAPI recipe has no level")?;
            encode[index + 1] = level.to_owned();
        }
        args.splice(at..at, encode);
    }
    if output.encoder() == super::Encoder::Software {
        // A frozen rate envelope replaces the encoder options above. Apply
        // software admission bounds to that final recipe as well.
        if let Some(index) = args.iter().position(|arg| arg == "-x265-params") {
            let mut parameters: Vec<_> = args[index + 1]
                .split(':')
                .filter(|item| {
                    !item.starts_with("pools=")
                        && !item.starts_with("frame-threads=")
                        && !item.starts_with("wpp=")
                })
                .map(str::to_owned)
                .collect();
            parameters.extend([
                "pools=none".into(),
                "frame-threads=1".into(),
                "wpp=0".into(),
            ]);
            args[index + 1] = parameters.join(":");
        } else {
            let at = args.len().saturating_sub(1);
            args.splice(
                at..at,
                [
                    "-x265-params".into(),
                    "pools=none:frame-threads=1:wpp=0".into(),
                ],
            );
        }
    }
    let at = args.len().saturating_sub(1);
    args.splice(at..at, ["-threads:v".into(), "1".into()]);
    if plan.options().input_has_audio {
        let at = args.len().saturating_sub(1);
        args.splice(at..at, ["-threads:a".into(), "1".into()]);
    }
    if output.codec_contract().grade() == super::OutputGrade::Sdr {
        super::encoder::normalize_reconstructed_sdr_args(&mut args);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real ffmpeg E-AC-3 5.1 init, with the `dec3` JOC extension
    /// (flag_ec3_extension_type_a, complexity_index_type_a) appended the way
    /// an Atmos source carries it. Every ancestor box grows by those bytes.
    fn eac3_init(joc_complexity: Option<u8>) -> crate::fmp4::Init {
        use crate::testfixtures::{ffmpeg, require_ffmpeg, run};
        require_ffmpeg();
        let mut bytes = run(std::process::Command::new(ffmpeg()).args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=48000:cl=5.1",
            "-t",
            "0.2",
            "-c:a",
            "eac3",
            // As the copy muxers write it: no encoder-priming edit list.
            "-use_editlist",
            "0",
            "-movflags",
            "frag_keyframe+empty_moov+default_base_moof+delay_moov",
            "-f",
            "mp4",
            "pipe:1",
        ]));
        let tag = |bytes: &[u8], name: &[u8; 4]| {
            let at = bytes.windows(4).position(|w| w == name).expect("box tag");
            at - 4
        };
        if let Some(complexity) = joc_complexity {
            let dec3 = tag(&bytes, b"dec3");
            let size = u32::from_be_bytes(bytes[dec3..dec3 + 4].try_into().expect("size")) as usize;
            bytes.splice(dec3 + size..dec3 + size, [1, complexity]);
            for name in [
                b"dec3", b"ec-3", b"stsd", b"stbl", b"minf", b"mdia", b"trak", b"moov",
            ] {
                let at = tag(&bytes, name);
                let grown = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("size")) + 2;
                bytes[at..at + 4].copy_from_slice(&grown.to_be_bytes());
            }
        }
        let mut reader = crate::fmp4::FragmentReader::new();
        reader.push(&bytes);
        match reader.next_unit().expect("JOC init parses") {
            Some(crate::fmp4::Unit::Init(init)) => init,
            other => panic!("expected an init, got {other:?}"),
        }
    }

    #[test]
    fn encoded_companion_uses_the_source_clock_and_a_distinct_index_identity() {
        let mut video = SegmentPlan {
            version: SEGPLAN_VERSION,
            timescale: 90000,
            entries: Vec::new(),
            target_duration: 6,
        };
        for i in 0..2 {
            video.entries.push(PlanEntry {
                index: i,
                kind: PlanEntryKind::Video,
                start_ticks: u64::from(i) * 540000,
                duration_ticks: 540000,
                est_bytes: 0,
                cut: PlanCut::Clean,
                fragments: 1,
            });
        }
        let grid = VodFrameGrid::new(24, 1).expect("24 fps grid");
        let mut recipe = VodSharedAudioRecipe {
            audio_index: 1,
            audio_offset_ms: 0,
            audio_channels: 2,
            audio_bitrate_kbps: 160,
            alignment: None,
            source_copy: VodSourceAudio::at_rate("aac", 2, 44100, 0, vec![([33; 32], 300); 517]),
            digest: "d".repeat(64),
        };
        let mut other = recipe.clone();
        other
            .align_to_copy_video(&video, 12000, grid)
            .expect("copy alignment");
        recipe
            .align_to_encoded_video(&video, 12000, grid)
            .expect("encoded alignment");
        let plan = recipe.plan(12000);
        assert_eq!(plan.timescale, 44100);
        assert_eq!(plan.entries[1].start_ticks, 258 * 1024);
        assert_eq!(plan.entries[1].end_ticks(), 517 * 1024);
        assert_eq!(plan, other.plan(12000));
        assert_ne!(recipe.digest(), other.digest());
        assert!(VodSourceAudio::at_rate("eac3", 6, 44100, 0, vec![([0; 32], 100)]).is_none());
        let mut changed = recipe.clone();
        video.entries[0].duration_ticks -= 1;
        video.entries[1].start_ticks -= 1;
        video.entries[1].duration_ticks += 1;
        changed
            .align_to_encoded_video(&video, 12000, grid)
            .expect("changed alignment");
        assert_eq!(changed.plan(12000), plan);
        assert_ne!(changed.digest(), recipe.digest());
    }

    #[test]
    fn a_copied_joc_soundtrack_is_admitted_with_its_complexity_index() {
        let recipe = VodSharedAudioRecipe {
            audio_index: 1,
            audio_offset_ms: 0,
            audio_channels: 6,
            audio_bitrate_kbps: 640,
            alignment: None,
            source_copy: VodSourceAudio::new("eac3", 6, 0, vec![([0; 32], 1_536)]),
            digest: "d".repeat(64),
        };
        let joc = recipe
            .verify_init(&eac3_init(Some(16)))
            .expect("a copied E-AC-3 JOC soundtrack keeps its objects");
        assert_eq!(
            (joc.codec, joc.channels, joc.joc_complexity),
            ("ec-3", 6, Some(16))
        );
        let plain = recipe
            .verify_init(&eac3_init(None))
            .expect("a channel-based E-AC-3 copy");
        assert_eq!(plain.joc_complexity, None);
    }

    #[test]
    fn split_soundtrack_uses_nearest_aac_frames_on_the_indexed_video_timeline() {
        let mut video = SegmentPlan {
            version: SEGPLAN_VERSION,
            timescale: 90_000,
            entries: Vec::new(),
            target_duration: 15,
        };
        // The first boundary is exactly halfway between AAC frames. The
        // second is irregular and must be rounded from the absolute origin.
        for (index, [start, end]) in [[0, 540_480], [540_480, 1_361_110], [1_361_110, 1_900_000]]
            .into_iter()
            .enumerate()
        {
            video.entries.push(PlanEntry {
                index: index as u32,
                kind: PlanEntryKind::Video,
                start_ticks: start,
                duration_ticks: end - start,
                est_bytes: 0,
                cut: PlanCut::Clean,
                fragments: 1,
            });
        }
        let end = 1_013_333;
        let audio = shared_audio_plan_aligned_to_video(&video, end, 160).expect("aligned AAC plan");
        let starts = audio
            .entries
            .iter()
            .map(|entry| entry.start_ticks)
            .collect::<Vec<_>>();
        assert_eq!(starts, [0, 288_768, 726_016]);
        let last = audio.entries.last().expect("final AAC segment");
        assert_eq!(last.end_ticks(), end);
        assert_eq!(audio.target_duration, 10);
        assert_eq!(last.cut, PlanCut::EndOfStream);
        assert!(audio
            .entries
            .windows(2)
            .all(|pair| pair[0].end_ticks() == pair[1].start_ticks));
        let mut rendition = split_audio('a', 'b', 2);
        rendition.aligned_plan = Some(std::sync::Arc::new(audio.clone()));
        let playlist = rendition
            .media_playlist(&audio)
            .expect("verified aligned playlist");
        assert!(playlist.contains("#EXT-X-TARGETDURATION:10\n"));
        assert!(playlist.contains("#EXTINF:6.016000,\nsegment/0.m4s"));
        assert!(rendition
            .media_playlist(&vod_shared_audio_plan(21_000, 160))
            .is_err());
        assert!(shared_audio_plan_aligned_to_video(&video, 726_016, 160).is_none());
        video.entries[1].start_ticks = 1;
        assert!(shared_audio_plan_aligned_to_video(&video, end, 160).is_none());
    }

    #[test]
    fn held_source_origin_is_precise_signed_and_distinguishes_demux_default() {
        let reported = VodSourceClock::from_probe_start_time(Some("66271.889756"))
            .expect("reported microsecond origin");
        assert_eq!(reported.input_offset(), "-66271.889756");
        assert_eq!(
            VodSourceClock::from_probe_start_time(Some("-0.984322"))
                .expect("negative origin")
                .input_offset(),
            "0.984322"
        );
        assert_eq!(
            VodSourceClock::from_probe_start_time(Some("0.0000005"))
                .expect("microsecond rounding")
                .input_offset(),
            "-0.000001"
        );
        let absent = VodSourceClock::from_probe_start_time(None).expect("AV_NOPTS demux default");
        assert_eq!(absent, VodSourceClock::ProducerDefaultZero);
        assert_eq!(
            VodSourceClock::from_probe_start_time(Some("N/A")).expect("AV_NOPTS"),
            absent
        );
        assert_ne!(
            absent.identity(),
            VodSourceClock::ReportedOrigin(0).identity()
        );
        for invalid in [
            "NaN",
            "inf",
            "",
            "1e3",
            "1.2.3",
            "9223372036854.775808",
            "-9223372036854.775808",
        ] {
            assert!(
                VodSourceClock::from_probe_start_time(Some(invalid)).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn held_source_origin_precedes_media_input_without_changing_film_filters() {
        let (source, plan, execution, _, _) = encoded_recipe_fixture(false);
        let grid = VodFrameGrid::new(24, 1).expect("grid");
        let baseline = vod_pipe_args(&source, &plan, &execution, grid, 12.0);
        let corrected = vod_pipe_args_with_source_clock(
            &source,
            &plan,
            &execution,
            grid,
            12.0,
            false,
            VodSourceClock::ReportedOrigin(66_271_889_756),
        );
        assert!(corrected
            .windows(2)
            .any(|pair| pair == ["-itsoffset", "-66271.889756"]));
        let offset = corrected
            .iter()
            .position(|arg| arg == "-itsoffset")
            .expect("offset");
        let input = corrected
            .iter()
            .position(|arg| arg == "-i")
            .expect("media input");
        assert!(offset < input);
        for option in ["-vf", "-t", "-enc_time_base:v"] {
            let value = |args: &[String]| {
                args.iter()
                    .position(|arg| arg == option)
                    .map(|i| args[i + 1].clone())
            };
            assert_eq!(value(&baseline), value(&corrected), "{option}");
        }
        assert!(!corrected.iter().any(|arg| arg == "-start_at_zero"));
    }

    #[test]
    fn held_source_origin_offsets_video_and_audio_but_not_film_bitmap_sidecar() {
        let (source, original, mut execution, facts, capabilities) = encoded_recipe_fixture(false);
        let mut media = original.options().clone();
        media.input_has_audio = true;
        media.audio_index = Some(0);
        media.audio_offset_ms = 175;
        media.subtitle_burn = Some(crate::transcode::SubtitleBurn {
            subtitle_index: 0,
            bitmap: true,
        });
        let plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(crate::transcode::Encoder::Software, media),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("bitmap/audio plan");
        execution.start_seconds = 3.0;
        execution.subtitle_file = Some("/film-normalized-sidecar.mkv".into());
        let args = vod_pipe_args_with_source_clock(
            &source,
            &plan,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            12.0,
            false,
            VodSourceClock::ReportedOrigin(-984_322),
        );
        let mut pending_offset = None;
        let mut pending_noaccurate_seek = false;
        let mut media_seek_policy = Vec::new();
        let mut inputs = Vec::new();
        for pair in args.windows(2) {
            if pair[0] == "-noaccurate_seek" {
                pending_noaccurate_seek = true;
            }
            if pair[0] == "-itsoffset" {
                pending_offset = Some(pair[1].clone());
            }
            if pair[0] == "-i" {
                inputs.push((pair[1].clone(), pending_offset.take()));
                media_seek_policy.push(pending_noaccurate_seek);
                pending_noaccurate_seek = false;
            }
        }
        assert_eq!(
            inputs,
            vec![
                (
                    execution.source_path.to_string_lossy().into_owned(),
                    Some("0.984322".into())
                ),
                (
                    execution.source_path.to_string_lossy().into_owned(),
                    Some("0.984322".into())
                ),
                ("/film-normalized-sidecar.mkv".into(), None)
            ]
        );
        assert_eq!(media_seek_policy, vec![true, true, false],
            "both source inputs defer accurate landing to film/sample trim; bitmap already has film timestamps");
        let audio = VodSharedAudioRecipe::from_plan(&plan).expect("same soundtrack");
        let corrected = audio
            .args_with_source_clock(&execution, 12.0, VodSourceClock::ReportedOrigin(-984_322))
            .expect("shared soundtrack");
        let baseline = audio.args(&execution, 12.0).expect("baseline soundtrack");
        assert!(corrected
            .windows(2)
            .any(|pair| pair == ["-itsoffset", "0.984322"]));
        let filter = |args: &[String]| {
            args.iter()
                .position(|arg| arg == "-af")
                .map(|i| args[i + 1].clone())
        };
        assert_eq!(filter(&baseline), filter(&corrected));
    }

    fn chaptered_source() -> crate::domain::MediaFile {
        encoded_recipe_source(false)
    }

    fn encoded_recipe_source(hdr: bool) -> MediaFile {
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 1,
            item_id: 1,
            path: "/media/chaptered.mkv".into(),
            size: 1,
            mtime: 1,
            duration_ms: Some(12_000),
            container: Some("mkv".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some(if hdr { "Main 10" } else { "Main" }.into()),
            width: Some(640),
            height: Some(360),
            bit_depth: Some(if hdr { 10 } else { 8 }),
            hdr: hdr.then(|| "hdr10".into()),
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            bitrate: Some(1_000_000),
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: crate::domain::DolbyVisionFacts::default(),
        }
    }

    fn recipe_plan_and_execution(
        source: &MediaFile,
        options: &crate::transcode::TranscodeOptions,
    ) -> (ResolvedTranscode, TranscodeExecution) {
        let (plan, execution, _, _) = recipe_fixture_parts(source, options);
        (plan, execution)
    }

    /// The resolved plan and execution plus the decode facts and capabilities
    /// they were resolved against, for tests that re-resolve variants.
    fn recipe_fixture_parts(
        source: &MediaFile,
        options: &crate::transcode::TranscodeOptions,
    ) -> (
        ResolvedTranscode,
        TranscodeExecution,
        crate::transcode::DecodeFacts,
        crate::transcode::DecodeCapabilities,
    ) {
        let hdr = options.pipeline.output_grade() == crate::transcode::OutputGrade::Hdr10;
        let facts = crate::transcode::DecodeFacts::from_ffprobe_json(
            &serde_json::json!({"streams":[{
                "index":0,"codec_type":"video","codec_name":"hevc",
                "profile":if hdr {"Main 10"} else {"Main"},"width":640,"height":360,
                "pix_fmt":if hdr {"yuv420p10le"} else {"yuv420p"},"avg_frame_rate":"24/1",
                "color_transfer":if hdr {"smpte2084"} else {"bt709"},
                "r_frame_rate":"24/1","sample_aspect_ratio":"1:1","disposition":{"attached_pic":0}
            }]}),
            crate::transcode::DecodeSourceIdentity::from_sha256("a".repeat(64))
                .expect("source identity"),
        )
        .expect("decode facts");
        let capabilities = crate::transcode::DecodeCapabilities::new(
            crate::transcode::DecodeCapabilitySnapshotIdentity::new(
                "f".repeat(64),
                "vod-chapter-test".to_owned(),
                Some("e".repeat(64)),
            )
            .expect("capability identity"),
            vec![],
            vec![crate::transcode::SoftwareDecoder {
                codec: "hevc".to_owned(),
                implementation: Some("hevc".to_owned()),
            }],
        )
        .expect("capabilities");
        let plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(
                crate::transcode::Encoder::Software,
                crate::transcode::TranscodeMediaOptions::from_options(source, options),
            ),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("software plan");
        let execution = crate::transcode::TranscodeExecution::from_options(
            source,
            options,
            crate::transcode::Pacing::unpaced(),
            ".",
        )
        .expect("execution");
        (plan, execution, facts, capabilities)
    }

    fn encoded_recipe_fixture(
        hdr: bool,
    ) -> (
        MediaFile,
        ResolvedTranscode,
        TranscodeExecution,
        crate::transcode::DecodeFacts,
        crate::transcode::DecodeCapabilities,
    ) {
        let source = encoded_recipe_source(hdr);
        let options = crate::transcode::TranscodeOptions {
            pipeline: if hdr {
                crate::transcode::Pipeline::Hdr10Passthrough
            } else {
                crate::transcode::Pipeline::Cpu
            },
            ..Default::default()
        };
        let (plan, execution, facts, capabilities) = recipe_fixture_parts(&source, &options);
        (source, plan, execution, facts, capabilities)
    }

    fn pipe_args_for(
        source: &MediaFile,
        options: &crate::transcode::TranscodeOptions,
    ) -> Vec<String> {
        let (plan, execution) = recipe_plan_and_execution(source, options);
        vod_pipe_args(
            source,
            &plan,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            12.0,
        )
    }

    #[test]
    fn reconstructed_window_origin_preserves_aac_preroll_at_ntsc_seek() {
        let grid = VodFrameGrid::new(24_000, 1001).expect("NTSC grid");
        assert_eq!(vod_reconstructed_video_origin(grid, 0), Ok(0));
        assert_eq!(vod_reconstructed_video_origin(grid, 48), Ok(48_048));
        // At the next window, AAC preroll starts at sample 95232. The
        // local video origin retains its sub-frame phase on that lattice.
        let origin = vod_reconstructed_video_origin(grid, 96).expect("seek origin");
        assert_eq!(origin, 48_480);
        let anchor = vod_audio_anchor(96.0 * 1001.0 / 24_000.0);
        assert_eq!(anchor, 95_232);
        assert_eq!(96 * 1001 - origin, anchor / 2);
        // This ordinary NTSC window sits on the floating sample boundary:
        // the publisher's established anchor is one AAC frame below the
        // independent integer calculation. Both actual lanes must agree.
        let anchor = vod_audio_anchor(384.0 * 1001.0 / 24_000.0);
        assert_eq!(anchor, 671_744);
        assert_eq!(vod_reconstructed_video_origin(grid, 384), Ok(48_512));
        assert_eq!(384 * 1001 - 48_512, anchor / 2);
    }

    #[test]
    fn reconstructed_window_encoder_keeps_one_to_one_video_and_audio_scope() {
        let (source, ordinary, execution, facts, capabilities) = encoded_recipe_fixture(true);
        let mut media = ordinary.options().clone();
        media.input_has_audio = true;
        media.audio_index = Some(0);
        media.audio_offset_ms = -175;
        let plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(crate::transcode::Encoder::Software, media),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("audio HDR10 recipe");
        let args = vod_reconstructed_pipe_args(
            &source,
            &plan,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            super::VodSourceClock::ReportedOrigin(0),
        )
        .expect("reconstructed recipe");
        assert_eq!(
            args.windows(2)
                .filter(|p| p[0] == "-i")
                .map(|p| p[1].as_str())
                .collect::<Vec<_>>(),
            ["/dev/fd/3", "/dev/fd/4"]
        );
        assert!(args.windows(2).any(|p| p == ["-map", "0:v:0"]));
        // The reconstructed input carries the grid rate so the last picture
        // has its full frame duration.
        let input = args
            .iter()
            .position(|a| a == "/dev/fd/3")
            .expect("video input");
        assert_eq!(args[input - 3..input - 1], ["-r", "24/1"]);
        assert!(args.windows(2).any(|p| p == ["-c:v", "libx265"]));
        assert!(args.windows(2).any(|p| p == ["-threads:a", "1"]));
        let filter = &args[args
            .iter()
            .position(|arg| arg == "-vf")
            .expect("video filter")
            + 1];
        assert!(!filter.contains("fps=") && !filter.contains("tpad=") && !filter.contains("trim="));
        // The helper delivers BT.2020 NCL 10-bit YCbCr at the output raster;
        // the encoder converts nothing (no single-threaded zscale at 4K).
        assert!(!filter.contains("zscale"), "{filter}");
        assert!(
            filter.starts_with(
                "setparams=range=tv:color_primaries=bt2020:color_trc=smpte2084:colorspace=bt2020nc,format=yuv420p10le,"
            ),
            "{filter}"
        );
        assert!(args
            .windows(2)
            .any(|p| p[0] == "-af" && p[1].contains("atrim=start_sample=")));
        let (source, sdr, execution, _, _) = encoded_recipe_fixture(false);
        assert!(vod_reconstructed_pipe_args(
            &source,
            &sdr,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            super::VodSourceClock::ReportedOrigin(0),
        )
        .is_err());
    }

    #[test]
    fn reconstructed_soundtrack_keeps_the_held_source_origin_of_the_ordinary_route() {
        let (source, ordinary, execution, facts, capabilities) = encoded_recipe_fixture(true);
        let mut media = ordinary.options().clone();
        media.input_has_audio = true;
        media.audio_index = Some(0);
        let plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(crate::transcode::Encoder::Software, media),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("audio HDR10 recipe");
        let grid = VodFrameGrid::new(24, 1).expect("grid");
        let clock = super::VodSourceClock::ReportedOrigin(1_500_000);
        let offsets = |args: &[String]| {
            args.windows(2)
                .filter(|p| p[0] == "-itsoffset")
                .map(|p| p[1].clone())
                .collect::<Vec<_>>()
        };
        let ordinary =
            vod_pipe_args_with_source_clock(&source, &plan, &execution, grid, 0.25, false, clock);
        // Ordinary: one offset on the video input, one on the soundtrack.
        assert_eq!(offsets(&ordinary), ["-1.500000", "-1.500000"]);
        let reconstructed = vod_reconstructed_pipe_args(
            &source,
            &plan,
            &execution,
            grid,
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            clock,
        )
        .expect("reconstructed recipe");
        // Reconstructed: the RGB video input replaces the source decoder and
        // its offset; the source soundtrack keeps the ordinary held origin.
        assert_eq!(offsets(&reconstructed), ["-1.500000"]);
        let positive = vod_reconstructed_pipe_args(
            &source,
            &plan,
            &execution,
            grid,
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            super::VodSourceClock::ReportedOrigin(125_000),
        )
        .expect("positive common source origin");
        assert_eq!(offsets(&positive), ["-0.125000"]);
        let zero = vod_reconstructed_pipe_args(
            &source,
            &plan,
            &execution,
            grid,
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            super::VodSourceClock::ReportedOrigin(0),
        )
        .expect("zero-origin recipe");
        assert_eq!(offsets(&zero), ["0.000000"]);
    }

    #[test]
    fn completed_software_envelope_keeps_bounded_x265_policy_and_planar_input() {
        use crate::transcode::*;
        let source = encoded_recipe_source(true);
        let options = TranscodeOptions {
            pipeline: Pipeline::Hdr10Passthrough,
            video_bitrate_kbps: 300_000,
            ..Default::default()
        };
        let (plan, execution, _, _) = recipe_fixture_parts(&source, &options);
        let (width, height) = output_size(&source, plan.options().target_height)
            .expect("effective reconstructed raster");
        let envelope = EnhancementRateEnvelope::resolve(
            300_000,
            EnhancementRateProvenance::ContainerAverageVideoUpperBound,
            u32::try_from(width).expect("width"),
            u32::try_from(height).expect("height"),
            (24, 1),
            false,
            Default::default(),
        )
        .expect("high-rate software envelope");
        assert_eq!(envelope.hevc_level(), "6.2");
        let plan = plan
            .with_enhancement_rate_envelope(envelope)
            .expect("bound envelope");
        let output = plan
            .completed_reconstructed_output(Encoder::Software)
            .expect("typed software output");
        let args = vod_completed_reconstructed_pipe_args(
            &source,
            &output,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            VodSourceClock::ReportedOrigin(0),
        )
        .expect("final reconstructed software recipe");
        let parameters: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "-x265-params")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(parameters.len(), 1, "{args:?}");
        for (key, value) in [
            ("pools", "none"),
            ("frame-threads", "1"),
            ("wpp", "0"),
            ("high-tier", "1"),
            ("level-idc", "6.2"),
            ("hrd", "1"),
        ] {
            let actual: Vec<_> = parameters[0]
                .split(':')
                .filter_map(|parameter| parameter.split_once('='))
                .filter(|(name, _)| *name == key)
                .collect();
            assert_eq!(actual, [(key, value)], "{args:?}");
        }
        let filters: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "-vf")
            .map(|pair| pair[1].as_str())
            .collect();
        assert_eq!(filters.len(), 1);
        assert!(filters[0].contains("format=yuv420p10le"), "{args:?}");
        assert!(!filters[0].contains("format=p010le"), "{args:?}");
    }

    #[test]
    fn reconstructed_nvenc_keeps_verified_hardware_encoder_and_bounded_surfaces() {
        use crate::transcode::*;
        let (source, plan, execution, _, _) = encoded_recipe_fixture(true);
        let output = plan
            .completed_reconstructed_output(Encoder::Nvenc)
            .expect("bounded reconstructed NVENC output");
        let args = vod_completed_reconstructed_pipe_args(
            &source,
            &output,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            0.25,
            "/dev/fd/3",
            "/dev/fd/4",
            super::VodSourceClock::ReportedOrigin(0),
        )
        .expect("reconstructed hardware recipe");
        assert!(args.windows(2).any(|pair| pair == ["-c:v", "hevc_nvenc"]));
        assert!(args.windows(2).any(|pair| pair == ["-surfaces", "4"]));
        assert!(args.windows(2).any(|pair| pair == ["-bf", "0"]));
        assert!(!args
            .iter()
            .any(|argument| argument == "-x265-params" || argument == "-hwaccel"));
        let filter = &args[args
            .iter()
            .position(|argument| argument == "-vf")
            .expect("RGB conversion")
            + 1];
        assert!(
            filter.contains("format=p010le")
                && !filter.contains("fps=")
                && !filter.contains("tpad=")
        );
    }

    #[test]
    fn reconstructed_vaapi_freezes_proved_driver_policy_on_software_source_plan() {
        use crate::transcode::*;
        let (source, plan, execution, _, _) = encoded_recipe_fixture(true);
        assert_eq!(plan.encoder(), Encoder::Software);
        let mut caps = EncoderCaps {
            vaapi: true,
            vaapi_hdr_policy: Some(VaapiHdrPolicy::MesaRadeonsiVbaq),
            ..Default::default()
        };
        let output = plan
            .completed_reconstructed_output(Encoder::Vaapi)
            .expect("completed VAAPI")
            .with_vaapi_hdr_policy(caps.vaapi_hdr_policy);
        let recipe = |output: &CompletedReconstructedOutputPlan<'_>| {
            vod_completed_reconstructed_pipe_args(
                &source,
                output,
                &execution,
                VodFrameGrid::new(24, 1).expect("grid"),
                0.25,
                "/dev/fd/3",
                "/dev/fd/4",
                VodSourceClock::ReportedOrigin(0),
            )
            .expect("actual graph")
        };
        let qualified = recipe(&output);
        assert_eq!(
            qualified
                .windows(2)
                .filter(|pair| pair[0] == "-compression_level")
                .map(|pair| pair[1].as_str())
                .collect::<Vec<_>>(),
            ["19"]
        );
        caps.vaapi_hdr_policy = None;
        assert_eq!(recipe(&output), qualified, "frozen after caps change");
        let ordinary = plan
            .completed_reconstructed_output(Encoder::Vaapi)
            .expect("default VAAPI")
            .with_vaapi_hdr_policy(caps.vaapi_hdr_policy);
        assert!(!recipe(&ordinary)
            .iter()
            .any(|arg| arg == "-compression_level"));
        assert_ne!(recipe(&ordinary), qualified, "actual argv identity changes");
        for encoder in [Encoder::Software, Encoder::Nvenc] {
            let output = plan
                .completed_reconstructed_output(encoder)
                .expect("supported encoder")
                .with_vaapi_hdr_policy(Some(VaapiHdrPolicy::MesaRadeonsiVbaq));
            assert!(!recipe(&output)
                .iter()
                .any(|arg| arg == "-compression_level"));
        }
        assert_eq!(
            plan.output_contract().vaapi_hdr_policy(),
            None,
            "ordinary Software source policy remains scoped"
        );
    }

    #[test]
    fn the_reconstructed_profile81_rate_preserves_source_average_and_unknown_is_unresolved() {
        let (mut source, ..) = encoded_recipe_fixture(true);
        for kbps in [48_000, 95_000, 200] {
            source.bitrate = Some(i64::from(kbps) * 1000);
            assert_eq!(
                crate::transcode::reconstructed_p81_video_kbps(&source),
                Ok(kbps)
            );
        }
        source.bitrate = None;
        source.size = 45_000_000_000;
        source.duration_ms = Some(7_200_000);
        assert_eq!(
            crate::transcode::reconstructed_p81_video_kbps(&source),
            Ok(50_000)
        );
        source.duration_ms = None;
        assert!(crate::transcode::reconstructed_p81_video_kbps(&source).is_err());
    }

    #[test]
    fn the_reconstructed_profile81_route_alone_drops_vbaq_and_never_caps_qp() {
        use crate::transcode::*;
        let (source, plan, execution, _, _) = encoded_recipe_fixture(true);
        let recipe = |output: &CompletedReconstructedOutputPlan<'_>| {
            vod_completed_reconstructed_pipe_args(
                &source,
                output,
                &execution,
                VodFrameGrid::new(24, 1).expect("grid"),
                0.25,
                "/dev/fd/3",
                "/dev/fd/4",
                VodSourceClock::ReportedOrigin(0),
            )
            .expect("actual graph")
        };
        let value = |args: &[String], flag: &str| {
            args.windows(2)
                .filter(|pair| pair[0] == flag)
                .map(|pair| pair[1].clone())
                .collect::<Vec<_>>()
        };
        let output = plan
            .completed_reconstructed_output(Encoder::Vaapi)
            .expect("completed VAAPI")
            .with_vaapi_hdr_policy(Some(VaapiHdrPolicy::MesaRadeonsiVbaq));
        let ordinary = recipe(&output);
        let profile81 = recipe(&output.with_reconstructed_profile81());
        assert_eq!(value(&ordinary, "-compression_level"), ["19"]);
        assert_eq!(value(&profile81, "-compression_level"), ["0"]);
        // radeonsi obeys -qmax over -maxrate: a QP cap would break the VBV
        // the variant's advertised peak is computed from.
        assert!(!profile81.iter().any(|arg| arg == "-qmax"));
        assert_eq!(value(&profile81, "-bf"), ["0"]);
        let rate = |flag: &str| {
            value(&profile81, flag)[0]
                .trim_end_matches('k')
                .parse::<u32>()
                .expect("kbit/s")
        };
        let bitrate = rate("-b:v");
        assert_eq!(
            rate("-maxrate"),
            vbv_maxrate_kbps(bitrate),
            "the advertised peak"
        );
        assert_eq!(rate("-bufsize"), bitrate * 2);
        // Only the policy flags differ.
        let strip = |args: &[String]| {
            args.join(" ")
                .replace("-compression_level 19", "")
                .replace("-compression_level 0", "")
        };
        assert_eq!(strip(&ordinary), strip(&profile81));
        // Other encoders are untouched by the route.
        for encoder in [Encoder::Software, Encoder::Nvenc] {
            let output = plan
                .completed_reconstructed_output(encoder)
                .expect("supported encoder")
                .with_vaapi_hdr_policy(Some(VaapiHdrPolicy::MesaRadeonsiVbaq));
            assert_eq!(
                recipe(&output),
                recipe(&output.with_reconstructed_profile81())
            );
        }
    }

    #[test]
    fn reconstructed_vaapi_keeps_p010_upload_clock_and_levels_its_raster_and_cadence() {
        use crate::transcode::*;
        let (source, plan, execution, _, _) = encoded_recipe_fixture(true);
        let output = plan
            .completed_reconstructed_output(Encoder::Vaapi)
            .expect("bounded reconstructed VAAPI output");
        let recipe = |grid| {
            vod_completed_reconstructed_pipe_args(
                &source,
                &output,
                &execution,
                grid,
                0.25,
                "/dev/fd/3",
                "/dev/fd/4",
                super::VodSourceClock::ReportedOrigin(0),
            )
        };
        let args = recipe(VodFrameGrid::new(24, 1).expect("grid")).expect("VAAPI graph");
        assert!(args.windows(2).any(|pair| pair == ["-c:v", "hevc_vaapi"]));
        assert!(args.windows(2).any(|pair| pair == ["-profile:v", "main10"]));
        let (width, height) =
            super::super::output_size(&source, plan.options().target_height).expect("raster");
        let level = |rate, den| {
            super::super::hevc_level_for(width as u32, height as u32, rate, den).expect("level")
        };
        assert!(args
            .windows(2)
            .any(|pair| pair == ["-level:v", level(24, 1)]));
        assert_eq!(
            args.iter().filter(|arg| *arg == "-level:v").count(),
            1,
            "exactly one level"
        );
        assert!(args.windows(2).any(|pair| pair == ["-async_depth", "1"]));
        assert!(args.windows(2).any(|pair| pair == ["-bf", "0"]));
        assert!(args.iter().any(|arg| arg == "-vaapi_device"));
        assert!(!args
            .iter()
            .any(|arg| arg == "-x265-params" || arg == "-hwaccel"));
        let filter = &args[args
            .iter()
            .position(|arg| arg == "-vf")
            .expect("RGB filter")
            + 1];
        assert!(
            filter.contains("format=p010le") && filter.ends_with(",hwupload=extra_hw_frames=4")
        );
        assert!(filter.contains("settb=expr=1/24") && filter.contains("setpts=N*1+"));
        assert!(!filter.contains("fps=") && !filter.contains("tpad="));
        // No cadence ceiling of its own: the level follows the cadence. (A
        // window is still bounded to 64 pictures by the helper.)
        let ntsc = recipe(VodFrameGrid::new(30000, 1001).expect("NTSC")).expect("NTSC graph");
        assert!(ntsc
            .windows(2)
            .any(|pair| pair == ["-level:v", level(30000, 1001)]));
    }

    #[test]
    fn continuous_avc_signaling_uses_encoder_level_units() {
        use crate::transcode::*;
        let (source, ordinary, execution, facts, capabilities) = encoded_recipe_fixture(false);
        for encoder in [
            Encoder::Software,
            Encoder::Vaapi,
            Encoder::Qsv,
            Encoder::Nvenc,
            Encoder::VideoToolbox,
        ] {
            let plan = resolve_transcode(
                &TranscodeRequest::new(encoder, ordinary.options().clone())
                    .with_continuous_avc_video(),
                &facts,
                &capabilities,
                &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
                &AttemptRestrictions::none(),
            )
            .expect("continuous encoder plan");
            let args = vod_pipe_args(
                &source,
                &plan,
                &execution,
                VodFrameGrid::new(24, 1).expect("valid frame grid"),
                1.0,
            );
            let level = if encoder == Encoder::Software {
                "5.0"
            } else {
                "50"
            };
            assert!(
                args.windows(2).any(|pair| pair == ["-level:v", level]),
                "{encoder:?}: {args:?}"
            );
            assert!(args
                .windows(2)
                .any(|pair| pair == ["-bsf:v", "h264_metadata=zero_new_constraint_set_flags=1"]));
            assert_eq!(
                args.iter().filter(|arg| arg.as_str() == "-bsf:v").count(),
                1
            );
        }
        let ordinary_args = vod_pipe_args(
            &source,
            &ordinary,
            &execution,
            VodFrameGrid::new(24, 1).expect("valid frame grid"),
            1.0,
        );
        assert!(!ordinary_args
            .iter()
            .any(|arg| arg.starts_with("h264_metadata=")));
    }

    #[test]
    fn continuous_avc_emitted_init_matches_family() {
        use crate::fmp4::{FragmentReader, Unit};
        use crate::transcode::*;
        use std::process::Command;
        let temp = tempfile::tempdir().expect("fixture directory");
        let input = temp.path().join("source.mkv");
        let generated = Command::new(crate::testfixtures::ffmpeg())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=640x360:r=24:d=1",
                "-c:v",
                "libx265",
                "-x265-params",
                "pools=none:frame-threads=1:log-level=error",
            ])
            .arg(&input)
            .output()
            .expect("ffmpeg fixture process");
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let (source, ordinary, mut execution, facts, capabilities) = encoded_recipe_fixture(false);
        execution.source_path = input;
        let plan = resolve_transcode(
            &TranscodeRequest::new(Encoder::Software, ordinary.options().clone())
                .with_continuous_avc_video(),
            &facts,
            &capabilities,
            &DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None),
            &AttemptRestrictions::none(),
        )
        .expect("continuous plan");
        let grid = VodFrameGrid::new(24, 1).expect("valid frame grid");
        let output = Command::new(crate::testfixtures::ffmpeg())
            .args(vod_pipe_args(&source, &plan, &execution, grid, 1.0))
            .output()
            .expect("production encoder process");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut reader = FragmentReader::new();
        reader.push(&output.stdout);
        let Some(Unit::Init(init)) = reader.next_unit().expect("parse emitted init") else {
            panic!("production output must begin with init");
        };
        let rung = VodVideoRung::from_verified_init(
            &source,
            &plan,
            &init,
            grid,
            &"a".repeat(64),
            "source-v1",
            None,
        )
        .expect("actual encoder output satisfies the unchanged family verifier");
        assert_eq!(rung.facts.codec, "avc1.640032");
    }

    #[test]
    fn constrained_avc_emitted_init_matches_selected_profile() {
        use crate::fmp4::{copy_video_sample_entry_facts, FragmentReader, Unit, VideoCodec};
        use crate::transcode::*;
        use std::process::Command;

        let temp = tempfile::tempdir().expect("fixture directory");
        let input = temp.path().join("source.mkv");
        let generated = Command::new(crate::testfixtures::ffmpeg())
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=green:s=640x360:r=24:d=1",
                "-c:v",
                "libx265",
                "-x265-params",
                "pools=none:frame-threads=1:log-level=error",
            ])
            .arg(&input)
            .output()
            .expect("ffmpeg fixture process");
        assert!(
            generated.status.success(),
            "{}",
            String::from_utf8_lossy(&generated.stderr)
        );
        let (source, ordinary, mut execution, _, capabilities) = encoded_recipe_fixture(false);
        execution.source_path = input;
        let facts = DecodeFacts::from_ffprobe_json(
            &serde_json::json!({"streams":[{
                "index":0,"codec_type":"video","codec_name":"hevc","profile":"Main",
                "width":640,"height":360,"pix_fmt":"yuv420p","avg_frame_rate":"24/1",
                "r_frame_rate":"24/1","sample_aspect_ratio":"1:1","field_order":"progressive",
                "color_transfer":"bt709","disposition":{"attached_pic":0}
            }]}),
            DecodeSourceIdentity::from_sha256("a".repeat(64)).expect("source identity"),
        )
        .expect("decoder facts");
        let mut options = ordinary.options().clone();
        options.video_sample_envelope = VideoSampleEnvelope::AvcConstrainedBaseline;
        let policy = DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, None);
        let plan = resolve_transcode(
            &TranscodeRequest::new(Encoder::Software, options).with_normalized_geometry(),
            &facts,
            &capabilities,
            &policy,
            &AttemptRestrictions::none(),
        )
        .expect("constrained AVC plan");
        assert_eq!(
            plan.output_contract().output_profile(),
            Some("constrainedbaseline")
        );
        assert_ne!(plan.plan_digest(), ordinary.plan_digest());
        let grid = VodFrameGrid::new(24, 1).expect("grid");
        let args = vod_pipe_args_with_reorder(&source, &plan, &execution, grid, 1.0, true);
        assert!(!args.windows(2).any(|pair| pair == ["-bf", "2"]));
        let output = Command::new(crate::testfixtures::ffmpeg())
            .args(args)
            .output()
            .expect("production AVC encode");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut reader = FragmentReader::new();
        reader.push(&output.stdout);
        let Some(Unit::Init(init)) = reader.next_unit().expect("parse emitted init") else {
            panic!("production output must begin with init");
        };
        let avc = copy_video_sample_entry_facts(&init).expect("valid AVC sample entry");
        assert_eq!(avc.codec, VideoCodec::H264);
        assert_eq!(avc.profile_idc, 66);
        assert_ne!(
            avc.avc_profile_compatibility.expect("AVC constraint flags") & 0x40,
            0,
            "the SPS should declare its Baseline constraints"
        );
        assert!(
            avc.level_idc < 40,
            "the small rendition should signal a lower level: {avc:?}"
        );
    }

    #[test]
    fn encoded_vod_hevc_sample_entry_matches_the_hls_parameter_set_contract() {
        for hdr in [false, true] {
            let (source, plan, execution, _, _) = encoded_recipe_fixture(hdr);
            let args = vod_pipe_args(
                &source,
                &plan,
                &execution,
                VodFrameGrid::new(24, 1).expect("grid"),
                12.0,
            );
            assert_eq!(args.windows(2).any(|pair| pair == ["-tag:v", "hvc1"]), hdr);
            assert!(!args.windows(2).any(|pair| pair == ["-tag:v", "hev1"]));
        }
    }

    #[test]
    fn encoded_vod_recipe_explicitly_excludes_source_chapters() {
        let (source, plan, execution, facts, capabilities) = encoded_recipe_fixture(false);
        let options = crate::transcode::TranscodeOptions {
            pipeline: crate::transcode::Pipeline::Cpu,
            ..Default::default()
        };
        let args = vod_pipe_args(
            &source,
            &plan,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            12.0,
        );
        assert!(args.iter().any(|arg| arg == "-an"));
        assert!(!args.iter().any(|arg| arg.starts_with("0:a:")));
        assert!(!args.iter().any(|arg| arg == "-c:a" || arg == "-profile:a"));
        assert!(vod_shared_audio_args(&plan, &execution, 12.0).is_none());

        let mut audio_options = plan.options().clone();
        audio_options.input_has_audio = true;
        audio_options.audio_index = Some(2);
        audio_options.audio_offset_ms = -175;
        let audio_plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(
                crate::transcode::Encoder::Software,
                audio_options,
            ),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("audio plan");
        assert_ne!(audio_plan.plan_digest(), plan.plan_digest());
        let soundtrack = VodSharedAudioRecipe::from_plan(&audio_plan).expect("soundtrack");
        let mut changed_video = audio_plan.options().clone();
        changed_video.video_bitrate_kbps += 1000;
        let changed_video_plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(
                crate::transcode::Encoder::Software,
                changed_video,
            ),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("different video rung");
        assert_ne!(changed_video_plan.plan_digest(), audio_plan.plan_digest());
        assert_eq!(
            VodSharedAudioRecipe::from_plan(&changed_video_plan)
                .expect("same soundtrack")
                .digest(),
            soundtrack.digest()
        );
        assert_eq!(soundtrack.plan(12_000).timescale, VOD_AUDIO_RATE);
        assert_eq!(VOD_SHARED_AUDIO_CPU_THREADS, 3);
        let mut restart = execution.clone();
        restart.start_seconds = 10.01;
        let audio_args =
            vod_shared_audio_args(&audio_plan, &restart, 12.0).expect("selected audio producer");
        assert!(audio_args.windows(2).any(|pair| pair == ["-map", "0:a:2"]));
        assert!(!audio_args.iter().any(|arg| arg == "-vf" || arg == "-c:v"));
        assert!(audio_args.iter().any(|arg| arg == "-vn"));
        for option in ["-threads", "-threads:a", "-filter_threads"] {
            assert!(audio_args.windows(2).any(|pair| pair == [option, "1"]));
        }
        let clock = AudioClock::new(restart.start_seconds, -175);
        assert!(audio_args
            .windows(2)
            .any(|pair| pair[0] == "-af" && pair[1] == clock.filter()));
        restart.start_seconds = 12.0;
        assert!(vod_shared_audio_args(&audio_plan, &restart, 12.0).is_none());
        let continuous_plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(
                crate::transcode::Encoder::Software,
                plan.options().clone(),
            )
            .with_continuous_avc_video(),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("continuous video plan");
        let mut continuous_options = options.clone();
        continuous_options.video_sample_envelope =
            super::super::VideoSampleEnvelope::ContinuousAvcHigh50;
        let routed_plan = crate::transcode::resolve_transcode(
            &crate::transcode::TranscodeRequest::new(
                crate::transcode::Encoder::Software,
                crate::transcode::TranscodeMediaOptions::from_options(&source, &continuous_options),
            ),
            &facts,
            &capabilities,
            &crate::transcode::DecodePolicySnapshot::new(
                crate::transcode::DecodePlanPolicy::Legacy,
                None,
            ),
            &crate::transcode::AttemptRestrictions::none(),
        )
        .expect("normal option route resolves the same continuous recipe");
        assert_eq!(routed_plan.plan_digest(), continuous_plan.plan_digest());
        let mut audio_source = source.clone();
        audio_source.audio_streams.push(crate::domain::AudioStream {
            stream_id: None,
            commentary: false,
            descriptions: false,
            profile: None,
            index: 0,
            codec: "aac".into(),
            channels: Some(2),
            channel_layout: Some("stereo".into()),
            sample_rate: Some(48_000),
            language: None,
            title: None,
            default: true,
        });
        assert!(
            crate::transcode::TranscodeMediaOptions::from_options(&audio_source, &options)
                .input_has_audio
        );
        assert!(
            !crate::transcode::TranscodeMediaOptions::from_options(
                &audio_source,
                &continuous_options
            )
            .input_has_audio
        );
        let continuous_args = vod_pipe_args(
            &source,
            &continuous_plan,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            12.0,
        );
        assert!(continuous_args
            .windows(2)
            .any(|pair| pair == ["-profile:v", "high"]));
        assert!(continuous_args
            .windows(2)
            .any(|pair| pair == ["-level:v", "5.0"]));
        assert!(continuous_args.iter().any(|arg| arg == "-an"));
        for (option, value) in [
            ("-color_primaries", "bt709"),
            ("-color_trc", "bt709"),
            ("-colorspace", "bt709"),
            ("-color_range", "tv"),
        ] {
            assert!(continuous_args
                .windows(2)
                .any(|pair| pair == [option, value]));
            assert!(!args.iter().any(|argument| argument == option));
        }
        assert!(continuous_args.windows(2).any(|pair| pair[0] == "-vf"
            && pair[1].ends_with(
                "setparams=range=limited:color_primaries=bt709:color_trc=bt709:colorspace=bt709"
            )));
        assert!(continuous_args
            .windows(2)
            .any(|pair| pair[0] == "-movflags" && pair[1].ends_with("+write_colr")));
        assert!(!args
            .iter()
            .any(|argument| argument.contains("setparams=") || argument.contains("write_colr")));
        assert_ne!(continuous_plan.plan_digest(), plan.plan_digest());
        assert_eq!(
            continuous_plan.output_contract().effective_width(),
            Some(640)
        );
        assert_eq!(
            continuous_plan.output_contract().effective_height(),
            Some(360)
        );
        let reordered = vod_pipe_args_with_reorder(
            &source,
            &plan,
            &execution,
            VodFrameGrid::new(24, 1).expect("grid"),
            12.0,
            true,
        );
        assert!(args.windows(2).any(|pair| pair == ["-bf", "0"]));
        assert!(reordered.windows(2).any(|pair| pair == ["-bf", "2"]));
        assert!(reordered
            .iter()
            .any(|arg| arg.contains("+negative_cts_offsets")));
        assert!(reordered
            .windows(2)
            .any(|pair| pair == ["-use_editlist", "0"]));
        let chapter_options = args
            .windows(2)
            .filter(|pair| pair[0] == "-map_chapters")
            .collect::<Vec<_>>();
        assert_eq!(chapter_options.len(), 1);
        assert_eq!(chapter_options[0][1], "-1");
        assert!(
            args.iter().position(|arg| arg == "-map_chapters")
                < args.iter().position(|arg| arg == "pipe:1")
        );
    }

    /// The fold runs on the decoded preroll, ahead of the lattice trim, so
    /// the limiter has settled before the first kept sample and adjacent
    /// generations join on identical gain.
    #[test]
    fn encoded_vod_folds_ahead_of_the_sample_lattice() {
        use crate::playback::audio::{resolve_audio, AudioRoute, DownmixMatrix};
        let mut source = chaptered_source();
        source.audio_streams = vec![crate::domain::AudioStream {
            index: 1,
            codec: "truehd".into(),
            channels: Some(8),
            channel_layout: Some("7.1".into()),
            sample_rate: Some(48_000),
            ..Default::default()
        }];
        let mut options = crate::transcode::TranscodeOptions::default();
        let audio = resolve_audio(
            source.audio_streams.first(),
            crate::playback::default_profile(),
            AudioRoute::EncodedVod,
            0,
        );
        assert_eq!(audio.downmix, Some(DownmixMatrix::LoRo71));
        options.set_audio_delivery(audio);
        let args = pipe_args_for(&source, &options);
        let filters: Vec<_> = args
            .windows(2)
            .filter(|pair| pair[0] == "-af")
            .map(|pair| pair[1].clone())
            .collect();
        assert_eq!(filters.len(), 1, "{filters:?}");
        let fold = DownmixMatrix::LoRo71.filter().expect("measured fold");
        assert!(
            filters[0].starts_with(&format!("{fold},asetpts=PTS-")),
            "{}",
            filters[0]
        );
        assert!(filters[0].ends_with(",apad"), "{}", filters[0]);
    }

    #[test]
    fn continuous_avc_limits_use_exact_rational_macroblock_rate() {
        let accepts = super::super::decode::continuous_avc_envelope_accepts;
        assert!(accepts(1920, 1080, 60_000, 1001, 12_000));
        assert!(accepts(2560, 1440, 30_000, 1001, 12_000));
        assert!(!accepts(3840, 2160, 24_000, 1001, 40_000));
        assert!(!accepts(3840, 2160, 30, 1, 40_000));
        assert!(!accepts(4096, 2304, 24, 1, 40_000));
        assert!(!accepts(1921, 1080, 24, 1, 12_000));
        assert!(!accepts(1920, 1080, 24, 0, 12_000));
        assert!(accepts(640, 360, 24, 1, 84_375));
        assert!(!accepts(640, 360, 24, 1, 84_376));
    }

    #[test]
    fn family_membership_varies_raster_but_never_audio_or_timeline_identity() {
        let rung = |id: &str, width, height| VodVideoRung {
            rendition_id: id.repeat(64),
            init_id: "c".repeat(64),
            compatibility_id: "d".repeat(64),
            source_object_version: "source-one".into(),
            shared_audio_recipe_id: None,
            facts: crate::fmp4::AvcSampleEntryFacts {
                codec: "avc1.640032".into(),
                width,
                height,
                color_primaries: 1,
                color_transfer: 1,
                color_matrix: 1,
                full_range: false,
            },
            grid: VodFrameGrid::new(24_000, 1_001).expect("grid"),
            video_bitrate_kbps: 4_000,
        };
        let low = rung("a", 1280, 720);
        let high = rung("b", 1920, 1080);
        let family = VodVideoFamily::new(vec![high.clone(), low.clone()]).expect("family");
        assert_eq!(family.rungs()[0].facts().height, 720);
        assert_eq!(family.rungs()[1].facts().height, 1080);
        let mut changed = high.clone();
        changed.compatibility_id = "e".repeat(64);
        assert!(VodVideoFamily::new(vec![low.clone(), changed]).is_err());
        assert!(VodVideoFamily::new(vec![low.clone(), low.clone()]).is_err());
        let mut same_shape = low.clone();
        same_shape.rendition_id = "f".repeat(64);
        assert!(VodVideoFamily::new(vec![low.clone(), same_shape]).is_err());
        assert!(VodPresentationFamily::new(family.clone(), None).is_ok());
        let soundtrack = VodSharedAudioRendition {
            rendition_id: "f".repeat(64),
            init_id: "e".repeat(64),
            recipe_id: "c".repeat(64),
            source_object_version: "source-one".into(),
            facts: VodAudioSampleEntryFacts {
                codec: "mp4a.40.2",
                channels: 2,
                joc_complexity: None,
                sample_rate: 48_000,
                samples_per_frame: 1_024,
            },
            bitrate_kbps: 160,
            aligned_plan: None,
        };
        assert!(VodPresentationFamily::new(family.clone(), Some(soundtrack.clone())).is_err());
        let mut voiced = family;
        for rung in &mut voiced.rungs {
            rung.shared_audio_recipe_id = Some(soundtrack.recipe_id.clone());
        }
        assert!(VodPresentationFamily::new(voiced.clone(), None).is_err());
        assert!(VodPresentationFamily::new(voiced.clone(), Some(soundtrack.clone())).is_ok());
        let paired = VodPresentationFamily::new(voiced.clone(), Some(soundtrack.clone()))
            .expect("paired soundtrack");
        let reordered = VodVideoFamily::new(voiced.rungs.iter().rev().cloned().collect())
            .expect("same sorted membership");
        assert_eq!(
            paired.id(),
            VodPresentationFamily::new(reordered, Some(soundtrack.clone()))
                .expect("same family")
                .id()
        );
        assert_ne!(
            paired.id(),
            paired.video().id(),
            "join class is not family authority"
        );
        let mut changed_membership = voiced.clone();
        changed_membership.rungs[0].rendition_id = "0".repeat(64);
        assert_ne!(
            paired.id(),
            VodPresentationFamily::new(changed_membership, Some(soundtrack.clone()))
                .expect("different member in the same join class")
                .id()
        );
        let mut changed_init = voiced.clone();
        changed_init.rungs[0].init_id = "0".repeat(64);
        assert_ne!(
            paired.id(),
            VodPresentationFamily::new(changed_init, Some(soundtrack.clone()))
                .expect("different verified init")
                .id()
        );
        let mut changed_audio = soundtrack.clone();
        changed_audio.rendition_id = "0".repeat(64);
        assert_ne!(
            paired.id(),
            VodPresentationFamily::new(voiced.clone(), Some(changed_audio))
                .expect("different actual soundtrack")
                .id()
        );
        let video_plan = low.grid.plan(4_300, 4_000_000);
        let audio_plan = shared_audio_plan_ticks(low.grid.shared_audio_end_ticks(4_300), 160);
        assert_eq!(
            paired
                .shared_audio_dependencies(low.rendition_id(), &video_plan, 0, Some(&audio_plan))
                .expect("first interval"),
            vec![0]
        );
        assert_eq!(
            paired
                .shared_audio_dependencies(low.rendition_id(), &video_plan, 1, Some(&audio_plan))
                .expect("drifting boundary"),
            vec![0, 1]
        );
        assert_eq!(
            paired
                .shared_audio_dependencies(low.rendition_id(), &video_plan, 2, Some(&audio_plan))
                .expect("final interval"),
            vec![1, 2]
        );
        assert!(paired
            .shared_audio_dependencies(low.rendition_id(), &video_plan, 3, Some(&audio_plan))
            .is_err());
        assert!(paired
            .shared_audio_dependencies(&"0".repeat(64), &video_plan, 0, Some(&audio_plan))
            .is_err());
        assert!(paired
            .shared_audio_dependencies(low.rendition_id(), &video_plan, 0, None)
            .is_err());
        assert!(
            paired
                .shared_audio_dependencies(
                    low.rendition_id(),
                    &video_plan,
                    0,
                    Some(&vod_shared_audio_plan(4_300, 160))
                )
                .is_err(),
            "short source-duration AAC cannot cover whole-frame video"
        );
        let mut broken_audio = audio_plan.clone();
        broken_audio.entries[1].start_ticks += 1;
        assert!(paired
            .shared_audio_dependencies(low.rendition_id(), &video_plan, 1, Some(&broken_audio))
            .is_err());
        broken_audio = audio_plan.clone();
        broken_audio
            .entries
            .last_mut()
            .expect("tail")
            .duration_ticks += 1;
        assert!(
            paired
                .shared_audio_dependencies(low.rendition_id(), &video_plan, 2, Some(&broken_audio))
                .is_err(),
            "an extra sample cannot silently extend the common film end"
        );
        let budgets = vec![
            VodRenditionBandwidth {
                rendition_id: low.rendition_id.clone(),
                peak_bps: 4_000_000,
                average_bps: Some(3_000_000),
                sustained_bps: None,
            },
            VodRenditionBandwidth {
                rendition_id: high.rendition_id.clone(),
                peak_bps: 8_000_000,
                average_bps: Some(6_000_000),
                sustained_bps: None,
            },
        ];
        let audio_budget = VodRenditionBandwidth {
            rendition_id: soundtrack.rendition_id.clone(),
            peak_bps: 192_000,
            average_bps: Some(160_000),
            sustained_bps: None,
        };
        let master = paired
            .master_playlist(&budgets, Some(&audio_budget))
            .expect("master");
        assert_eq!(master.matches("#EXT-X-MEDIA:TYPE=AUDIO").count(), 1);
        assert_eq!(master.matches("AUDIO=\"audio\"").count(), 2);
        assert_eq!(master.matches("VIDEO-RANGE=SDR").count(), 2);
        assert!(master.contains("NAME=\"English · AAC 2.0\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,CHANNELS=\"2\",STABLE-RENDITION-ID=\"a1\""));
        assert!(master.contains("BANDWIDTH=4192000,AVERAGE-BANDWIDTH=3160000"));
        assert!(master.contains("BANDWIDTH=8192000,AVERAGE-BANDWIDTH=6160000"));
        assert!(master.contains("FRAME-RATE=23.976,CODECS=\"avc1.640032,mp4a.40.2\""));
        assert!(master.contains("CHANNELS=\"2\""));
        assert!(
            master.find("1280x720").expect("low variant")
                < master.find("1920x1080").expect("high variant")
        );
        assert!(
            !master.contains("#EXT-X-INDEPENDENT-SEGMENTS"),
            "init verification alone cannot attest all fragment joins"
        );
        assert!(paired.master_playlist(&budgets, None).is_err());
        assert!(paired
            .master_playlist(&budgets[..1], Some(&audio_budget))
            .is_err());
        assert!(paired
            .master_playlist(
                &[budgets[0].clone(), budgets[0].clone()],
                Some(&audio_budget)
            )
            .is_err());
        let mut invalid = budgets.clone();
        invalid[0].average_bps = Some(invalid[0].peak_bps + 1);
        assert!(paired
            .master_playlist(&invalid, Some(&audio_budget))
            .is_err());
        invalid[0].average_bps = None;
        invalid[0].peak_bps = u64::MAX;
        assert!(paired
            .master_playlist(&invalid, Some(&audio_budget))
            .is_err());
        let mut incomplete = audio_budget.clone();
        incomplete.average_bps = None;
        assert!(!paired
            .master_playlist(&budgets, Some(&incomplete))
            .expect("incomplete film")
            .contains("AVERAGE-BANDWIDTH"));
        incomplete.rendition_id = "a".repeat(64);
        assert!(paired.master_playlist(&budgets, Some(&incomplete)).is_err());
        let silent = VodPresentationFamily::new(
            VodVideoFamily::new(vec![low, high]).expect("silent video"),
            None,
        )
        .expect("silent family");
        let silent_master = silent
            .master_playlist(&budgets, None)
            .expect("silent master");
        assert_eq!(
            silent
                .shared_audio_dependencies(
                    silent.video.rungs[0].rendition_id(),
                    &video_plan,
                    0,
                    None
                )
                .expect("silent interval"),
            Vec::<u32>::new()
        );
        assert!(silent
            .shared_audio_dependencies(
                silent.video.rungs[0].rendition_id(),
                &video_plan,
                0,
                Some(&audio_plan)
            )
            .is_err());
        assert!(!silent_master.contains("TYPE=AUDIO"));
        assert!(!silent_master.contains("mp4a"));
        assert!(silent_master.contains("BANDWIDTH=4000000,AVERAGE-BANDWIDTH=3000000"));
        assert!(silent
            .master_playlist(&budgets, Some(&audio_budget))
            .is_err());

        let video = &silent.video.rungs[0];
        let video_plan = video.grid.plan(4_300, 4_000_000);
        let audio_plan = vod_shared_audio_plan(4_300, 160);
        let video_playlist = video.media_playlist(&video_plan).expect("video clock");
        let audio_playlist = soundtrack.media_playlist(&audio_plan).expect("AAC clock");
        assert!(video_playlist.contains(&format!("init/{}.mp4", video.init_id)));
        assert!(audio_playlist.contains(&format!("init/{}.mp4", soundtrack.init_id)));
        assert!(video_playlist.contains("#EXTINF:2.002000,\nsegment/0.m4s"));
        assert!(audio_playlist.contains("#EXTINF:2.005333,\nsegment/0.m4s"));
        assert!(video_playlist.ends_with("#EXT-X-ENDLIST\n"));
        assert!(audio_playlist.ends_with("#EXT-X-ENDLIST\n"));
        assert!(video.media_playlist(&audio_plan).is_err());
        assert!(soundtrack.media_playlist(&video_plan).is_err());
        let mut broken_plan = video_plan.clone();
        broken_plan.entries[1].start_ticks += 1;
        assert!(video.media_playlist(&broken_plan).is_err());
        broken_plan = video_plan.clone();
        broken_plan.entries[0].duration_ticks -= u64::from(video.grid.denominator);
        assert!(video.media_playlist(&broken_plan).is_err());
        broken_plan = video_plan.clone();
        broken_plan.target_duration = 2;
        assert!(video.media_playlist(&broken_plan).is_err());
        broken_plan = video_plan;
        broken_plan.entries.last_mut().expect("tail").duration_ticks -= 1;
        assert!(video.media_playlist(&broken_plan).is_err());

        let mut aliased_audio = soundtrack.clone();
        aliased_audio.rendition_id = voiced.rungs[0].rendition_id.clone();
        assert!(VodPresentationFamily::new(voiced.clone(), Some(aliased_audio)).is_err());
        let mut aliased_init = soundtrack.clone();
        aliased_init.init_id = voiced.rungs[0].init_id.clone();
        assert!(VodPresentationFamily::new(voiced.clone(), Some(aliased_init)).is_err());
        let mut wrong_source = soundtrack.clone();
        wrong_source.source_object_version = "source-two".into();
        assert!(VodPresentationFamily::new(voiced.clone(), Some(wrong_source)).is_err());
        let mut wrong_recipe = soundtrack;
        wrong_recipe.recipe_id = "a".repeat(64);
        assert!(VodPresentationFamily::new(voiced, Some(wrong_recipe)).is_err());
    }

    #[test]
    fn ntsc_grid_preserves_cadence_and_exact_restart_boundaries() {
        let grid = VodFrameGrid::new(24_000, 1_001).expect("NTSC cadence");
        let plan = grid.plan(96_000, 1_000_000);
        assert_eq!(grid.frames_per_segment, 48);
        assert_eq!(plan.entry(45).expect("seek").start_ticks, 2_162_160);
        assert!(plan
            .entries
            .iter()
            .all(|entry| { entry.start_ticks % 1_001 == 0 && entry.duration_ticks % 1_001 == 0 }));
        assert_eq!(plan.target_duration, 3);
        assert!(plan.entries[0].est_bytes >= 250_000);
        for duration in [-1, 0, 1, 1_999, 2_000, 4_300, 96_000] {
            let plan = grid.plan(duration, 0);
            assert_eq!(
                grid.duration_ticks(duration),
                plan.entries.last().map_or(0, PlanEntry::end_ticks)
            );
        }
    }

    #[test]
    fn shared_audio_tail_covers_the_final_whole_video_frame() {
        for (numerator, denominator) in [(24_000, 1_001), (30_000, 1_001), (24, 1), (25, 1)] {
            let grid = VodFrameGrid::new(numerator, denominator).expect("cadence");
            for duration_ms in [1, 1_999, 2_000, 4_300, 96_000] {
                let video = grid.plan(duration_ms, 1_000_000);
                let last_video = video.entries.last().expect("video tail");
                let video_end = last_video.start_ticks + last_video.duration_ticks;
                let audio_end = grid.shared_audio_end_ticks(duration_ms);
                let audio = shared_audio_plan_ticks(audio_end, 160);
                let last_audio = audio.entries.last().expect("AAC tail");
                assert_eq!(
                    last_audio.start_ticks + last_audio.duration_ticks,
                    audio_end
                );
                let coverage = u128::from(audio_end) * u128::from(video.timescale);
                let required = u128::from(video_end) * u128::from(VOD_AUDIO_RATE);
                assert!(coverage >= required, "AAC must cover the final video frame");
                assert!(
                    coverage - required < u128::from(video.timescale),
                    "at most one audio sample of rounding"
                );
                for entry in audio.entries.iter().take(audio.entries.len() - 1) {
                    assert_eq!(entry.duration_ticks, 94 * VOD_AAC_FRAME_SAMPLES);
                    assert_eq!(entry.start_ticks % VOD_AAC_FRAME_SAMPLES, 0);
                }
            }
            assert_eq!(grid.shared_audio_end_ticks(0), 0);
            assert_eq!(grid.shared_audio_end_ticks(-1), 0);
        }
        let grid = VodFrameGrid::new(24_000, 1_001).expect("NTSC cadence");
        assert_eq!(grid.shared_audio_end_ticks(4_300), 208_208);
    }

    #[test]
    fn frame_grid_rejects_invalid_probe_values_and_reduces_the_ratio() {
        assert!(VodFrameGrid::new(0, 1).is_none());
        assert!(VodFrameGrid::new(30, 0).is_none());
        assert!(VodFrameGrid::new(u32::MAX, 1).is_none());
        assert_eq!(
            VodFrameGrid::new(60_000, 2_002),
            VodFrameGrid::new(30_000, 1_001)
        );
    }

    fn split_video() -> VodCopyVideoRendition {
        VodCopyVideoRendition {
            rendition_id: "a".repeat(64),
            init_id: "b".repeat(64),
            source_object_version: "source-one".into(),
            facts: crate::fmp4::AvcSampleEntryFacts {
                codec: "avc1.640028".into(),
                width: 1920,
                height: 1080,
                color_primaries: 1,
                color_transfer: 1,
                color_matrix: 1,
                full_range: false,
            },
            frame_rate: Some((24_000, 1_001)),
        }
    }

    fn split_audio(id: char, init: char, channels: u16) -> VodSharedAudioRendition {
        VodSharedAudioRendition {
            rendition_id: id.to_string().repeat(64),
            init_id: init.to_string().repeat(64),
            recipe_id: "c".repeat(64),
            source_object_version: "source-one".into(),
            facts: VodAudioSampleEntryFacts {
                codec: "mp4a.40.2",
                channels,
                joc_complexity: None,
                sample_rate: 48_000,
                samples_per_frame: 1_024,
            },
            bitrate_kbps: 160,
            aligned_plan: None,
        }
    }

    fn split_track(
        id: char,
        init: char,
        index: i64,
        lang: Option<&str>,
        name: &str,
    ) -> VodSplitSoundtrack {
        VodSplitSoundtrack {
            audio: split_audio(id, init, 2),
            source_index: index,
            language: lang.map(str::to_owned),
            title: Some(name.into()),
        }
    }

    fn budget(id: &str, peak: u64, average: Option<u64>) -> VodRenditionBandwidth {
        VodRenditionBandwidth {
            rendition_id: id.into(),
            peak_bps: peak,
            average_bps: average,
            sustained_bps: None,
        }
    }

    fn split_family() -> VodSplitCopyFamily {
        VodSplitCopyFamily::new(
            split_video(),
            vec![
                split_track('f', 'e', 2, Some("fre"), "Francais"),
                split_track('d', '1', 1, Some("eng"), "English"),
            ],
            1,
        )
        .expect("family")
    }

    fn split_budgets() -> (VodRenditionBandwidth, Vec<VodRenditionBandwidth>) {
        (
            budget(&"a".repeat(64), 8_000_000, Some(6_000_000)),
            vec![
                budget(&"d".repeat(64), 200_000, Some(160_000)),
                budget(&"f".repeat(64), 250_000, Some(150_000)),
            ],
        )
    }

    #[test]
    fn split_copy_master_lists_every_language_with_one_default() {
        let family = split_family();
        let (video, audio) = split_budgets();
        let master = family.master_playlist(&video, &audio, 1).expect("master");
        let expected = format!(
            "#EXTM3U\n#EXT-X-VERSION:7\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"English · AAC 2.0\",LANGUAGE=\"en\",DEFAULT=YES,AUTOSELECT=YES,CHANNELS=\"2\",STABLE-RENDITION-ID=\"a1\",URI=\"audio/{d}/index.m3u8\"\n\
#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio\",NAME=\"French · Francais · AAC 2.0\",LANGUAGE=\"fr\",DEFAULT=NO,AUTOSELECT=YES,CHANNELS=\"2\",STABLE-RENDITION-ID=\"a2\",URI=\"audio/{f}/index.m3u8\"\n\
#EXT-X-STREAM-INF:BANDWIDTH=8250000,AVERAGE-BANDWIDTH=6160000,RESOLUTION=1920x1080,FRAME-RATE=23.976,CODECS=\"avc1.640028,mp4a.40.2\",VIDEO-RANGE=SDR,AUDIO=\"audio\"\n\
video/{a}/index.m3u8\n",
            d = "d".repeat(64),
            f = "f".repeat(64),
            a = "a".repeat(64),
        );
        assert_eq!(master, expected);
        assert_eq!(
            family
                .soundtrack(&"f".repeat(64))
                .expect("fre")
                .source_index,
            2
        );
        assert!(family.soundtrack(&"0".repeat(64)).is_none());
    }

    #[test]
    fn split_copy_default_changes_flags_but_not_identity() {
        let family = split_family();
        let (video, audio) = split_budgets();
        let eng = family.master_playlist(&video, &audio, 1).expect("eng");
        let fre = family.master_playlist(&video, &audio, 2).expect("fre");
        assert_ne!(eng, fre);
        let strip = |text: &str| {
            text.replace("DEFAULT=YES", "DEFAULT=_")
                .replace("DEFAULT=NO", "DEFAULT=_")
        };
        assert_eq!(strip(&eng), strip(&fre));
        assert!(eng.contains("NAME=\"English · AAC 2.0\",LANGUAGE=\"en\",DEFAULT=YES"));
        assert!(fre.contains("NAME=\"French · Francais · AAC 2.0\",LANGUAGE=\"fr\",DEFAULT=YES"));
        let other = VodSplitCopyFamily::new(
            split_video(),
            family.soundtracks().iter().rev().cloned().collect(),
            2,
        )
        .expect("other default");
        assert_eq!(family.id(), other.id());
        assert_eq!(other.default_source_index(), 2);
        let mut changed = family.soundtracks().to_vec();
        changed[0].audio.init_id = "9".repeat(64);
        assert_ne!(
            family.id(),
            VodSplitCopyFamily::new(split_video(), changed, 1)
                .expect("changed")
                .id()
        );
    }

    #[test]
    fn split_copy_family_refuses_inconsistent_soundtracks() {
        let tracks = || {
            vec![
                split_track('d', '1', 1, Some("eng"), "English"),
                split_track('f', 'e', 2, Some("fre"), "Francais"),
            ]
        };
        assert!(VodSplitCopyFamily::new(split_video(), vec![], 1).is_err());
        let mut dup_index = tracks();
        dup_index[1].source_index = 1;
        assert!(VodSplitCopyFamily::new(split_video(), dup_index, 1).is_err());
        let mut other_source = tracks();
        other_source[1].audio.source_object_version = "source-two".into();
        assert!(VodSplitCopyFamily::new(split_video(), other_source, 1).is_err());
        assert!(VodSplitCopyFamily::new(split_video(), tracks(), 9).is_err());
        let mut dup_rendition = tracks();
        dup_rendition[1].audio.rendition_id = dup_rendition[0].audio.rendition_id.clone();
        assert!(VodSplitCopyFamily::new(split_video(), dup_rendition, 1).is_err());
        let mut dup_init = tracks();
        dup_init[1].audio.init_id = dup_init[0].audio.init_id.clone();
        assert!(VodSplitCopyFamily::new(split_video(), dup_init, 1).is_ok());
        let mut video_rendition = tracks();
        video_rendition[0].audio.rendition_id = "a".repeat(64);
        assert!(VodSplitCopyFamily::new(split_video(), video_rendition, 1).is_err());
        let mut video_init = tracks();
        video_init[0].audio.init_id = "b".repeat(64);
        assert!(VodSplitCopyFamily::new(split_video(), video_init, 1).is_err());
    }

    #[test]
    fn split_copy_master_refuses_incomplete_or_wrong_budgets() {
        let family = split_family();
        let (video, audio) = split_budgets();
        assert!(family.master_playlist(&video, &audio[..1], 1).is_err());
        let mut extra = audio.clone();
        extra.push(budget(&"0".repeat(64), 100_000, None));
        assert!(family.master_playlist(&video, &extra, 1).is_err());
        let mut duplicate = audio.clone();
        duplicate[1] = duplicate[0].clone();
        assert!(family.master_playlist(&video, &duplicate, 1).is_err());
        let wrong_video = budget(&"0".repeat(64), 8_000_000, None);
        assert!(family.master_playlist(&wrong_video, &audio, 1).is_err());
        assert!(family.master_playlist(&video, &audio, 7).is_err());
        let invalid = budget(&"a".repeat(64), 0, None);
        assert!(family.master_playlist(&invalid, &audio, 1).is_err());
        let overflow = budget(&"a".repeat(64), u64::MAX, None);
        assert!(family.master_playlist(&overflow, &audio, 1).is_err());
    }

    #[test]
    fn split_copy_master_sanitizes_names_and_languages() {
        let family = VodSplitCopyFamily::new(
            split_video(),
            vec![
                split_track('d', '1', 1, Some("e\"n g\r\n-US"), "Say \"hi\"\r\nnow"),
                split_track('f', 'e', 2, Some("  "), "Plain"),
            ],
            1,
        )
        .expect("family");
        let (video, audio) = split_budgets();
        let master = family.master_playlist(&video, &audio, 1).expect("master");
        assert!(master
            .contains("NAME=\"eng-US · Say 'hi'  now · AAC 2.0\",LANGUAGE=\"eng-US\",DEFAULT=YES"));
        assert!(master.contains("NAME=\"Plain · AAC 2.0\",DEFAULT=NO"));
        assert!(!master.contains("LANGUAGE=\"\""));
        assert_eq!(master.lines().count(), 6);
    }

    #[test]
    fn split_copy_master_omits_average_when_any_budget_lacks_one() {
        let family = split_family();
        let (video, mut audio) = split_budgets();
        audio[1].average_bps = None;
        let master = family.master_playlist(&video, &audio, 1).expect("master");
        assert!(master.contains("BANDWIDTH=8250000,RESOLUTION"));
        assert!(!master.contains("AVERAGE-BANDWIDTH"));
        let (mut video, audio) = split_budgets();
        video.average_bps = None;
        let master = family.master_playlist(&video, &audio, 1).expect("master");
        assert!(!master.contains("AVERAGE-BANDWIDTH"));
    }

    #[test]
    fn split_copy_master_omits_unknown_frame_rate_and_language() {
        let mut video = split_video();
        video.frame_rate = None;
        let family =
            VodSplitCopyFamily::new(video, vec![split_track('d', '1', 1, None, "Audio")], 1)
                .expect("family");
        let (video_budget, audio) = split_budgets();
        let master = family
            .master_playlist(&video_budget, &audio[..1], 1)
            .expect("master");
        assert!(!master.contains("FRAME-RATE"));
        assert!(!master.contains("LANGUAGE"));
    }
}
