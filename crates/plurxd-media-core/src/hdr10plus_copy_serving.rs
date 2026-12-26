//! Generated HDR10+ in stripped Dolby Vision copies (E-3EDECE2CA6 AC-4).
//!
//! The same shape as the F+ refit's copy serving (`dv_refit_serving`): the
//! VOD rendition builds copy options naming the current scan's digest, its
//! generations load that scan, and the indexer builds the carrying identity. A strip copy for a display with a
//! known peak, or of a title without a completed scan, keeps today's copy
//! (AC-6).
use std::sync::Arc;

use plurx_core::domain::MediaFile;
use plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration;
use plurx_core::store::Store;
use plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION;
use plurx_core::transcode::CopyVideoOptions;

use crate::dv_refit_serving::digest_bytes;

/// Whether a file's stripped copy is HDR10 that generated HDR10+ can join:
/// Dolby Vision with an HDR10 base, HEVC, and checked to carry no HDR10+ of
/// its own (a title not yet checked waits).
pub fn eligible(file: &MediaFile) -> bool {
    matches!(file.dolby_vision.profile, Some(7 | 8))
        && matches!(file.dolby_vision.bl_compat_id, Some(1 | 6))
        && plurx_core::playback::checked_without_own_hdr10plus(file)
        && matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
        // The scan and the copy read the RPUs beside the picture they describe.
        && !plurx_core::playback::dolby_vision_layers_are_split(file)
}

