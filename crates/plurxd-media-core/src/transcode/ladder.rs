use super::*;

pub(super) fn bitrate_for_height(height: i64) -> u32 {
    match height {
        h if h >= 2160 => 20_000,
        h if h >= 1080 => 8_000,
        h if h >= 720 => 4_000,
        h if h >= 480 => 2_000,
        h if h >= 360 => 1_200,
        h if h >= 240 => 500,
        _ => 100,
    }
}

/// The measured Dolby-Vision → HDR10 rungs.
///
/// Software retains the original 1080p point. QuickSync additionally admits
/// 2160p after the exact Profile 5 software-decode → tonemapx passthrough →
/// P010 upload → HEVC Main10 graph measured 1.52× realtime at 1080p and 1.26×
/// at 2160p on media1 (2026-08-22). Boot re-proves the device graph before the
/// larger rung is advertised; machines that cannot reproduce it stay at the
/// conservative route.
pub const HDR10_HEIGHT: i64 = 1080;
pub const HDR10_4K_HEIGHT: i64 = 2160;

/// The output-geometry proof attached to an already-resolved encoder route.
pub(super) fn capability_height_for_encoder(
    file: Option<&plurx_core::domain::MediaFile>,
    encoder: Encoder,
) -> i64 {
    if encoder == Encoder::Software {
        return AUTO_SOFTWARE_HEIGHT;
    }
    match file {
        // Profile 5 software decode → tonemapx SDR reshape → QSV H.264
        // measured 1.37× realtime at 2160p on media1 (2026-08-22). The pairing
        // probe proves the node's device init/upload graph before its caller
        // may resolve QSV, so SDR-only displays keep the source geometry too.
        Some(file)
            if encoder == Encoder::Qsv
                && TranscodeManager::needs_dovi_reshape(file) == Ok(true) =>
        {
            MAX_HEIGHT
        }
        // Other hardware HDR graphs retain the older 1080p proof. Do not turn
        // one QSV/Profile-5 measurement into a claim about them.
        Some(file) if file.hdr.is_some() => AUTO_HARDWARE_PROBED_HEIGHT,
        // A known SDR source needs no tone-map graph. Validated hardware H.264
        // can retain its geometry; network evidence is applied separately.
        Some(_) => MAX_HEIGHT,
        None => AUTO_HARDWARE_PROBED_HEIGHT,
    }
}

/// HEVC level 4.0's maximum luma picture size, in samples.
///
/// The output frame has to fit the level [`HDR10_HLS_CODEC`] declares. A
/// 2.39:1 film at 1080 high is 2578x1080 — 2.78 M samples, past this bound —
/// and x265 would encode it at level 5, making the advertised `L120` a lie
/// about the stream. Those sessions take the SDR ladder, which is what they
/// get today.
pub(super) const HDR10_MAX_LUMA_SAMPLES: i64 = 2_228_224;
/// HEVC level 5.0's maximum luma picture size, in samples.
const HDR10_4K_MAX_LUMA_SAMPLES: i64 = 8_912_896;

/// The RFC 6381 identifier for the HDR10 rung's video, **measured** rather
/// than derived.
///
/// Produced by running the production argument list against a real Profile 5
/// sample on jellyfin-ffmpeg7 7.1.4-3 at 1920x1080 / 8000 kb/s, remuxing the
/// result to fMP4, and reading the `hvcC` with the same field extraction
/// `plurx_core::fmp4::hevc_codec_from_init` uses: profile_space 0, tier high,
/// profile_idc 2 (Main 10), compatibility flags 0x4 reversed, level 120
/// (4.0), one non-zero constraint byte 0x90.
///
/// Its shape is what makes the master emit `VIDEO-RANGE=PQ` — that logic
/// keys on an `hvc1`/`hev1`/`dvh1`/`dvhe` prefix and is deliberately not
/// duplicated here.
///
/// Note the **H**igh tier: the master declares it as measured. AVPlayer
/// accepts it, and the multivariant playlist is what carries `FRAME-RATE` and
/// `VIDEO-RANGE` to a TV that matches its display mode to the content.
const HDR10_HLS_CODEC: &str = "hvc1.2.4.H120.90";
/// VAAPI's non-packed constraint is set as well: measured from the production
/// Jellyfin 8.1.3 graph on lab6, rather than inherited from the QSV/x265 point.
const HDR10_VAAPI_HLS_CODEC: &str = "hvc1.2.4.H120.B0";
/// Measured from the 2160p QSV output's hvcC: Main10, compatibility 4, High
/// tier, level 150, constraint byte 0x90.
const HDR10_4K_HLS_CODEC: &str = "hvc1.2.4.H150.90";

