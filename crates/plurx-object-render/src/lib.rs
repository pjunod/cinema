//! Renders Dolby TrueHD object audio (presentation 3) to 12-channel 7.1.4 PCM.
//!
//! Callers push TrueHD access units with their source-timeline presentation
//! time and receive interleaved signed 24-bit little-endian frames. The output
//! is a Plurx rendering of the objects, so user-facing text must label it
//! "7.1.4 PCM (object render)" and never "Dolby Atmos".
//!
//! The upstream decoder is experimental: callers must treat every
//! [`RenderError`] as the end of the render and never keep its output (Plurx
//! ends the session's producer, so playback fails over rather than
//! continuing with no audio).
#![forbid(unsafe_code)]

use std::collections::VecDeque;

use oamd::ObjectAudioMetadataPayload;
use truehd::process::stream::{StreamDecoder, StreamError};

/// FFmpeg channel-layout name of the output.
pub const LAYOUT: &str = "7.1.4";
/// Output channel count. FFmpeg order: FL FR FC LFE BL BR SL SR TFL TFR TBL TBR.
pub const CHANNELS: usize = 12;
/// Output (and required input) sample rate in Hz.
pub const SAMPLE_RATE: u32 = 48_000;
/// Bump whenever the rendered output bytes change. It is part of the cache and
/// verdict keys of callers, so stale renders are never reused.
pub const RENDERER_VERSION: u32 = 1;

const OUT: usize = CHANNELS;
const LFE_OUT: usize = 3;
const PRESENTATION: usize = 3;
/// Access units without a major sync are tolerated for this many samples.
const MAX_PREROLL: i64 = SAMPLE_RATE as i64;
/// Longest gap of silence synthesised before the first decoded sample: a
/// late-audio A/V offset (Plurx clamps them to 15 s) near the start of a
/// title, plus the preroll.
const MAX_LEADING_SILENCE: i64 = 20 * SAMPLE_RATE as i64;
const FULL_SCALE: f64 = 8_388_608.0;
/// Largest value representable in s24 after clamping, as a fraction of full scale.
const MAX_SAMPLE: f64 = 1.0 - 1.0 / FULL_SCALE;

/// Why a render stopped. Every variant means "do not use the object render".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    /// The stream is outside what the renderer supports (not 48 kHz, an
    /// unsupported channel count, or no major sync within the preroll limit).
    #[error("unsupported stream: {0}")]
    Unsupported(&'static str),
    /// The upstream decoder rejected the stream.
    #[error("TrueHD decode failed: {0}")]
    Decode(String),
    /// A presentation time did not follow the samples decoded so far, or the
    /// stream starts too long after the requested origin.
    #[error("timeline discontinuity: expected {expected}, got {got}")]
    Discontinuity {
        /// Source-timeline sample (48 kHz) that was expected.
        expected: i64,
        /// Source-timeline sample that was seen.
        got: i64,
    },
}

/// Counters describing a render so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RenderStats {
    /// Output frames produced, including leading silence.
    pub samples_out: u64,
    /// Frames of silence emitted before the first decoded sample.
    pub leading_silence_samples: u64,
    /// Output channel samples that had to be clamped.
    pub clipped_samples: u64,
    /// Largest object count seen in the metadata.
    pub objects: usize,
    /// Metadata block updates queued.
    pub metadata_updates: u64,
}

// ---------------------------------------------------------------------------
// Panner
// ---------------------------------------------------------------------------

/// Constant-power split of `t` in [0,1] between two neighbours.
fn pair(t: f64) -> (f64, f64) {
    let a = t.clamp(0.0, 1.0) * std::f64::consts::FRAC_PI_2;
    (a.cos(), a.sin())
}

/// Brackets `v` between the sorted positions `pos`: (lo, hi, t).
fn bracket(v: f64, pos: &[f64]) -> (usize, usize, f64) {
    let last = pos.len() - 1;
    if v <= pos[0] {
        return (0, 0, 0.0);
    }
    for i in 1..pos.len() {
        if v <= pos[i] {
            return (i - 1, i, (v - pos[i - 1]) / (pos[i] - pos[i - 1]));
        }
    }
    (last, last, 0.0)
}

