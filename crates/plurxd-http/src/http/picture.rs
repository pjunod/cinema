//! The item window's Picture row for the device that asked
//! (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md).
//!
//! `POST /files/{id}/picture` answers for the caller's own capability
//! document: the verdict Play would reach, planned from stored evidence only
//! (as `hls/startup-decision` plans, so opening an item never launches a
//! probe), plus the processed upgrade the create path would attempt after the
//! first frame and the state of the title scan that upgrade is better with.
//! It is its own route, not a field of `/decision`, so neither Play's start
//! nor a shared-library decision pays for it. Reads only — a stored planning
//! snapshot and, only when an upgrade is admitted, one file-scoped job lookup
//! and the title's Prepare request. Nothing here starts work.

use plurx_core::domain::MediaFile;
use plurx_core::playback::picture::{
    picture_outlook, DeliveredPicture, FelAnswer, PictureFacts, PictureOutlook, SourcePicture,
    TitleScan, UpgradeOutlook,
};
use plurx_core::playback::{Decision, DeviceCaps};
use plurx_core::store::background_jobs::{JobKind, JobState};

use crate::state::AppState;

/// `None` for a file without video (an audiobook part, music), or when the
/// job store cannot say whether the title is being scanned: a row that might
/// be wrong is worse than no row.
pub(crate) async fn picture_for_decision(
    state: &AppState,
    file: &MediaFile,
    decision: &Decision,
    caps: Option<&DeviceCaps>,
    probe_json: Option<&str>,
) -> Option<PictureOutlook> {
    file.video_codec.as_ref()?;
    let dv = file.dolby_vision.profile.is_some();
    // The probe is parsed once here, and only for a Dolby Vision source.
    let probe: Option<serde_json::Value> = probe_json
        .filter(|_| dv)
        .and_then(|raw| serde_json::from_str(raw).ok());
    let el_kind = probe
        .as_ref()
        .filter(|_| file.dolby_vision.el_present == Some(true))
        .and_then(super::dto::dv_el_kind);
    let (upgrade, fel) = if dv {
        upgrade_outlook(state, file, decision, caps, probe_json).await
    } else {
        (UpgradeOutlook::None, None)
    };
    // The scan's state matters only to an upgrade that would run, so not to a
    // Full FEL that Play declines whatever the scan finds. The title
    // scan reads only HEVC Dolby Vision 5, 7 and 8 sources with an RPU, so any
    // other source has nothing to prepare.
    let scannable = file.video_codec.as_deref() == Some("hevc")
        && matches!(file.dolby_vision.profile, Some(5 | 7 | 8))
        && file.dolby_vision.rpu_present != Some(false);
    let title_scan = if !matches!(upgrade, UpgradeOutlook::Admitted { .. })
        || matches!(fel, Some(FelAnswer::Declined(_)))
        || !scannable
    {
        TitleScan::NotApplicable
    } else if probe
        .as_ref()
        .and_then(plurx_core::scan::dv_title::DvTitleStats::from_probe_value)
        .is_some()
    {
        TitleScan::Recorded
    } else {
        match state
            .store
            .active_file_job(JobKind::DvTitleScan, file.id, file.size, file.mtime)
            .await
        {
            Ok(Some(job)) => TitleScan::Pending {
                running: job.state != JobState::Queued,
                job_id: job.id,
            },
            // A Prepare request no worker has picked up yet.
            Ok(None) => match state
                .store
                .dv_title_prepare_until(file.id, super::enhancement_work::now_ms())
                .await
            {
                Ok(Some(_)) => TitleScan::Requested,
                Ok(None) => TitleScan::NotQueued,
                Err(error) => {
                    tracing::debug!(target: "plurxd::http", file_id = file.id, %error,
                        "picture row: prepare request unavailable");
                    return None;
                }
            },
            Err(error) => {
                tracing::debug!(target: "plurxd::http", file_id = file.id, %error,
                    "picture row: title scan state unavailable");
                return None;
            }
        }
    };
    Some(picture_outlook(&PictureFacts {
        source: SourcePicture {
            dv_profile: file
                .dolby_vision
                .profile
                .and_then(|profile| u8::try_from(profile).ok()),
            el_present: file.dolby_vision.el_present,
            el_kind,
            hdr: file.hdr.as_deref(),
        },
        delivered: DeliveredPicture {
            dynamic_range: decision.delivered_dynamic_range,
            dv_profile: decision.delivered_dolby_vision_profile,
        },
        upgrade,
        title_scan,
        fel,
    }))
}