/// The RFC 6381 `CODECS` value for a *re-encoded* HLS session.
///
/// Without a qualified frozen plan, SDR knows its codec family but not its
/// profile/compatibility/level triplet, so this SDR value is never printed;
/// SDR master variants carry no `CODECS` at all.
/// HDR fallback follows the measured encoder-specific graph, including
/// VAAPI's distinct constraint byte; it does not infer a source sample entry.
pub(super) fn transcoded_hls_codecs(
    grade: OutputGrade,
    target_height: i64,
    encoder: Encoder,
) -> String {
    match grade {
        OutputGrade::Sdr => "avc1,mp4a.40.2".to_owned(),
        OutputGrade::Hdr10 if target_height > HDR10_HEIGHT => {
            format!("{HDR10_4K_HLS_CODEC},mp4a.40.2")
        }
        OutputGrade::Hdr10 if encoder == Encoder::Vaapi => {
            format!("{HDR10_VAAPI_HLS_CODEC},mp4a.40.2")
        }
        OutputGrade::Hdr10 => format!("{HDR10_HLS_CODEC},mp4a.40.2"),
    }
}

pub(crate) fn transcoded_hls_codecs_for_plan(plan: &ResolvedTranscode) -> String {
    // Select only the sample-entry family here. The served init supplies the
    // exact RFC 6381 profile, compatibility flags, tier and level.
    if plan.output_contract().output_codec() == "hevc" {
        return "hvc1,mp4a.40.2".to_owned();
    }
    match plan.output_contract().sdr_avc() {
        Some(proof) => format!("{},mp4a.40.2", proof.codec()),
        None => transcoded_hls_codecs(
            plan.codec_contract().grade,
            plan.options().target_height,
            plan.encoder(),
        ),
    }
}

/// The audio sample type follows the producer's immutable audio decision.
pub(super) fn audio_delivery_hls_codecs(
    mut codecs: String,
    audio: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> String {
    let Some(audio) = audio else {
        return codecs;
    };
    codecs.truncate(codecs.find(',').unwrap_or(codecs.len()));
    let audio_codec = audio_sample_type(audio.codec());
    if let Some(audio_codec) = audio_codec {
        codecs.push(',');
        codecs.push_str(audio_codec);
    }
    codecs
}

use plurxd_media::hls_codecs::audio_sample_type;

pub fn advertised_ladder_with_audio(
    source_height: Option<i64>,
    ceiling: i64,
    audio: Option<&plurx_core::playback::audio::AudioDelivery>,
) -> Vec<Rung> {
    let mut rungs = advertised_ladder(source_height, ceiling);
    if let Some(rate) = audio.map(|audio| audio.budget_kbps()) {
        for rung in &mut rungs {
            rung.total_kbps = rung
                .total_kbps
                .saturating_sub(plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT)
                .saturating_add(rate);
            rung.peak_kbps = rung
                .peak_kbps
                .saturating_sub(plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT)
                .saturating_add(rate);
        }
    }
    rungs
}

/// Does this source/encoder pair fit one of the measured HDR10 points?
pub(super) fn hdr10_rung_fits(
    file: &plurx_core::domain::MediaFile,
    target_height: i64,
    encoder: Encoder,
) -> bool {
    let max_samples = match (target_height, encoder) {
        (
            HDR10_HEIGHT,
            Encoder::Software | Encoder::Qsv | Encoder::Vaapi | Encoder::VideoToolbox,
        ) => HDR10_MAX_LUMA_SAMPLES,
        (HDR10_4K_HEIGHT, Encoder::Qsv) => HDR10_4K_MAX_LUMA_SAMPLES,
        _ => return false,
    };
    match plurx_core::transcode::output_size(file, target_height) {
        // Never upscale into HDR: `output_size` clamps to the source, so a
        // 720p source at the 1080 rung produces a 720p frame, which is not
        // the geometry the codec declaration was measured at.
        Some((w, h)) => h == target_height && w * h <= max_samples,
        None => false,
    }
}

pub use crate::playback_control::{snap_height, LADDER_HEIGHTS};

/// Resolve exactly one step below a session's already-normalized height.
/// Heights between published rungs land on the next lower rung; a session
/// already at or below the ladder floor repeats the rung it is on, so the
/// native client's own recovery budget owns the terminal outcome rather than
/// a new server error path.
///
/// The floor is `current`, never `LADDER_HEIGHTS[0]`. An Auto session's
/// resolved rung can be below the ladder floor for a very small source or an
/// unprobed predecessor. Answering those with a larger rung would step the
/// viewer *up* and promise geometry the source cannot feed.
pub(super) fn one_rung_below(current: i64) -> i64 {
    LADDER_HEIGHTS
        .iter()
        .rev()
        .copied()
        .find(|height| *height < current)
        .unwrap_or(current)
        // The same lower bound every other height in the system takes. A
        // predecessor recorded at 0 — a remux of an unprobed source — must
        // not normalize into a zero-height transcode.
        .max(MIN_HEIGHT)
}

/// One advertised rung of the ladder.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rung {
    pub height: i64,
    /// The rung's nominal cost on the wire: video target + audio, in kb/s.
    /// This is the number an adaptation controller compares its estimate to
    /// (its thresholds carry their own headroom factors).
    pub total_kbps: u32,
    /// What the rung may PEAK at over the rate-control window: `-maxrate`
    /// (1.5× the target, PERF-PLAN §4.6) + audio. The number that must
    /// cover the measured burst — media1 measured 9.05 Mb/s on the 1080
    /// rung's 8 Mb/s target — and the one an HLS `BANDWIDTH` attribute
    /// would be required to state.
    pub peak_kbps: u32,
}

