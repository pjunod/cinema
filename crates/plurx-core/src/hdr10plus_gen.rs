//! HDR10+ (SMPTE ST 2094-40) metadata generated from a scene's pictures.
//!
//! For a Dolby Vision title delivered as HDR10 to a display whose peak is
//! unknown, plurx writes ST 2094-40 metadata the title never carried. The
//! display then tone-maps each scene from that scene's own statistics instead
//! of the whole title's static metadata.
//!
//! Everything here follows SMPTE ST 2094-40:2020, written from the standard:
//!
//! - **Linearised** values are the ST 2084 EOTF's output in `[0, 1]` (1 is
//!   10 000 cd/m²) (§4.4), quantised to multiples of 0.00001.
//! - **MaxSCL** is the maximum of each linearised R, G, B component over the
//!   scene (§8.3); **AverageMaxRGB** the mean of every pixel's linearised
//!   maxRGB (§8.4).
//! - **DistributionMaxRGB**, ApplicationVersion 1 (§8.5.4): nine percentiles
//!   at J = 1, 5, 10, 25, 50, 75, 90, 95, 99, where J = 99 is computed at
//!   99.98 %. Vi is the ⌈n·Ji/100⌉-th smallest maxRGB of the scene's n pixels
//!   (§8.5.2). J1 = 5 and J2 = 10 are not part of the distribution: V1 is
//!   0.00000 and V2 0.00255.
//! - **FractionBrightPixels** is 0, which §8.6 defines as "not a calculated
//!   value".
//! - No Bezier curve (§8.7.1), no actual-peak tables and no saturation weight,
//!   which ApplicationVersion 1 forbids anyway (§9.4); one processing window,
//!   the whole picture (§9.2).
//!
//! The bit layout of the T.35 message (country code 0xB5, provider 0x003C,
//! oriented code 0x0001, application 4) is the one the carriage reader
//! recognises (`crate::fmp4::is_st2094_40`).

/// The percentages ApplicationVersion 1 fixes (§8.5.4, Table 1).
pub const PERCENTAGES: [u8; 9] = [1, 5, 10, 25, 50, 75, 90, 95, 99];

/// Linearised levels are kept in this many steps over `[0, 1]`.
const STEPS: usize = 100_000;

/// The ST 2084 EOTF, normalised: a PQ signal in `[0, 1]` to linear light in
/// `[0, 1]` of 10 000 cd/m² (ST 2084:2014 Equation 4.1).
pub fn pq_to_linear(signal: f64) -> f64 {
    const M1: f64 = 2610.0 / 16384.0;
    const M2: f64 = 2523.0 / 4096.0 * 128.0;
    const C1: f64 = 3424.0 / 4096.0;
    const C2: f64 = 2413.0 / 4096.0 * 32.0;
    const C3: f64 = 2392.0 / 4096.0 * 32.0;
    let e = signal.clamp(0.0, 1.0).powf(1.0 / M2);
    ((e - C1).max(0.0) / (C2 - C3 * e)).powf(1.0 / M1)
}

/// A linearised level in 0.00001 steps.
fn step(linear: f64) -> usize {
    ((linear.clamp(0.0, 1.0) * STEPS as f64).round() as usize).min(STEPS)
}

/// Linearised levels of every 10-bit full-range PQ code, in 0.00001 steps.
pub struct PqTable {
    steps: Vec<u32>,
}

impl PqTable {
    pub fn ten_bit() -> Self {
        Self {
            steps: (0..1024u32)
                .map(|code| step(pq_to_linear(f64::from(code) / 1023.0)) as u32)
                .collect(),
        }
    }

    /// The level of one 10-bit code (values above 1023 clamp).
    pub fn level(&self, code: u16) -> u32 {
        self.steps[usize::from(code.min(1023))]
    }
}

/// One scene's statistics, accumulated a picture at a time.
#[derive(Debug, Clone)]
pub struct SceneStatistics {
    /// Pixels at each maxRGB level, 0..=STEPS.
    histogram: Vec<u64>,
    pixels: u64,
    sum: u128,
    max: [u32; 3],
    pictures: u64,
}

impl Default for SceneStatistics {
    fn default() -> Self {
        Self {
            histogram: vec![0; STEPS + 1],
            pixels: 0,
            sum: 0,
            max: [0; 3],
            pictures: 0,
        }
    }
}

