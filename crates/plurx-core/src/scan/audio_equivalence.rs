//! Whether two audio tracks of one source carry the same program: the
//! recorded equivalence fact that lets a playback decision deliver a sibling
//! track instead of re-encoding the selected one (brief 3.2, rank 2 and
//! rank 5; decision A-3BB547CF, revised by A-A30056E5).
//!
//! Language, role and duration never prove the same program: a dub, a
//! commentary mixed over the film and a descriptive track all share them.
//! What differs between those is the centre channel, where dialogue,
//! commentary and narration live, so the measurement correlates the centre
//! channels of both tracks across windows spread over the whole title and
//! requires one lag that holds everywhere.
//!
//! The record is an application graft on the probe document (`plurx_` root
//! key), like [`super::dv_levels`]: an ordinary probe republish drops it, and
//! that is right, because the track indices it names only mean anything
//! against the probe they were measured on. Every verdict also names the
//! identity (index, codec, channels, profile) of both tracks, and a verdict
//! whose identities no longer match the probe is ignored.

use serde::{Deserialize, Serialize};

use crate::domain::{AudioStream, ObjectAudio};

pub const PROBE_FIELD: &str = "plurx_audio_equivalence_v1";
// A v1 reader accepts *any* algorithm under schema 1. Keep the graft
// location stable but change the schema so it cannot act on later results.
pub const SCHEMA: u32 = 3;
/// The measurement revision; thresholds and windows below belong to it.
/// Revision 3 measures as revision 2 did and only forgives more
/// ([`BlockMisses`]), so of the revision 2 records just the pairs it could
/// judge otherwise are measured again (see [`needs_measure_sql`]).
pub const ALGORITHM: u32 = 3;

/// Sample rate the centre channels are decoded to.
pub const SAMPLE_RATE: u32 = 8_000;
/// Windows measured per pair, at [`window_starts`].
pub const WINDOWS: usize = 12;
/// Seconds per window.
pub const WINDOW_SECONDS: u32 = 30;
/// How much later, and how much earlier, than the selected track a copied
/// sibling may present the same content: the lip-sync tolerance of ATSC
/// IS-191 (EBU R37 allows 60 and 40 ms). Late sound is what distance does, so
/// it is noticed less. A larger constant lag is recorded but not deliverable.
pub const MAX_COPY_LATE_US: i64 = 45_000;
pub const MAX_COPY_EARLY_US: i64 = 15_000;

const MIN_VOICED_WINDOWS: usize = 8;
const MIN_SCORE: f64 = 0.85;
/// Worst block's residual after gain matching. A same-mix re-encode sits far
/// below this; a narration, a re-recorded line or a dub over the same
/// effects does not.
const MAX_RESIDUAL_DB: f64 = -12.0;
/// A block that misses either limit is forgiven only when the loudest
/// [`QUIET_STRETCH_MS`] of either track in it stays below this level (dBFS,
/// full scale 1.0). It is a peak rather than the block's mean, so that one
/// spoken word is not averaged away. The blocks this was measured on, a
/// faint bed that an object mix and its channel mix carry differently, peak
/// at -36.5; quiet dialogue peaks around -30 and above.
const QUIET_DB: f64 = -35.0;
const QUIET_STRETCH_MS: usize = 200;
/// At most one block in this many may be forgiven.
const BLOCKS_PER_MISS: u32 = 50;
/// With any block forgiven, the residual energy of all blocks together must
/// still be this far below the programme.
const MAX_POOLED_RESIDUAL_DB: f64 = -20.0;
/// Blocks a window is judged on, so a difference confined to a few seconds
/// is not averaged away.
const BLOCK_SECONDS: usize = 2;
/// A window shorter than this decoded incompletely: a truncated, late or
/// missing track, which counts against equivalence.
const MIN_WINDOW_SAMPLES: usize = (WINDOW_SECONDS as usize - 1) * SAMPLE_RATE as usize;
const MAX_LAG_SPREAD_US: i64 = 1_000;
/// Coarse search range: ±2 s.
const COARSE_RANGE_US: i64 = 2_000_000;
/// Envelope hop: 10 ms.
const ENVELOPE_HOP: usize = (SAMPLE_RATE / 100) as usize;
/// Fine search around the coarse peak: ± one envelope hop and a half.
const FINE_RANGE: i64 = (ENVELOPE_HOP + ENVELOPE_HOP / 2) as i64;
/// Mean-square level, full scale 1.0, below which a window is silence
/// (-45 dBFS).
const VOICED_POWER: f64 = 3.16e-5;
const MAX_REASON: usize = 256;
const MAX_PAIRS: usize = 16;

/// One track as the probe describes it when the verdict was measured.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrackIdentity {
    pub index: i64,
    pub codec: String,
    pub channels: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
}

impl TrackIdentity {
    pub fn of(stream: &AudioStream) -> Option<Self> {
        Some(Self {
            index: stream.index,
            codec: stream.codec.clone(),
            channels: stream.channels?,
            profile: stream.profile.clone(),
        })
    }

    fn matches(&self, stream: &AudioStream) -> bool {
        self.index == stream.index
            && self.codec == stream.codec
            && Some(self.channels) == stream.channels
            && self.profile == stream.profile
    }

    fn well_formed(&self) -> bool {
        self.index >= 0
            && !self.codec.is_empty()
            && self.codec.len() <= 64
            && (1..=32).contains(&self.channels)
            && self
                .profile
                .as_ref()
                .is_none_or(|profile| profile.len() <= 128)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// The same program: every voiced window correlates at one lag, but for
    /// a few quiet blocks ([`BlockMisses`]).
    Equivalent,
    /// Enough voiced windows, and at least one disagrees.
    Different,
    /// Too few windows with signal to decide (silence, not dialogue as
    /// such: level is what is gated). Terminal for this algorithm revision.
    Inconclusive,
}

/// The blocks of a pair that missed a limit, kept so that a verdict can be
/// explained, and its limits reviewed, without reading the source again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BlockMisses {
    pub missed: u32,
    /// Blocks with signal on either side, the missed ones included.
    pub blocks: u32,
    /// Level of the loudest 200 ms of either track in any missed block, in
    /// tenths of a dBFS.
    pub loudest_decibel_tenths: i32,
    /// Residual energy of all blocks together, in tenths of a dB.
    pub pooled_residual_decibel_tenths: i32,
}

/// The verdict for one pair, with the evidence behind it. Scores are
/// integers so the record compares exactly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PairVerdict {
    pub a: TrackIdentity,
    pub b: TrackIdentity,
    pub verdict: Verdict,
    /// How much later `b` presents the same content than `a`, median over
    /// voiced windows. Zero unless the windows agreed on one lag.
    pub lag_us: i64,
    /// Largest distance of a voiced window's lag from the median.
    pub lag_spread_us: i64,
    /// Lowest normalised correlation of a voiced window, ×1000.
    pub min_score_milli: i32,
    /// Highest residual energy after gain matching, in tenths of a dB.
    pub max_residual_decibel_tenths: i32,
    pub windows: u8,
    pub voiced: u8,
    /// Absent when no block missed a limit, and in records before revision 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub misses: Option<BlockMisses>,
}