/// Sharing uses a peak budget (kb/s) including the native audio allowance.
/// Keep same-height alternatives out of the local, height-addressed menu.
fn shared_rung(height: i64, video: u32, audio: u32) -> Rung {
    Rung {
        height,
        total_kbps: video + audio,
        peak_kbps: video * 3 / 2 + audio,
    }
}

pub fn shared_peak_kbps(height: i64) -> u32 {
    shared_rung(
        height,
        bitrate_for_height(height),
        plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT,
    )
    .peak_kbps
}

/// Highest available geometry, then best video target whose VBR peak fits.
/// Intermediate source heights retain their own geometry like advertised_ladder.
pub fn shared_encode_rung(max_height: i64, max_kbps: u32) -> Option<Rung> {
    shared_encode_rung_with_audio(
        max_height,
        max_kbps,
        plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT,
    )
}

pub fn shared_encode_rung_with_audio(max_height: i64, max_kbps: u32, audio: u32) -> Option<Rung> {
    shared_encode_rung_with_width(max_height, max_kbps, audio, |_| None)
}

/// Scope films retain the width of their resolution class after black bars
/// are removed. Classify each candidate at its actual output width, including
/// on a step down, without padding it back to the nominal height.
pub fn shared_encode_rung_with_width(
    max_height: i64,
    max_kbps: u32,
    audio: u32,
    width_at: impl Fn(i64) -> Option<i64>,
) -> Option<Rung> {
    if audio > max_kbps || audio > u32::MAX - 96_000 {
        return None;
    }
    let ceiling = max_height.min(MAX_HEIGHT);
    std::iter::once(ceiling)
        .chain(LADDER_HEIGHTS.into_iter().rev().filter(|h| *h < ceiling))
        .filter(|h| *h >= MIN_HEIGHT)
        .find_map(|height| {
            let base = bitrate_for_height(height);
            let width = width_at(height).unwrap_or_default();
            let steps: &[u32] = if height >= 2160 || width >= 3840 {
                &[
                    64_000, 56_000, 48_000, 40_000, 32_000, 28_000, 24_000, 20_000,
                ]
            } else if height >= 1080 || width >= 1920 {
                &[20_000, 16_000, 12_000, 10_000, 8_000]
            } else {
                &[]
            };
            steps
                .iter()
                .copied()
                .filter(|video| *video > base)
                .chain(std::iter::once(base))
                .map(|video| shared_rung(height, video, audio))
                .find(|rung| rung.peak_kbps <= max_kbps)
        })
}

