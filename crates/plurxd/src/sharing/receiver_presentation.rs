//! Receiver presentation wire constants.

pub(crate) const RELAY_TRANSPORT: &str = "plurx-internal-relay-bounded-range-v1";
pub(crate) const RESERVED_RELAY_PREFIX: &str = "plurx-internal-relay-";
pub(crate) const CLIENT_TRANSPORT: &str = "hls-bounded-range-v1";
pub(crate) const RECEIVER_HEADER: &str = "x-plurx-receiver-presentation";
pub(crate) const RECEIVER_HEADER_VALUE: &str = "bounded-range-v1";
/// A receiver that relays a Dolby Vision Start (its Start decoder admits the
/// `dolby_vision` range and profile) says so with this header, exactly as it
/// affirms bounded ranges. A receiver that does not is planned for without
/// Dolby Vision, so an older receiver gets the compatible base instead of a
/// Start it would refuse.
pub(crate) const DOLBY_VISION_RECEIVER_HEADER: &str = "x-plurx-receiver-dynamic-range";
pub(crate) const DOLBY_VISION_RECEIVER_HEADER_VALUE: &str = "dolby-vision-v1";
pub(crate) const SPLIT_RECEIVER_HEADER: &str = "x-plurx-receiver-hls";
pub(crate) const SPLIT_RECEIVER_HEADER_VALUE: &str = plurx_core::playback::HLS_SPLIT_AV_TRANSPORT;

/// Exact server implementation affirmation for the optional processed successor wire.
pub(crate) const PROCESSED_UPGRADE_RECEIVER_HEADER: &str = "x-plurx-receiver-processed-upgrade";
pub(crate) const PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE: &str = "processed-upgrade-v1";
/// The plan note a Dolby Vision title's shared Start carries when the
/// receiver did not affirm Dolby Vision relay.
pub(crate) const DOLBY_VISION_WITHHELD_NOTE: &str = "receiver does not relay Dolby Vision";