/// One row of speakers: its y position and the (x, output channel) of each.
type Row = (f64, &'static [(f64, usize)]);

const FLOOR_ROWS: [Row; 3] = [
    (-1.0, &[(-1.0, 4), (1.0, 5)]),
    (0.0, &[(-1.0, 6), (1.0, 7)]),
    (1.0, &[(-1.0, 0), (0.0, 2), (1.0, 1)]),
];
const TOP_ROWS: [Row; 2] = [
    (-1.0, &[(-1.0, 10), (1.0, 11)]),
    (1.0, &[(-1.0, 8), (1.0, 9)]),
];

fn pan_layer(rows: &[Row], p: [f64; 3], scale: f64, g: &mut [f64; OUT]) {
    let mut ys = [0.0; 3];
    for (slot, row) in ys.iter_mut().zip(rows) {
        *slot = row.0;
    }
    let (ylo, yhi, ty) = bracket(p[1], &ys[..rows.len()]);
    let (gy0, gy1) = pair(ty);
    for (row, gy) in [(ylo, gy0), (yhi, if ylo == yhi { 0.0 } else { gy1 })] {
        let spk = rows[row].1;
        let mut xs = [0.0; 3];
        for (slot, s) in xs.iter_mut().zip(spk) {
            *slot = s.0;
        }
        let (xlo, xhi, tx) = bracket(p[0], &xs[..spk.len()]);
        let (gx0, gx1) = pair(tx);
        g[spk[xlo].1] += scale * gy * gx0;
        if xhi != xlo {
            g[spk[xhi].1] += scale * gy * gx1;
        }
    }
}

/// Separable allocentric panning on the 7.1.4 grid. `p` is (x left to right,
/// y back to front, z floor to top), each clamped to its range. Returns
/// constant-power gains (sum of squares 1) for the 12 outputs; LFE stays 0.
fn pan(p: [f64; 3]) -> [f64; OUT] {
    let fix = |v: f64, lo: f64| if v.is_finite() { v.clamp(lo, 1.0) } else { 0.0 };
    let p = [fix(p[0], -1.0), fix(p[1], -1.0), fix(p[2], 0.0)];
    let mut g = [0.0; OUT];
    let (gf, gt) = pair(p[2]);
    pan_layer(&FLOOR_ROWS, p, gf, &mut g);
    pan_layer(&TOP_ROWS, p, gt, &mut g);
    g
}

/// Gains for a bed channel, by OAMD speaker label. LFE labels (3, 16) feed only
/// the LFE output; unknown labels are silent.
fn bed(label: usize) -> [f64; OUT] {
    if label == 3 || label == 16 {
        let mut g = [0.0; OUT];
        g[LFE_OUT] = 1.0;
        return g;
    }
    let Some(speaker) = u8::try_from(label)
        .ok()
        .and_then(oamd::SpeakerLabels::from_u8)
    else {
        return [0.0; OUT];
    };
    let pos = speaker.pos();
    pan([
        f64::from(pos[0]),
        f64::from(pos[1]),
        f64::from(pos[2]).max(0.0),
    ])
}

fn db_to_linear(gain: i8) -> f64 {
    if gain == oamd::GAIN_MINUS_INFINITY {
        0.0
    } else {
        10f64.powf(f64::from(gain) / 20.0)
    }
}

// ---------------------------------------------------------------------------
// Mixer
// ---------------------------------------------------------------------------

/// Per-speaker gains for every object, taking effect at decoder sample `at`
/// and reached linearly over `ramp` samples.
#[derive(Debug, Clone, PartialEq)]
struct Update {
    at: u64,
    ramp: u64,
    gains: Vec<[f64; OUT]>,
}

#[derive(Debug, Clone)]
struct Obj {
    cur: [f64; OUT],
    from: [f64; OUT],
    to: [f64; OUT],
    start: u64,
    ramp: u64,
    ramping: bool,
    /// Indices of non-zero entries of `cur`, valid while not ramping.
    nz: [u8; OUT],
    nz_len: usize,
}

impl Obj {
    fn silent() -> Self {
        Self {
            cur: [0.0; OUT],
            from: [0.0; OUT],
            to: [0.0; OUT],
            start: 0,
            ramp: 0,
            ramping: false,
            nz: [0; OUT],
            nz_len: 0,
        }
    }

    fn refresh_nz(&mut self) {
        self.nz_len = 0;
        for (i, v) in self.cur.iter().enumerate() {
            if *v != 0.0 {
                self.nz[self.nz_len] = i as u8;
                self.nz_len += 1;
            }
        }
    }

    fn apply(&mut self, t: u64, gains: &[f64; OUT], ramp: u64) {
        self.from = self.cur;
        self.to = *gains;
        self.start = t;
        self.ramp = ramp;
        if ramp == 0 {
            self.cur = self.to;
            self.ramping = false;
            self.refresh_nz();
        } else {
            self.ramping = true;
        }
    }

    fn step(&mut self, t: u64) {
        if t >= self.start + self.ramp {
            self.cur = self.to;
            self.ramping = false;
            self.refresh_nz();
        } else {
            let k = (t - self.start) as f64 / self.ramp as f64;
            for i in 0..OUT {
                self.cur[i] = self.from[i] + (self.to[i] - self.from[i]) * k;
            }
        }
    }
}

#[derive(Debug, Default)]
struct Mixer {
    objs: Vec<Obj>,
    pending: VecDeque<Update>,
}

impl Mixer {
    /// Queues an update, keeping the queue ordered by time.
    fn queue(&mut self, update: Update) {
        let mut i = self.pending.len();
        while i > 0 && self.pending[i - 1].at > update.at {
            i -= 1;
        }
        self.pending.insert(i, update);
    }

    /// Mixes one decoded unit starting at decoder sample `clock`. The first
    /// `skip` samples advance the metadata clock but produce no output.
    /// Appends s24le frames to `out` and returns the clipped sample count.
    fn mix_unit(
        &mut self,
        clock: u64,
        pcm: &[[i32; 16]],
        channels: usize,
        skip: usize,
        out: &mut Vec<u8>,
    ) -> u64 {
        if self.objs.len() != channels {
            // A new channel configuration restarts objects silent until metadata.
            self.objs = vec![Obj::silent(); channels];
        }
        let mut clipped = 0;
        out.reserve(pcm.len().saturating_sub(skip) * OUT * 3);
        for (s, row) in pcm.iter().enumerate() {
            let t = clock + s as u64;
            while self.pending.front().is_some_and(|u| u.at <= t) {
                if let Some(u) = self.pending.pop_front() {
                    for (o, g) in self.objs.iter_mut().zip(&u.gains) {
                        o.apply(t, g, u.ramp);
                    }
                }
            }
            let mut acc = [0.0f64; OUT];
            for (o, &raw) in self.objs.iter_mut().zip(row.iter()) {
                if o.ramping {
                    o.step(t);
                }
                if s < skip || raw == 0 {
                    continue;
                }
                let x = f64::from(raw) / FULL_SCALE;
                if o.ramping {
                    for (sum, &gain) in acc.iter_mut().zip(o.cur.iter()) {
                        *sum += x * gain;
                    }
                } else {
                    for &i in &o.nz[..o.nz_len] {
                        acc[usize::from(i)] += x * o.cur[usize::from(i)];
                    }
                }
            }
            if s >= skip {
                for v in acc {
                    clipped += encode_s24le(v, out);
                }
            }
        }
        clipped
    }
}

/// Clamps `v` to [-1, 1 - 2^-23] and appends it as 3 little-endian bytes.
/// Returns 1 if clamping changed it, else 0.
fn encode_s24le(v: f64, out: &mut Vec<u8>) -> u64 {
    let c = v.clamp(-1.0, MAX_SAMPLE);
    let q = (c * FULL_SCALE).round() as i32;
    out.extend_from_slice(&q.to_le_bytes()[..3]);
    u64::from(c != v)
}

/// Builds the gain updates carried by one OAMD payload decoded at `clock`.
/// Returns the object count in the payload.
fn updates_from_payload(
    clock: u64,
    m: &ObjectAudioMetadataPayload,
    out: &mut Vec<Update>,
) -> usize {
    let Some(el) = &m.object_element else {
        return 0;
    };
    let beds: Vec<usize> = m
        .program_assignment
        .bed_assignment
        .iter()
        .flat_map(|b| b.to_index_vec())
        .collect();
    let pos = m.get_damf_pos();
    for (b, bu) in el.md_update_info.block_update_info.iter().enumerate() {
        let at = clock
            + m.evo_sample_offset
            + el.md_update_info.sample_offset as u64
            + 32 * u64::from(bu.block_offset_factor_bits);
        let gains = el
            .object_data
            .iter()
            .enumerate()
            .map(|(i, blocks)| {
                let Some(last) = blocks.len().checked_sub(1) else {
                    return [0.0; OUT];
                };
                let ib = &blocks[b.min(last)];
                if ib.b_object_not_active {
                    return [0.0; OUT];
                }
                let base = if let Some(&label) = beds.get(i) {
                    bed(label)
                } else {
                    match pos
                        .get(i)
                        .and_then(|p| p.get(b.min(p.len().saturating_sub(1))))
                    {
                        Some(&p) => pan(p),
                        None => return [0.0; OUT],
                    }
                };
                let k = db_to_linear(ib.object_basic_info.object_gain);
                base.map(|v| v * k)
            })
            .collect();
        out.push(Update {
            at,
            ramp: u64::from(bu.ramp_duration),
            gains,
        });
    }
    el.object_data.len()
}

// ---------------------------------------------------------------------------
// Renderer
// ---------------------------------------------------------------------------

/// One decoded access unit in the form the renderer's timeline and mixer need.
/// It is the seam between the upstream decoder and the rest of the renderer.
struct Unit<'a> {
    /// Presentation time on the source timeline (48 kHz samples).
    pts: i64,
    /// Decoder samples accepted before this unit.
    abs: u64,
    sample_length: usize,
    channels: usize,
    pcm: &'a [[i32; 16]],
    updates: Vec<Update>,
}

