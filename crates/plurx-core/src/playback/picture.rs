//! The item window's Picture row: what the device that asked will see now,
//! and what an enhancement would add (docs/features/ENHANCEMENT-VISIBILITY-PLAN.md).
//!
//! A readout, never a second opinion. The caller gathers the facts from the
//! same decision, processed-upgrade gates and title-scan state that Play
//! uses; this module only turns them into the row's words and state, so web,
//! Android, Apple and Linux show the same sentence.

use serde::Serialize;

use crate::scan::dv_title::TitleElKind;
use crate::transcode::dv_fel_qualification::{FelOutcome, FelRefusal};
use crate::transcode::dv_processing::DvDestination;

/// The source picture, from the probe and the complete-title scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourcePicture<'a> {
    /// Dolby Vision profile (5, 7, 8); `None` for a source without one.
    pub dv_profile: Option<u8>,
    /// The source declares an enhancement layer.
    pub el_present: Option<bool>,
    /// What the complete-title scan classified the layer as, once it has.
    pub el_kind: Option<TitleElKind>,
    /// The probed HDR format (`hdr10`, `hlg`, `sdr`, …) as the file records it.
    pub hdr: Option<&'a str>,
}

/// What Play delivers to this device on its ordinary plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveredPicture {
    /// `dolby_vision`, `hdr10`, `hlg` or `sdr` (`Decision::delivered_dynamic_range`).
    pub dynamic_range: &'static str,
    /// The delivered Dolby Vision profile, when the range is Dolby Vision.
    pub dv_profile: Option<u8>,
}

/// The processed upgrade the server would attempt for this device after the
/// first frame, as the create path's gates and preflight decide it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpgradeOutlook {
    /// No processed route applies (not Dolby Vision, native delivery is
    /// already the full picture, or this host cannot process).
    None,
    /// The gates admit this destination.
    Admitted {
        destination: DvDestination,
        /// The display target the session would map to, when the title's
        /// statistics allow one.
        display_target_nits: Option<u32>,
    },
    /// The destination exists but its Playback setting is off.
    OffInSettings {
        destination: DvDestination,
        /// The settings key that would enable it.
        setting: &'static str,
    },
    /// The gates decline for this device; the reason is the server's words.
    Declined { reason: String },
}

/// The file's complete-title scan, as the job store reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TitleScan {
    /// The scan's facts are in the probe document.
    Recorded,
    /// A scan job is queued or running.
    Pending { job_id: String, running: bool },
    /// A viewer pressed Prepare and no job has started yet: the title is
    /// ahead of the maintenance walk until its request expires.
    Requested,
    /// Nothing recorded and nothing queued.
    NotQueued,
    /// Not a source the title scan reads.
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PictureFacts<'a> {
    pub source: SourcePicture<'a>,
    pub delivered: DeliveredPicture,
    pub upgrade: UpgradeOutlook,
    pub title_scan: TitleScan,
    /// This node's stored FEL verdict covering the title's native recipe:
    /// `None` while unmeasured. Only a Full FEL upgrade reads it, and this
    /// node's plays decline a refused one. A peer with another encoder class
    /// holds its own verdict, which the row does not consult.
    pub fel_verdict: Option<FelOutcome>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureState {
    /// What plays now is already the enhanced picture.
    Enhanced,
    /// An enhancement is available and switches in seconds after Play starts.
    UpgradesInPlay,
    /// An enhancement needs a title scan that is not queued; Prepare queues it.
    CanPrepare,
    /// The title scan the enhancement needs is queued or running.
    Preparing,
    /// The enhancement's Playback setting is off.
    OffInSettings,
    /// Nothing will be added: the row shows only the format, and why when a
    /// stored verdict refused Full FEL.
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PictureAction {
    Prepare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StageState {
    Done,
    Current,
    Todo,
}

/// One step of the item window's stage timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PictureStage {
    /// `title_scan`, `qualify_fel` or `ready`.
    pub id: &'static str,
    pub label: &'static str,
    pub state: StageState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The background job this stage is, when it is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub job_id: Option<String>,
}

/// The row as every client renders it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PictureOutlook {
    /// What plays now: "Dolby Vision 8.1", "HDR10", "SDR, tone-mapped".
    pub now: String,
    /// What an enhancement would add, or why it will not; `None` when there
    /// is nothing to say beyond the format.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    pub state: PictureState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub action: Option<PictureAction>,
    /// The settings key, for `off_in_settings`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setting: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<PictureStage>,
}

