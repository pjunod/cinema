//! Per-title qualification of the reconstructed Profile 8.1: does this
//! title's enhancement layer add more to the picture than re-encoding loses?
//!
//! The fallback for a Profile 7 FEL title, the plain P7 -> P8.1 conversion,
//! serves the disc's own base-layer bits at full source bitrate. The
//! reconstruction composes the EL into the picture and must re-encode all of
//! it, so it is only the better picture where the EL changes the picture by
//! more than the encode loses. That is a measurable fact about each title
//! (coordinator decision, 2026-10-25; `docs/streaming/FEL-P81-RECONSTRUCTION.md`).
//!
//! A few sample windows are rendered three ways — the helper's FEL master
//! (the reference), the EL-dropped picture, and the composed picture through
//! the route's own encode — and compared with the reference in absolute
//! light (Delta E ITP, ITU-R BT.2124; the equations are those of
//! `tools/dv_quality/metrics.py`) on the active picture inside any letterbox.
//! Bars carry no picture, and Delta E ITP is so steep near 0 nits that bar
//! pixels at 0.00001 vs 0.004 nits score 10 each.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// Where the verdict lives: beside the title's other Dolby Vision facts in
/// its probe document. A reprobe or source change rewrites the document and
/// takes the verdict with it.
pub const PROBE_KEY: &str = "plurx_dv_fel_v1";
pub const SCHEMA: u32 = 1;
/// Absolute BT.2020/PQ inverse shared with the standalone picture proof.
/// The planar RGB intermediate prevents zscale negotiating a YUV output.
/// Older swscale RGB48 paths compress the full-range code interval and can
/// introduce colour error into the measurement itself.
pub const RGB48_FROM_PQ_YUV_FILTER: &str =
    include_str!("../../../../tools/dv_quality/bt2020_pq_rgb48.filter");
/// Sample windows per title, spread evenly through it (at (i+1)/(K+1) of the
/// duration). K comes from the window-to-window spread of the EL's gain: on
/// the measured title with the most varied windows one window's gain ranged
/// -26%..+17% with a standard deviation of 15%, so K windows give the title's
/// gain a standard error of 15%/sqrt(K). At K = 4 (7.5%) a title the EL does
/// not help at all would still clear the 10% bar about one time in eleven;
/// at K = 8 (5.3%) about one in thirty-four. A title is measured once, in
/// the background, in about two minutes.
pub const WINDOWS: usize = 8;
/// A title is admitted only on at least this many lit windows. A window whose
/// reference is dark (a fade or a title card) is replaced by its alternate
/// half a spacing later; a title with fewer lit windows than this gets a
/// stored refusal instead of being measured again on every play.
pub const MIN_WINDOWS: usize = 6;
/// Pictures per sample window (the VOD window: 2 s at 24 fps).
pub const WINDOW_FRAMES: u32 = 48;
/// One sample every 32 pixels in each direction (8 100 per 4K frame, about
/// 3 million per title): the measurement tools' sampling.
pub const LATTICE_STRIDE: usize = 32;
/// 16-bit PQ code below which a whole row or column is letterbox (~0.03 nits).
pub const ACTIVE_THRESHOLD: u16 = 1024;
/// The served picture's mean Delta E ITP must be at least this much smaller
/// than the EL-dropped picture's.
pub const MIN_MEAN_GAIN: f64 = 0.10;
/// Two standard deviations (2 sigma) of the served p99 across repeated
/// encodes of the same window. hevc_vaapi on radeonsi is deterministic: three
/// encodes of each of four windows (two titles) were byte-identical, so
/// sigma = 0 and the served p99 may not exceed the EL-dropped p99 at all.
pub const P99_NOISE_TOLERANCE: f64 = 0.0;

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 32.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 128.0;
const PQ_C3: f64 = 2392.0 / 128.0;
const RGB_TO_LMS: [[f64; 3]; 3] = [
    [1688.0, 2146.0, 262.0],
    [683.0, 2951.0, 462.0],
    [99.0, 309.0, 3688.0],
];
const LMS_P_TO_ICTCP: [[f64; 3]; 3] = [
    [2048.0, 2048.0, 0.0],
    [6610.0, -13613.0, 7003.0],
    [17933.0, -17390.0, -543.0],
];

/// Normalized PQ code [0,1] to absolute cd/m2.
pub fn pq_eotf(code: f64) -> f64 {
    let p = code.clamp(0.0, 1.0).powf(1.0 / PQ_M2);
    10000.0 * ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1)
}

fn pq_inverse_eotf(nits: f64) -> f64 {
    let p = (nits.clamp(0.0, 10000.0) / 10000.0).powf(PQ_M1);
    ((PQ_C1 + PQ_C2 * p) / (1.0 + PQ_C3 * p)).powf(PQ_M2)
}

fn matrix(m: &[[f64; 3]; 3], v: [f64; 3]) -> [f64; 3] {
    let row = |r: &[f64; 3]| (r[0] * v[0] + r[1] * v[1] + r[2] * v[2]) / 4096.0;
    [row(&m[0]), row(&m[1]), row(&m[2])]
}

/// Absolute BT.2020 RGB (cd/m2) to ICtCp.
pub fn rgb_nits_to_ictcp(rgb: [f64; 3]) -> [f64; 3] {
    let lms = matrix(&RGB_TO_LMS, rgb);
    matrix(&LMS_P_TO_ICTCP, lms.map(pq_inverse_eotf))
}

/// BT.2124: Ct is half-scaled exactly once.
pub fn delta_e_itp(reference: [f64; 3], candidate: [f64; 3]) -> f64 {
    let d = [
        candidate[0] - reference[0],
        candidate[1] - reference[1],
        candidate[2] - reference[2],
    ];
    720.0 * (d[0] * d[0] + (d[1] / 2.0) * (d[1] / 2.0) + d[2] * d[2]).sqrt()
}

static PQ_NITS: LazyLock<Vec<f64>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|code| pq_eotf(f64::from(code) / 65535.0))
        .collect()
});