impl PairVerdict {
    /// Whether this revision could judge a revision 2 pair otherwise: it was
    /// different, at one steady lag. [`needs_measure_sql`] selects the same.
    pub fn near_miss(&self) -> bool {
        self.verdict == Verdict::Different && self.lag_spread_us <= MAX_LAG_SPREAD_US
    }
}

/// The stored record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum AudioEquivalenceRecord {
    Measured {
        schema: u32,
        algorithm: u32,
        /// The decoder that produced the samples, for an operator.
        ffmpeg: String,
        pairs: Vec<PairVerdict>,
    },
    /// The pass could not read the source; it is not retried for this
    /// algorithm revision.
    Unreadable {
        schema: u32,
        algorithm: u32,
        reason: String,
    },
}

/// A deliverable equivalence for the playback decision. Ask
/// [`AudioEquivalence::copy_for`] which track may replace which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioEquivalence {
    pub a: i64,
    pub b: i64,
    pub lag_us: i64,
}

impl AudioEquivalence {
    /// The track that may be copied in place of `index`. One direction can
    /// be allowed and the other not: `b` is `lag_us` later than `a`.
    pub fn copy_for(&self, index: i64) -> Option<i64> {
        let (sibling, late_us) = if self.a == index {
            (self.b, self.lag_us)
        } else if self.b == index {
            (self.a, -self.lag_us)
        } else {
            return None;
        };
        (-MAX_COPY_EARLY_US..=MAX_COPY_LATE_US)
            .contains(&late_us)
            .then_some(sibling)
    }
}

fn bounded(mut text: String) -> String {
    text.retain(|c| !c.is_control());
    if text.len() > MAX_REASON {
        let mut end = MAX_REASON;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
    text
}

// V1 evidence remains usable until the scanner replaces it, and v2 evidence
// for good: revision 3 would judge an equivalent pair the same way.
fn known_revision(schema: u32, algorithm: u32) -> bool {
    matches!((schema, algorithm), (1, 1) | (2, 2) | (SCHEMA, ALGORITHM))
}

impl AudioEquivalenceRecord {
    pub fn measured(ffmpeg: impl Into<String>, pairs: Vec<PairVerdict>) -> Self {
        Self::Measured {
            schema: SCHEMA,
            algorithm: ALGORITHM,
            ffmpeg: bounded(ffmpeg.into()),
            pairs,
        }
    }

    pub fn unreadable(reason: impl Into<String>) -> Self {
        Self::Unreadable {
            schema: SCHEMA,
            algorithm: ALGORITHM,
            reason: bounded(reason.into()),
        }
    }

    /// The pairs an earlier measurement of this probe already judged by
    /// revision 2 rules. A pass over the source again keeps them where it
    /// has nothing better: revision 3 answers every pair but a
    /// [`PairVerdict::near_miss`] the same way.
    pub fn revision_two_pairs(document: Option<&str>) -> Vec<PairVerdict> {
        match document.and_then(Self::from_probe_json) {
            Some(Self::Measured {
                algorithm: 2,
                pairs,
                ..
            }) => pairs,
            _ => Vec::new(),
        }
    }

    /// The record of a pass that gave up: what was known before, or that the
    /// source could not be read.
    pub fn given_up(
        ffmpeg: impl Into<String>,
        known: Vec<PairVerdict>,
        reason: impl Into<String>,
    ) -> Self {
        if known.is_empty() {
            Self::unreadable(reason)
        } else {
            Self::measured(ffmpeg, known)
        }
    }

    /// Whether the record is one the pass could have written. A record that
    /// is not is treated as absent, never as evidence.
    fn well_formed(&self) -> bool {
        match self {
            Self::Measured {
                schema,
                algorithm,
                ffmpeg,
                pairs,
            } => {
                known_revision(*schema, *algorithm)
                    && ffmpeg.len() <= MAX_REASON
                    && pairs.len() <= MAX_PAIRS
                    && pairs.iter().all(|pair| {
                        pair.a.well_formed()
                            && pair.b.well_formed()
                            && pair.a.index != pair.b.index
                            && usize::from(pair.windows) <= WINDOWS
                            && pair.voiced <= pair.windows
                            && pair.lag_spread_us >= 0
                            && pair
                                .misses
                                .is_none_or(|misses| misses.missed <= misses.blocks)
                            && (pair.verdict != Verdict::Equivalent
                                || (usize::from(pair.voiced) >= MIN_VOICED_WINDOWS
                                    && pair.lag_us.abs() <= COARSE_RANGE_US))
                    })
            }
            Self::Unreadable {
                schema,
                algorithm,
                reason,
            } => known_revision(*schema, *algorithm) && reason.len() <= MAX_REASON,
        }
    }

    pub fn from_probe_json(document: &str) -> Option<Self> {
        let document: serde_json::Value = serde_json::from_str(document).ok()?;
        Self::from_probe_value(&document)
    }

    pub fn from_probe_value(document: &serde_json::Value) -> Option<Self> {
        let record: Self = serde_json::from_value(document.get(PROBE_FIELD)?.clone()).ok()?;
        record.well_formed().then_some(record)
    }
}

/// The equivalences a playback decision may act on: equivalent verdicts
/// whose tracks still match the probe exactly and whose lag a copy can
/// carry in at least one direction. Absent, malformed or stale records prove nothing.
pub fn deliverable_equivalences(
    document: Option<&str>,
    streams: &[AudioStream],
) -> Vec<AudioEquivalence> {
    deliverable(
        document.and_then(AudioEquivalenceRecord::from_probe_json),
        streams,
    )
}

/// [`deliverable_equivalences`] from the graft alone, as a store projects it
/// next to the file's audio streams (`json_extract` of [`PROBE_FIELD`]).
pub fn deliverable_from_graft(
    graft: Option<&str>,
    streams: &[AudioStream],
) -> Vec<AudioEquivalence> {
    let record = graft
        .and_then(|graft| serde_json::from_str::<AudioEquivalenceRecord>(graft).ok())
        .filter(AudioEquivalenceRecord::well_formed);
    deliverable(record, streams)
}

fn deliverable(
    record: Option<AudioEquivalenceRecord>,
    streams: &[AudioStream],
) -> Vec<AudioEquivalence> {
    let Some(AudioEquivalenceRecord::Measured { pairs, .. }) = record else {
        return Vec::new();
    };
    let current = |identity: &TrackIdentity| {
        streams
            .iter()
            .find(|stream| stream.index == identity.index)
            .is_some_and(|stream| identity.matches(stream))
    };
    pairs
        .iter()
        .filter(|pair| {
            pair.verdict == Verdict::Equivalent
                && pair.lag_us.abs() <= MAX_COPY_LATE_US
                && current(&pair.a)
                && current(&pair.b)
        })
        .map(|pair| AudioEquivalence {
            a: pair.a.index,
            b: pair.b.index,
            lag_us: pair.lag_us,
        })
        .collect()
}

/// Whether the decoder will find a front centre to measure. A named layout
/// must carry one; with no layout, FFmpeg assumes 5.1 or 7.1 for six or
/// eight channels, and both do.
fn has_centre(stream: &AudioStream) -> bool {
    const WITH_CENTRE: [&str; 15] = [
        "5.1",
        "5.1(side)",
        "6.1",
        "6.1(back)",
        "7.1",
        "7.1(wide)",
        "7.1(wide-side)",
        "7.1(top)",
        "5.1.2",
        "5.1.4",
        "7.1.2",
        "7.1.4",
        "hexagonal",
        "octagonal",
        "6.0",
    ];
    let Some(channels) = stream.channels.filter(|channels| *channels >= 6) else {
        return false;
    };
    match stream.channel_layout.as_deref().map(str::trim) {
        Some(layout) if !layout.is_empty() => {
            WITH_CENTRE.contains(&layout) || layout.split('+').any(|channel| channel == "FC")
        }
        _ => matches!(channels, 6 | 8),
    }
}

/// A title that names another programme over the film. Dispositions are
/// often missing in remuxes; the title only ever removes a candidate.
fn titled_as_another_programme(stream: &AudioStream) -> bool {
    let Some(title) = stream.title.as_deref() else {
        return false;
    };
    let title = title.to_ascii_lowercase();
    [
        "comment",
        "descri",
        "narrat",
        "visually impaired",
        "audio desc",
    ]
    .iter()
    .any(|word| title.contains(word))
        || title
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word == "ad" || word == "dvs")
}

