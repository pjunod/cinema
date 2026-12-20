//! The neutral PQ exposure gate every GPU tone-map candidate passes at boot.
//!
//! The motion fixture's whole-frame mean within 24 levels says a graph *runs*
//! and lands on BT.709; it cannot say the picture is exposed right. Intel's
//! `vpp_qsv` driver curve passed it while rendering a stop dark (shadows 1.3 to
//! 2.4 stops and midtones 1.2 stops under the CPU chain on an Iris Xe
//! node), which is what viewers on those nodes saw. So every candidate also
//! renders the neutral 1,179-nit PQ clip, and its output is compared with the
//! CPU chain's panel by panel (docs/streaming/TONE-MAP-NEUTRAL-GATE.md).
//!
//! The house operator stays the CPU chain's Hable (ruling R2 is the owner's).
//! The rules are therefore written to hold for any *correct* SDR mapping and
//! to fail an exposure error, not to pin one curve:
//!
//! - **Neutral stays neutral.** Every bin's mean U and V within
//!   [`MAX_CHROMA_DELTA`] levels.
//! - **Exposure.** Below the shoulder every correct operator approximates the
//!   reference display mapping. The midtone panel's mean, and each shadow bin
//!   above the darkest, must sit within [`MAX_EXPOSURE_STOPS`] of the
//!   reference, in stops of BT.1886 (γ 2.4) display light. Measured: libplacebo
//!   BT.2390 at most 0.22 stop from Hable on two vendors; a deliberate one-stop
//!   underexposure of the CPU chain at least 0.88 stop.
//! - **Black.** The darkest shadow bin (0–2.5 nits) is a handful of code
//!   levels, where operators' toes and encoders legitimately differ; it must
//!   stay within [`MAX_BLACK_DELTA`] levels, which a crush does not.
//! - **Highlights.** Shoulders differ by design (BT.2390 holds highlights about
//!   a third of a stop brighter than Hable); each peak bin within
//!   [`MAX_HIGHLIGHT_STOPS`] catches peak-unit errors and a blown lower
//!   ramp. Near peak a clip to white is under half a stop from either
//!   shoulder, so clipping of the brightest bins is not something this rule
//!   can see.
//! - **A claim of the CPU curve.** A graph whose terms name the CPU chain's
//!   Hable ([`Pipeline::tone_map_terms`]) claims the identical picture, so each
//!   panel's mean Y/U/V must be within [`MAX_CLAIM_DELTA`] levels.
//! - **Metal** keeps its qualified whole-frame contract (pooled Y/U/V within
//!   [`MAX_CLAIM_DELTA`]), which caught its reference-white and peak-unit
//!   errors; the rules above are logged for it, report-only, until measured
//!   on Apple hardware ([`judge`]).
//!
//! Pure: layout, measurement and judgement are arithmetic over decoded bytes,
//! checked by unit tests rather than on a production node.

use plurx_core::transcode::Pipeline;

/// The neutral clip's raster, which is also the decoded measurement raster.
pub(super) const WIDTH: usize = 512;
pub(super) const HEIGHT: usize = 128;

/// Columns per panel. Whole-panel means let a crushed bottom and a lifted top
/// cancel; four bins along each ramp do not.
pub(super) const BINS: usize = 4;
/// Columns left out at each frame edge, where encoders ring.
const INSET: usize = 8;

/// Per-bin chroma tolerance on neutral input, in 8-bit levels.
pub(super) const MAX_CHROMA_DELTA: f64 = 2.0;
/// Midtone and shadow exposure tolerance, in stops of display light.
pub(super) const MAX_EXPOSURE_STOPS: f64 = 1.0 / 3.0;
/// Highlight tolerance, in stops of display light.
pub(super) const MAX_HIGHLIGHT_STOPS: f64 = 0.5;
/// Darkest shadow bin tolerance, in 8-bit luma levels.
pub(super) const MAX_BLACK_DELTA: f64 = 8.0;
/// Per-panel tolerance for a graph that claims the CPU chain's own curve.
/// A 203-nit Hable white differs by 10.23 levels; the corrected graph by
/// under two.
pub(super) const MAX_CLAIM_DELTA: f64 = 2.0;

/// The clip's three neutral ramps, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Panel {
    /// 0 → the 1,179-nit peak, linear in light.
    Peak,
    /// 0 → 10 nits.
    Shadow,
    /// 20 → 21 nits.
    Midtone,
}