impl SceneStatistics {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one picture of planar R, G, B levels (as [`PqTable::level`]
    /// gives them), all three planes the same length.
    pub fn add_picture(&mut self, r: &[u32], g: &[u32], b: &[u32]) {
        debug_assert!(r.len() == g.len() && g.len() == b.len());
        for ((r, g), b) in r.iter().zip(g).zip(b) {
            let peak = (*r).max(*g).max(*b);
            self.histogram[peak as usize] += 1;
            self.sum += u128::from(peak);
            self.max[0] = self.max[0].max(*r);
            self.max[1] = self.max[1].max(*g);
            self.max[2] = self.max[2].max(*b);
        }
        self.pixels += r.len() as u64;
        self.pictures += 1;
    }

    pub fn pictures(&self) -> u64 {
        self.pictures
    }

    pub fn is_empty(&self) -> bool {
        self.pixels == 0
    }

    /// The smallest level at or below which at least `fraction` of the
    /// scene's pixels fall: the ⌈n·fraction⌉-th smallest (§8.5.2).
    fn percentile(&self, numerator: u64, denominator: u64) -> u32 {
        let rank = (self.pixels * numerator).div_ceil(denominator).max(1);
        let mut seen = 0;
        for (level, count) in self.histogram.iter().enumerate() {
            seen += count;
            if seen >= rank {
                return level as u32;
            }
        }
        STEPS as u32
    }

    /// The scene's ST 2094-40 message, or `None` for a scene with no pixels.
    pub fn payload(&self) -> Option<Vec<u8>> {
        if self.is_empty() {
            return None;
        }
        let average = ((self.sum + u128::from(self.pixels) / 2) / u128::from(self.pixels)) as u32;
        let values = [
            self.percentile(1, 100),
            0,
            255,
            self.percentile(25, 100),
            self.percentile(50, 100),
            self.percentile(75, 100),
            self.percentile(90, 100),
            self.percentile(95, 100),
            self.percentile(9998, 10_000),
        ];
        Some(encode(self.max, average, values))
    }
}

/// The T.35 message for one scene.
fn encode(max_scl: [u32; 3], average_maxrgb: u32, percentiles: [u32; 9]) -> Vec<u8> {
    let mut bits = Bits::default();
    bits.put(0xB5, 8); // itu_t_t35_country_code
    bits.put(0x003C, 16); // itu_t_t35_terminal_provider_code
    bits.put(0x0001, 16); // itu_t_t35_terminal_provider_oriented_code
    bits.put(4, 8); // application_identifier
    bits.put(1, 8); // application_version
    bits.put(1, 2); // num_windows: the whole picture only (§9.4)
    bits.put(TARGETED_SYSTEM_DISPLAY_MAXIMUM_LUMINANCE, 27);
    bits.put(0, 1); // targeted_system_display_actual_peak_luminance_flag
    for component in max_scl {
        bits.put(component, 17);
    }
    bits.put(average_maxrgb, 17);
    bits.put(PERCENTAGES.len() as u32, 4);
    for (percentage, value) in PERCENTAGES.iter().zip(percentiles) {
        bits.put(u32::from(*percentage), 7);
        bits.put(value, 17);
    }
    bits.put(0, 10); // fraction_bright_pixels: not calculated (§8.6)
    bits.put(0, 1); // mastering_display_actual_peak_luminance_flag
    bits.put(0, 1); // tone_mapping_flag: no Bezier curve (§8.7.1)
    bits.put(0, 1); // color_saturation_mapping_flag
    bits.finish()
}

/// TargetedSystemDisplayMaximumLuminance, in cd/m². With no Bezier curve
/// nothing is mapped to a target display, so no target is named. Checked on
/// a real HDR10+ display in the device check (effort E-3EDECE2CA6, AC-5).
const TARGETED_SYSTEM_DISPLAY_MAXIMUM_LUMINANCE: u32 = 0;

#[derive(Default)]
struct Bits {
    bytes: Vec<u8>,
    used: u32,
}

impl Bits {
    fn put(&mut self, value: u32, width: u32) {
        for bit in (0..width).rev() {
            if self.used.is_multiple_of(8) {
                self.bytes.push(0);
            }
            let last = self.bytes.last_mut().expect("a byte was pushed");
            *last |= (((value >> bit) & 1) as u8) << (7 - self.used % 8);
            self.used += 1;
        }
    }

    fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

/// What one picture's Dolby Vision RPU says about shots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShotMark {
    /// Level 1 (min, max, avg PQ, 12-bit), which a grade writes per shot.
    pub level1: Option<(u16, u16, u16)>,
    /// The RPU's `scene_refresh_flag`.
    pub refresh: bool,
}

/// The shot facts of one RPU NAL unit (type 62, with its two-byte header),
/// or `None` for one that does not parse or carries no display metadata.
pub fn rpu_shot_mark(nal: &[u8]) -> Option<ShotMark> {
    use dolby_vision::rpu::extension_metadata::blocks::ExtMetadataBlock;
    use dolby_vision::rpu::extension_metadata::{DmData, WithExtMetadataBlocks};
    let rpu = dolby_vision::rpu::dovi_rpu::DoviRpu::parse_unspec62_nalu(nal).ok()?;
    let dm = rpu.vdr_dm_data.as_ref()?;
    let level1 = [dm.cmv40_metadata.as_ref(), dm.cmv29_metadata.as_ref()]
        .into_iter()
        .flatten()
        .flat_map(|data| match data {
            DmData::V29(meta) => meta.blocks_ref().iter(),
            DmData::V40(meta) => meta.blocks_ref().iter(),
        })
        .find_map(|block| match block {
            ExtMetadataBlock::Level1(level1) => Some((level1.min_pq, level1.max_pq, level1.avg_pq)),
            _ => None,
        });
    Some(ShotMark {
        level1,
        refresh: dm.scene_refresh_flag != 0,
    })
}

/// Fewest pictures one shot's metadata covers, as the Dolby Vision refit
/// pools its scenes (`crate::transcode::dv_refit::MIN_SCENE_FRAMES`): shorter
/// runs make a display re-map every few frames, which reads as flicker.
pub const MIN_SHOT_PICTURES: usize = crate::transcode::dv_refit::MIN_SCENE_FRAMES as usize;

/// Where shots begin, as indices into pictures in presentation order.
///
/// Cuts come from the RPUs' `scene_refresh_flag`. Some encodes set it on
/// nearly every picture, so when the flagged runs are shorter than
/// [`MIN_SHOT_PICTURES`] at the median, the flag is not marking cuts (the
/// refit's own `degenerate` test) and a change of Level 1 marks them
/// instead, Level 1 being what a grade writes once per shot. A picture with
/// no readable RPU continues its shot. Then any shot shorter than
/// [`MIN_SHOT_PICTURES`] joins the one before it, so every shot but a lone
/// one is at least that long. The first picture always starts a shot.
pub fn shot_starts(marks: &[Option<ShotMark>]) -> Vec<usize> {
    if marks.is_empty() {
        return Vec::new();
    }
    let refreshed = |index: usize| marks[index].is_some_and(|mark| mark.refresh);
    let flagged: Vec<usize> = (0..marks.len())
        .filter(|&i| i == 0 || refreshed(i))
        .collect();
    let mut level1_cuts = vec![0];
    let mut previous = marks[0].and_then(|mark| mark.level1);
    for (index, mark) in marks.iter().enumerate().skip(1) {
        if let Some(level1) = mark.and_then(|mark| mark.level1) {
            if previous.is_some_and(|before| before != level1) {
                level1_cuts.push(index);
            }
            previous = Some(level1);
        }
    }
    // Flags mark the cuts unless they flag nearly every picture (too short
    // to be shots) or too few: a stream that flags only its first picture,
    // or no more than half the shots Level 1 changes at, is not marking cuts,
    // and would make the whole title one static message.
    let flags_cut = median_run(&flagged, marks.len()) >= MIN_SHOT_PICTURES as f64
        && flagged.len() * 2 > level1_cuts.len();
    let cuts = if flags_cut { flagged } else { level1_cuts };
    // Pool: a cut stands only when it leaves at least MIN_SHOT_PICTURES
    // behind it and before the next kept cut or the end.
    let mut pooled: Vec<usize> = Vec::with_capacity(cuts.len());
    for &cut in &cuts {
        match pooled.last() {
            None => pooled.push(cut),
            Some(&last) if cut - last >= MIN_SHOT_PICTURES => pooled.push(cut),
            Some(_) => {}
        }
    }
    if pooled.len() > 1 && marks.len() - pooled[pooled.len() - 1] < MIN_SHOT_PICTURES {
        pooled.pop();
    }
    pooled
}

/// The median length of the runs `starts` cut `total` pictures into.
fn median_run(starts: &[usize], total: usize) -> f64 {
    let mut runs: Vec<usize> = starts
        .iter()
        .zip(starts.iter().skip(1).chain(std::iter::once(&total)))
        .map(|(start, end)| end - start)
        .collect();
    runs.sort_unstable();
    let n = runs.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        runs[n / 2] as f64
    } else {
        (runs[n / 2 - 1] + runs[n / 2]) as f64 / 2.0
    }
}

#[cfg(test)]
#[path = "hdr10plus_gen_tests.rs"]
mod tests;
