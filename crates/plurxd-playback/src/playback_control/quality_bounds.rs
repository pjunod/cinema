/// Floor for any requested rung. Below this there is no picture worth the
/// session; the adaptive ladder itself bottoms out here.
pub const MIN_HEIGHT: i64 = 144;
/// Ceiling for any requested or resolved rung. Hardware-backed SDR Auto and
/// explicit quality/source promises may reach it.
pub const MAX_HEIGHT: i64 = 2160;

/// The adaptive lower ladder's rungs, bottom to top (ADAPTIVE-QUALITY.md).
/// Hardware Auto may begin at a distinct source-preserving rung above 1080
/// when direct play is impossible; network evidence and stall recovery enter
/// this lower ladder at 1080. Keeping that top rung out of this shared list
/// prevents the decision and offline APIs from offering it before a live
/// session has resolved the node's encoder and pipeline capability.
pub const LADDER_HEIGHTS: [i64; 6] = [144, 240, 360, 480, 720, 1080];

/// Snap an explicitly requested height onto the ladder: nearest rung, ties
/// DOWN (bandwidth is the scarce thing). Two escapes, both deliberate.
/// Heights above the top rung pass through untouched — they are
/// Original-class requests (a forced-subtitle burn under Original carries a
/// 4K source's own 2160), not strays. And the caller must not snap a request
/// for the source's own height for the same reason; that exception needs the
/// file and so lives at the call site.
pub fn snap_height(height: i64) -> i64 {
    let top = LADDER_HEIGHTS[LADDER_HEIGHTS.len() - 1];
    if height > top {
        return height;
    }
    LADDER_HEIGHTS
        .iter()
        .copied()
        .min_by_key(|rung| ((rung - height).abs(), *rung))
        .unwrap_or(top)
}