pub fn highest_shared_height(max_height: i64, max_kbps: u32) -> Option<i64> {
    shared_encode_rung(max_height, max_kbps).map(|rung| rung.height)
}

/// Reserve a fifth of the measured throughput for transfer variability and
/// rebuilding buffer. Round down, even at the u32 wire limit.
pub fn shared_link_budget(down_kbps: u32) -> u32 {
    (u64::from(down_kbps) * 4 / 5) as u32
}

/// Measure the largest delivery window of the exact indexed copy. Use the
/// production cut policy, including the first short segment, and the audio
/// allowance of the segment planner. A file average cannot prove a peak.
/// Walk the already-loaded index once without allocating a second plan.
pub fn shared_copy_peak_kbps(
    index: &plurx_core::segplan::FragmentIndex,
    audio_kbps: u32,
) -> Option<u32> {
    use plurx_core::segplan::{copy_cursor::CopyPlanCursor, PlanEntry, TrackDurations};
    if index.timescale == 0 {
        return None;
    }
    let mut cursor = CopyPlanCursor::new(
        index.timescale,
        crate::m7_copy::shipped_policy(index.timescale),
        TrackDurations {
            video_ms: 0,
            audio_ms: 0,
            audio_bits_per_second: audio_kbps.checked_mul(1000)?,
        },
    );
    let rate = |entry: PlanEntry| {
        let bits = u128::from(entry.est_bytes) * 8 * u128::from(index.timescale);
        let ticks = u128::from(entry.duration_ticks) * 1000;
        if ticks == 0 || bits == 0 {
            return None;
        }
        u32::try_from(bits.div_ceil(ticks)).ok()
    };
    let mut peak = 0;
    for row in &index.rows {
        if let Some(entry) = cursor.push(row).ok()? {
            peak = peak.max(rate(entry)?);
        }
    }
    if let Some(entry) = cursor.finish().ok()? {
        peak = peak.max(rate(entry)?);
    }
    (peak > 0).then_some(peak)
}

/// Apply the Source choice before either encoder freezes its recipe.
pub(super) fn apply_shared_rung(
    options: &mut plurx_core::transcode::TranscodeOptions,
    rung: Rung,
) -> Result<(), String> {
    if options.target_height != (rung.height & !1) || options.auto_quality_rate_profile.is_some() {
        return Err("shared encode differs from its planned rendition".into());
    }
    // Total and peak include identical audio. Every shared target is even
    // and its VBV maximum is exactly 3/2 of target, so the delta is half
    // the video target independently of the negotiated audio layout.
    options.video_bitrate_kbps = (rung.peak_kbps - rung.total_kbps) * 2;
    options.effective_rate_control = plurx_core::transcode::EffectiveRateControl::Vbr;
    Ok(())
}

/// The ladder as advertised to a client, top rung first, filtered to what
/// the source can actually feed: rungs above the source height are dropped
/// (a 720p file offers 720p and below — never an upscale), and an unprobed
/// source offers the whole ladder because there is nothing to filter by.
pub fn ladder(source_height: Option<i64>) -> Vec<Rung> {
    LADDER_HEIGHTS
        .iter()
        .rev()
        .filter(|h| source_height.filter(|s| *s > 0).is_none_or(|s| **h <= s))
        .map(|&height| {
            let video = bitrate_for_height(height);
            Rung {
                height,
                total_kbps: video + plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT,
                peak_kbps: video * 3 / 2 + plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT,
            }
        })
        .collect()
}

