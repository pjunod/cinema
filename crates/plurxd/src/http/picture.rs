//! The item window's Picture row for the device that asked
//! (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md).
//!
//! `/decision` already answers for the caller's own capability document, so
//! the row rides on it: the same verdict Play reaches, plus the processed
//! upgrade the create path would attempt after the first frame and the state
//! of the title scan that upgrade is better with. Reads only — a stored
//! planning snapshot, one file-scoped job lookup and, with no job, the
//! title's Prepare request, and only for Dolby Vision sources. Nothing here
//! starts work.

use plurx_core::domain::MediaFile;
use plurx_core::playback::picture::{
    picture_outlook, DeliveredPicture, PictureFacts, PictureOutlook, SourcePicture, TitleScan,
    UpgradeOutlook,
};
use plurx_core::playback::{Decision, DeviceCaps, PlaybackMethod};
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
    let scan = plurx_core::playback::enhancement::TitleScanFacts::from_probe(probe_json);
    let title_scan = if !dv {
        TitleScan::NotApplicable
    } else if probe_json
        .and_then(plurx_core::scan::dv_title::DvTitleStats::from_probe_json)
        .is_some()
    {
        TitleScan::Recorded
    } else {
        match state
            .store
            .active_file_job(JobKind::DvTitleScan, file.id)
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
    let upgrade = if dv {
        upgrade_outlook(state, file, decision, caps, probe_json).await
    } else {
        UpgradeOutlook::None
    };
    Some(picture_outlook(&PictureFacts {
        source: SourcePicture {
            dv_profile: file
                .dolby_vision
                .profile
                .and_then(|profile| u8::try_from(profile).ok()),
            el_present: file.dolby_vision.el_present,
            el_kind: scan.el_kind,
            hdr: file.hdr.as_deref(),
        },
        delivered: DeliveredPicture {
            dynamic_range: decision.delivered_dynamic_range,
            dv_profile: decision.delivered_dolby_vision_profile,
        },
        upgrade,
        title_scan,
    }))
}

/// The processed upgrade the HLS create would register for this delivery.
/// A direct play never becomes an HLS session, so it never upgrades; hosts
/// other than Linux do not process.
#[cfg(target_os = "linux")]
async fn upgrade_outlook(
    state: &AppState,
    file: &MediaFile,
    decision: &Decision,
    caps: Option<&DeviceCaps>,
    probe_json: Option<&str>,
) -> UpgradeOutlook {
    use plurx_core::transcode::dv_processing::{
        processed_destination, DvDestination, ProcessedDestination,
    };
    if decision.method == PlaybackMethod::DirectPlay {
        return UpgradeOutlook::None;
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
        _ => return UpgradeOutlook::None,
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
    match processed_destination(&inputs) {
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
    }
}

#[cfg(not(target_os = "linux"))]
async fn upgrade_outlook(
    _state: &AppState,
    _file: &MediaFile,
    _decision: &Decision,
    _caps: Option<&DeviceCaps>,
    _probe_json: Option<&str>,
) -> UpgradeOutlook {
    UpgradeOutlook::None
}