fn carries_objects(stream: &AudioStream) -> bool {
    stream
        .object_audio()
        .is_some_and(|objects| objects != ObjectAudio::None)
}

/// The pairs worth measuring, as (lower index, higher index): two tracks in
/// different codecs, the same stated language, neither commentary nor
/// description, both with a centre channel, at least one carrying object
/// audio. Two tracks in one codec are never each other's better delivery.
pub fn candidate_pairs(streams: &[AudioStream]) -> Vec<(i64, i64)> {
    let eligible = |stream: &&AudioStream| {
        !stream.commentary
            && !stream.descriptions
            && !titled_as_another_programme(stream)
            && has_centre(stream)
            && stream
                .language
                .as_deref()
                .is_some_and(|language| !language.trim().is_empty())
    };
    let mut pairs = Vec::new();
    let streams: Vec<&AudioStream> = streams.iter().filter(eligible).collect();
    for (at, a) in streams.iter().enumerate() {
        for b in &streams[at + 1..] {
            let same_language = a
                .language
                .as_deref()
                .zip(b.language.as_deref())
                .is_some_and(|(a, b)| a.trim().eq_ignore_ascii_case(b.trim()));
            if same_language
                && a.codec != b.codec
                && (carries_objects(a) || carries_objects(b))
                && pairs.len() < MAX_PAIRS
            {
                pairs.push((a.index.min(b.index), a.index.max(b.index)));
            }
        }
    }
    pairs
}

/// Window start times, in seconds, for a title of `duration_seconds`: spread
/// evenly from 3% to 97% of the title, the first and last included. `None`
/// when the title is too short to hold them apart.
pub fn window_starts(duration_seconds: f64) -> Option<Vec<f64>> {
    let window = f64::from(WINDOW_SECONDS);
    let first = duration_seconds * 0.03;
    let last = duration_seconds * 0.97 - window;
    if !duration_seconds.is_finite() || last - first < window * (WINDOWS as f64 - 1.0) {
        return None;
    }
    let step = (last - first) / (WINDOWS as f64 - 1.0);
    Some((0..WINDOWS).map(|at| first + step * at as f64).collect())
}

/// One measured window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowMeasure {
    pub voiced: bool,
    /// Positive when `b` presents the content later than `a`.
    pub lag_us: i64,
    /// Worst block, forgiven or not.
    pub score: f64,
    pub residual_db: f64,
    pub blocks: BlockTally,
}

/// What [`judge`] needs to know about a window's blocks beyond the worst.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlockTally {
    pub active: u32,
    pub missed: u32,
    /// Mean square of the loudest [`QUIET_STRETCH_MS`] of either track in
    /// any missed block.
    pub loudest_miss: f64,
    pub energy: f64,
    pub residual_energy: f64,
}

impl BlockTally {
    const EMPTY: Self = Self {
        active: 0,
        missed: 0,
        loudest_miss: 0.0,
        energy: 0.0,
        residual_energy: 0.0,
    };
    /// A window that disagrees as a whole: one miss at full scale, which
    /// nothing forgives.
    const DISAGREES: Self = Self {
        active: 1,
        missed: 1,
        loudest_miss: 1.0,
        energy: 1.0,
        residual_energy: 1.0,
    };

    fn add(self, other: Self) -> Self {
        Self {
            active: self.active + other.active,
            missed: self.missed + other.missed,
            loudest_miss: self.loudest_miss.max(other.loudest_miss),
            energy: self.energy + other.energy,
            residual_energy: self.residual_energy + other.residual_energy,
        }
    }

    fn loudest_miss_db(&self) -> f64 {
        10.0 * (self.loudest_miss + 1e-12).log10()
    }

    fn pooled_residual_db(&self) -> f64 {
        10.0 * ((self.residual_energy + 1e-12) / (self.energy + 1e-12)).log10()
    }

    /// Whether the missed blocks are few, quiet and immaterial. A spoken line
    /// that differs is louder; a narration is louder and longer.
    fn forgivable(&self) -> bool {
        self.missed * BLOCKS_PER_MISS <= self.active
            && self.loudest_miss_db() <= QUIET_DB
            && self.pooled_residual_db() <= MAX_POOLED_RESIDUAL_DB
    }
}

fn mean_square(samples: &[f32]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    samples
        .iter()
        .map(|&s| f64::from(s) * f64::from(s))
        .sum::<f64>()
        / samples.len() as f64
}

fn log_envelope(samples: &[f32]) -> Vec<f64> {
    samples
        .chunks_exact(ENVELOPE_HOP)
        .map(|hop| (mean_square(hop) + 1e-10).log10())
        .collect()
}

/// Normalised cross-correlation of `a[i]` with `b[i + lag]` over the overlap.
fn ncc(a: &[f64], b: &[f64], lag: i64) -> f64 {
    let (start_a, start_b) = if lag >= 0 {
        (0, lag as usize)
    } else {
        ((-lag) as usize, 0)
    };
    if start_a >= a.len() || start_b >= b.len() {
        return 0.0;
    }
    let length = (a.len() - start_a).min(b.len() - start_b);
    if length < 2 {
        return 0.0;
    }
    let a = &a[start_a..start_a + length];
    let b = &b[start_b..start_b + length];
    let mean_a = a.iter().sum::<f64>() / length as f64;
    let mean_b = b.iter().sum::<f64>() / length as f64;
    let (mut cross, mut energy_a, mut energy_b) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (x - mean_a, y - mean_b);
        cross += x * y;
        energy_a += x * x;
        energy_b += y * y;
    }
    if energy_a <= 0.0 || energy_b <= 0.0 {
        return 0.0;
    }
    cross / (energy_a * energy_b).sqrt()
}