fn now_label(source: &SourcePicture<'_>, delivered: &DeliveredPicture) -> String {
    let source_hdr = source.dv_profile.is_some()
        || source
            .hdr
            .is_some_and(|hdr| !hdr.eq_ignore_ascii_case("sdr"));
    match delivered.dynamic_range {
        "dolby_vision" => match (delivered.dv_profile, source.dv_profile) {
            (Some(7), _) if source.el_present == Some(true) => match source.el_kind {
                Some(TitleElKind::Fel) => "Dolby Vision · full FEL".to_owned(),
                Some(TitleElKind::Mel) => "Dolby Vision 7 (MEL)".to_owned(),
                None => "Dolby Vision 7, both layers".to_owned(),
            },
            // Profile 7 rewritten for a Profile 8 device: the 8.1 picture.
            (Some(8), Some(7)) => "Dolby Vision 8.1".to_owned(),
            (Some(profile), _) => format!("Dolby Vision {profile}"),
            (None, _) => "Dolby Vision".to_owned(),
        },
        "hdr10" => "HDR10".to_owned(),
        "hlg" => "HLG".to_owned(),
        _ if source_hdr => "SDR, tone-mapped".to_owned(),
        _ => "SDR".to_owned(),
    }
}

/// What the destination adds, in the row's words.
fn upgrade_label(destination: DvDestination, display_target_nits: Option<u32>) -> String {
    match destination {
        DvDestination::Profile81 => "Full FEL".to_owned(),
        DvDestination::Hdr10 => match display_target_nits {
            Some(nits) => format!("HDR10-E tuned for this {nits}-nit display"),
            None => "HDR10-E with Dolby Vision dynamic metadata".to_owned(),
        },
        DvDestination::Sdr => "Enhanced SDR with Dolby mapping".to_owned(),
    }
}

/// Why a stored verdict keeps the plain conversion, in the row's words.
fn refusal_label(refusal: FelRefusal) -> &'static str {
    match refusal {
        FelRefusal::AddsLessThanItLoses => "the enhancement layer adds less than re-encoding loses",
        FelRefusal::TooLittlePicture => {
            "too little of the title is lit to measure its enhancement layer"
        }
        FelRefusal::RendererRefused => {
            "the enhancement layer cannot be rebuilt from this title's Dolby Vision metadata"
        }
    }
}

fn stage(
    id: &'static str,
    label: &'static str,
    state: StageState,
    detail: Option<String>,
    job_id: Option<String>,
) -> PictureStage {
    PictureStage {
        id,
        label,
        state,
        detail,
        job_id,
    }
}

fn stages_for(
    destination: DvDestination,
    scan: &TitleScan,
    fel_verdict: Option<FelOutcome>,
) -> Vec<PictureStage> {
    let (scan_state, scan_detail, job_id) = match scan {
        TitleScan::Recorded | TitleScan::NotApplicable => (StageState::Done, None, None),
        TitleScan::Pending { job_id, running } => (
            StageState::Current,
            Some(if *running { "Running" } else { "Queued" }.to_owned()),
            Some(job_id.clone()),
        ),
        TitleScan::Requested => (StageState::Current, Some("Requested".to_owned()), None),
        TitleScan::NotQueued => (StageState::Todo, Some("Not queued".to_owned()), None),
    };
    let scanned = scan_state == StageState::Done;
    let mut stages = vec![stage(
        "title_scan",
        "Title scan",
        scan_state,
        scan_detail,
        job_id,
    )];
    if destination == DvDestination::Profile81 {
        // A stored verdict is the measurement, kept across plays; without
        // one it runs on the first play after the scan, as the frozen play
        // plan decides the recipe. Prepare cannot do it ahead.
        stages.push(match fel_verdict {
            Some(outcome) => stage(
                "qualify_fel",
                "Qualify the FEL",
                StageState::Done,
                Some(match outcome {
                    FelOutcome::Admitted => "Measured".to_owned(),
                    FelOutcome::Refused(refusal) => {
                        format!("Declined: {}", refusal_label(refusal))
                    }
                }),
                None,
            ),
            None => stage(
                "qualify_fel",
                "Qualify the FEL",
                if scanned {
                    StageState::Current
                } else {
                    StageState::Todo
                },
                Some("Measured during the first play".to_owned()),
                None,
            ),
        });
    }
    if matches!(fel_verdict, Some(FelOutcome::Refused(_))) {
        // Nothing follows a refusal: a play of the refused recipe never switches.
        return stages;
    }
    stages.push(stage(
        "ready",
        "Ready",
        StageState::Todo,
        Some("Switches in seconds after Play starts".to_owned()),
        None,
    ));
    stages
}