/// One 16-bit PQ R'G'B' sample to ICtCp.
pub fn rgb48_to_ictcp(sample: [u16; 3]) -> [f64; 3] {
    rgb_nits_to_ictcp(sample.map(|code| PQ_NITS[usize::from(code)]))
}

/// A frame's sample lattice: every `LATTICE_STRIDE`th pixel from a raw
/// little-endian rgb48 frame, starting half a stride in.
#[derive(Debug, Clone, PartialEq)]
pub struct Lattice {
    pub columns: usize,
    pub rows: usize,
    pub samples: Vec<[u16; 3]>,
}

impl Lattice {
    pub fn from_rgb48(frame: &[u8], width: usize, height: usize) -> Option<Self> {
        if frame.len() != width * height * 6 || width < LATTICE_STRIDE || height < LATTICE_STRIDE {
            return None;
        }
        let offset = LATTICE_STRIDE / 2;
        let columns = (width - offset).div_ceil(LATTICE_STRIDE);
        let rows = (height - offset).div_ceil(LATTICE_STRIDE);
        let mut samples = Vec::with_capacity(columns * rows);
        for y in (offset..height).step_by(LATTICE_STRIDE) {
            for x in (offset..width).step_by(LATTICE_STRIDE) {
                let at = (y * width + x) * 6;
                let word = |i: usize| u16::from_le_bytes([frame[at + i], frame[at + i + 1]]);
                samples.push([word(0), word(2), word(4)]);
            }
        }
        Some(Self {
            columns,
            rows,
            samples,
        })
    }
}

/// Where the `WINDOWS` sample windows start, in milliseconds: slot `i` at
/// (i+1)/(K+1) of the title, and its alternate half a spacing later, used
/// when the primary's reference is dark.
pub fn sample_positions(duration_ms: i64, count: usize) -> Vec<[i64; 2]> {
    if duration_ms <= 0 || count == 0 {
        return Vec::new();
    }
    let slots = count as i128 + 1;
    (0..count as i128)
        .map(|i| {
            let at = |twice: i128| (i128::from(duration_ms) * twice / (2 * slots)) as i64;
            [at(2 * (i + 1)), at(2 * (i + 1) + 1)]
        })
        .collect()
}

/// The window's brightest reference picture (largest sum of samples), whose
/// letterbox is the window's: a fade-in's first frame says nothing about it.
pub fn brightest(frames: &[Lattice]) -> Option<&Lattice> {
    frames.iter().max_by_key(|frame| {
        frame
            .samples
            .iter()
            .map(|rgb| u64::from(*rgb.iter().max().unwrap_or(&0)))
            .sum::<u64>()
    })
}

/// The lattice rectangle inside any letterbox or pillarbox of a reference
/// frame: rows and columns holding a sample above `ACTIVE_THRESHOLD`.
/// `None` for an all-dark frame.
pub fn active_region(reference: &Lattice) -> Option<(usize, usize, usize, usize)> {
    let lit = |x: usize, y: usize| {
        reference.samples[y * reference.columns + x]
            .iter()
            .any(|code| *code > ACTIVE_THRESHOLD)
    };
    let rows: Vec<usize> = (0..reference.rows)
        .filter(|y| (0..reference.columns).any(|x| lit(x, *y)))
        .collect();
    let (top, bottom) = (*rows.first()?, *rows.last()? + 1);
    let columns: Vec<usize> = (0..reference.columns)
        .filter(|x| (top..bottom).any(|y| lit(*x, y)))
        .collect();
    Some((*columns.first()?, top, *columns.last()? + 1, bottom))
}

/// Delta E ITP of every active-picture sample of one candidate frame.
pub fn active_deltas(
    reference: &Lattice,
    candidate: &Lattice,
    region: (usize, usize, usize, usize),
    out: &mut Vec<f64>,
) -> bool {
    if reference.columns != candidate.columns || reference.rows != candidate.rows {
        return false;
    }
    let (x0, y0, x1, y1) = region;
    for y in y0..y1.min(reference.rows) {
        for x in x0..x1.min(reference.columns) {
            let at = y * reference.columns + x;
            out.push(delta_e_itp(
                rgb48_to_ictcp(reference.samples[at]),
                rgb48_to_ictcp(candidate.samples[at]),
            ));
        }
    }
    true
}

/// Mean and 99th percentile (sorted index floor(0.99 (n-1))).
pub fn mean_p99(deltas: &mut [f64]) -> Option<(f64, f64)> {
    if deltas.is_empty() || deltas.iter().any(|d| !d.is_finite()) {
        return None;
    }
    deltas.sort_by(f64::total_cmp);
    let mean = deltas.iter().sum::<f64>() / deltas.len() as f64;
    Some((mean, deltas[(0.99 * (deltas.len() - 1) as f64) as usize]))
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowScore {
    pub start_ms: i64,
    pub served_mean: f64,
    pub served_p99: f64,
    pub dropped_mean: f64,
    pub dropped_p99: f64,
    pub samples: u64,
}

/// One title's measured answer, keyed to the source it measured and the
/// renderer and recipe that would serve it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FelVerdict {
    pub schema: u32,
    pub identity: String,
    pub source_size: i64,
    pub source_mtime: i64,
    pub admitted: bool,
    pub served_mean: f64,
    pub dropped_mean: f64,
    pub served_p99: f64,
    pub dropped_p99: f64,
    pub p99_tolerance: f64,
    pub measured_at_ms: i64,
    pub windows: Vec<WindowScore>,
    /// Set when this answer was not measured for `identity` itself: the
    /// identity of the stored measurement that covers it (see
    /// [`verdict_for`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub derived_from: Option<String>,
    /// Set when the FEL renderer refused this title's Dolby Vision content
    /// (its own refusal message, or a pairing refusal when a sample window's
    /// layers do not match): a stored refusal with no windows, so the title is
    /// not rendered again until its reconstruction identity changes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// Admit reconstruction only if the served picture's mean Delta E ITP is at
/// least `MIN_MEAN_GAIN` smaller than the EL-dropped picture's and its p99 is
/// no worse than the EL-dropped p99 plus `P99_NOISE_TOLERANCE`.
pub fn admits(served_mean: f64, dropped_mean: f64, served_p99: f64, dropped_p99: f64) -> bool {
    [served_mean, dropped_mean, served_p99, dropped_p99]
        .iter()
        .all(|value| value.is_finite() && *value >= 0.0)
        && served_mean <= dropped_mean * (1.0 - MIN_MEAN_GAIN)
        && served_p99 <= dropped_p99 + P99_NOISE_TOLERANCE
}

/// Why a stored verdict refuses a title's reconstruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FelRefusal {
    /// The renderer cannot reconstruct the title's Dolby Vision metadata.
    RendererRefused,
    /// The title's base and enhancement layers do not match somewhere.
    LayersDoNotMatch,
    /// Too few sample windows had picture to measure.
    TooLittlePicture,
    /// Measured: the reconstruction does not beat the plain conversion.
    AddsLessThanItLoses,
}

