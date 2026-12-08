//! Plex servers as a Shared Libraries source kind (docs/features/PLEX-SOURCE-CONNECTOR-PLAN.md).
//!
//! `catalogue` maps a Plex server's wire items to the catalogue types every
//! Shared Libraries viewer already reads; `reader` answers the catalogue
//! reads for a Plex import from its server; `decision` answers the
//! pre-session decision for a Plex file; `playback` plays its titles
//! through Plex's transcoder, `media` serves those sessions' HLS, status and
//! control, `coverage` judges whether a client can play a part directly,
//! `direct` proxies part bytes, `sweep` stops and settles what an
//! owner left behind, and `scrobble` tells Plex a viewer's own watched
//! state (T4d).

pub(crate) mod account;
pub(crate) mod address;
pub(crate) mod catalogue;
pub(crate) mod coverage;
pub(crate) mod decision;
pub(crate) mod direct;
pub(crate) mod end;
pub(crate) mod hls;
pub(crate) mod imports;
pub(crate) mod media;
pub(crate) mod metrics;
pub(crate) mod playback;
pub(crate) mod reader;
pub(crate) mod scrobble;
pub(crate) mod sweep;
#[cfg(test)]
mod switch_tests;
#[cfg(test)]
pub(crate) mod test_support;
