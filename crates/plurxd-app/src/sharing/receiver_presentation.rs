//! Receiver presentation wire constants and response checks.

use plurxd_media_core::transcode::start_response::StartResponse;
use serde_json::Value;

pub const RELAY_TRANSPORT: &str = "plurx-internal-relay-bounded-range-v1";
pub const RESERVED_RELAY_PREFIX: &str = "plurx-internal-relay-";
pub const CLIENT_TRANSPORT: &str = "hls-bounded-range-v1";
pub const RECEIVER_HEADER: &str = "x-plurx-receiver-presentation";
pub const RECEIVER_HEADER_VALUE: &str = "bounded-range-v1";
/// A receiver that relays a Dolby Vision Start (its Start decoder admits the
/// `dolby_vision` range and profile) says so with this header, exactly as it
/// affirms bounded ranges. A receiver that does not is planned for without
/// Dolby Vision, so an older receiver gets the compatible base instead of a
/// Start it would refuse.
pub const DOLBY_VISION_RECEIVER_HEADER: &str = "x-plurx-receiver-dynamic-range";
pub const DOLBY_VISION_RECEIVER_HEADER_VALUE: &str = "dolby-vision-v1";
/// A receiver that reads the failing `stage` of a typed Start refusal says
/// so with this header. Today's receivers decode a refusal body strictly
/// (`code` and `message` only), so a Source adds `stage` only for a receiver
/// that affirms it; an older receiver never sends it.
pub const START_REFUSAL_RECEIVER_HEADER: &str = "x-plurx-receiver-start-refusal";
pub const START_REFUSAL_RECEIVER_HEADER_VALUE: &str = "stage-v1";
pub const SPLIT_RECEIVER_HEADER: &str = "x-plurx-receiver-hls";
pub const SPLIT_RECEIVER_HEADER_VALUE: &str = plurx_core::playback::HLS_SPLIT_AV_TRANSPORT;

/// Exact server implementation affirmation for the optional processed successor wire.
pub const PROCESSED_UPGRADE_RECEIVER_HEADER: &str = "x-plurx-receiver-processed-upgrade";
pub const PROCESSED_UPGRADE_RECEIVER_HEADER_VALUE: &str = "processed-upgrade-v1";
/// The plan note a Dolby Vision title's shared Start carries when the
/// receiver did not affirm Dolby Vision relay.
pub const DOLBY_VISION_WITHHELD_NOTE: &str = "receiver does not relay Dolby Vision";

pub fn client_supports_range(recipe: &str) -> bool {
    serde_json::from_str::<Value>(recipe)
        .ok()
        .is_some_and(|value| {
            let session = value.get("session").unwrap_or(&value);
            session
                .get("caps")
                .and_then(|caps| caps.get("transports"))
                .and_then(Value::as_array)
                .is_some_and(|values| {
                    values
                        .iter()
                        .any(|value| value.as_str() == Some(CLIENT_TRANSPORT))
                        && values.iter().any(|value| value.as_str() == Some("hls"))
                })
        })
}

/// This response-shape admission follows authenticated Source file/session
/// decoding. A bounded view needs an explicit, checked signed timeline origin.
pub fn response_presentable(
    response: &StartResponse,
    client_range: bool,
    receiver_affirmed: bool,
) -> bool {
    (response.vod && response.media_origin_ms == Some(0))
        || (client_range
            && receiver_affirmed
            && response.media_origin_ms.is_some_and(|origin| {
                (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&origin)
            }))
}