/// A stored verdict's answer, without its measurements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FelOutcome {
    Admitted,
    Refused(FelRefusal),
}

impl FelVerdict {
    /// What this verdict decides for a play of the title.
    pub fn outcome(&self) -> FelOutcome {
        if self.admitted {
            FelOutcome::Admitted
        } else if self.pairing_refusal().is_some() {
            FelOutcome::Refused(FelRefusal::LayersDoNotMatch)
        } else if self.refused.is_some() {
            FelOutcome::Refused(FelRefusal::RendererRefused)
        } else if self.windows.len() < MIN_WINDOWS {
            FelOutcome::Refused(FelRefusal::TooLittlePicture)
        } else {
            FelOutcome::Refused(FelRefusal::AddsLessThanItLoses)
        }
    }

    /// The stored refusal's message, if the title's layers did not match.
    fn pairing_refusal(&self) -> Option<&str> {
        super::dv_processing::el_pairing_refusal_message(self.refused.as_deref()?)
    }

    /// Pool every window's active-picture samples into one title verdict.
    pub fn from_windows(
        identity: String,
        source_size: i64,
        source_mtime: i64,
        measured_at_ms: i64,
        windows: Vec<WindowScore>,
        served: &mut [f64],
        dropped: &mut [f64],
    ) -> Option<Self> {
        if windows.is_empty() || served.len() != dropped.len() {
            return None;
        }
        let (served_mean, served_p99) = mean_p99(served)?;
        let (dropped_mean, dropped_p99) = mean_p99(dropped)?;
        let round = |v: f64| (v * 10_000.0).round() / 10_000.0;
        Some(Self {
            schema: SCHEMA,
            identity,
            source_size,
            source_mtime,
            admitted: windows.len() >= MIN_WINDOWS
                && admits(served_mean, dropped_mean, served_p99, dropped_p99),
            served_mean: round(served_mean),
            dropped_mean: round(dropped_mean),
            served_p99: round(served_p99),
            dropped_p99: round(dropped_p99),
            p99_tolerance: P99_NOISE_TOLERANCE,
            measured_at_ms,
            windows,
            derived_from: None,
            refused: None,
        })
    }

    /// A title with no lit sample window at all: a stored refusal, so it is
    /// not measured again until its source, renderer, recipe or encoder
    /// changes.
    pub fn unmeasurable(
        identity: String,
        source_size: i64,
        source_mtime: i64,
        measured_at_ms: i64,
    ) -> Self {
        Self {
            schema: SCHEMA,
            identity,
            source_size,
            source_mtime,
            admitted: false,
            served_mean: 0.0,
            dropped_mean: 0.0,
            served_p99: 0.0,
            dropped_p99: 0.0,
            p99_tolerance: P99_NOISE_TOLERANCE,
            measured_at_ms,
            windows: Vec::new(),
            derived_from: None,
            refused: None,
        }
    }

    /// A title whose Dolby Vision content the FEL renderer refuses
    /// (`reason` is the renderer's own refusal, or an
    /// [`super::dv_processing::el_pairing_refusal`]): a stored refusal, so it is
    /// not rendered again until its source, recipe, encoder class or
    /// reconstruction version changes (the version is bumped whenever what
    /// the renderer refuses changes).
    pub fn renderer_refused(
        identity: String,
        source_size: i64,
        source_mtime: i64,
        measured_at_ms: i64,
        reason: &str,
    ) -> Self {
        Self {
            refused: Some(reason.to_owned()),
            ..Self::unmeasurable(identity, source_size, source_mtime, measured_at_ms)
        }
    }

    /// Why a refused title plays the plain conversion, for its FEL row.
    pub fn refusal(&self) -> String {
        if let Some(checked) = self.pairing_refusal() {
            return format!(
                "this title's enhancement layer does not match its picture ({checked}), \
                 so the title plays without it"
            );
        }
        if let Some(reason) = &self.refused {
            return format!(
                "the FEL renderer refuses this title's Dolby Vision metadata ({reason}), \
                 so its enhancement layer cannot be reconstructed"
            );
        }
        if self.windows.len() < MIN_WINDOWS {
            return format!(
                "too little of this title is lit to measure whether its enhancement layer \
                 survives re-encoding ({} of {} sample windows had picture; {} needed)",
                self.windows.len(),
                WINDOWS,
                MIN_WINDOWS
            );
        }
        format!(
            "the enhancement layer adds less than re-encoding loses for this title \
             (measured ΔE ITP mean {:.2} reconstructed vs {:.2} without the EL, p99 {:.2} vs {:.2})",
            self.served_mean, self.dropped_mean, self.served_p99, self.dropped_p99
        )
    }
}

