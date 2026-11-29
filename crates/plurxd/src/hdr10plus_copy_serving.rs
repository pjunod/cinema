//! Generated HDR10+ in stripped Dolby Vision copies (E-3EDECE2CA6 AC-4).
//!
//! The same shape as the F+ refit's copy serving (`dv_refit_serving`): a
//! session pins the current scan's digest at its start, the VOD rendition
//! loads the pinned scan and builds the copy options that name it, and the
//! indexer builds the carrying identity. A strip copy for a display with a
//! known peak, or of a title without a completed scan, pins nothing and
//! keeps today's copy (AC-6).
use std::sync::Arc;

use plurx_core::domain::MediaFile;
use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
use plurx_core::store::Store;
use plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION;
use plurx_core::transcode::CopyVideoOptions;

use crate::dv_refit_serving::{digest_bytes, digest_hex};

/// Whether a file's stripped copy is HDR10 that generated HDR10+ can join:
/// Dolby Vision with an HDR10 base, HEVC, and no HDR10+ of its own.
pub(crate) fn eligible(file: &MediaFile) -> bool {
    matches!(file.dolby_vision.profile, Some(7 | 8))
        && matches!(file.dolby_vision.bl_compat_id, Some(1 | 6))
        && file.hdr_format.as_deref() != Some("HDR10+")
        && matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
}

/// Whether a session's request is a stripping copy.
fn strips(request: &crate::transcode::SessionRequest) -> bool {
    matches!(
        request.kind,
        crate::transcode::SessionKind::Copy {
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            ..
        }
    )
}

/// The current, successful scan of a file.
pub(crate) async fn current(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Option<Arc<Hdr10PlusGeneration>>, String> {
    Ok(store
        .hdr10plus_generation(file.id, HDR10PLUS_GENERATION_VERSION)
        .await
        .map_err(|error| error.to_string())?
        .filter(|generation| !generation.shots.is_empty())
        .map(Arc::new))
}

/// Pin the current scan for a stripping copy whose display reported no
/// peak; clear the pin for every other request.
pub(crate) async fn pin_for_session(
    store: &dyn Store,
    file: &MediaFile,
    request: &mut crate::transcode::SessionRequest,
) -> Result<(), String> {
    let peak_known = request
        .candidate_context
        .as_ref()
        .and_then(|context| context.canonical_caps.as_ref())
        .and_then(|caps| caps.display.as_ref())
        .and_then(|display| display.hdr10_target_bucket())
        .is_some();
    request.hdr10plus_generated_digest = None;
    if peak_known || !strips(request) || !eligible(file) {
        return Ok(());
    }
    request.hdr10plus_generated_digest = current(store, file)
        .await?
        .map(|generation| generation.digest.clone());
    Ok(())
}

/// The copy options and scan a VOD rendition serves for a session that
/// pinned `pinned`. A scan replaced since is re-pinned to the current one:
/// this rendition is a new generation boundary and its identity says so.
pub(crate) async fn rendition_generated(
    store: &dyn Store,
    file: &MediaFile,
    video: CopyVideoOptions,
    pinned: Option<&str>,
) -> Result<(CopyVideoOptions, Option<Arc<Hdr10PlusGeneration>>), String> {
    if pinned.and_then(digest_bytes).is_none() || !eligible(file) {
        return Ok((video.with_hdr10plus_generated(None), None));
    }
    let Some(generation) = current(store, file).await? else {
        return Ok((video.with_hdr10plus_generated(None), None));
    };
    let Some(digest) = digest_bytes(&generation.digest) else {
        return Err("the generated HDR10+ scan has an invalid digest".into());
    };
    let video = video.with_hdr10plus_generated(Some(digest));
    if video.hdr10plus_generated().is_none() {
        return Ok((video, None));
    }
    if pinned != Some(generation.digest.as_str()) {
        tracing::info!(
            file_id = file.id,
            pinned = pinned.unwrap_or_default(),
            current = %digest_hex(digest),
            "the session's generated HDR10+ scan was replaced; re-pinning at this rendition"
        );
    }
    Ok((video, Some(generation)))
}

/// The digest the indexer builds a carrying identity for: the current
/// scan's, for an eligible file.
pub(crate) async fn index_digest(
    store: &dyn Store,
    file: &MediaFile,
) -> Result<Option<[u8; 32]>, String> {
    if !eligible(file) {
        return Ok(None);
    }
    Ok(current(store, file)
        .await?
        .and_then(|generation| digest_bytes(&generation.digest)))
}

/// The message for the source picture presenting at `pts` (the scan's time
/// base): its shot's, `[first_pts, end_pts)`, or none past every shot.
pub(crate) fn payload_at(generation: &Hdr10PlusGeneration, pts: i64) -> Option<Arc<[u8]>> {
    let shots = &generation.shots;
    let index = shots
        .partition_point(|shot| shot.first_pts <= pts)
        .checked_sub(1)?;
    let shot = &shots[index];
    (pts < shot.end_pts).then(|| Arc::from(shot.payload.as_slice()))
}