/// Renders pushed TrueHD access units to 7.1.4 s24le PCM.
pub struct Renderer {
    origin: i64,
    decoder: Option<StreamDecoder>,
    mixer: Mixer,
    stats: RenderStats,
    /// Source sample of decoder sample 0, set by the first decoded unit.
    anchor: Option<i64>,
    first_pts: Option<i64>,
    /// Bytes pushed in total, and the offset the current decoder started at.
    pushed_bytes: u64,
    base: u64,
    /// (stream offset, pts) of pushed access units not yet matched to a frame.
    offsets: VecDeque<(u64, i64)>,
}

impl Renderer {
    /// Creates a renderer. `origin` is the source-timeline sample (48 kHz
    /// units) of the first output sample.
    pub fn new(origin: i64) -> Self {
        Self {
            origin,
            decoder: None,
            mixer: Mixer::default(),
            stats: RenderStats::default(),
            anchor: None,
            first_pts: None,
            pushed_bytes: 0,
            base: 0,
            offsets: VecDeque::new(),
        }
    }

    /// Counters for the render so far.
    pub fn stats(&self) -> RenderStats {
        self.stats
    }

    /// Feeds one TrueHD access unit whose presentation time on the source
    /// timeline is `pts` (48 kHz samples). Rendered s24le interleaved frames
    /// for source samples at or after the origin are appended to `out`. Access
    /// units before the first major sync are skipped for up to one second.
    pub fn push(
        &mut self,
        access_unit: &[u8],
        pts: i64,
        out: &mut Vec<u8>,
    ) -> Result<(), RenderError> {
        let start = self.pushed_bytes;
        self.pushed_bytes += access_unit.len() as u64;
        self.offsets.push_back((start, pts));
        let first_pts = *self.first_pts.get_or_insert(pts);

        if self.decoder.is_none() {
            self.decoder = Some(StreamDecoder::for_presentation(PRESENTATION).map_err(decode_err)?);
        }
        let Some(decoder) = self.decoder.as_mut() else {
            return Err(RenderError::Unsupported("decoder unavailable"));
        };
        let frames = match decoder.push_bytes(access_unit) {
            Ok(frames) => frames,
            Err(StreamError::Extract(_)) if self.anchor.is_none() => {
                // Garbage before the first major sync: start the search over.
                decoder.reset();
                self.base = self.pushed_bytes;
                self.offsets.clear();
                Vec::new()
            }
            Err(e) => return Err(decode_err(e)),
        };

        if frames.is_empty() && self.anchor.is_none() && pts - first_pts > MAX_PREROLL {
            return Err(RenderError::Unsupported("no major sync"));
        }

        for frame in frames {
            let Some(p) = frame.presentations.iter().next() else {
                return Err(RenderError::Decode(
                    "access unit produced no presentation".into(),
                ));
            };
            let d = p.decoded;
            if d.is_duplicate {
                continue;
            }
            if d.sampling_frequency != SAMPLE_RATE {
                return Err(RenderError::Unsupported("sample rate is not 48 kHz"));
            }
            if !(1..=16).contains(&d.channel_count) {
                return Err(RenderError::Unsupported("channel count outside 1..=16"));
            }
            if d.pcm_data.len() < d.sample_length {
                return Err(RenderError::Decode("short PCM buffer".into()));
            }
            let frame_offset = self.base + frame.byte_offset;
            while self.offsets.get(1).is_some_and(|e| e.0 <= frame_offset) {
                self.offsets.pop_front();
            }
            let au_pts = match self.offsets.front() {
                Some(&(off, au_pts)) if off <= frame_offset => au_pts,
                _ => return Err(RenderError::Decode("access unit boundary mismatch".into())),
            };
            let mut updates = Vec::new();
            let mut objects = 0;
            for m in &d.oamd {
                objects = objects.max(updates_from_payload(
                    p.position.absolute_sample,
                    m,
                    &mut updates,
                ));
            }
            self.stats.objects = self.stats.objects.max(objects);
            self.process_unit(
                Unit {
                    pts: au_pts,
                    abs: p.position.absolute_sample,
                    sample_length: d.sample_length,
                    channels: d.channel_count,
                    pcm: &d.pcm_data[..d.sample_length],
                    updates,
                },
                out,
            )?;
        }
        Ok(())
    }