/// Build the Picture row from facts the caller gathered.
pub fn picture_outlook(facts: &PictureFacts<'_>) -> PictureOutlook {
    let now = now_label(&facts.source, &facts.delivered);
    let plain = |now: String| PictureOutlook {
        now,
        next: None,
        state: PictureState::None,
        action: None,
        setting: None,
        stages: Vec::new(),
    };
    let full_fel_now = facts.delivered.dynamic_range == "dolby_vision"
        && facts.delivered.dv_profile == Some(7)
        && facts.source.el_kind == Some(TitleElKind::Fel);
    if full_fel_now {
        return PictureOutlook {
            state: PictureState::Enhanced,
            next: Some("Ready on this device".to_owned()),
            ..plain(now)
        };
    }
    match &facts.upgrade {
        UpgradeOutlook::None | UpgradeOutlook::Declined { .. } => plain(now),
        UpgradeOutlook::OffInSettings {
            destination,
            setting,
        } => PictureOutlook {
            next: Some(format!(
                "{} is off in Playback settings",
                upgrade_label(*destination, None)
            )),
            state: PictureState::OffInSettings,
            setting: Some(setting),
            ..plain(now)
        },
        UpgradeOutlook::Admitted {
            destination,
            display_target_nits,
        } => {
            let what = upgrade_label(*destination, *display_target_nits);
            // Every destination is better once the title scan has run: Profile
            // 8.1 must know the layer is full and qualify its recipe, and
            // HDR10-E and SDR map shot by shot only from the title's statistics.
            let fel_verdict = facts
                .fel_verdict
                .filter(|_| *destination == DvDestination::Profile81);
            let stages = stages_for(*destination, &facts.title_scan, fel_verdict);
            // The verdict is this node's for the title's native output. Whatever
            // the scan's state, a play of that recipe declines a stored refusal,
            // so neither Play nor Prepare brings Full FEL from it.
            if let Some(FelOutcome::Refused(refusal)) = fel_verdict {
                return PictureOutlook {
                    next: Some(format!(
                        "Stays on the Dolby Vision 8.1 conversion: {}",
                        refusal_label(refusal)
                    )),
                    stages,
                    ..plain(now)
                };
            }
            match &facts.title_scan {
                TitleScan::NotQueued => PictureOutlook {
                    next: Some(format!("{what} after a title scan")),
                    state: PictureState::CanPrepare,
                    action: Some(PictureAction::Prepare),
                    stages,
                    ..plain(now)
                },
                TitleScan::Pending { running, .. } => PictureOutlook {
                    next: Some(format!(
                        "Preparing {what} · title scan {}",
                        if *running { "running" } else { "queued" }
                    )),
                    state: PictureState::Preparing,
                    stages,
                    ..plain(now)
                },
                TitleScan::Requested => PictureOutlook {
                    next: Some(format!("Preparing {what} · title scan requested")),
                    state: PictureState::Preparing,
                    stages,
                    ..plain(now)
                },
                TitleScan::Recorded | TitleScan::NotApplicable => PictureOutlook {
                    next: Some(format!("{what} seconds after Play starts")),
                    state: PictureState::UpgradesInPlay,
                    stages,
                    ..plain(now)
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p7_fel(el_kind: Option<TitleElKind>) -> SourcePicture<'static> {
        SourcePicture {
            dv_profile: Some(7),
            el_present: Some(true),
            el_kind,
            hdr: Some("hdr10"),
        }
    }

    fn dv(profile: u8) -> DeliveredPicture {
        DeliveredPicture {
            dynamic_range: "dolby_vision",
            dv_profile: Some(profile),
        }
    }

    const HDR10: DeliveredPicture = DeliveredPicture {
        dynamic_range: "hdr10",
        dv_profile: None,
    };
    const SDR: DeliveredPicture = DeliveredPicture {
        dynamic_range: "sdr",
        dv_profile: None,
    };

    #[test]
    fn a_profile_7_fel_device_already_plays_the_enhanced_picture() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(Some(TitleElKind::Fel)),
            delivered: dv(7),
            upgrade: UpgradeOutlook::None,
            title_scan: TitleScan::Recorded,
            fel_verdict: None,
        });
        assert_eq!(row.now, "Dolby Vision · full FEL");
        assert_eq!(row.state, PictureState::Enhanced);
        assert_eq!(row.action, None);
    }

    #[test]
    fn an_unscanned_p7_on_a_profile_8_device_offers_prepare_for_full_fel() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(None),
            delivered: dv(8),
            upgrade: UpgradeOutlook::Admitted {
                destination: DvDestination::Profile81,
                display_target_nits: None,
            },
            title_scan: TitleScan::NotQueued,
            fel_verdict: None,
        });
        assert_eq!(row.now, "Dolby Vision 8.1");
        assert_eq!(row.next.as_deref(), Some("Full FEL after a title scan"));
        assert_eq!(row.state, PictureState::CanPrepare);
        assert_eq!(row.action, Some(PictureAction::Prepare));
        let ids: Vec<_> = row.stages.iter().map(|stage| stage.id).collect();
        assert_eq!(ids, ["title_scan", "qualify_fel", "ready"]);
        assert_eq!(row.stages[0].state, StageState::Todo);
    }

    fn full_fel(title_scan: TitleScan, fel_verdict: Option<FelOutcome>) -> PictureFacts<'static> {
        PictureFacts {
            source: p7_fel(Some(TitleElKind::Fel)),
            delivered: dv(8),
            upgrade: UpgradeOutlook::Admitted {
                destination: DvDestination::Profile81,
                display_target_nits: None,
            },
            title_scan,
            fel_verdict,
        }
    }

    #[test]
    fn full_fel_is_promised_only_while_the_stored_verdict_does_not_refuse_it() {
        let ids = |row: &PictureOutlook| row.stages.iter().map(|s| s.id).collect::<Vec<_>>();
        for (verdict, qualify, detail) in [
            (None, StageState::Current, "Measured during the first play"),
            (Some(FelOutcome::Admitted), StageState::Done, "Measured"),
        ] {
            let row = picture_outlook(&full_fel(TitleScan::Recorded, verdict));
            assert_eq!(row.state, PictureState::UpgradesInPlay, "{verdict:?}");
            assert_eq!(
                row.next.as_deref(),
                Some("Full FEL seconds after Play starts")
            );
            assert_eq!(ids(&row), ["title_scan", "qualify_fel", "ready"]);
            assert_eq!(row.stages[1].state, qualify);
            assert_eq!(row.stages[1].detail.as_deref(), Some(detail));
        }
        for (refusal, why) in [
            (
                FelRefusal::AddsLessThanItLoses,
                "the enhancement layer adds less than re-encoding loses",
            ),
            (
                FelRefusal::TooLittlePicture,
                "too little of the title is lit to measure its enhancement layer",
            ),
            (
                FelRefusal::RendererRefused,
                "the enhancement layer cannot be rebuilt from this title's Dolby Vision metadata",
            ),
        ] {
            let verdict = Some(FelOutcome::Refused(refusal));
            let row = picture_outlook(&full_fel(TitleScan::Recorded, verdict));
            assert_eq!(row.now, "Dolby Vision 8.1");
            assert_eq!(row.state, PictureState::None);
            assert_eq!(
                row.next,
                Some(format!("Stays on the Dolby Vision 8.1 conversion: {why}"))
            );
            assert_eq!(ids(&row), ["title_scan", "qualify_fel"]);
            assert_eq!(row.stages[1].state, StageState::Done);
            assert_eq!(row.stages[1].detail, Some(format!("Declined: {why}")));
        }
    }

    #[test]
    fn a_refused_title_offers_no_prepare_while_its_scan_is_outstanding() {
        for scan in [
            TitleScan::NotQueued,
            TitleScan::Requested,
            TitleScan::Pending {
                job_id: "job-1".into(),
                running: true,
            },
        ] {
            let verdict = Some(FelOutcome::Refused(FelRefusal::AddsLessThanItLoses));
            let row = picture_outlook(&full_fel(scan, verdict));
            assert_eq!(row.state, PictureState::None);
            assert_eq!(row.action, None);
        }
    }

    #[test]
    fn a_queued_scan_reads_as_preparing_and_names_its_job() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(None),
            delivered: dv(8),
            upgrade: UpgradeOutlook::Admitted {
                destination: DvDestination::Profile81,
                display_target_nits: None,
            },
            title_scan: TitleScan::Pending {
                job_id: "job-1".into(),
                running: false,
            },
            fel_verdict: None,
        });
        assert_eq!(row.state, PictureState::Preparing);
        assert_eq!(row.action, None);
        assert_eq!(row.stages[0].state, StageState::Current);
        assert_eq!(row.stages[0].job_id.as_deref(), Some("job-1"));
        assert_eq!(row.stages[0].detail.as_deref(), Some("Queued"));
    }

    #[test]
    fn a_requested_scan_reads_as_preparing_before_its_job_starts() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(None),
            delivered: dv(8),
            upgrade: UpgradeOutlook::Admitted {
                destination: DvDestination::Profile81,
                display_target_nits: None,
            },
            title_scan: TitleScan::Requested,
            fel_verdict: None,
        });
        assert_eq!(row.state, PictureState::Preparing);
        assert_eq!(
            row.next.as_deref(),
            Some("Preparing Full FEL · title scan requested")
        );
        assert_eq!(
            row.action, None,
            "a requested scan offers no second Prepare"
        );
        assert_eq!(row.stages[0].state, StageState::Current);
        assert_eq!(row.stages[0].detail.as_deref(), Some("Requested"));
        assert_eq!(row.stages[0].job_id, None);
    }

    #[test]
    fn a_scanned_title_upgrades_in_play_with_the_display_target() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(Some(TitleElKind::Fel)),
            delivered: HDR10,
            upgrade: UpgradeOutlook::Admitted {
                destination: DvDestination::Hdr10,
                display_target_nits: Some(600),
            },
            title_scan: TitleScan::Recorded,
            fel_verdict: None,
        });
        assert_eq!(row.now, "HDR10");
        assert_eq!(
            row.next.as_deref(),
            Some("HDR10-E tuned for this 600-nit display seconds after Play starts")
        );
        assert_eq!(row.state, PictureState::UpgradesInPlay);
        assert_eq!(row.action, None);
    }

    #[test]
    fn a_disabled_destination_names_its_setting() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(Some(TitleElKind::Fel)),
            delivered: dv(8),
            upgrade: UpgradeOutlook::OffInSettings {
                destination: DvDestination::Profile81,
                setting: "playback.dolby_vision_fel_reencode",
            },
            title_scan: TitleScan::Recorded,
            fel_verdict: None,
        });
        assert_eq!(row.state, PictureState::OffInSettings);
        assert_eq!(
            row.next.as_deref(),
            Some("Full FEL is off in Playback settings")
        );
        assert_eq!(row.setting, Some("playback.dolby_vision_fel_reencode"));
    }

    #[test]
    fn a_plain_hdr10_source_shows_only_its_format() {
        let row = picture_outlook(&PictureFacts {
            source: SourcePicture {
                hdr: Some("hdr10"),
                ..SourcePicture::default()
            },
            delivered: HDR10,
            upgrade: UpgradeOutlook::None,
            title_scan: TitleScan::NotApplicable,
            fel_verdict: None,
        });
        assert_eq!(row.now, "HDR10");
        assert_eq!(row.state, PictureState::None);
        assert!(row.next.is_none() && row.stages.is_empty());
    }

    #[test]
    fn an_hdr_source_on_an_sdr_display_says_it_is_tone_mapped() {
        let row = picture_outlook(&PictureFacts {
            source: SourcePicture {
                hdr: Some("hdr10"),
                ..SourcePicture::default()
            },
            delivered: SDR,
            upgrade: UpgradeOutlook::None,
            title_scan: TitleScan::NotApplicable,
            fel_verdict: None,
        });
        assert_eq!(row.now, "SDR, tone-mapped");
        let sdr = picture_outlook(&PictureFacts {
            source: SourcePicture::default(),
            delivered: SDR,
            upgrade: UpgradeOutlook::None,
            title_scan: TitleScan::NotApplicable,
            fel_verdict: None,
        });
        assert_eq!(sdr.now, "SDR");
    }

    #[test]
    fn a_declined_upgrade_adds_nothing_to_the_row() {
        let row = picture_outlook(&PictureFacts {
            source: p7_fel(Some(TitleElKind::Fel)),
            delivered: HDR10,
            upgrade: UpgradeOutlook::Declined {
                reason: "client does not report HLS fMP4 HEVC (hvc1)".into(),
            },
            title_scan: TitleScan::Recorded,
            fel_verdict: None,
        });
        assert_eq!(row.state, PictureState::None);
        assert!(row.next.is_none());
    }

    #[test]
    fn the_wire_names_are_snake_case_and_omit_empty_fields() {
        let row = picture_outlook(&PictureFacts {
            source: SourcePicture::default(),
            delivered: SDR,
            upgrade: UpgradeOutlook::None,
            title_scan: TitleScan::NotApplicable,
            fel_verdict: None,
        });
        let json = serde_json::to_value(&row).expect("row JSON");
        assert_eq!(json, serde_json::json!({"now": "SDR", "state": "none"}));
        let prepare = serde_json::to_value(PictureState::CanPrepare).expect("state JSON");
        assert_eq!(prepare, "can_prepare");
    }
}