/// The ladder a session response may advertise: the source's own rungs,
/// further capped by what this node can actually serve for this file
/// ([`TranscodeManager::capability_height_ceiling`]).
///
/// Separate from [`ladder`] because the two answer different questions.
/// `ladder` is "what rungs exist at or below this source"; this is "which of
/// them will the server be held to". The web ABR controller upgrades into any
/// rung the response lists, so the difference is load-bearing.
pub fn advertised_ladder(source_height: Option<i64>, ceiling: i64) -> Vec<Rung> {
    let resolved_ceiling = source_height
        .filter(|height| *height > 0)
        .map_or(ceiling, |height| height.min(ceiling));
    let mut rungs = ladder(Some(resolved_ceiling));
    let lower_ladder_top = LADDER_HEIGHTS[LADDER_HEIGHTS.len() - 1];
    if resolved_ceiling > lower_ladder_top {
        let video = bitrate_for_height(resolved_ceiling);
        rungs.insert(
            0,
            Rung {
                height: resolved_ceiling,
                total_kbps: video + plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT,
                peak_kbps: video * 3 / 2 + plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT,
            },
        );
    }
    rungs
}

/// Apply the node-local prior to the already encoder-capped Auto choice.
/// Absence is an exact identity operation, which is the default-off contract.
///
/// Both signals the prior carries are applied, and the lower rung wins. The
/// starvation verdict used to return early, which made the throughput estimate
/// dead code for any tuple that had ever stalled — including in the downward
/// direction, so a link that later collapsed still started at the rung below
/// its old starvation. `now_ms` is here because the verdict expires
/// ([`plurx_core::domain::NETWORK_PRIOR_STARVED_TTL_MS`]); a tuple whose
/// starvation has aged out is decided by throughput alone, which is what lets
/// a link that has since recovered reach the cap again.
pub(super) fn auto_height_from_prior(
    current: i64,
    source_height: Option<i64>,
    prior: Option<&plurx_core::domain::NetworkPrior>,
    now_ms: i64,
) -> i64 {
    let Some(prior) = prior else {
        return current;
    };
    let mut height = current;

    // A known supply failure is stronger evidence than an EWMA collected
    // during healthy playback. Start below the lowest rung known to starve.
    if let Some(starved) = prior.active_starved_rung(now_ms) {
        let below = LADDER_HEIGHTS
            .iter()
            .rev()
            .copied()
            .find(|height| *height < starved)
            .unwrap_or(MIN_HEIGHT);
        height = height.min(below);
    }

    if let Some(sustained_kbps) = prior.sustained_kbps {
        let peak =
            bitrate_for_height(height) * 3 / 2 + plurx_core::transcode::AUDIO_BITRATE_KBPS_DEFAULT;
        if sustained_kbps < peak {
            height = ladder(source_height)
                .into_iter()
                .find(|rung| rung.height <= height && rung.peak_kbps <= sustained_kbps)
                .map(|rung| rung.height)
                .unwrap_or(MIN_HEIGHT);
        }
    }
    height.max(MIN_HEIGHT)
}

#[cfg(test)]
mod shared_tests {
    use super::*;

    #[test]
    fn shared_link_rate_steps_reach_encoder_with_peak_headroom() {
        use plurx_core::transcode::{TranscodeOptions, AUDIO_BITRATE_KBPS_DEFAULT as AUDIO};
        for (width, height, link, video) in [
            (3840, 2160, 60_000, 28_000),
            (3840, 1600, 60_000, 28_000),
            (1920, 1080, 24_000, 12_000),
            (1920, 800, 30_000, 12_000),
        ] {
            let select = |budget| {
                shared_encode_rung_with_width(height, budget, AUDIO, |h| Some(width * h / height))
            };
            let budget = shared_link_budget(link);
            let rung = select(budget).unwrap();
            assert_eq!(rung.height, height);
            assert_eq!(rung.total_kbps, video + AUDIO);
            assert!(rung.peak_kbps <= budget);
            assert_eq!(select(rung.peak_kbps), Some(rung));
            assert!(select(rung.peak_kbps - 1).unwrap().total_kbps < rung.total_kbps);
            let mut options = TranscodeOptions {
                target_height: height,
                ..Default::default()
            };
            apply_shared_rung(&mut options, rung).unwrap();
            assert_eq!(options.video_bitrate_kbps, video);
            assert_eq!(
                options.effective_rate_control,
                plurx_core::transcode::EffectiveRateControl::Vbr
            );
        }
        assert_eq!(
            highest_shared_height(2160, shared_peak_kbps(720)),
            Some(720)
        );
        assert_eq!(highest_shared_height(2160, 1), None);
        assert_eq!(shared_link_budget(u32::MAX), 3_435_973_836);
    }
}
