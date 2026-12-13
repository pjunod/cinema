//! Playback control and protocol state, independent of the daemon and HTTP layer.
#![recursion_limit = "256"]
#![cfg_attr(test, allow(clippy::disallowed_methods))]

use plurxd_base::seam_hooks;
pub mod playback_control;
