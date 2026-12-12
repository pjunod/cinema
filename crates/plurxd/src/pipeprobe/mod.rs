//! The daemon owns census scheduling and admission. Its probes and signal
//! measurements share the same FFmpeg runtime as the boot capability check.

pub(crate) use plurxd_media::pipeprobe::*;

mod census;

pub(crate) use census::{run_on_node as run_census, AdmissionSlot, CensusPlan, ToneMapCensus};