    /// Declares end of stream and verifies no partial access unit remains.
    pub fn finish(&mut self, _out: &mut Vec<u8>) -> Result<(), RenderError> {
        if self.anchor.is_none() && self.pushed_bytes > 0 {
            return Err(RenderError::Unsupported("no major sync"));
        }
        match self.decoder.as_mut() {
            Some(d) => d.finish().map_err(decode_err),
            None => Ok(()),
        }
    }

    /// Timeline checks, origin trimming and mixing for one decoded unit.
    fn process_unit(&mut self, u: Unit<'_>, out: &mut Vec<u8>) -> Result<(), RenderError> {
        let abs = i64::try_from(u.abs)
            .map_err(|_| RenderError::Decode("sample counter overflow".into()))?;
        let first = self.anchor.is_none();
        let anchor = *self.anchor.get_or_insert(u.pts - abs);
        let start_time = anchor + abs;
        if (u.pts - start_time).abs() > u.sample_length.max(1) as i64 {
            return Err(RenderError::Discontinuity {
                expected: start_time,
                got: u.pts,
            });
        }
        if first && start_time > self.origin {
            let gap = start_time - self.origin;
            if gap > MAX_LEADING_SILENCE {
                return Err(RenderError::Discontinuity {
                    expected: self.origin,
                    got: start_time,
                });
            }
            let gap = gap as usize;
            out.resize(out.len() + gap * OUT * 3, 0);
            self.stats.leading_silence_samples += gap as u64;
            self.stats.samples_out += gap as u64;
        }
        let skip = (self.origin - start_time).clamp(0, u.sample_length as i64) as usize;
        self.stats.metadata_updates += u.updates.len() as u64;
        for update in u.updates {
            self.mixer.queue(update);
        }
        self.stats.clipped_samples += self.mixer.mix_unit(u.abs, u.pcm, u.channels, skip, out);
        self.stats.samples_out += (u.sample_length - skip) as u64;
        Ok(())
    }
}