impl Panel {
    pub(super) const ALL: [Panel; 3] = [Panel::Peak, Panel::Shadow, Panel::Midtone];

    fn name(self) -> &'static str {
        match self {
            Panel::Peak => "highlights",
            Panel::Shadow => "shadows",
            Panel::Midtone => "midtones",
        }
    }

    /// Luma rows measured, end exclusive. The authored panels are rows 0–42,
    /// 43–85 and 86–127; rows 42–43 and 86–87 are skipped so a
    /// chroma-subsampled edge never lands in a mean. All bounds are even, so
    /// each covers whole chroma rows.
    fn rows(self) -> (usize, usize) {
        match self {
            Panel::Peak => (0, 42),
            Panel::Shadow => (44, 86),
            Panel::Midtone => (88, HEIGHT),
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Mean 8-bit Y, U and V of a region.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Yuv {
    pub y: f64,
    pub u: f64,
    pub v: f64,
}

/// One clip's measurement: each panel's mean, and its bins left to right.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Measure {
    pub panels: [Yuv; 3],
    pub bins: [[Yuv; BINS]; 3],
}

/// Bytes in one decoded 8-bit 4:2:0 frame of the measurement raster.
pub(super) fn frame_bytes() -> usize {
    WIDTH * HEIGHT * 3 / 2
}

/// Average every decoded frame of `raw` (concatenated `yuv420p` frames at
/// [`WIDTH`] × [`HEIGHT`]) into panel and bin means.
///
/// An empty or ragged buffer is an error, never a measurement of zeros: a
/// truncated decode must not read as a crushed picture.
pub(super) fn measure(raw: &[u8]) -> Result<Measure, String> {
    let frame = frame_bytes();
    if raw.is_empty() || !raw.len().is_multiple_of(frame) {
        return Err(format!(
            "decoded neutral output is {} bytes, not whole {WIDTH}x{HEIGHT} frames",
            raw.len()
        ));
    }
    let span = WIDTH - 2 * INSET;
    let bin_width = span / BINS;
    // [panel][bin][channel] → (sum, count)
    let mut sums = [[[(0.0_f64, 0_u64); 3]; BINS]; 3];
    for frame in raw.chunks_exact(frame) {
        let (luma, chroma) = frame.split_at(WIDTH * HEIGHT);
        let (u_plane, v_plane) = chroma.split_at(WIDTH * HEIGHT / 4);
        for panel in Panel::ALL {
            let (top, bottom) = panel.rows();
            for (bin, acc) in sums[panel.index()].iter_mut().enumerate() {
                let left = INSET + bin * bin_width;
                let right = left + bin_width;
                for row in top..bottom {
                    for &sample in &luma[row * WIDTH + left..row * WIDTH + right] {
                        acc[0].0 += f64::from(sample);
                        acc[0].1 += 1;
                    }
                }
                for row in top / 2..bottom / 2 {
                    let half = WIDTH / 2;
                    let range = row * half + left / 2..row * half + right / 2;
                    for (&u, &v) in u_plane[range.clone()].iter().zip(&v_plane[range]) {
                        acc[1].0 += f64::from(u);
                        acc[1].1 += 1;
                        acc[2].0 += f64::from(v);
                        acc[2].1 += 1;
                    }
                }
            }
        }
    }
    let mean = |(sum, n): (f64, u64)| sum / n as f64;
    let mut out = Measure {
        panels: [Yuv::default(); 3],
        bins: [[Yuv::default(); BINS]; 3],
    };
    for panel in Panel::ALL {
        let p = panel.index();
        let mut total = [(0.0, 0_u64); 3];
        for (bin, acc) in sums[p].iter().enumerate() {
            out.bins[p][bin] = Yuv {
                y: mean(acc[0]),
                u: mean(acc[1]),
                v: mean(acc[2]),
            };
            for (total, acc) in total.iter_mut().zip(acc) {
                total.0 += acc.0;
                total.1 += acc.1;
            }
        }
        out.panels[p] = Yuv {
            y: mean(total[0]),
            u: mean(total[1]),
            v: mean(total[2]),
        };
    }
    Ok(out)
}

/// Relative display light of a limited-range 8-bit luma level (BT.1886,
/// γ 2.4). Floored half a level above black so a crushed region measures as
/// very dark rather than as a division by zero.
fn display_light(y: f64) -> f64 {
    ((y - 16.0).max(0.5) / 219.0).powf(2.4)
}

/// How many stops brighter (positive) or darker `sample` is than `reference`.
pub(super) fn stops(sample: f64, reference: f64) -> f64 {
    (display_light(sample) / display_light(reference)).log2()
}

/// Whether `candidate` claims the CPU chain's own curve for PQ input.
pub(super) fn claims_cpu_curve(candidate: Pipeline) -> bool {
    candidate
        .tone_map_terms(Some("hdr10"))
        .is_some_and(|terms| terms.starts_with("tonemap=hable"))
}

/// The three panels' means pooled by measured rows: the whole-frame figure
/// Metal was qualified against.
fn pooled(m: &Measure) -> Yuv {
    let mut acc = Yuv::default();
    let mut rows = 0.0;
    for panel in Panel::ALL {
        let (top, bottom) = panel.rows();
        let weight = (bottom - top) as f64;
        let p = m.panels[panel.index()];
        acc.y += p.y * weight;
        acc.u += p.u * weight;
        acc.v += p.v * weight;
        rows += weight;
    }
    Yuv {
        y: acc.y / rows,
        u: acc.u / rows,
        v: acc.v / rows,
    }
}

/// Judge one candidate's neutral render against the CPU chain's. `Ok` carries
/// a one-line summary for the log; `Err` names the first rule broken, where,
/// and by how much.
///
/// Metal keeps the contract it was qualified against on Apple hardware: the
/// pooled mean Y/U/V within [`MAX_CLAIM_DELTA`] levels. Its per-panel and
/// exposure verdict is computed and logged but does not bind until it has been
/// measured on a Mac (docs/streaming/TONE-MAP-NEUTRAL-GATE.md), because a
/// false rejection there reroutes the sessions the macOS context exists for.
pub(super) fn judge(
    candidate: Pipeline,
    sample: &Measure,
    reference: &Measure,
) -> Result<String, String> {
    if candidate != Pipeline::VtToneMapMetal {
        return rules(candidate, sample, reference);
    }
    let (s, r) = (pooled(sample), pooled(reference));
    let delta = (s.y - r.y)
        .abs()
        .max((s.u - r.u).abs())
        .max((s.v - r.v).abs());
    if delta > MAX_CLAIM_DELTA {
        return Err(format!(
            "the whole frame differs from the CPU reference by {delta:.2} levels (Metal's \
             qualified limit {MAX_CLAIM_DELTA:.0}; Y/U/V {:.1}/{:.1}/{:.1} vs \
             {:.1}/{:.1}/{:.1})",
            s.y, s.u, s.v, r.y, r.u, r.v
        ));
    }
    let report = match rules(candidate, sample, reference) {
        Ok(summary) => format!("would pass: {summary}"),
        Err(why) => format!("would fail: {why}"),
    };
    Ok(format!(
        "whole frame within {delta:.2} levels; per-panel rules (report-only) {report}"
    ))
}

/// Every rule of the gate, first failure wins.
fn rules(candidate: Pipeline, sample: &Measure, reference: &Measure) -> Result<String, String> {
    for panel in Panel::ALL {
        let p = panel.index();
        for (bin, (s, r)) in sample.bins[p].iter().zip(&reference.bins[p]).enumerate() {
            let chroma = (s.u - r.u).abs().max((s.v - r.v).abs());
            if chroma > MAX_CHROMA_DELTA {
                return Err(format!(
                    "{} bin {} is tinted: U/V {:.1}/{:.1} vs {:.1}/{:.1} \
                     ({chroma:.1} levels, limit {MAX_CHROMA_DELTA:.0})",
                    panel.name(),
                    bin + 1,
                    s.u,
                    s.v,
                    r.u,
                    r.v
                ));
            }
        }
    }

    let exposure = |what: String, s: f64, r: f64, limit: f64, limit_text: &str| {
        let st = stops(s, r);
        if st.abs() > limit {
            Err(format!(
                "{what} {st:+.2} stops from the CPU reference (limit ±{limit_text} stop; \
                 Y {s:.1} vs {r:.1})"
            ))
        } else {
            Ok(st)
        }
    };
    let mid = Panel::Midtone.index();
    let midtones = exposure(
        "midtones".to_owned(),
        sample.panels[mid].y,
        reference.panels[mid].y,
        MAX_EXPOSURE_STOPS,
        "1/3",
    )?;
    let shadow = Panel::Shadow.index();
    let black = (sample.bins[shadow][0].y, reference.bins[shadow][0].y);
    if (black.0 - black.1).abs() > MAX_BLACK_DELTA {
        return Err(format!(
            "near-black differs by {:+.1} levels from the CPU reference (limit \
             ±{MAX_BLACK_DELTA:.0}; Y {:.1} vs {:.1})",
            black.0 - black.1,
            black.0,
            black.1
        ));
    }
    let mut shadows = Vec::with_capacity(BINS - 1);
    for bin in 1..BINS {
        shadows.push(exposure(
            format!("shadows bin {}", bin + 1),
            sample.bins[shadow][bin].y,
            reference.bins[shadow][bin].y,
            MAX_EXPOSURE_STOPS,
            "1/3",
        )?);
    }
    let peak = Panel::Peak.index();
    let mut highlights = Vec::with_capacity(BINS);
    for bin in 0..BINS {
        highlights.push(exposure(
            format!("highlights bin {}", bin + 1),
            sample.bins[peak][bin].y,
            reference.bins[peak][bin].y,
            MAX_HIGHLIGHT_STOPS,
            "1/2",
        )?);
    }

    if claims_cpu_curve(candidate) {
        for panel in Panel::ALL {
            let (s, r) = (
                sample.panels[panel.index()],
                reference.panels[panel.index()],
            );
            let delta = (s.y - r.y)
                .abs()
                .max((s.u - r.u).abs())
                .max((s.v - r.v).abs());
            if delta > MAX_CLAIM_DELTA {
                return Err(format!(
                    "{} differ from the CPU reference by {delta:.2} levels, and this graph \
                     claims the CPU chain's curve (limit {MAX_CLAIM_DELTA:.0}; Y/U/V \
                     {:.1}/{:.1}/{:.1} vs {:.1}/{:.1}/{:.1})",
                    panel.name(),
                    s.y,
                    s.u,
                    s.v,
                    r.y,
                    r.u,
                    r.v
                ));
            }
        }
    }

    let span = |values: &[f64]| {
        let lo = values.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        format!("{lo:+.2}..{hi:+.2}")
    };
    Ok(format!(
        "midtones {midtones:+.2} stops, shadows {} stops, near-black {:+.1} levels, \
         highlights {} stops",
        span(&shadows),
        black.0 - black.1,
        span(&highlights)
    ))
}

/// Build a decoded clip whose every bin of every panel reads `luma(panel,
/// bin)` with neutral chroma, by filling the measured columns exactly.
#[cfg(test)]
pub(super) fn clip(luma: impl Fn(Panel, usize) -> u8, chroma: (u8, u8), frames: usize) -> Vec<u8> {
    let span = WIDTH - 2 * INSET;
    let bin_width = span / BINS;
    let mut frame = vec![16_u8; WIDTH * HEIGHT];
    for panel in Panel::ALL {
        let (top, bottom) = panel.rows();
        for row in top..bottom {
            for bin in 0..BINS {
                let left = INSET + bin * bin_width;
                for x in left..left + bin_width {
                    frame[row * WIDTH + x] = luma(panel, bin);
                }
            }
        }
    }
    frame.extend(std::iter::repeat_n(chroma.0, WIDTH * HEIGHT / 4));
    frame.extend(std::iter::repeat_n(chroma.1, WIDTH * HEIGHT / 4));
    frame.repeat(frames)
}

/// Per-bin luma measured from real renders on lab3 (Intel Iris Xe, QSV
/// encoder), 2026-12-19: the CPU Hable chain, libplacebo BT.2390, the
/// shipped `vpp_qsv` driver curve, and the CPU chain one stop under.
#[cfg(test)]
pub(super) const LAB3_HABLE: [[u8; 4]; 3] =
    [[153, 205, 222, 230], [38, 53, 60, 70], [88, 95, 96, 90]];
#[cfg(test)]
pub(super) const LAB3_BT2390: [[u8; 4]; 3] =
    [[166, 219, 229, 237], [33, 52, 61, 71], [93, 94, 95, 94]];
#[cfg(test)]
pub(super) const LAB3_VPP_QSV: [[u8; 4]; 3] =
    [[140, 207, 216, 227], [26, 34, 43, 53], [64, 71, 72, 72]];
#[cfg(test)]
pub(super) const LAB3_MINUS_ONE_STOP: [[u8; 4]; 3] =
    [[125, 180, 200, 212], [35, 41, 48, 50], [72, 72, 72, 73]];
/// The same on lab6 (AMD Phoenix, VA-API encoder).
#[cfg(test)]
pub(super) const M6_HABLE: [[u8; 4]; 3] =
    [[154, 208, 224, 232], [38, 53, 62, 69], [90, 90, 91, 91]];
#[cfg(test)]
pub(super) const M6_BT2390: [[u8; 4]; 3] =
    [[168, 222, 232, 235], [37, 52, 62, 70], [94, 95, 95, 96]];

/// A decoded two-frame render whose bins read `table`, with neutral chroma.
#[cfg(test)]
pub(super) fn decoded(table: [[u8; 4]; 3]) -> Vec<u8> {
    clip(|panel, bin| table[panel.index()][bin], (128, 128), 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measured(table: [[u8; 4]; 3]) -> Measure {
        measure(&clip(|p, b| table[p.index()][b], (128, 128), 2)).expect("whole frames")
    }

    /// The measured rows come from the fixture as authored, not from this
    /// module's own test frames: every row a panel measures is that panel's
    /// ramp, so a misplaced boundary fails here.
    #[test]
    fn panels_measure_only_their_authored_ramp() {
        let frame = super::super::neutral_peak_frame();
        let row_bytes = WIDTH * 2;
        let row = |r: usize| &frame[r * row_bytes..(r + 1) * row_bytes];
        let mut firsts = Vec::new();
        for panel in Panel::ALL {
            let (top, bottom) = panel.rows();
            assert!(
                top < bottom && top.is_multiple_of(2) && bottom.is_multiple_of(2),
                "{panel:?}"
            );
            for r in top..bottom {
                assert_eq!(row(r), row(top), "{panel:?} row {r} is not its ramp");
            }
            firsts.push(row(top));
        }
        assert_ne!(firsts[0], firsts[1]);
        assert_ne!(firsts[1], firsts[2]);
        // The authored boundaries lie in the skipped rows.
        assert_ne!(row(42), row(43));
        assert_ne!(row(85), row(86));
    }

    /// Metal binds on its qualified whole-frame contract: panel errors that
    /// cancel pass it (the per-panel verdict is only reported), while another
    /// graph claiming the same curve fails on the first panel.
    #[test]
    fn metal_binds_on_its_qualified_whole_frame_contract() {
        let reference = measured(LAB3_HABLE);
        let mut split = reference.clone();
        split.panels[Panel::Peak.index()].y += 3.0;
        split.panels[Panel::Shadow.index()].y -= 3.0;
        let summary = judge(Pipeline::VtToneMapMetal, &split, &reference).expect("pooled");
        assert!(summary.contains("report-only) would fail:"), "{summary}");
        let why = judge(Pipeline::TonemapOpencl, &split, &reference).expect_err("per panel");
        assert!(why.contains("claims the CPU chain's curve"), "{why}");
        let mut dim = reference.clone();
        for panel in &mut dim.panels {
            panel.y -= 3.0;
        }
        let why = judge(Pipeline::VtToneMapMetal, &dim, &reference).expect_err("whole frame");
        assert!(why.contains("Metal's qualified limit 2"), "{why}");
    }

    #[test]
    fn measure_reads_each_bin_and_panel_mean() {
        let m = measured(LAB3_HABLE);
        assert_eq!(m.bins[Panel::Peak.index()][0].y, 153.0);
        assert_eq!(m.bins[Panel::Midtone.index()][3].y, 90.0);
        assert_eq!(
            m.panels[Panel::Shadow.index()].y,
            (38.0 + 53.0 + 60.0 + 70.0) / 4.0
        );
        assert_eq!(m.panels[Panel::Peak.index()].u, 128.0);
    }

    #[test]
    fn measure_refuses_empty_and_ragged_decodes() {
        assert!(measure(&[]).is_err());
        let mut raw = clip(|_, _| 100, (128, 128), 1);
        raw.pop();
        assert!(measure(&raw)
            .expect_err("a ragged decode is refused")
            .contains("not whole"));
    }

    #[test]
    fn stops_follow_display_light() {
        assert!(stops(100.0, 100.0).abs() < 1e-12);
        // Half the display light is one stop down.
        let half = 16.0 + 219.0 * (0.5_f64.powf(1.0 / 2.4)) * ((100.0 - 16.0) / 219.0);
        assert!((stops(half, 100.0) + 1.0).abs() < 1e-9);
        // A crushed region is very dark, not a division by zero.
        assert!(stops(16.0, 40.0) < -5.0);
    }

    #[test]
    fn the_cpu_chain_against_itself_is_zero_everywhere() {
        let m = measured(LAB3_HABLE);
        let summary = judge(Pipeline::TonemapOpencl, &m, &m).expect("identical");
        assert!(summary.starts_with("midtones +0.00 stops"), "{summary}");
    }

    #[test]
    fn bt2390_passes_on_both_vendors() {
        for (sample, reference) in [(LAB3_BT2390, LAB3_HABLE), (M6_BT2390, M6_HABLE)] {
            for pipeline in [Pipeline::Libplacebo, Pipeline::LibplaceboVaapi] {
                judge(pipeline, &measured(sample), &measured(reference))
                    .unwrap_or_else(|why| panic!("{pipeline:?}: {why}"));
            }
        }
    }

    #[test]
    fn the_shipped_vpp_qsv_curve_is_rejected_as_dark() {
        let why = judge(
            Pipeline::VppQsv,
            &measured(LAB3_VPP_QSV),
            &measured(LAB3_HABLE),
        )
        .expect_err("a stop dark");
        assert!(why.starts_with("midtones -1."), "{why}");
    }

    #[test]
    fn a_one_stop_underexposure_is_rejected() {
        let why = judge(
            Pipeline::Libplacebo,
            &measured(LAB3_MINUS_ONE_STOP),
            &measured(LAB3_HABLE),
        )
        .expect_err("one stop under");
        assert!(why.contains("stops from the CPU reference"), "{why}");
    }

    #[test]
    fn crushed_shadows_cannot_hide_behind_lifted_ones() {
        // The shadow panel's mean matches; its bottom is crushed to black and
        // its top lifted to compensate.
        let mut table = LAB3_HABLE;
        table[1] = [16, 40, 73, 92];
        let why = judge(
            Pipeline::Libplacebo,
            &measured(table),
            &measured(LAB3_HABLE),
        )
        .expect_err("crush");
        assert!(why.starts_with("near-black"), "{why}");
    }

    #[test]
    fn clipped_highlights_are_rejected() {
        let mut table = LAB3_HABLE;
        table[0] = [235, 235, 235, 235];
        let why = judge(
            Pipeline::Libplacebo,
            &measured(table),
            &measured(LAB3_HABLE),
        )
        .expect_err("clip");
        assert!(why.starts_with("highlights bin 1"), "{why}");
    }

    #[test]
    fn a_tint_on_neutral_input_is_rejected() {
        let reference = measured(LAB3_HABLE);
        let tinted =
            measure(&clip(|p, b| LAB3_HABLE[p.index()][b], (125, 131), 1)).expect("frames");
        let why = judge(Pipeline::Libplacebo, &tinted, &reference).expect_err("tint");
        assert!(why.contains("tinted"), "{why}");
    }

    /// BT.2390 is a correct picture, but not the CPU chain's curve: a graph
    /// that claims Hable and renders it has a wrong claim, which is a bug.
    #[test]
    fn a_graph_claiming_the_cpu_curve_is_held_to_two_levels_per_panel() {
        assert!(claims_cpu_curve(Pipeline::VtToneMapMetal));
        assert!(claims_cpu_curve(Pipeline::TonemapCuda));
        assert!(claims_cpu_curve(Pipeline::TonemapOpencl));
        for pipeline in [
            Pipeline::VppQsv,
            Pipeline::TonemapVaapi,
            Pipeline::Libplacebo,
            Pipeline::LibplaceboVaapi,
            Pipeline::LibplaceboSoftware,
        ] {
            assert!(!claims_cpu_curve(pipeline), "{pipeline:?}");
        }
        let why = judge(
            Pipeline::TonemapOpencl,
            &measured(LAB3_BT2390),
            &measured(LAB3_HABLE),
        )
        .expect_err("not the claimed curve");
        assert!(why.contains("claims the CPU chain's curve"), "{why}");
        // One level of encoder difference on every bin still passes.
        let near = measured(LAB3_HABLE.map(|panel| panel.map(|y| y + 1)));
        judge(Pipeline::TonemapOpencl, &near, &measured(LAB3_HABLE)).expect("within 2 levels");
    }
}
