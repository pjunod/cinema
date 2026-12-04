//! The ordinary generation's daemon-side memory bound.
//!
//! An ordinary (non-finite) generation holds bytes in three places. Each is
//! bounded by the largest unit its recipe can emit, `P` =
//! [`super::Generation::parser_input_bytes`], which covers both one fragment
//! and one planned entry ([`super::parser_input`]):
//!
//! - **parser**: at most one partial unit, `P`;
//! - **landing**: [`LANDING_WINDOW`] fragments decide it, and an ambiguous
//!   one reads further only while it holds less than the policy's segment
//!   byte ceiling, so `max(LANDING_WINDOW * P, max_bytes + P)`. A fitted copy
//!   converts its candidates beside the originals, doubling that;
//! - **segment**: the segmenter follows the plan's entry starts, so it holds
//!   one entry plus the fragment whose arrival cut it, `2 * P`.
//!
//! Exceeding a partition is the producer emitting more than its own recipe
//! permits, a typed failure rather than growth. This is the daemon's share
//! only: the FFmpeg child's own memory is not measured here and stays
//! Unknown, and the owner charge for this total belongs to the adaptive
//! runtime adapters.

use crate::fmp4::CutPolicy;
use crate::segplan::LANDING_WINDOW;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrdinaryGenerationMemoryBound {
    pub parser: usize,
    pub landing: usize,
    pub segment: usize,
}

impl OrdinaryGenerationMemoryBound {
    pub fn derive(parser_input_bytes: usize, policy: &CutPolicy, fitted: bool) -> Self {
        let unit = parser_input_bytes;
        let landing = unit
            .saturating_mul(LANDING_WINDOW)
            .max(policy.max_bytes.saturating_add(unit));
        Self {
            parser: unit,
            landing: if fitted {
                landing.saturating_mul(2)
            } else {
                landing
            },
            segment: unit.saturating_mul(2),
        }
    }

    pub fn total(&self) -> usize {
        self.parser
            .saturating_add(self.landing)
            .saturating_add(self.segment)
    }
}

/// The partition an ordinary generation outgrew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemoryPartition {
    Landing,
    Segment,
}

impl std::fmt::Display for MemoryPartition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Landing => "landing",
            Self::Segment => "pending segment",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIB: usize = 1024 * 1024;

    #[test]
    fn a_long_gop_copy_is_bounded_by_its_own_largest_unit() {
        // The measured 160.6 MiB fragment, with the 64 MiB copy ceiling.
        let unit = 168_409_693 + MIB;
        let policy = CutPolicy::new(2, 2, 64 * MIB, 15, 24);
        let bound = OrdinaryGenerationMemoryBound::derive(unit, &policy, false);
        assert_eq!(bound.landing, unit * LANDING_WINDOW);
        assert_eq!(bound.segment, unit * 2);
        assert_eq!(bound.total(), unit * (1 + LANDING_WINDOW + 2));
    }

    #[test]
    fn small_units_land_within_the_segment_ceiling() {
        let unit = 6 * MIB;
        let policy = CutPolicy::new(2, 2, 64 * MIB, 15, 24);
        let bound = OrdinaryGenerationMemoryBound::derive(unit, &policy, false);
        assert_eq!(bound.landing, 64 * MIB + unit);
        let fitted = OrdinaryGenerationMemoryBound::derive(unit, &policy, true);
        assert_eq!(fitted.landing, 2 * bound.landing);
    }
}