// Evaluate b[i + fraction] with one fixed delay for the entire window.
// At 8 kHz, rounding even 0.3 samples can dominate a lossy re-encode's
// residual. A Lanczos window limits ringing and normalization preserves DC.
// Use only complete kernels so padding cannot create apparent agreement.
const RADIUS: usize = 31;

fn fractional_delay(samples: &[f64], fraction: f64) -> Vec<f64> {
    fn sinc(x: f64) -> f64 {
        let phase = std::f64::consts::PI * x;
        if phase == 0.0 {
            1.0
        } else {
            phase.sin() / phase
        }
    }
    let mut taps = [0.0; 2 * RADIUS + 1];
    for (i, tap) in taps.iter_mut().enumerate() {
        let x = i as f64 - RADIUS as f64 - fraction;
        *tap = sinc(x) * sinc(x / (RADIUS + 1) as f64);
    }
    let total = taps.iter().sum::<f64>();
    for tap in &mut taps {
        *tap /= total;
    }
    samples
        .windows(taps.len())
        .map(|window| window.iter().zip(&taps).map(|(s, t)| s * t).sum())
        .collect()
}

/// Measure one window of two centre channels decoded from the same seek,
/// both mono at [`SAMPLE_RATE`].
///
/// The lag is found over the whole window; agreement is judged on
/// [`BLOCK_SECONDS`] blocks at that lag, and the window reports its worst
/// block. A block where either side has signal counts, so a track silent
/// where the other speaks disagrees. A window that decoded short (a
/// truncated, late or missing track) or holds a non-finite sample disagrees
/// too; only a window where both sides are silent throughout is no evidence.
pub fn measure_window(a: &[f32], b: &[f32]) -> WindowMeasure {
    let disagree = WindowMeasure {
        voiced: true,
        lag_us: 0,
        score: 0.0,
        residual_db: 0.0,
        blocks: BlockTally::DISAGREES,
    };
    let silent = WindowMeasure {
        voiced: false,
        blocks: BlockTally::EMPTY,
        ..disagree
    };
    if a.len() < MIN_WINDOW_SAMPLES
        || b.len() < MIN_WINDOW_SAMPLES
        || !a.iter().chain(b).all(|sample| sample.is_finite())
    {
        return disagree;
    }
    let length = a.len().min(b.len());
    let (a, b) = (&a[..length], &b[..length]);
    if mean_square(a) < VOICED_POWER && mean_square(b) < VOICED_POWER {
        return silent;
    }
    // Coarse: log-energy envelopes, 10 ms hops, ±2 s.
    let (envelope_a, envelope_b) = (log_envelope(a), log_envelope(b));
    let hop_us = 1_000_000 / (SAMPLE_RATE as i64) * ENVELOPE_HOP as i64;
    let range = COARSE_RANGE_US / hop_us;
    let coarse = (-range..=range)
        .map(|lag| (lag, ncc(&envelope_a, &envelope_b, lag)))
        .fold(
            (0, f64::MIN),
            |best, next| if next.1 > best.1 { next } else { best },
        )
        .0
        * ENVELOPE_HOP as i64;
    // Fine: waveform correlation around the coarse peak, then a parabola
    // through the best sample and its neighbours.
    let a64: Vec<f64> = a.iter().map(|&s| f64::from(s)).collect();
    let b64: Vec<f64> = b.iter().map(|&s| f64::from(s)).collect();
    let scores: Vec<(i64, f64)> = (coarse - FINE_RANGE..=coarse + FINE_RANGE)
        .map(|lag| (lag, ncc(&a64, &b64, lag)))
        .collect();
    let best = scores
        .iter()
        .enumerate()
        .max_by(|x, y| x.1 .1.total_cmp(&y.1 .1))
        .map(|(at, _)| at)
        .unwrap_or(0);
    let (lag, peak) = scores[best];
    let offset = if best > 0 && best + 1 < scores.len() {
        let (left, right) = (scores[best - 1].1, scores[best + 1].1);
        let curve = left - 2.0 * peak + right;
        if curve < 0.0 {
            0.5 * (left - right) / curve
        } else {
            0.0
        }
    } else {
        0.0
    };
    let lag_us = ((lag as f64 + offset) * 1_000_000.0 / f64::from(SAMPLE_RATE)).round() as i64;
    // Use the same fractional estimate for correlation and residual.
    // Never re-fit individual blocks: that could hide a changed edit.
    let (start_a, start_b) = if lag >= 0 {
        (0, lag as usize)
    } else {
        ((-lag) as usize, 0)
    };
    let overlap = (length - start_a).min(length - start_b);
    let (x, y) = (
        &a64[start_a..start_a + overlap],
        &b64[start_b..start_b + overlap],
    );
    let shifted;
    let (x, y) = if offset.abs() * 1_000_000.0 < 0.5 * f64::from(SAMPLE_RATE) {
        // No fractional component at the stored microsecond precision.
        (x, y)
    } else {
        shifted = fractional_delay(y, offset);
        (&x[RADIUS..overlap - RADIUS], shifted.as_slice())
    };
    let block = BLOCK_SECONDS * SAMPLE_RATE as usize;
    let (mut score, mut residual_db) = (f64::INFINITY, f64::NEG_INFINITY);
    let mut blocks = BlockTally::EMPTY;
    // Cover the tail even when alignment leaves a partial block. Anchor
    // the last complete block at the end instead of discarding up to 2 s.
    for at in (0..x.len()).step_by(block) {
        let start = at.min(x.len() - block);
        let (x, y) = (&x[start..start + block], &y[start..start + block]);
        let level = |v: &[f64]| v.iter().map(|s| s * s).sum::<f64>() / v.len() as f64;
        if level(x) < VOICED_POWER && level(y) < VOICED_POWER {
            continue;
        }
        let cross: f64 = x.iter().zip(y).map(|(x, y)| x * y).sum();
        let energy_a: f64 = x.iter().map(|x| x * x).sum();
        let energy_b: f64 = y.iter().map(|y| y * y).sum();
        let gain = if energy_b > 0.0 {
            cross / energy_b
        } else {
            0.0
        };
        let residual: f64 = x.iter().zip(y).map(|(x, y)| (x - gain * y).powi(2)).sum();
        let block_score = ncc(x, y, 0);
        let block_residual_db = 10.0 * ((residual + 1e-12) / (energy_a + 1e-12)).log10();
        score = score.min(block_score);
        residual_db = residual_db.max(block_residual_db);
        let missed = !within_limits(block_score, block_residual_db);
        blocks = blocks.add(BlockTally {
            active: 1,
            missed: u32::from(missed),
            loudest_miss: if missed {
                let stretch = QUIET_STRETCH_MS * SAMPLE_RATE as usize / 1000;
                x.chunks_exact(stretch)
                    .chain(y.chunks_exact(stretch))
                    .map(level)
                    .fold(0.0, f64::max)
            } else {
                0.0
            },
            energy: energy_a,
            residual_energy: residual,
        });
    }
    if blocks.active == 0 {
        return silent;
    }
    if !score.is_finite() || !residual_db.is_finite() {
        return disagree;
    }
    WindowMeasure {
        voiced: true,
        lag_us,
        score,
        residual_db,
        blocks,
    }
}