fn decode_err(e: StreamError) -> RenderError {
    RenderError::Decode(e.to_string())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    const SPEAKERS: [(usize, [f64; 3]); 11] = [
        (0, [-1.0, 1.0, 0.0]),
        (1, [1.0, 1.0, 0.0]),
        (2, [0.0, 1.0, 0.0]),
        (6, [-1.0, 0.0, 0.0]),
        (7, [1.0, 0.0, 0.0]),
        (4, [-1.0, -1.0, 0.0]),
        (5, [1.0, -1.0, 0.0]),
        (8, [-1.0, 1.0, 1.0]),
        (9, [1.0, 1.0, 1.0]),
        (10, [-1.0, -1.0, 1.0]),
        (11, [1.0, -1.0, 1.0]),
    ];

    fn s24(bytes: &[u8]) -> Vec<i32> {
        bytes
            .chunks_exact(3)
            .map(|c| {
                i32::from_le_bytes([c[0], c[1], c[2], if c[2] & 0x80 != 0 { 0xFF } else { 0 }])
            })
            .collect()
    }

    #[test]
    fn speaker_positions_hit_their_own_speaker() {
        for (ch, p) in SPEAKERS {
            let g = pan(p);
            for (i, v) in g.iter().enumerate() {
                if i == ch {
                    assert!((v - 1.0).abs() < 1e-9, "speaker {ch} gain {v}");
                } else {
                    assert!(v.abs() < 1e-9, "speaker {ch} leaks {v} into {i}");
                }
            }
        }
    }

    #[test]
    fn panner_preserves_power() {
        let mut state = 0x2545_F491_4F6C_DD1Du64;
        let mut next = || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        for _ in 0..200 {
            let p = [next() * 2.0 - 1.0, next() * 2.0 - 1.0, next()];
            let g = pan(p);
            let power: f64 = g.iter().map(|v| v * v).sum();
            assert!((power - 1.0).abs() < 1e-9, "{p:?} power {power}");
            assert_eq!(g[LFE_OUT], 0.0);
        }
    }

    #[test]
    fn mid_height_splits_power_between_layers() {
        let g = pan([0.3, -0.4, 0.5]);
        let floor: f64 = [0, 1, 2, 4, 5, 6, 7].iter().map(|&i| g[i] * g[i]).sum();
        let top: f64 = [8, 9, 10, 11].iter().map(|&i| g[i] * g[i]).sum();
        assert!((floor - 0.5).abs() < 1e-9 && (top - 0.5).abs() < 1e-9);
    }

    #[test]
    fn lfe_beds_route_only_to_the_lfe_channel() {
        for label in [3, 16] {
            let g = bed(label);
            for (i, v) in g.iter().enumerate() {
                assert_eq!(*v, if i == LFE_OUT { 1.0 } else { 0.0 });
            }
        }
        // A left bed lands mostly on front left.
        let g = bed(0);
        assert!(g[0] > 0.9 && g[LFE_OUT] == 0.0);
    }

    #[test]
    fn gain_conversion() {
        assert_eq!(db_to_linear(oamd::GAIN_MINUS_INFINITY), 0.0);
        assert!((db_to_linear(0) - 1.0).abs() < 1e-12);
        assert!((db_to_linear(-20) - 0.1).abs() < 1e-12);
    }

    #[test]
    fn s24le_round_trip_and_clipping() {
        let mut out = Vec::new();
        let mut clipped = 0;
        for v in [0.0, 0.5, -0.5, 1.0, -1.0, 2.0, -3.0, MAX_SAMPLE] {
            clipped += encode_s24le(v, &mut out);
        }
        assert_eq!(
            s24(&out),
            vec![0, 4_194_304, -4_194_304, 8_388_607, -8_388_608, 8_388_607, -8_388_608, 8_388_607]
        );
        assert_eq!(clipped, 3); // 1.0, 2.0 and -3.0; -1.0 is representable
        assert_eq!(out.len(), 24);
    }

    fn fl_update(at: u64, ramp: u64, gain: f64) -> Update {
        let mut g = [0.0; OUT];
        g[0] = gain;
        Update {
            at,
            ramp,
            gains: vec![g],
        }
    }

    fn mix(updates: Vec<Update>, samples: usize, value: i32) -> Vec<i32> {
        let mut m = Mixer::default();
        for u in updates {
            m.queue(u);
        }
        let pcm = vec![[value; 16]; samples];
        let mut out = Vec::new();
        m.mix_unit(0, &pcm, 1, 0, &mut out);
        s24(&out).chunks(OUT).map(|f| f[0]).collect()
    }

    #[test]
    fn objects_are_silent_before_metadata() {
        let v = mix(vec![fl_update(10, 0, 1.0)], 20, 1000);
        assert!(v[..10].iter().all(|&x| x == 0));
        assert!(v[10..].iter().all(|&x| x == 1000));
    }

    #[test]
    fn ramp_reaches_its_midpoint() {
        let v = mix(vec![fl_update(0, 100, 1.0)], 120, 4_194_304);
        assert_eq!(v[0], 0);
        assert_eq!(v[50], 2_097_152); // 0.5 gain * 0.5 full scale
        assert_eq!(v[100], 4_194_304);
        assert_eq!(v[119], 4_194_304);
    }

    #[test]
    fn mixing_clips_and_counts() {
        let mut m = Mixer::default();
        m.queue(fl_update(0, 0, 2.0));
        let pcm = vec![[4_194_304; 16]; 4];
        let mut out = Vec::new();
        let clipped = m.mix_unit(0, &pcm, 1, 0, &mut out);
        assert_eq!(clipped, 4);
        assert!(s24(&out).chunks(OUT).all(|f| f[0] == 8_388_607));
    }

    fn unit(pts: i64, abs: u64, pcm: &[[i32; 16]], updates: Vec<Update>) -> Unit<'_> {
        Unit {
            pts,
            abs,
            sample_length: pcm.len(),
            channels: 1,
            pcm,
            updates,
        }
    }

    fn ramp_pcm() -> Vec<[i32; 16]> {
        (1..=40).map(|i| [i * 1000; 16]).collect()
    }

    #[test]
    fn origin_before_stream_trims_leading_samples() {
        let pcm = ramp_pcm();
        let mut r = Renderer::new(100);
        let mut out = Vec::new();
        r.process_unit(unit(90, 0, &pcm, vec![fl_update(0, 0, 1.0)]), &mut out)
            .unwrap();
        let v = s24(&out);
        assert_eq!(v.len(), 30 * OUT);
        assert_eq!(v[0], 11_000);
        assert_eq!(r.stats().samples_out, 30);
        assert_eq!(r.stats().leading_silence_samples, 0);
    }

    #[test]
    fn origin_after_stream_start_emits_leading_silence() {
        let pcm = ramp_pcm();
        let mut r = Renderer::new(100);
        let mut out = Vec::new();
        r.process_unit(unit(110, 0, &pcm, vec![fl_update(0, 0, 1.0)]), &mut out)
            .unwrap();
        let v = s24(&out);
        assert_eq!(v.len(), 50 * OUT);
        assert!(v[..10 * OUT].iter().all(|&x| x == 0));
        assert_eq!(v[10 * OUT], 1000);
        assert_eq!(r.stats().leading_silence_samples, 10);
        assert_eq!(r.stats().samples_out, 50);
    }

    #[test]
    fn origin_in_a_later_unit_is_honoured() {
        let pcm = ramp_pcm();
        let mut r = Renderer::new(50);
        let mut out = Vec::new();
        r.process_unit(unit(0, 0, &pcm, vec![fl_update(0, 0, 1.0)]), &mut out)
            .unwrap();
        assert!(out.is_empty());
        r.process_unit(unit(40, 40, &pcm, vec![]), &mut out)
            .unwrap();
        assert_eq!(s24(&out).len(), 30 * OUT);
        assert_eq!(s24(&out)[0], 11_000);
    }

    #[test]
    fn long_leading_gap_is_a_discontinuity() {
        let pcm = ramp_pcm();
        let mut r = Renderer::new(0);
        let err = r
            .process_unit(unit(960_001, 0, &pcm, vec![]), &mut Vec::new())
            .unwrap_err();
        assert_eq!(
            err,
            RenderError::Discontinuity {
                expected: 0,
                got: 960_001
            }
        );
    }

    #[test]
    fn pts_jump_is_a_discontinuity_but_one_unit_of_jitter_is_not() {
        let pcm = ramp_pcm();
        let mut r = Renderer::new(0);
        let mut out = Vec::new();
        r.process_unit(unit(0, 0, &pcm, vec![]), &mut out).unwrap();
        r.process_unit(unit(41, 40, &pcm, vec![]), &mut out)
            .unwrap();
        let err = r
            .process_unit(unit(500, 80, &pcm, vec![]), &mut out)
            .unwrap_err();
        assert_eq!(
            err,
            RenderError::Discontinuity {
                expected: 80,
                got: 500
            }
        );
    }

    #[test]
    fn garbage_never_syncs() {
        let mut r = Renderer::new(0);
        let mut out = Vec::new();
        let junk = [0x55u8; 64];
        let mut pts = 0;
        let err = loop {
            match r.push(&junk, pts, &mut out) {
                Ok(()) => pts += 40,
                Err(e) => break e,
            }
            assert!(pts < 1_000_000, "preroll limit never hit");
        };
        assert_eq!(err, RenderError::Unsupported("no major sync"));
        assert!(out.is_empty());
    }

    /// Needs a private elementary `.thd` Atmos stream; see the crate README.
    #[test]
    #[ignore = "needs PLURX_TRUEHD_ATMOS_SAMPLE"]
    fn renders_a_real_atmos_sample() {
        use truehd::process::extract::Extractor;
        let Some(path) = std::env::var_os("PLURX_TRUEHD_ATMOS_SAMPLE") else {
            eprintln!("PLURX_TRUEHD_ATMOS_SAMPLE not set; skipping");
            return;
        };
        let data = std::fs::read(path).unwrap();
        let mut extractor = Extractor::default();
        extractor.push_bytes(&data);
        let mut r = Renderer::new(0);
        let mut out = Vec::new();
        let mut samples = 0i64;
        let t0 = std::time::Instant::now();
        for frame in extractor {
            let Ok(frame) = frame else { break };
            let before = out.len();
            r.push(frame.as_ref(), samples, &mut out).unwrap();
            // Each access unit carries the samples the decoder reports.
            samples += ((out.len() - before) / (OUT * 3)) as i64;
        }
        r.finish(&mut out).unwrap();
        let secs = t0.elapsed().as_secs_f64();
        let st = r.stats();
        assert_eq!(out.len() as u64, st.samples_out * (OUT as u64) * 3);
        assert_eq!(out.len() as i64, samples * (OUT as i64) * 3);
        assert!(st.samples_out > 0);
        let vals = s24(&out);
        let mut sq = [0f64; OUT];
        let mut nonzero_frames = 0u64;
        for f in vals.chunks_exact(OUT) {
            if f.iter().any(|&v| v != 0) {
                nonzero_frames += 1;
            }
            for (a, v) in sq.iter_mut().zip(f) {
                *a += (f64::from(*v) / FULL_SCALE).powi(2);
            }
        }
        assert!(nonzero_frames > 0);
        let n = st.samples_out as f64;
        let rms: Vec<String> = sq
            .iter()
            .map(|a| format!("{:.1}", 10.0 * (a / n).max(1e-30).log10()))
            .collect();
        eprintln!(
            "{} samples ({:.1} s) in {:.2} s = {:.0}x realtime; stats {:?}; RMS dB per channel (FL FR FC LFE BL BR SL SR TFL TFR TBL TBR) {:?}",
            st.samples_out,
            n / 48_000.0,
            secs,
            n / 48_000.0 / secs,
            st,
            rms
        );
    }
}