/// The class of hardware encoder a verdict was measured on: what changes the
/// encoded picture, and nothing that only names one machine. Two nodes with
/// the same GPU model, encoder family and driver release share verdicts; a
/// render-node path, a PCI slot, a GPU serial, a kernel or LLVM build, or an
/// FFmpeg patch rebuild does not split them; an FFmpeg release (its encoder
/// defaults, rate control and filters) does. Stored in clear beside each
/// verdict so a verdict says which hardware measured it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncoderClass {
    /// `Vaapi` or `Nvenc`.
    pub family: String,
    /// PCI `vendor:device` of the GPU that encodes (e.g. `0x1002:0x15bf`).
    pub gpu: String,
    /// Driver name and release, major.minor (see [`driver_class`]).
    pub driver: String,
    /// FFmpeg release, major.minor (see [`ffmpeg_class`]).
    pub ffmpeg: String,
}

/// `ffmpeg -version`'s first line reduced to `FFmpeg <major.minor>`
/// (`ffmpeg version 8.0.1-3 Copyright …` is `FFmpeg 8.0`). A line with no
/// parseable release keeps its whole text, so an unknown build never shares
/// a class by accident.
pub fn ffmpeg_class(version_line: &str) -> String {
    let line = version_line.trim();
    line.split_whitespace()
        .skip_while(|word| *word != "version")
        .nth(1)
        .and_then(|token| {
            let token = token.trim_start_matches(['n', 'N']);
            let mut parts = token.split(|c: char| !c.is_ascii_digit());
            let major = parts.next().filter(|part| !part.is_empty())?;
            let minor = parts.next().filter(|part| !part.is_empty())?;
            Some(format!("FFmpeg {major}.{minor}"))
        })
        .unwrap_or_else(|| line.to_owned())
}

/// A driver description reduced to its name and major.minor release: the
/// part that decides how the encoder behaves. `Mesa Gallium driver 25.1.3 for
/// AMD Radeon 780M (radeonsi, phoenix, LLVM 19.1.1, DRM 3.61, 6.14.0)` is
/// `Mesa 25.1`; an iHD driver is `Intel iHD <major.minor>`; the NVIDIA kernel
/// module is `NVIDIA <major.minor>`. A description none of these parse keeps
/// its whole text, so an unknown driver never shares a class by accident.
pub fn driver_class(description: &str) -> String {
    fn release(text: &str) -> Option<String> {
        text.split(|c: char| !(c.is_ascii_digit() || c == '.'))
            .find_map(|token| {
                let mut parts = token.split('.').filter(|part| !part.is_empty());
                let major = parts.next()?;
                let minor = parts.next()?;
                Some(format!("{major}.{minor}"))
            })
    }
    let description = description.trim();
    for (marker, name) in [("Mesa", "Mesa"), ("iHD", "Intel iHD"), ("NVIDIA", "NVIDIA")] {
        if let Some(at) = description.find(marker) {
            if let Some(version) = release(&description[at + marker.len()..]) {
                return format!("{name} {version}");
            }
        }
    }
    description.to_owned()
}