fn within_limits(score: f64, residual_db: f64) -> bool {
    score >= MIN_SCORE && residual_db <= MAX_RESIDUAL_DB
}

/// The verdict for one pair from its windows.
pub fn judge(a: TrackIdentity, b: TrackIdentity, windows: &[WindowMeasure]) -> PairVerdict {
    let voiced: Vec<&WindowMeasure> = windows.iter().filter(|window| window.voiced).collect();
    // `measure_window` never reports a non-finite voiced window; one that is
    // fails here rather than being skipped by `min`/`max`.
    let finite = voiced
        .iter()
        .all(|window| window.score.is_finite() && window.residual_db.is_finite());
    let mut lags: Vec<i64> = voiced.iter().map(|window| window.lag_us).collect();
    lags.sort_unstable();
    let median = lags.get(lags.len() / 2).copied().unwrap_or(0);
    let spread = lags
        .iter()
        .map(|lag| (lag - median).abs())
        .max()
        .unwrap_or(0);
    let min_score = voiced
        .iter()
        .map(|window| window.score)
        .fold(f64::INFINITY, f64::min);
    let max_residual = voiced
        .iter()
        .map(|window| window.residual_db)
        .fold(f64::NEG_INFINITY, f64::max);
    let blocks = voiced
        .iter()
        .fold(BlockTally::EMPTY, |sum, window| sum.add(window.blocks));
    let agrees =
        within_limits(min_score, max_residual) || (blocks.missed > 0 && blocks.forgivable());
    let verdict = if voiced.len() < MIN_VOICED_WINDOWS {
        Verdict::Inconclusive
    } else if finite && agrees && spread <= MAX_LAG_SPREAD_US {
        Verdict::Equivalent
    } else {
        Verdict::Different
    };
    let finite = |value: f64, scale: f64| {
        if value.is_finite() {
            (value * scale).round() as i32
        } else {
            0
        }
    };
    PairVerdict {
        a,
        b,
        verdict,
        lag_us: if verdict == Verdict::Equivalent {
            median
        } else {
            0
        },
        lag_spread_us: spread,
        min_score_milli: finite(min_score, 1000.0),
        max_residual_decibel_tenths: finite(max_residual, 10.0),
        windows: windows.len().min(WINDOWS) as u8,
        voiced: voiced.len().min(WINDOWS) as u8,
        misses: (blocks.missed > 0).then(|| BlockMisses {
            missed: blocks.missed,
            blocks: blocks.active,
            loudest_decibel_tenths: finite(blocks.loudest_miss_db(), 10.0),
            pooled_residual_decibel_tenths: finite(blocks.pooled_residual_db(), 10.0),
        }),
    }
}

/// The graft as a store selects it next to a file's columns: the record's
/// JSON text, or NULL. `instr` first, so a listing of files that were never
/// measured does not parse their probe documents.
macro_rules! file_graft_projection {
    () => {
        "CASE WHEN instr(probe_json,'plurx_audio_equivalence_v1')>0 \
         THEN json_extract(probe_json,'$.plurx_audio_equivalence_v1') END AS audio_equivalence"
    };
}
pub(crate) use file_graft_projection;

/// The equivalence job's dedupe key for one source revision, naming the
/// [`ALGORITHM`] it measures with.
pub fn job_key(file_id: i64, size: i64, mtime: i64) -> String {
    format!("audio-equivalence-v1:{file_id}:{size}:{mtime}:algorithm{ALGORITHM}")
}

