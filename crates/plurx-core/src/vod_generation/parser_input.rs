//! The ordinary generation's fMP4 parser input bound, derived from its plan.
//!
//! The parser holds at most one partial unit: an init, or one `moof`+`mdat`.
//! Its bound is therefore the largest unit the generation's own recipe can
//! legitimately emit, not a global constant. A stream-copy fragment follows
//! the source's keyframes, so its size is the source's bitrate times its GOP
//! (a valid 120 Mb/s source with the common 250-frame keyint measured
//! 160.6 MiB in one fragment); the copy plan already records it exactly. An
//! encoded fragment is one planned segment under the encoder's VBV, so the
//! recipe's own rate control bounds it.

use crate::segplan::{SegmentPlan, AUDIO_HEADROOM_DEN, AUDIO_HEADROOM_NUM};
use crate::transcode::vbv_maxrate_bps;

/// Box framing beyond the planned payload: `ftyp`/`moov`, the audio `traf`,
/// and `styp`/`sidx`/`free` the muxer may interleave. Muxer inits are kilobytes
/// with `empty_moov`; trun entries for audio are under 1 KiB per second.
pub const PARSER_BOX_ALLOWANCE_BYTES: u64 = 1024 * 1024;

/// Input bound for a stream-copy generation over `plan`.
///
/// A copy plan entry covers whole index fragments and its `est_bytes` is
/// their exact on-wire video bytes plus the audio headroom for its span, so
/// the largest entry bounds the largest fragment the pipe can emit.
pub fn copy_parser_input_bytes(plan: &SegmentPlan) -> usize {
    let largest = plan.entries.iter().map(|entry| entry.est_bytes).max();
    to_bytes(
        largest
            .unwrap_or(0)
            .saturating_add(PARSER_BOX_ALLOWANCE_BYTES),
    )
}

/// Input bound for an encoded generation over `plan`.
///
/// Each encoded fragment is one planned segment (`-g` = the segment's frames
/// with `frag_keyframe`). Every encoder recipe passes `-maxrate` =
/// [`vbv_maxrate_bps`] and `-bufsize` = twice the target, so a segment of `d`
/// seconds carries at most `maxrate * d + bufsize` video bits. Audio takes the
/// planner's headroom over its nominal rate.
pub fn encoded_parser_input_bytes(
    plan: &SegmentPlan,
    video_bitrate_kbps: u32,
    audio_bitrate_kbps: u32,
) -> usize {
    let timescale = u128::from(plan.timescale.max(1));
    let maxrate = u128::from(vbv_maxrate_bps(video_bitrate_kbps));
    let bufsize_bits = u128::from(video_bitrate_kbps) * 2_000;
    let audio_bits = u128::from(audio_bitrate_kbps) * 1_000 * u128::from(AUDIO_HEADROOM_NUM)
        / u128::from(AUDIO_HEADROOM_DEN);
    let largest = plan
        .entries
        .iter()
        .map(|entry| {
            let ticks = u128::from(entry.duration_ticks);
            let video = (maxrate * ticks).div_ceil(timescale) + bufsize_bits;
            let audio = (audio_bits * ticks).div_ceil(timescale);
            (video + audio).div_ceil(8)
        })
        .max()
        .unwrap_or(0);
    to_bytes(
        u64::try_from(largest)
            .unwrap_or(u64::MAX)
            .saturating_add(PARSER_BOX_ALLOWANCE_BYTES),
    )
}

fn to_bytes(bytes: u64) -> usize {
    usize::try_from(bytes).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::segplan::{PlanCut, PlanEntry, PlanEntryKind};

    fn plan(timescale: u32, entries: &[(u64, u64)]) -> SegmentPlan {
        SegmentPlan {
            version: 1,
            timescale,
            entries: entries
                .iter()
                .enumerate()
                .map(|(index, &(duration_ticks, est_bytes))| PlanEntry {
                    index: index as u32,
                    kind: PlanEntryKind::Video,
                    start_ticks: 0,
                    duration_ticks,
                    est_bytes,
                    cut: PlanCut::Clean,
                    fragments: 1,
                })
                .collect(),
            target_duration: 0,
        }
    }

    #[test]
    fn copy_bound_follows_the_largest_planned_entry() {
        let measured = 168_409_693;
        let bound = copy_parser_input_bytes(&plan(24, &[(48, 2_000_000), (250, measured)]));
        assert_eq!(bound as u64, measured + PARSER_BOX_ALLOWANCE_BYTES);
        assert!(bound > 160 * 1024 * 1024, "the measured long-GOP copy fits");
    }

    #[test]
    fn encoded_bound_is_the_vbv_ceiling_of_the_longest_segment() {
        // 8 Mb/s target, 2 s segments, 256 kb/s audio: maxrate 12 Mb/s.
        let bound = encoded_parser_input_bytes(&plan(24, &[(48, 0), (24, 0)]), 8_000, 256);
        let video = 12_000_000 * 2 + 16_000_000;
        let audio = 256_000 * 3 / 2 * 2;
        assert_eq!(
            bound as u64,
            (video + audio) / 8 + PARSER_BOX_ALLOWANCE_BYTES
        );
    }

    #[test]
    fn an_empty_plan_still_admits_an_init() {
        assert_eq!(
            copy_parser_input_bytes(&plan(24, &[])) as u64,
            PARSER_BOX_ALLOWANCE_BYTES
        );
    }
}