/// The FEL reconstruction, the route recipe and the encoder class a verdict
/// holds for. `reconstruction` is the reviewed version of the code that
/// renders the measured picture (`FEL_RECONSTRUCTION_VERSION` in plurxd),
/// not the identity of the whole helper bundle: M7, refit and title-scanner
/// changes, and rebuilds that render the same bytes, keep every verdict.
pub fn identity(reconstruction: &str, recipe: &str, encoder: &EncoderClass) -> String {
    hex::encode(Sha256::digest(
        serde_json::to_vec(&(
            "plurx-dv-fel-qualification-v4",
            reconstruction,
            recipe,
            encoder,
        ))
        .expect("bounded identity"),
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub enum VerdictState {
    /// No verdict for this source with this renderer and recipe.
    Missing,
    Current(FelVerdict),
}

pub const VARIANTS_KEY: &str = "plurx_dv_fel_variants_v3";
pub const REQUESTS_KEY: &str = "plurx_dv_fel_requests_v3";
pub const MAX_RECIPE_VARIANTS: usize = 8;

/// Exact renderer export and picture clock measured by the receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FelRecipeOutput {
    pub video_stream: u32,
    pub width: u32,
    pub height: u32,
    pub rate: (u32, u32),
}
impl FelRecipeOutput {
    pub fn new(video_stream: u32, raster: (u32, u32), rate: (u32, u32)) -> Self {
        let (mut a, mut b) = rate;
        while b != 0 {
            (a, b) = (b, a % b);
        }
        let divisor = a.max(1);
        Self {
            video_stream,
            width: raster.0,
            height: raster.1,
            rate: (rate.0 / divisor, rate.1 / divisor),
        }
    }
    pub const EXPORT: &'static str = super::dv_processing::FEL_YUV420P10_EXPORT;
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FelRecipeRequest {
    pub identity: String,
    pub backend_identity: String,
    pub source_size: i64,
    pub source_mtime: i64,
    pub envelope: super::EnhancementRateEnvelope,
    pub output: FelRecipeOutput,
    /// [`RECIPE_VERSION`] on every request this build writes; absent (0) on a
    /// v3 request, which no longer validates. The store keeps only versioned
    /// requests once a versioned one is added or answered.
    #[serde(default)]
    pub recipe_version: u32,
}
/// The request and identity format written since the FEL identity was
/// narrowed to the reconstruction version and encoder class.
pub const RECIPE_VERSION: u32 = 4;
impl FelRecipeRequest {
    pub fn new(
        backend_identity: String,
        source_size: i64,
        source_mtime: i64,
        envelope: super::EnhancementRateEnvelope,
        output: FelRecipeOutput,
    ) -> Self {
        let identity = hex::encode(Sha256::digest(
            serde_json::to_vec(&(
                "fel-video-recipe-v4",
                FelRecipeOutput::EXPORT,
                output,
                &backend_identity,
                envelope.identity(),
            ))
            .expect("bounded recipe"),
        ));
        Self {
            identity,
            backend_identity,
            source_size,
            source_mtime,
            envelope,
            output,
            recipe_version: RECIPE_VERSION,
        }
    }
    pub fn valid(&self) -> bool {
        self.source_size >= 0
            && self.source_mtime >= 0
            && self.backend_identity.len() == 64
            && self.backend_identity.bytes().all(|b| b.is_ascii_hexdigit())
            && *self
                == Self::new(
                    self.backend_identity.clone(),
                    self.source_size,
                    self.source_mtime,
                    self.envelope,
                    self.output,
                )
            && self
                .envelope
                .dv_level()
                .is_some_and(|v| (1..=13).contains(&v))
            && self.envelope.target_kbps() > 0
            && self.envelope.peak_kbps() >= self.envelope.target_kbps()
            && self.envelope.buffer_kbits() > 0
            && self.envelope.hevc_level() != "invalid"
            && self.output.width >= 64
            && self.output.height >= 64
            && self.output.width.is_multiple_of(2)
            && self.output.height.is_multiple_of(2)
            && self.output.rate.0 > 0
            && self.output.rate.1 > 0
            && self.output
                == FelRecipeOutput::new(
                    self.output.video_stream,
                    (self.output.width, self.output.height),
                    self.output.rate,
                )
            && self
                .envelope
                .validate_picture(self.output.width, self.output.height, self.output.rate)
                .is_ok()
    }
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FelRecipeVerdict {
    pub request: FelRecipeRequest,
    pub verdict: FelVerdict,
    /// The hardware that measured it, in clear. Absent only on a verdict
    /// written before v4; storing a v4 verdict drops those from the title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub encoder: Option<EncoderClass>,
}

/// Whether a stored measurement answers `request` without measuring it: same
/// renderer/recipe/encoder class, same source and output, and an envelope on
/// the right side of the one measured. Only the served (re-encoded) picture's
/// error moves with rate; the EL-dropped reference is not encoded. So an
/// admission measured at some rate holds at any rate that is at least as
/// high in target, peak and buffer, a refusal holds at any rate that is at
/// most as high in all three, and an unmeasurable title (too few lit
/// windows) is unmeasurable at every rate.
pub fn covers(stored: &FelRecipeVerdict, request: &FelRecipeRequest) -> bool {
    let (have, want) = (stored.request.envelope, request.envelope);
    let at_least = want.target_kbps() >= have.target_kbps()
        && want.peak_kbps() >= have.peak_kbps()
        && want.buffer_kbits() >= have.buffer_kbits();
    let at_most = want.target_kbps() <= have.target_kbps()
        && want.peak_kbps() <= have.peak_kbps()
        && want.buffer_kbits() <= have.buffer_kbits();
    stored.request.valid()
        && stored.verdict.schema == SCHEMA
        && stored.verdict.identity == stored.request.identity
        && stored.request.backend_identity == request.backend_identity
        && stored.request.output == request.output
        && stored.request.source_size == request.source_size
        && stored.request.source_mtime == request.source_mtime
        && stored.verdict.source_size == request.source_size
        && stored.verdict.source_mtime == request.source_mtime
        && if stored.verdict.windows.len() < MIN_WINDOWS {
            true
        } else if stored.verdict.admitted {
            at_least
        } else {
            at_most
        }
}

/// The title's answer for `request`: its own stored verdict, else the newest
/// stored measurement that [`covers`] it, re-keyed to the request's identity
/// with `derived_from` naming the measurement. Missing only when nothing
/// stored answers it, which is when the title needs measuring.
pub fn verdict_for(probe_json: Option<&str>, request: &FelRecipeRequest) -> VerdictState {
    if let current @ VerdictState::Current(_) = verdict_state(
        probe_json,
        request.source_size,
        request.source_mtime,
        &request.identity,
    ) {
        return current;
    }
    probe_json
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|document| {
            document
                .get(VARIANTS_KEY)
                .and_then(|v| v.as_object())
                .cloned()
        })
        .into_iter()
        .flatten()
        .filter_map(|(_, row)| serde_json::from_value::<FelRecipeVerdict>(row).ok())
        .filter(|row| covers(row, request))
        .max_by_key(|row| (row.verdict.measured_at_ms, row.verdict.identity.clone()))
        .map_or(VerdictState::Missing, |row| {
            VerdictState::Current(FelVerdict {
                identity: request.identity.clone(),
                derived_from: Some(row.verdict.identity.clone()),
                ..row.verdict
            })
        })
}

pub fn pending_recipes(document: &str, size: i64, mtime: i64) -> Vec<FelRecipeRequest> {
    serde_json::from_str::<serde_json::Value>(document)
        .ok()
        .and_then(|doc| {
            doc.get(REQUESTS_KEY)
                .and_then(serde_json::Value::as_object)
                .cloned()
        })
        .map(|rows| {
            rows.into_iter()
                .take(MAX_RECIPE_VARIANTS)
                .filter_map(|(key, value)| {
                    serde_json::from_value::<FelRecipeRequest>(value)
                        .ok()
                        .filter(|r| {
                            r.valid()
                                && r.identity == key
                                && r.source_size == size
                                && r.source_mtime == mtime
                        })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Read a title's verdict from its stored probe document. A verdict for
/// another source size/mtime, renderer or recipe is not this title's verdict.
pub fn verdict_state(
    probe_json: Option<&str>,
    source_size: i64,
    source_mtime: i64,
    identity: &str,
) -> VerdictState {
    probe_json
        .and_then(|json| serde_json::from_str::<serde_json::Value>(json).ok())
        .and_then(|document| {
            document
                .get(VARIANTS_KEY)
                .and_then(|rows| rows.get(identity))
                .cloned()
                .and_then(|row| serde_json::from_value::<FelRecipeVerdict>(row).ok())
                .filter(|row| {
                    row.request.valid()
                        && row.request.identity == identity
                        && row.verdict.identity == identity
                })
                .and_then(|row| serde_json::to_value(row.verdict).ok())
                .or_else(|| document.get(PROBE_KEY).cloned())
        })
        .and_then(|value| serde_json::from_value::<FelVerdict>(value).ok())
        .filter(|verdict| {
            verdict.schema == SCHEMA
                && verdict.identity == identity
                && verdict.source_size == source_size
                && verdict.source_mtime == source_mtime
        })
        .map_or(VerdictState::Missing, VerdictState::Current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delta_e_matches_the_reviewed_python_metrics() {
        // tools/dv_quality/metrics.py, same inputs.
        let ictcp = rgb_nits_to_ictcp([100.0, 50.0, 10.0]);
        for (got, want) in ictcp.iter().zip([
            0.4586408065752814,
            -0.15776046154935652,
            0.11425574015732316,
        ]) {
            assert!((got - want).abs() < 1e-12, "{got} {want}");
        }
        let bar = delta_e_itp(
            rgb_nits_to_ictcp([0.004, 0.005, 0.0034]),
            rgb_nits_to_ictcp([1e-5, 0.0, 2e-5]),
        );
        assert!((bar - 10.314323883388658).abs() < 1e-9, "{bar}");
        assert!((pq_eotf(0.5) - 92.24570899406527).abs() < 1e-9);
        assert_eq!(
            rgb48_to_ictcp([0, 0, 0]),
            rgb_nits_to_ictcp([0.0, 0.0, 0.0])
        );
    }

    #[test]
    fn the_lattice_and_letterbox_follow_the_picture() {
        let (width, height) = (128, 128);
        let mut frame = vec![0u8; width * height * 6];
        // A letterboxed picture: rows 32..96 lit.
        for y in 32..96 {
            for x in 0..width {
                let at = (y * width + x) * 6;
                frame[at..at + 2].copy_from_slice(&30000u16.to_le_bytes());
            }
        }
        let lattice = Lattice::from_rgb48(&frame, width, height).expect("lattice");
        assert_eq!((lattice.columns, lattice.rows), (4, 4));
        // Samples at y = 16, 48, 80, 112: the middle two rows are picture.
        assert_eq!(active_region(&lattice), Some((0, 1, 4, 3)));
        assert!(Lattice::from_rgb48(&frame[1..], width, height).is_none());
        assert_eq!(
            active_region(
                &Lattice::from_rgb48(&vec![0; width * height * 6], width, height)
                    .expect("dark lattice")
            ),
            None
        );
        let mut deltas = Vec::new();
        assert!(active_deltas(&lattice, &lattice, (0, 1, 4, 3), &mut deltas));
        assert_eq!(deltas.len(), 8);
        assert!(deltas.iter().all(|d| *d == 0.0));
    }

    #[test]
    fn admission_needs_a_ten_percent_mean_gain_and_no_worse_p99() {
        // A clearly helpful EL; the measured Beekeeper window (served worse).
        assert!(admits(2.68, 3.27, 7.10, 7.34));
        assert!(!admits(2.90, 1.79, 7.78, 9.60));
        // Better on the mean but worse at p99: refused (sigma is 0).
        assert!(!admits(2.68, 3.27, 7.35, 7.34));
        // Exactly 10% passes; 9.9% does not.
        assert!(admits(9.0, 10.0, 5.0, 5.0));
        assert!(!admits(9.01, 10.0, 5.0, 5.0));
        // p99 within the tolerance passes, beyond it does not.
        assert_eq!(
            P99_NOISE_TOLERANCE, 0.0,
            "2 sigma of byte-identical encodes"
        );
        assert!(admits(1.0, 2.0, 5.0 + P99_NOISE_TOLERANCE, 5.0));
        assert!(!admits(1.0, 2.0, 5.0 + P99_NOISE_TOLERANCE + 0.01, 5.0));
        assert!(!admits(f64::NAN, 2.0, 1.0, 1.0));
        let mut values = [3.0, 1.0, 2.0];
        assert_eq!(mean_p99(&mut values), Some((2.0, 2.0)));
        assert_eq!(mean_p99(&mut []), None);
    }

    #[test]
    fn biased_rgb_conversion_verdicts_are_not_reused() {
        let old_identity = hex::encode(Sha256::digest(
            serde_json::to_vec(&(
                "plurx-dv-fel-qualification-v2",
                "renderer",
                "recipe",
                "encoder",
            ))
            .expect("old identity"),
        ));
        let current_identity = identity("renderer", "recipe", &class("Mesa 26.0"));
        let mut verdict = FelVerdict::unmeasurable(old_identity, 10, 20, 30);
        let document = serde_json::json!({PROBE_KEY: verdict}).to_string();
        assert_eq!(
            verdict_state(Some(&document), 10, 20, &current_identity),
            VerdictState::Missing
        );
        verdict.identity = current_identity.clone();
        let document = serde_json::json!({PROBE_KEY: verdict}).to_string();
        assert_eq!(
            verdict_state(Some(&document), 10, 20, &current_identity),
            VerdictState::Current(verdict)
        );
    }

    fn class(driver: &str) -> EncoderClass {
        EncoderClass {
            family: "Vaapi".into(),
            gpu: "0x1002:0x15bf".into(),
            driver: driver.into(),
            ffmpeg: "FFmpeg 8.0".into(),
        }
    }

    fn recipe(backend: &str, target_kbps: u32) -> FelRecipeRequest {
        let envelope = crate::transcode::EnhancementRateEnvelope::resolve(
            target_kbps,
            crate::transcode::EnhancementRateProvenance::ContainerAverageVideoUpperBound,
            3840,
            2160,
            (24, 1),
            true,
            crate::transcode::EnhancementRateLimits::default(),
        )
        .expect("envelope");
        FelRecipeRequest::new(
            backend.repeat(64),
            100,
            1,
            envelope,
            FelRecipeOutput::new(0, (3840, 2160), (24, 1)),
        )
    }

    fn stored(request: &FelRecipeRequest, admitted: bool, windows: usize) -> FelRecipeVerdict {
        let score = WindowScore {
            start_ms: 0,
            served_mean: 1.0,
            served_p99: 1.0,
            dropped_mean: 2.0,
            dropped_p99: 2.0,
            samples: 1,
        };
        FelRecipeVerdict {
            request: request.clone(),
            verdict: FelVerdict {
                admitted,
                windows: vec![score; windows],
                ..FelVerdict::unmeasurable(request.identity.clone(), 100, 1, 5)
            },
            encoder: Some(class("Mesa 26.0")),
        }
    }

    #[test]
    fn a_pairing_refusal_answers_every_rate_and_says_the_layers_do_not_match() {
        let (low, high) = (recipe("a", 40_000), recipe("a", 90_000));
        let mut refused = stored(&low, false, 0);
        let reason = super::super::dv_processing::el_pairing_refusal("checked at 3509 s");
        refused.verdict = FelVerdict::renderer_refused(low.identity.clone(), 100, 1, 5, &reason);
        assert!(covers(&refused, &low) && covers(&refused, &high));
        assert_eq!(
            refused.verdict.outcome(),
            FelOutcome::Refused(FelRefusal::LayersDoNotMatch)
        );
        assert_eq!(
            refused.verdict.refusal(),
            "this title's enhancement layer does not match its picture (checked at 3509 s), \
             so the title plays without it"
        );
    }

    #[test]
    fn a_renderer_refusal_answers_every_rate_and_says_why() {
        let (low, high) = (recipe("a", 40_000), recipe("a", 90_000));
        let mut refused = stored(&low, false, 0);
        refused.verdict =
            FelVerdict::renderer_refused(low.identity.clone(), 100, 1, 5, "fresh P7 FEL profile");
        assert!(covers(&refused, &low));
        assert!(covers(&refused, &high), "no rate changes the metadata");
        let text = refused.verdict.refusal();
        assert!(
            text.contains("refuses this title's Dolby Vision metadata (fresh P7 FEL profile)"),
            "{text}"
        );
        assert_eq!(
            refused.verdict.outcome(),
            FelOutcome::Refused(FelRefusal::RendererRefused)
        );
        let json = serde_json::to_string(&refused.verdict).expect("serialize");
        let back: FelVerdict = serde_json::from_str(&json).expect("round trip");
        assert_eq!(back.refused.as_deref(), Some("fresh P7 FEL profile"));
        let plain = serde_json::to_string(&FelVerdict::unmeasurable("i".into(), 1, 2, 3))
            .expect("serialize");
        assert!(!plain.contains("refused"), "{plain}");
    }

    #[test]
    fn a_measurement_answers_the_rates_on_its_side_of_it() {
        let (low, mid, high) = (
            recipe("a", 40_000),
            recipe("a", 60_000),
            recipe("a", 90_000),
        );
        assert_ne!(low.identity, mid.identity);
        let admit = stored(&mid, true, MIN_WINDOWS);
        assert!(covers(&admit, &mid));
        assert!(covers(&admit, &high), "more rate keeps an admission");
        assert!(!covers(&admit, &low), "less rate must be measured");
        let refuse = stored(&mid, false, MIN_WINDOWS);
        assert!(covers(&refuse, &low), "less rate keeps a refusal");
        assert!(!covers(&refuse, &high), "more rate must be measured");
        let dark = stored(&mid, false, 0);
        assert!(covers(&dark, &low) && covers(&dark, &high));
        // Another encoder class or renderer is never covered.
        assert!(!covers(&admit, &recipe("b", 90_000)));
        // The play's own lookup re-keys the covering answer to its request.
        let document = serde_json::json!({VARIANTS_KEY: {mid.identity.clone(): admit}}).to_string();
        match verdict_for(Some(&document), &high) {
            VerdictState::Current(verdict) => {
                assert!(verdict.admitted);
                assert_eq!(verdict.identity, high.identity);
                assert_eq!(verdict.derived_from.as_deref(), Some(mid.identity.as_str()));
            }
            VerdictState::Missing => panic!("an admission at a lower rate covers"),
        }
        assert_eq!(verdict_for(Some(&document), &low), VerdictState::Missing);
    }

    #[test]
    fn a_driver_class_is_its_name_and_major_minor_release() {
        assert_eq!(
            driver_class(
                "Mesa Gallium driver 25.1.3 for AMD Radeon 780M (radeonsi, phoenix, \
                 LLVM 19.1.1, DRM 3.61, 6.14.0-37-generic)"
            ),
            "Mesa 25.1"
        );
        // A point release, kernel or LLVM build keeps the class.
        assert_eq!(
            driver_class(
                "Mesa Gallium driver 25.1.7 for AMD Radeon 780M (radeonsi, phoenix, \
                 LLVM 20.1.2, DRM 3.63, 6.17.0)"
            ),
            "Mesa 25.1"
        );
        assert_eq!(
            driver_class("Intel iHD driver for Intel(R) Gen Graphics - 25.2.6 ()"),
            "Intel iHD 25.2"
        );
        assert_eq!(
            driver_class(
                "NVRM version: NVIDIA UNIX x86_64 Kernel Module  570.86.15  Wed Jan 22 2025"
            ),
            "NVIDIA 570.86"
        );
        assert_eq!(driver_class(" unknown driver "), "unknown driver");
    }

    #[test]
    fn an_ffmpeg_class_is_its_major_minor_release() {
        assert_eq!(
            ffmpeg_class("ffmpeg version 8.0.1-3 Copyright (c) 2000-2025 the FFmpeg developers"),
            "FFmpeg 8.0"
        );
        assert_eq!(
            ffmpeg_class("ffmpeg version n7.1.2 Copyright"),
            "FFmpeg 7.1"
        );
        assert_eq!(
            ffmpeg_class("ffmpeg version N-118000-gabc"),
            "ffmpeg version N-118000-gabc"
        );
        assert_eq!(ffmpeg_class(" something else "), "something else");
    }

    #[test]
    fn a_verdict_is_keyed_to_its_reconstruction_recipe_and_encoder_class() {
        let encoder = class("Mesa 26.0");
        let id = identity("renderer-a", "recipe-1", &encoder);
        assert_ne!(id, identity("renderer-b", "recipe-1", &encoder));
        assert_ne!(id, identity("renderer-a", "recipe-2", &encoder));
        // Another driver release, GPU model, encoder family or FFmpeg
        // release re-qualifies.
        for other in [
            class("Mesa 26.1"),
            EncoderClass {
                ffmpeg: "FFmpeg 8.1".into(),
                ..class("Mesa 26.0")
            },
            EncoderClass {
                gpu: "0x1002:0x1900".into(),
                ..class("Mesa 26.0")
            },
            EncoderClass {
                family: "Nvenc".into(),
                ..class("Mesa 26.0")
            },
        ] {
            assert_ne!(id, identity("renderer-a", "recipe-1", &other));
        }
        // The same class on another machine is the same identity.
        assert_eq!(id, identity("renderer-a", "recipe-1", &class("Mesa 26.0")));
        let window = WindowScore {
            start_ms: 1000,
            served_mean: 1.0,
            served_p99: 2.0,
            dropped_mean: 2.0,
            dropped_p99: 2.0,
            samples: 3,
        };
        let verdict = FelVerdict::from_windows(
            id.clone(),
            10,
            20,
            30,
            vec![window; MIN_WINDOWS],
            &mut [1.0, 1.0, 1.0],
            &mut [2.0, 2.0, 2.0],
        )
        .expect("verdict");
        assert!(verdict.admitted);
        let document = serde_json::json!({"streams": [], PROBE_KEY: verdict}).to_string();
        assert_eq!(
            verdict_state(Some(&document), 10, 20, &id),
            VerdictState::Current(verdict.clone())
        );
        // Another source, renderer/recipe or schema: no verdict for this play.
        assert_eq!(
            verdict_state(Some(&document), 11, 20, &id),
            VerdictState::Missing
        );
        assert_eq!(
            verdict_state(Some(&document), 10, 21, &id),
            VerdictState::Missing
        );
        assert_eq!(
            verdict_state(
                Some(&document),
                10,
                20,
                &identity("renderer-b", "recipe-1", &class("Mesa 26.0"))
            ),
            VerdictState::Missing
        );
        assert_eq!(verdict_state(None, 10, 20, &id), VerdictState::Missing);
        assert_eq!(
            verdict_state(Some("{}"), 10, 20, &id),
            VerdictState::Missing
        );
        let refused = FelVerdict::from_windows(id, 10, 20, 30, vec![], &mut [], &mut []);
        assert!(refused.is_none(), "no windows, no verdict");
        let no = FelVerdict {
            admitted: false,
            served_mean: 3.06,
            dropped_mean: 1.81,
            served_p99: 10.65,
            dropped_p99: 5.98,
            ..verdict
        };
        assert!(
            no.refusal().contains("adds less than re-encoding loses"),
            "{}",
            no.refusal()
        );
        assert_eq!(
            no.outcome(),
            FelOutcome::Refused(FelRefusal::AddsLessThanItLoses)
        );
    }

    #[test]
    fn dark_windows_fall_back_to_their_alternates_and_too_few_lit_ones_refuse() {
        // Primary at (i+1)/(K+1), alternate half a spacing later.
        assert_eq!(
            sample_positions(9_000, 2),
            vec![[3_000, 4_500], [6_000, 7_500]]
        );
        assert_eq!(sample_positions(7_200_000, WINDOWS).len(), WINDOWS);
        assert!(sample_positions(0, WINDOWS).is_empty());
        // The brightest picture of a fade-in sets the window's letterbox.
        let (width, height) = (128, 128);
        let dark =
            Lattice::from_rgb48(&vec![0u8; width * height * 6], width, height).expect("dark");
        let mut frame = vec![0u8; width * height * 6];
        for y in 32..96 {
            for x in 0..width {
                let at = (y * width + x) * 6;
                frame[at..at + 2].copy_from_slice(&30000u16.to_le_bytes());
            }
        }
        let lit = Lattice::from_rgb48(&frame, width, height).expect("lit");
        let fade = [dark.clone(), dark.clone(), lit];
        assert_eq!(brightest(&fade).and_then(active_region), Some((0, 1, 4, 3)));
        assert_eq!(
            brightest(&[dark.clone(), dark]).and_then(active_region),
            None
        );
        // Fewer than MIN_WINDOWS lit windows never admit, however good.
        let window = WindowScore {
            start_ms: 0,
            served_mean: 0.5,
            served_p99: 1.0,
            dropped_mean: 3.0,
            dropped_p99: 9.0,
            samples: 3,
        };
        let few = FelVerdict::from_windows(
            "id".into(),
            1,
            2,
            3,
            vec![window.clone(); MIN_WINDOWS - 1],
            &mut [0.5; 3],
            &mut [3.0; 3],
        )
        .expect("verdict");
        assert!(!few.admitted);
        assert!(
            few.refusal().contains("too little of this title is lit"),
            "{}",
            few.refusal()
        );
        assert_eq!(
            few.outcome(),
            FelOutcome::Refused(FelRefusal::TooLittlePicture)
        );
        let enough = FelVerdict::from_windows(
            "id".into(),
            1,
            2,
            3,
            vec![window; MIN_WINDOWS],
            &mut [0.5; 3],
            &mut [3.0; 3],
        )
        .expect("verdict");
        assert!(enough.admitted);
        assert_eq!(enough.outcome(), FelOutcome::Admitted);
        // No lit window at all is still a stored answer.
        let none = FelVerdict::unmeasurable("id".into(), 1, 2, 3);
        assert!(!none.admitted && none.windows.is_empty());
        assert!(
            none.refusal().contains("0 of 8 sample windows"),
            "{}",
            none.refusal()
        );
    }
}