/// An SQLite predicate over a probe-document expression `$probe` and an
/// audio-streams expression `$streams`: the pass should measure this source.
/// True for a source with at least two audio tracks, one of them object
/// audio by its probed profile, and no record from the current
/// [`ALGORITHM`]. Revision 2 counts as current unless it found a pair
/// different at one steady lag: only there can revision 3 judge otherwise,
/// and reading every other source again would prove nothing. The pass itself decides the exact pairs and records a
/// source with none as measured with no pairs, so the predicate never
/// selects it again. The literals are pinned to [`ALGORITHM`] and
/// [`MAX_LAG_SPREAD_US`] by a test.
macro_rules! needs_measure_sql {
    ($probe:literal, $streams:literal) => {
        concat!(
            "(CASE WHEN json_valid(",
            $streams,
            ") THEN json_array_length(",
            $streams,
            ") ELSE 0 END >= 2 AND (",
            $streams,
            " LIKE '%Atmos%' OR ",
            $streams,
            " LIKE '%DTS:X%') AND (json_type(",
            $probe,
            ",'$.plurx_audio_equivalence_v1') IS NULL OR ",
            "COALESCE(json_extract(",
            $probe,
            ",'$.plurx_audio_equivalence_v1.algorithm'),0) < 2 OR (",
            "json_extract(",
            $probe,
            ",'$.plurx_audio_equivalence_v1.algorithm') = 2 AND EXISTS(",
            "SELECT 1 FROM json_each(",
            $probe,
            ",'$.plurx_audio_equivalence_v1.pairs') measured ",
            "WHERE json_extract(measured.value,'$.verdict')='different' ",
            "AND json_extract(measured.value,'$.lag_spread_us')<=1000))))"
        )
    };
}
pub(crate) use needs_measure_sql;

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(index: i64, codec: &str, channels: i64, profile: Option<&str>) -> AudioStream {
        let mut stream: AudioStream = serde_json::from_value(serde_json::json!({
            "index": index, "codec": codec, "channels": channels,
            "language": "eng", "title": null, "default": index == 0
        }))
        .expect("stream");
        stream.profile = profile.map(str::to_owned);
        stream
    }

    fn wild_robot() -> Vec<AudioStream> {
        vec![
            stream(0, "truehd", 8, Some("Dolby TrueHD + Dolby Atmos")),
            stream(1, "eac3", 6, Some("Dolby Digital Plus + Dolby Atmos")),
            stream(2, "ac3", 6, None),
        ]
    }

    #[test]
    fn candidates_pair_object_audio_with_a_same_language_track_in_another_codec() {
        let mut streams = wild_robot();
        assert_eq!(candidate_pairs(&streams), vec![(0, 1), (0, 2), (1, 2)]);
        streams[2].commentary = true;
        streams.push({
            let mut dub = stream(3, "eac3", 6, Some("Dolby Digital Plus + Dolby Atmos"));
            dub.language = Some("fre".into());
            dub
        });
        streams.push(stream(4, "aac", 2, None));
        assert_eq!(
            candidate_pairs(&streams),
            vec![(0, 1)],
            "no commentary, dub or stereo"
        );
        // Without object audio there is nothing a sibling could add.
        let plain = vec![
            stream(0, "truehd", 8, Some("Dolby TrueHD")),
            stream(1, "ac3", 6, None),
        ];
        assert!(candidate_pairs(&plain).is_empty());
    }

    /// Deterministic "dialogue": a noise carrier under a syllable envelope.
    fn programme(seconds: usize, seed: u64) -> Vec<f32> {
        let mut state = seed;
        (0..seconds * SAMPLE_RATE as usize)
            .map(|at| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let noise = ((state >> 33) as f64 / f64::from(1u32 << 31)) - 1.0;
                let t = at as f64 / f64::from(SAMPLE_RATE);
                let syllable = (0.5 + 0.5 * (t * 2.0 * std::f64::consts::PI * 3.1).sin()).powi(2)
                    * (0.5 + 0.5 * (t * 2.0 * std::f64::consts::PI * 0.37 + seed as f64).sin());
                (0.3 * noise * syllable) as f32
            })
            .collect()
    }

    fn delayed(samples: &[f32], by: usize, gain: f32) -> Vec<f32> {
        let mut out = vec![0.0; by];
        out.extend(samples.iter().map(|s| s * gain));
        out.truncate(samples.len());
        out
    }

    fn identities() -> (TrackIdentity, TrackIdentity) {
        let streams = wild_robot();
        (
            TrackIdentity::of(&streams[0]).expect("a"),
            TrackIdentity::of(&streams[1]).expect("b"),
        )
    }

    #[test]
    fn fractional_delay_preserves_a_match_but_not_a_changed_line() {
        // Generate both tracks analytically, independently of the interpolator.
        let test_waveform = |delay: f64| -> Vec<f32> {
            (0..WINDOW_SECONDS as usize * SAMPLE_RATE as usize)
                .map(|i| {
                    let t = (i as f64 - delay) / f64::from(SAMPLE_RATE);
                    let phase = std::f64::consts::TAU * t;
                    let envelope = 0.25 + 0.2 * (phase * (1.3 + 0.05 * t)).sin();
                    (envelope
                        * ((phase * (300.0 + 21.0 * t)).sin()
                            + (phase * (1500.0 + 17.0 * t)).cos())) as f32
                })
                .collect()
        };
        let film = test_waveform(0.0);
        for delay in [-36.49, 36.32, 36.0] {
            let mut other = test_waveform(delay);
            let window = measure_window(&film, &other);
            assert!(
                (window.lag_us as f64 - delay * 125.0).abs() < 12.0,
                "{window:?}"
            );
            let (a, b) = identities();
            assert_eq!(
                judge(a, b, &[window; WINDOWS]).verdict,
                Verdict::Equivalent,
                "{window:?}"
            );
            // A mismatch confined to the last second must still count.
            let last = other.len() - SAMPLE_RATE as usize;
            // Reverse just the last line, preserving its power exactly.
            other[last..].reverse();
            let mut windows = [window; WINDOWS];
            windows[WINDOWS - 1] = measure_window(&film, &other);
            let (a, b) = identities();
            assert_eq!(judge(a, b, &windows).verdict, Verdict::Different);

            other[last..].fill(0.0);
            let edited = measure_window(&film, &other);
            assert!(
                edited.voiced && edited.residual_db > MAX_RESIDUAL_DB,
                "{edited:?}"
            );
        }
    }

    #[test]
    fn only_the_known_revisions_are_read_and_the_first_is_measured_again() {
        let db = rusqlite::Connection::open_in_memory().expect("SQLite");
        let query = format!("SELECT {}", needs_measure_sql!("?1", "?2"));
        let tracks = serde_json::to_string(&wild_robot()).expect("tracks");
        let mut record = AudioEquivalenceRecord::measured("test", vec![]);
        for (schema, algorithm, expected) in [
            (1, 1, true),
            (1, 2, false),
            (2, 1, false),
            (2, 2, true),
            (2, 3, false),
            (3, 3, true),
            (3, 4, false),
        ] {
            if let AudioEquivalenceRecord::Measured {
                schema: s,
                algorithm: a,
                ..
            } = &mut record
            {
                *s = schema;
                *a = algorithm;
            }
            assert_eq!(record.well_formed(), expected);
            let doc = serde_json::json!({ PROBE_FIELD: &record }).to_string();
            let needs: bool = db
                .query_row(&query, [&doc, &tracks], |row| row.get(0))
                .expect("selection");
            assert_eq!(needs, algorithm < 2);
        }
    }

    /// Revision 3 forgives only quiet blocks at one steady lag, so nothing
    /// else a revision 2 record says is worth another read of the source.
    #[test]
    fn a_revision_two_record_is_measured_again_only_for_a_near_miss() {
        let db = rusqlite::Connection::open_in_memory().expect("SQLite");
        let query = format!("SELECT {}", needs_measure_sql!("?1", "?2"));
        let tracks = serde_json::to_string(&wild_robot()).expect("tracks");
        // The Wild Robot's stored pair, as revision 2 wrote it.
        let pair = |verdict: &str, spread: i64| {
            serde_json::json!({
                "a": {"index": 0, "codec": "truehd", "channels": 8,
                      "profile": "Dolby TrueHD + Dolby Atmos"},
                "b": {"index": 1, "codec": "eac3", "channels": 6,
                      "profile": "Dolby Digital Plus + Dolby Atmos"},
                "verdict": verdict, "lag_us": 0, "lag_spread_us": spread,
                "min_score_milli": 572, "max_residual_decibel_tenths": -17,
                "windows": 12, "voiced": 12,
            })
        };
        for (algorithm, pairs, expected) in [
            (2, vec![], false),
            (2, vec![pair("equivalent", 163)], false),
            (2, vec![pair("inconclusive", 163)], false),
            (2, vec![pair("different", 163)], true),
            (2, vec![pair("different", MAX_LAG_SPREAD_US)], true),
            (2, vec![pair("different", MAX_LAG_SPREAD_US + 1)], false),
            (2, vec![pair("equivalent", 9), pair("different", 163)], true),
            (3, vec![pair("different", 163)], false),
        ] {
            let doc = serde_json::json!({ PROBE_FIELD: {
                "outcome": "measured", "schema": algorithm, "algorithm": algorithm,
                "ffmpeg": "ffmpeg 9.1", "pairs": pairs,
            }})
            .to_string();
            assert!(AudioEquivalenceRecord::from_probe_json(&doc).is_some());
            let needs: bool = db
                .query_row(&query, [&doc, &tracks], |row| row.get(0))
                .expect("selection");
            assert_eq!(needs, expected, "{doc}");
        }
    }

    /// The Wild Robot: a TrueHD track and its E-AC-3 that agree everywhere
    /// but in two faint blocks of 164. The same blocks at speech level, one
    /// word in them, or a longer passage make another programme.
    #[test]
    fn a_few_quiet_blocks_that_differ_do_not_make_another_programme() {
        let rate = SAMPLE_RATE as usize;
        let film = programme(WINDOW_SECONDS as usize, 7);
        let other = programme(WINDOW_SECONDS as usize, 31);
        let plain = measure_window(&film, &film);
        // `count` whole blocks of the window at `gain`, with other content.
        let edit = |count: usize, gain: f32| {
            let (mut a, mut b) = (film.clone(), film.clone());
            for at in rate * 4..rate * (4 + BLOCK_SECONDS * count) {
                a[at] = film[at] * gain;
                b[at] = other[at] * gain;
            }
            (a, b)
        };
        let verdict = |(a, b): (Vec<f32>, Vec<f32>)| {
            let mut windows = [plain; WINDOWS];
            windows[0] = measure_window(&a, &b);
            let (a, b) = identities();
            judge(a, b, &windows)
        };
        let faint = verdict(edit(2, 0.13));
        let misses = faint.misses.expect("two misses");
        assert_eq!(misses.missed, 2, "{faint:?}");
        assert!(misses.blocks > 150, "{faint:?}");
        assert!(faint.min_score_milli < 850, "the worst block is still told");
        assert_eq!(faint.verdict, Verdict::Equivalent, "{faint:?}");
        assert_eq!(verdict(edit(2, 1.0)).verdict, Verdict::Different);
        let longer = verdict(edit(5, 0.13));
        assert_eq!(longer.misses.expect("misses").missed, 5, "{longer:?}");
        assert_eq!(longer.verdict, Verdict::Different);
        // One half-second word at -30 dBFS in one track. Its block averages
        // no more than -36, which is why the loudest stretch is what counts.
        let (a, mut b) = edit(1, 0.0);
        for (at, sample) in b[rate * 4..rate * 4 + rate / 2].iter_mut().enumerate() {
            *sample = 0.0447 * ((at as f32) * 0.9).sin();
        }
        let word = verdict((a, b));
        let misses = word.misses.expect("one miss");
        assert_eq!(misses.missed, 1, "{word:?}");
        assert!((-310..=-290).contains(&misses.loudest_decibel_tenths));
        assert_eq!(word.verdict, Verdict::Different, "{word:?}");
        // A window that did not decode is never forgiven.
        assert_eq!(
            verdict((film.clone(), Vec::new())).verdict,
            Verdict::Different
        );
    }

    #[test]
    fn missed_blocks_are_forgiven_up_to_each_limit_and_no_further() {
        let power = |db: f64| 10f64.powf(db / 10.0);
        let tally = |missed: u32, active: u32, loudest: f64, pooled: f64| BlockTally {
            active,
            missed,
            loudest_miss: power(loudest),
            energy: 1.0,
            residual_energy: power(pooled),
        };
        assert!(tally(3, 150, -35.1, -20.1).forgivable());
        assert!(!tally(4, 199, -35.1, -20.1).forgivable(), "too many");
        assert!(!tally(1, 49, -35.1, -20.1).forgivable(), "too many of few");
        assert!(!tally(3, 150, -34.9, -20.1).forgivable(), "too loud");
        assert!(!tally(3, 150, -35.1, -19.9).forgivable(), "too much in all");
    }

    #[test]
    fn a_pass_that_gives_up_keeps_what_revision_two_knew() {
        let (a, b) = identities();
        let window = WindowMeasure {
            voiced: true,
            lag_us: 5_000,
            score: 0.99,
            residual_db: -20.0,
            blocks: BlockTally::EMPTY,
        };
        let known = vec![judge(a, b, &[window; WINDOWS])];
        let mut record = AudioEquivalenceRecord::measured("ffmpeg 9.1", known.clone());
        let document = |record: &AudioEquivalenceRecord| {
            serde_json::json!({ PROBE_FIELD: record }).to_string()
        };
        assert!(
            AudioEquivalenceRecord::revision_two_pairs(Some(&document(&record))).is_empty(),
            "a current record is not measured again"
        );
        if let AudioEquivalenceRecord::Measured {
            schema, algorithm, ..
        } = &mut record
        {
            (*schema, *algorithm) = (2, 2);
        }
        let kept = AudioEquivalenceRecord::revision_two_pairs(Some(&document(&record)));
        assert_eq!(kept, known);
        let given_up = AudioEquivalenceRecord::given_up("ffmpeg 9.2", kept, "no decoder");
        assert_eq!(
            deliverable_equivalences(Some(&document(&given_up)), &wild_robot()).len(),
            1,
            "the proof outlives a failed second reading"
        );
        assert!(matches!(
            AudioEquivalenceRecord::given_up("ffmpeg 9.2", Vec::new(), "no decoder"),
            AudioEquivalenceRecord::Unreadable { .. }
        ));
    }

    #[test]
    fn the_same_centre_channel_is_equivalent_at_its_lag_and_a_dub_is_not() {
        let seconds = WINDOW_SECONDS as usize;
        let film = programme(seconds, 7);
        // The same programme, re-encoded: quieter and a little noisy, 2 ms late.
        let mut copy = delayed(&film, 16, 0.8);
        for (at, sample) in copy.iter_mut().enumerate() {
            *sample += 0.002 * ((at as f32) * 0.7).sin();
        }
        let window = measure_window(&film, &copy);
        assert!(window.voiced);
        assert!(window.score > 0.95, "{window:?}");
        assert!((window.lag_us - 2_000).abs() <= 125, "{window:?}");
        assert!(window.residual_db < -20.0, "{window:?}");

        let (a, b) = identities();
        let same = judge(a.clone(), b.clone(), &[window; WINDOWS]);
        assert_eq!(same.verdict, Verdict::Equivalent);
        assert!((same.lag_us - 2_000).abs() <= 125);

        // Another dialogue track over the same timing: different.
        let dub = programme(seconds, 99);
        let other = measure_window(&film, &dub);
        assert!(other.voiced && other.score < MIN_SCORE, "{other:?}");
        let mut windows = [window; WINDOWS];
        windows[5] = other;
        assert_eq!(
            judge(a.clone(), b.clone(), &windows).verdict,
            Verdict::Different
        );

        // Mostly silence: not enough to decide either way.
        let quiet = measure_window(&vec![0.0; film.len()], &vec![0.0; film.len()]);
        assert!(!quiet.voiced);
        let mut windows = [quiet; WINDOWS];
        windows[..MIN_VOICED_WINDOWS - 1].fill(window);
        assert_eq!(
            judge(a.clone(), b.clone(), &windows).verdict,
            Verdict::Inconclusive
        );

        // A lag that drifts between windows is a different cut, not a copy.
        let mut drifting = [window; WINDOWS];
        drifting[11].lag_us += 40_000;
        assert_eq!(
            judge(a.clone(), b.clone(), &drifting).verdict,
            Verdict::Different
        );

        // A non-finite window never passes, even if a caller built one.
        let mut broken = [window; WINDOWS];
        broken[3].score = f64::NAN;
        assert_eq!(judge(a, b, &broken).verdict, Verdict::Different);
    }

    /// The review's failure cases: evidence that is missing or confined to a
    /// few seconds counts against equivalence instead of being skipped.
    #[test]
    fn missing_one_sided_or_local_differences_disagree() {
        let seconds = WINDOW_SECONDS as usize;
        let rate = SAMPLE_RATE as usize;
        let film = programme(seconds, 7);
        let copy = delayed(&film, 16, 0.8);
        assert!(measure_window(&film, &copy).score >= MIN_SCORE);
        let fails = |window: WindowMeasure| {
            window.voiced && (window.score < MIN_SCORE || window.residual_db > MAX_RESIDUAL_DB)
        };
        // A sibling that ends, starts late or drops out in this window.
        assert!(fails(measure_window(&film, &copy[..rate * 10])));
        assert!(fails(measure_window(&film, &[])));
        let mut silent_sibling = copy.clone();
        silent_sibling.fill(0.0);
        assert!(fails(measure_window(&film, &silent_sibling)));
        let mut dropout = copy.clone();
        dropout[rate * 12..rate * 16].fill(0.0);
        assert!(fails(measure_window(&film, &dropout)), "a four-second hole");
        // Narration over the film for three seconds of thirty.
        let narrator = programme(seconds, 31);
        let mut described = copy.clone();
        for at in rate * 20..rate * 23 {
            described[at] += narrator[at];
        }
        assert!(
            fails(measure_window(&film, &described)),
            "a short narration"
        );
        // A non-finite sample.
        let mut corrupt = copy.clone();
        corrupt[rate] = f32::NAN;
        assert!(fails(measure_window(&film, &corrupt)));
        // Both silent throughout is the only window that is no evidence.
        let quiet = vec![0.0; film.len()];
        assert!(!measure_window(&quiet, &quiet).voiced);
    }

    #[test]
    fn a_track_needs_a_provable_centre_and_a_title_naming_no_other_programme() {
        let mut streams = wild_robot();
        streams[1].channel_layout = Some("6.0(front)".into());
        assert_eq!(candidate_pairs(&streams), vec![(0, 2)], "no front centre");
        streams[1].channel_layout = Some("5.1(side)".into());
        streams[2].title = Some("English AD 5.1".into());
        assert_eq!(candidate_pairs(&streams), vec![(0, 1)]);
        streams[2].title = Some("Director's Commentary".into());
        assert_eq!(candidate_pairs(&streams), vec![(0, 1)]);
        streams[2].title = Some("Dolby Digital 5.1 (Adapted)".into());
        assert_eq!(candidate_pairs(&streams), vec![(0, 1), (0, 2), (1, 2)]);
        let mut odd = stream(3, "ac3", 7, None);
        odd.channel_layout = None;
        assert!(!has_centre(&odd), "no layout and no default with a centre");
    }

    #[test]
    fn only_current_equivalences_within_a_copyable_lag_are_deliverable() {
        let streams = wild_robot();
        let (a, b) = identities();
        let pair = |lag_us: i64, verdict: Verdict| PairVerdict {
            a: a.clone(),
            b: b.clone(),
            verdict,
            lag_us,
            lag_spread_us: 0,
            min_score_milli: 970,
            max_residual_decibel_tenths: -180,
            windows: 12,
            voiced: 11,
            misses: None,
        };
        let document = |pairs: Vec<PairVerdict>| {
            serde_json::json!({ PROBE_FIELD: AudioEquivalenceRecord::measured("ffmpeg 9.1", pairs) })
                .to_string()
        };
        let found = deliverable_equivalences(
            Some(&document(vec![pair(2_000, Verdict::Equivalent)])),
            &streams,
        );
        assert_eq!(
            found,
            vec![AudioEquivalence {
                a: 0,
                b: 1,
                lag_us: 2_000
            }]
        );
        assert_eq!(found[0].copy_for(1), Some(0));
        assert_eq!(found[0].copy_for(2), None);
        // A lag a copy cannot carry, another verdict, or a probe that no
        // longer describes the measured tracks proves nothing.
        for (pairs, streams) in [
            (vec![pair(45_001, Verdict::Equivalent)], streams.clone()),
            (vec![pair(-45_001, Verdict::Equivalent)], streams.clone()),
            (vec![pair(0, Verdict::Different)], streams.clone()),
            (vec![pair(0, Verdict::Equivalent)], {
                let mut changed = streams.clone();
                changed[1].channels = Some(8);
                changed
            }),
        ] {
            assert!(deliverable_equivalences(Some(&document(pairs)), &streams).is_empty());
        }
        assert!(deliverable_equivalences(None, &streams).is_empty());
        let graft = serde_json::to_string(&AudioEquivalenceRecord::measured(
            "ffmpeg 9.1",
            vec![pair(2_000, Verdict::Equivalent)],
        ))
        .expect("graft");
        assert_eq!(deliverable_from_graft(Some(&graft), &streams), found);
        assert!(deliverable_from_graft(Some("not json"), &streams).is_empty());
        assert!(deliverable_equivalences(Some("{}"), &streams).is_empty());
        let unreadable =
            serde_json::json!({ PROBE_FIELD: AudioEquivalenceRecord::unreadable("no decoder") })
                .to_string();
        assert!(deliverable_equivalences(Some(&unreadable), &streams).is_empty());
    }

    /// The lags the library holds (5 to 38 ms, the sibling later) are
    /// copyable; the same pair the other way round would be early sound.
    #[test]
    fn a_later_sibling_may_be_copied_where_an_earlier_one_may_not() {
        for (lag_us, for_a, for_b) in [
            (5_000, true, true),
            (15_000, true, true),
            (19_300, true, false),
            (38_125, true, false),
            (45_000, true, false),
            (45_001, false, false),
            (-15_000, true, true),
            (-15_001, false, true),
        ] {
            let pair = AudioEquivalence { a: 0, b: 1, lag_us };
            assert_eq!(pair.copy_for(0), for_a.then_some(1), "{lag_us}");
            assert_eq!(pair.copy_for(1), for_b.then_some(0), "{lag_us}");
        }
    }

    #[test]
    fn windows_span_the_title_and_short_titles_are_not_measured() {
        let starts = window_starts(6_000.0).expect("a feature");
        assert_eq!(starts.len(), WINDOWS);
        assert!((starts[0] - 180.0).abs() < 1e-9);
        assert!((starts[WINDOWS - 1] + f64::from(WINDOW_SECONDS) - 5_820.0).abs() < 1e-9);
        assert!(window_starts(300.0).is_none());
        assert!(window_starts(f64::NAN).is_none());
    }

    #[test]
    fn the_needs_measure_predicate_names_the_current_algorithm() {
        assert_eq!(ALGORITHM, 3, "update the literals in needs_measure_sql");
        let predicate = needs_measure_sql!("p", "s");
        assert!(predicate.contains("< 2 OR") && predicate.contains("= 2 AND"));
        assert!(predicate.contains(&format!("'$.lag_spread_us')<={MAX_LAG_SPREAD_US})")));
        assert!(job_key(7, 100, 200).ends_with("algorithm3"));
    }
}
