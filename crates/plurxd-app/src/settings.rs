//! Store-backed playback settings read at the request boundary.

use plurx_core::error::StoreError;
use plurx_core::store::{keys, Store};

/// Whether PGS subtitle tracks are served through the `pgs-v1` overlay.
///
/// Read at the request boundary rather than latched at boot, so an
/// operator who turns it on in Settings sees the next request honour it.
///
/// The store error is propagated rather than answered `false`, and that is
/// deliberate. Off is not the safe default here: it is the expensive one.
/// A selected PGS track with the overlay off becomes a burn-in, which
/// re-encodes the video and drops it to SDR, so one failed read during a
/// leader election would silently turn a direct-play HDR remux into a full
/// SDR transcode. The handlers that ask this already propagate store
/// errors a few lines later, so swallowing it here buys no availability —
/// it only substitutes a wrong answer for an honest failure.
pub async fn pgs_overlay_enabled(store: &dyn Store) -> Result<bool, StoreError> {
    Ok(plurx_core::store::stored_switch(
        store.get_setting(keys::PGS_OVERLAY).await?.as_deref(),
        false,
    ))
}

/// Resolve the operator's bounded forward subtitle span at the request
/// boundary. A malformed hand-edited row falls back to the 200-second
/// default; the settings API itself only persists values inside 30–900.
pub async fn subtitle_window_seconds(store: &dyn Store) -> i64 {
    let stored = store
        .get_setting(keys::SUBTITLE_WINDOW_SECS)
        .await
        .ok()
        .flatten();
    plurx_core::store::bounded_subtitle_window_seconds(stored.as_deref())
}