/// Whether a session's request is a stripping copy.
fn strips(kind: &crate::transcode::SessionKind) -> bool {
    matches!(
        kind,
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

/// Whether a display reported a peak a session can be targeted at.
pub fn display_peak_known(caps: Option<&plurx_core::playback::DeviceCaps>) -> bool {
    caps.and_then(|caps| caps.display.as_ref())
        .and_then(|display| display.hdr10_target_bucket())
        .is_some()
}

/// Whether a session's copy should carry generated HDR10+: a stripping
/// copy for a display that reported no peak it can be targeted at.
pub fn wants_generated(request: &crate::transcode::SessionRequest) -> bool {
    strips(&request.kind) && !request_display_peak_known(request)
}

/// Respect the accepted plan on Original and manual starts as well as Auto.
/// Older Auto recipes can still recover their previous candidate's display.
pub(crate) fn request_display_peak_known(request: &crate::transcode::SessionRequest) -> bool {
    request.hdr10plus_known_peak
        || display_peak_known(
            request
                .candidate_context
                .as_ref()
                .and_then(|context| context.canonical_caps.as_ref()),
        )
}

/// [`wants_generated`] for a copy of `kind` whose viewer reported `caps`.
pub fn wants_generated_for(
    kind: &crate::transcode::SessionKind,
    caps: Option<&plurx_core::playback::DeviceCaps>,
) -> bool {
    strips(kind) && !display_peak_known(caps)
}

/// The copy options and scan a VOD rendition serves: the current scan's,
/// for a session that [`wants_generated`] of an eligible title. The
/// rendition's identity names the scan's digest, so a later re-scan is a
/// new rendition, never a change under this one.
pub(crate) async fn rendition_generated(
    store: &dyn Store,
    file: &MediaFile,
    video: CopyVideoOptions,
    wanted: bool,
) -> Result<(CopyVideoOptions, Option<Arc<Hdr10PlusGeneration>>), String> {
    if !wanted || !eligible(file) {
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
    Ok((video, Some(generation)))
}

/// Select the scan and recipe for a shared Source copy. The live owner and
/// the rehearsal both keep the plain copy if the scan cannot time its pairs.
#[cfg(unix)]
pub(crate) async fn source_generated(
    store: &dyn Store,
    file: &MediaFile,
    video: CopyVideoOptions,
    probe: Option<&str>,
    wanted: bool,
) -> (CopyVideoOptions, Option<Arc<Hdr10PlusGeneration>>) {
    match rendition_generated(store, file, video, wanted).await {
        Ok((carrying, Some(generation)))
            if source_video_time_base(probe) == Some(generation.time_base) =>
        {
            (carrying, Some(generation))
        }
        Ok(_) => (video.with_hdr10plus_generated(None), None),
        Err(error) => {
            tracing::warn!(target: "plurxd::hdr10plus", %error,
                "reading the generated HDR10+ scan for a Source copy");
            (video.with_hdr10plus_generated(None), None)
        }
    }
}

/// The first video stream's time base in a probe, as `(num, den)`.
#[cfg(unix)]
fn source_video_time_base(probe: Option<&str>) -> Option<(u32, u32)> {
    let document: serde_json::Value = serde_json::from_str(probe?).ok()?;
    let stream = crate::hdr10plus_generation::video_stream_index(probe?)?;
    let (num, den) = document["streams"]
        .as_array()?
        .iter()
        .find(|entry| entry["index"].as_u64() == Some(stream as u64))?["time_base"]
        .as_str()?
        .split_once('/')?;
    Some((num.parse().ok()?, den.parse().ok()?))
}

/// The digest the indexer builds a carrying identity for: the current
/// scan's, for an eligible file.
pub async fn index_digest(store: &dyn Store, file: &MediaFile) -> Result<Option<[u8; 32]>, String> {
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
    generation.payload_at(pts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcode::SessionKind;
    use plurx_core::playback::caps::DisplayCaps;
    use plurx_core::playback::DeviceCaps;
    use plurx_core::transcode::hdr10plus_scan::GeneratedShot;

    fn caps(max_nits: Option<i64>) -> DeviceCaps {
        DeviceCaps {
            display: Some(DisplayCaps {
                hdr: true,
                max_nits,
                ..DisplayCaps::default()
            }),
            ..DeviceCaps::default()
        }
    }

    /// Only a stripping copy for a display with no targetable peak carries
    /// generated HDR10+; a known peak keeps today's copy (AC-6).
    #[test]
    fn only_a_stripped_copy_for_an_unknown_peak_wants_generated_hdr10plus() {
        assert!(!display_peak_known(None));
        assert!(!display_peak_known(Some(&DeviceCaps::default())));
        assert!(!display_peak_known(Some(&caps(None))));
        // Outside every bucket is not a peak a session can target.
        assert!(!display_peak_known(Some(&caps(Some(250)))));
        assert!(display_peak_known(Some(&caps(Some(1000)))));
        let copy = |preserve, convert| SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: preserve,
            convert_dolby_vision: convert,
            dual_layer_as_copied: false,
        };
        assert!(strips(&copy(false, false)));
        assert!(!strips(&copy(true, false)));
        assert!(!strips(&copy(false, true)));
        assert!(!strips(&SessionKind::Transcode { height: 1080 }));
    }

    /// A Dolby Vision hybrid whose HDR10 base carries HDR10+ of its own is
    /// never generated for: its own messages ride on its copies instead.
    #[test]
    fn a_hybrid_with_authored_hdr10plus_is_not_eligible_for_generation() {
        let mut file = plurx_core::testfixtures::hevc_media_file("/fixture/hybrid.mkv".into());
        file.hdr = Some("dolby_vision".to_owned());
        file.hdr_format = Some("Dolby Vision · Profile 8.1 (HDR10-compatible)".to_owned());
        file.dolby_vision.profile = Some(8);
        file.dolby_vision.bl_compat_id = Some(1);
        assert!(!eligible(&file), "not yet checked: it waits");
        file.hdr10plus_authored = Some(false);
        assert!(eligible(&file));
        file.hdr10plus_authored = Some(true);
        assert!(!eligible(&file));
    }

    /// Each picture carries its own shot's message, and none past the shots.
    #[test]
    fn a_pictures_message_is_its_shots() {
        let shot = |first_pts, end_pts, tag: u8| GeneratedShot {
            first_pts,
            end_pts,
            payload: vec![tag],
        };
        let generation = Hdr10PlusGeneration {
            file_id: 1,
            size: 1,
            mtime: 1,
            version: HDR10PLUS_GENERATION_VERSION.to_owned(),
            digest: String::new(),
            time_base: (1, 24),
            shots: vec![shot(0, 10, 1), shot(10, 25, 2)],
            failure: None,
        };
        assert_eq!(payload_at(&generation, -1), None);
        assert_eq!(payload_at(&generation, 0).as_deref(), Some(&[1u8][..]));
        assert_eq!(payload_at(&generation, 9).as_deref(), Some(&[1u8][..]));
        assert_eq!(payload_at(&generation, 10).as_deref(), Some(&[2u8][..]));
        assert_eq!(payload_at(&generation, 25), None);
    }
}