/// The processed upgrade the HLS create would register for this delivery.
/// A direct play never becomes an HLS session, so it never upgrades; hosts
/// other than Linux do not process. For Full FEL it also says what that play's
/// own checks and stored verdict already answer on this node.
#[cfg(target_os = "linux")]
async fn upgrade_outlook(
    state: &AppState,
    file: &MediaFile,
    decision: &Decision,
    caps: Option<&DeviceCaps>,
    probe_json: Option<&str>,
) -> (UpgradeOutlook, Option<FelAnswer>) {
    use plurx_core::playback::PlaybackMethod;
    use plurx_core::transcode::dv_processing::{
        processed_destination, DvDestination, ProcessedDestination,
    };
    if decision.method == PlaybackMethod::DirectPlay {
        return (UpgradeOutlook::None, None);
    }
    let planning = match state
        .store
        .playback_planning_snapshot(file.id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await
    {
        Ok(Some(planning))
            if planning.file.id == file.id
                && planning.file.size == file.size
                && planning.file.mtime == file.mtime =>
        {
            planning
        }
        _ => return (UpgradeOutlook::None, None),
    };
    let display = caps.and_then(|caps| caps.display.as_ref());
    let copy_contract = (decision.method != PlaybackMethod::Transcode).then_some((
        false,
        decision.preserve_dolby_vision,
        decision.convert_dolby_vision,
    ));
    let inputs = crate::transcode::TranscodeManager::processed_destination_inputs(
        &planning,
        display,
        copy_contract,
    );
    let upgrade = match processed_destination(&inputs) {
        ProcessedDestination::None => UpgradeOutlook::None,
        ProcessedDestination::Disabled {
            destination,
            setting,
        } => UpgradeOutlook::OffInSettings {
            destination,
            setting,
        },
        ProcessedDestination::Admitted(destination) => UpgradeOutlook::Admitted {
            destination,
            display_target_nits: (destination == DvDestination::Hdr10)
                .then(|| {
                    crate::transcode::TranscodeManager::display_target_policy(
                        inputs.display_target_enabled,
                        display,
                        probe_json,
                    )
                    .ok()
                    .and_then(|(target, _)| target)
                    .map(|target| target.nits())
                })
                .flatten(),
        },
    };
    let fel = match (&upgrade, copy_contract) {
        (
            UpgradeOutlook::Admitted {
                destination: DvDestination::Profile81,
                ..
            },
            Some(copy_contract),
        ) => {
            // A start is placed on a peer only while the media pool is on, and
            // the owner alone runs the upgrade: an owner without the encoder
            // declines instead of handing it over. The roster is the cached
            // one; nothing is asked of a peer here. The switch only words this
            // row, so it comes from the applied view; if it cannot be read, the
            // row does not call the work impossible.
            let pool = crate::media_pool::MediaPoolDeps::from(state);
            let may_place = state
                .applied
                .setting(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED)
                .await
                .map_or(true, |value| value.as_deref() == Some("1"));
            let peer_may_own = may_place
                && !state
                    .media_pool
                    .adaptive_fel_workers(&pool, true)
                    .await
                    .is_empty();
            state
                .transcode
                .native_fel_outlook(&planning, caps, copy_contract, peer_may_own)
                .await
        }
        _ => None,
    };
    (upgrade, fel)
}

#[cfg(not(target_os = "linux"))]
async fn upgrade_outlook(
    _state: &AppState,
    _file: &MediaFile,
    _decision: &Decision,
    _caps: Option<&DeviceCaps>,
    _probe_json: Option<&str>,
) -> (UpgradeOutlook, Option<FelAnswer>) {
    (UpgradeOutlook::None, None)
}
