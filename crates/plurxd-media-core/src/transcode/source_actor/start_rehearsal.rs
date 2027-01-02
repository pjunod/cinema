//! A dry run of the shared growing-copy start, for the shared-start
//! qualifier.
//!
//! [`TranscodeManager::prepare_source_growing`] and
//! [`TranscodeManager::run_source_growing_owner`] decide whether a shared
//! viewer's copy starts. This runs the physical half of that decision for a
//! title nobody is watching, stage by stage in the same order and under the
//! same stage names, through the same functions: the HEVC census, the copy
//! head, the normalization contract, the head validation and the first
//! presentation window.
//!
//! It owns nothing a start owns. There is no Source session, grant,
//! assignment, lease, custody or route, and it writes nothing to the store
//! or to disk. Three things therefore differ from a viewer's start, and each
//! is deliberate:
//!
//! - **Admission is the background turn its caller holds**, not a live copy
//!   slot: background copy memory, background-classed children, and reads
//!   that end the moment playback wants the node
//!   ([`TranscodeManager::fragment_must_yield`]). Its reads are not
//!   arbitrated by the replicated source custody a viewer's reads are, so a
//!   run belongs in a quiet window.
//! - **The census is measured, never recorded.** A title with no stored
//!   census is measured as an index worker measures it and the answer is
//!   grafted onto this run's own copy of the probe.
//! - **The stages that only write** (range files, activation, publication)
//!   are not rehearsed. A start that passes here can still be refused by
//!   authority, capacity or a deadline that a busy rig misses.
use super::*;
use crate::copyrange::{
    rehearse_start_window, run_source_census, CopyGenerationOwner, StartWindow,
    StartWindowRehearsal,
};
use std::sync::atomic::Ordering::SeqCst;

/// How a rehearsal ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StartRehearsalVerdict {
    /// Every rehearsed stage passed and the first window was produced.
    Pass,
    /// A stage refused: a viewer's start of this title for this client is
    /// refused at the same stage.
    Refused,
    /// Playback wanted the node. Says nothing about the title.
    Yielded,
    /// The rehearsal environment did not establish a title verdict.
    RigLimited,
    /// The run was stopped. Says nothing about the title.
    Stopped,
}

/// Where the parameter-set census this rehearsal decided from came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RehearsalCensus {
    /// Not an HEVC title, or it has no stored probe to graft a census onto.
    NotNeeded,
    Stored,
    /// Measured for this run and not recorded.
    Measured,
    /// Measured and concluded nothing: the copy is planned from the stored
    /// probe, as a start's is.
    Inconclusive,
    /// The source could not be read for it.
    Unavailable,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct StartRehearsalReport {
    pub verdict: StartRehearsalVerdict,
    /// The production stage reached (`growing.*`): the one that refused, or
    /// the last one rehearsed.
    pub stage: &'static str,
    /// The start's error class for a refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// The refusing check's own code or message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub census: RehearsalCensus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub census_wall_ms: Option<u64>,
    /// For a title whose sampled keyframes redefine a parameter set: every
    /// VPS, SPS and PPS id seen, how many definitions each has and at which
    /// samples it changes (`hevc_parameter_set_survey`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parameter_sets: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head_wall_ms: Option<u64>,
    /// What the copy head's sample entry declares, once it was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub head: Option<serde_json::Value>,
    /// The forward window this client's transport needs before Start answers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_window_needed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_window_wall_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eligible_wall_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_window_origin_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_window_media_ms: Option<u64>,
    /// Media produced per wall second while the window was made.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_window_rate: Option<f64>,
}

struct Refusal {
    class: SourceWorkerError,
    reason: String,
}
fn refuse(class: SourceWorkerError, reason: impl Into<String>) -> Refusal {
    Refusal {
        class,
        reason: reason.into(),
    }
}

/// The head's own init failed normalization. The start answers unsupported
/// here: nothing a rescan of the file reads differently.
fn head_begin_refusal(error: crate::copy_normalization::CopyNormalizationError) -> Refusal {
    refuse(SourceWorkerError::Unsupported, error.to_string())
}

/// The reads of one rehearsal: unmetered while its background turn stands,
/// refused once playback wants the node.
struct TurnBudget {
    manager: Arc<TranscodeManager>,
    admission: Arc<FragmentAdmission>,
    yielded: Arc<AtomicBool>,
    cancel: tokio_util::sync::CancellationToken,
}
#[async_trait::async_trait]
impl crate::source_budget::SourceBudget for TurnBudget {
    async fn allowance(&self, want: usize) -> Result<usize, String> {
        if self.manager.fragment_must_yield(&self.admission) {
            self.yielded.store(true, SeqCst);
            self.cancel.cancel();
            return Err("start rehearsal yielded to playback".into());
        }
        Ok(want)
    }
}

/// This run's copy of the stored probe with a census it measured.
fn graft_census(
    probe: Option<String>,
    census: &plurx_core::transcode::hevc_census::Census,
) -> Option<String> {
    let mut document: serde_json::Value = serde_json::from_str(probe.as_deref()?).ok()?;
    document.as_object_mut()?.insert(
        plurx_core::transcode::hevc_census::PROBE_KEY.to_owned(),
        serde_json::to_value(census).ok()?,
    );
    Some(document.to_string())
}

fn head_facts(facts: &plurx_core::fmp4::CopyVideoSampleEntryFacts) -> serde_json::Value {
    serde_json::json!({
        "sample_entry": String::from_utf8_lossy(&facts.sample_entry),
        "codec": match facts.codec {
            plurx_core::fmp4::VideoCodec::H264 => "h264",
            plurx_core::fmp4::VideoCodec::Hevc => "hevc",
        },
        "profile_idc": facts.profile_idc,
        "width": facts.width,
        "height": facts.height,
        "bit_depth": facts.bit_depth,
        "chroma_format_idc": facts.chroma_format_idc,
        "transfer": facts.color.map(|(_, transfer, _, _)| transfer),
        "dolby_vision_config": facts.dolby_vision_config,
    })
}

impl TranscodeManager {
    /// Rehearse the shared growing-copy start of `prepared` under the
    /// background turn `admission`. Returns after every child and Input it
    /// started has joined.
    pub async fn rehearse_source_growing_start(
        self: &Arc<Self>,
        prepared: &crate::transcode::source_playback::PreparedSourcePlayback,
        admission: Arc<FragmentAdmission>,
        stop: &tokio_util::sync::CancellationToken,
        case_started: Instant,
        browser_clock: Option<(Instant, Instant)>,
    ) -> StartRehearsalReport {
        let yielded = Arc::new(AtomicBool::new(false));
        let mut report = StartRehearsalReport {
            verdict: StartRehearsalVerdict::Pass,
            stage: "growing.delivery_refusal",
            class: None,
            reason: None,
            census: RehearsalCensus::NotNeeded,
            census_wall_ms: None,
            parameter_sets: None,
            head_wall_ms: None,
            head: None,
            first_window_needed_ms: None,
            first_window_wall_ms: None,
            eligible_wall_ms: None,
            first_window_origin_ms: None,
            first_window_media_ms: None,
            first_window_rate: None,
        };
        let cancel = stop.child_token();
        let budget = Arc::new(TurnBudget {
            manager: Arc::clone(self),
            admission,
            yielded: Arc::clone(&yielded),
            cancel: cancel.clone(),
        });
        let mut survey_stored = false;
        let outcome = self
            .rehearse_stages(
                prepared,
                Arc::clone(&budget),
                &cancel,
                browser_clock.map(|(_, owner_end)| owner_end),
                &mut survey_stored,
                &mut report,
            )
            .await;
        match outcome {
            _ if stop.is_cancelled() => report.verdict = StartRehearsalVerdict::Stopped,
            _ if yielded.load(SeqCst) => report.verdict = StartRehearsalVerdict::Yielded,
            Ok(window) => {
                let wall_ms = window.wall.as_millis() as u64;
                report.first_window_wall_ms = Some(wall_ms);
                report.eligible_wall_ms =
                    Some(window.eligible_at.duration_since(case_started).as_millis() as u64);
                if browser_clock.is_some_and(|(viewer_end, _)| window.eligible_at > viewer_end) {
                    report.verdict = StartRehearsalVerdict::RigLimited;
                    report.reason = Some("browser_preparation_budget_exceeded".into());
                }
                report.first_window_origin_ms = Some(window.media_origin_ms);
                report.first_window_media_ms = Some(window.produced_ms);
                report.first_window_rate = (wall_ms != 0)
                    .then(|| (window.produced_ms as f64 / wall_ms as f64 * 100.0).round() / 100.0);
            }
            Err(refusal) => {
                report.verdict = if matches!(
                    refusal.reason.as_str(),
                    "copy_memory_unavailable"
                        | "copy_range_start_deadline"
                        | "source_census_busy"
                        | "copy_head_deadline"
                        | "startup_timeout"
                ) {
                    StartRehearsalVerdict::RigLimited
                } else {
                    StartRehearsalVerdict::Refused
                };
                report.class = Some(format!("{:?}", refusal.class));
                report.reason = Some(refusal.reason);
            }
        }
        // A stored census skips this work on the real start. Run the
        // additional survey only after recording the timed verdict.
        if survey_stored && !cancel.is_cancelled() && !yielded.load(SeqCst) {
            let mut survey = crate::hevc_parameter_set_survey::ParameterSetSurvey::default();
            let _ = crate::hevc_census::measure_for_rehearsal(
                prepared.file(),
                budget,
                cancel,
                &mut |at, sample| survey.observe(at, sample),
                true,
            )
            .await;
            if survey.varies() {
                report.parameter_sets = Some(survey.report());
            }
        }
        if stop.is_cancelled() {
            report.verdict = StartRehearsalVerdict::Stopped;
        }
        report
    }

    async fn rehearse_stages(
        &self,
        prepared: &crate::transcode::source_playback::PreparedSourcePlayback,
        budget: Arc<TurnBudget>,
        stop: &tokio_util::sync::CancellationToken,
        owner_end: Option<Instant>,
        survey_stored: &mut bool,
        report: &mut StartRehearsalReport,
    ) -> Result<StartWindow, Refusal> {
        use SourceWorkerError as E;
        let request = prepared.request();
        let file = prepared.file();
        report.stage = "growing.delivery_refusal";
        if source_delivery_refusal(request, file, prepared.native_subtitles()).is_some() {
            return Err(refuse(E::Unsupported, "source_delivery_refused"));
        }
        if request.previous_session_id.is_some() || request.reopen_reason.is_some() {
            return Err(refuse(E::Unsupported, "restart_lineage_unsupported"));
        }
        report.stage = "growing.start_budget";
        let startup_budget = self
            .source_start_budget_for_request(request)
            .await
            .map_err(|reason| refuse(E::Unavailable, reason))?;
        let mut deadline = Instant::now() + startup_budget;
        if let Some(owner_end) = owner_end {
            deadline = deadline.min(owner_end);
        }
        report.stage = "growing.copy_kind";
        let SessionKind::Copy {
            aac,
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } = request.kind
        else {
            return Err(refuse(E::Unsupported, "not_a_copy"));
        };
        report.stage = "growing.census";
        let stored = self
            .store
            .get_file_probe_json(file.id)
            .await
            .map_err(|error| refuse(E::Unresolved, error.to_string()))?;
        let recorded = plurx_core::transcode::hevc_census::stored(file, stored.as_deref());
        let needed = plurx_core::transcode::hevc_census::needs_census(file, stored.as_deref());
        *survey_stored = recorded.as_ref().is_some_and(|census| {
            census.verdict == plurx_core::transcode::hevc_census::Verdict::Varying
        });
        let probe = if needed {
            let mut survey = crate::hevc_parameter_set_survey::ParameterSetSurvey::default();
            let measuring = Instant::now();
            let measured = crate::hevc_census::measure_for_rehearsal(
                file,
                Arc::clone(&budget) as Arc<dyn crate::source_budget::SourceBudget>,
                stop.clone(),
                &mut |at, sample| survey.observe(at, sample),
                false,
            )
            .await;
            report.census_wall_ms = Some(measuring.elapsed().as_millis() as u64);
            if stop.is_cancelled() {
                return Err(refuse(E::Unavailable, "copy_range_cancelled"));
            }
            if survey.varies() {
                report.parameter_sets = Some(survey.report());
            }
            match measured {
                Ok(Some(census)) => {
                    report.census = RehearsalCensus::Measured;
                    graft_census(stored, &census)
                }
                // As a start: an inconclusive or unreadable census leaves
                // the stored decision, and the copy's own trace refuses a
                // configuration change.
                Ok(None) => {
                    report.census = RehearsalCensus::Inconclusive;
                    stored
                }
                Err(reason) if reason == "source_census_busy" => {
                    return Err(refuse(E::Capacity, reason));
                }
                Err(_) => {
                    report.census = RehearsalCensus::Unavailable;
                    stored
                }
            }
        } else {
            if recorded.is_some() {
                report.census = RehearsalCensus::Stored;
            }
            stored
        };
        if probe
            .as_ref()
            .is_some_and(|probe| probe.len() > 1024 * 1024)
        {
            report.stage = "growing.probe_bound";
            return Err(refuse(E::Unsupported, "probe_too_large"));
        }
        let video = self.source_copy_video_options(
            file,
            probe.as_deref(),
            preserve_dolby_vision,
            convert_dolby_vision,
        );
        report.stage = "growing.hdr10plus";
        let (video, hdr10plus) = crate::hdr10plus_copy_serving::source_generated(
            self.store.as_ref(),
            file,
            video,
            probe.as_deref(),
            prepared.wants_generated_hdr10plus(),
        )
        .await;
        let recipe = crate::copy_analysis::CopyRecipe {
            video,
            audio_index: request.audio_index,
            transcode_audio: aac,
            audio_delivery: request.audio_delivery.clone(),
        };
        report.stage = "growing.copy_memory";
        let charge = crate::copyrange::admission_charge(
            file.size,
            file.duration_ms,
            recipe.tracks(file).audio_bits_per_second,
        );
        // Background admission gives live copies priority. The rehearsal
        // keeps the same startup deadline while waiting for memory.
        let copy_memory = self.admissions.copy_memory();
        let memory = tokio::select! {
            memory = copy_memory.acquire(
                charge,
                crate::admission::CopyPriority::Background,
                tokio::time::Instant::from_std(deadline),
            ) => Arc::new(memory.map_err(|refusal| match refusal {
                crate::admission::CopyMemoryRefusal::Busy => {
                    refuse(E::Capacity, "copy_memory_unavailable")
                }
                // More than this node can hold even alone.
                crate::admission::CopyMemoryRefusal::OverCeiling => {
                    refuse(E::CopyInputLimit, "copy_range_input_limit")
                }
            })?),
            () = stop.cancelled() => return Err(refuse(E::Unavailable, "copy_range_cancelled")),
        };
        report.stage = "growing.playback_fence";
        let source = crate::fragment_index_cluster::open_source_playback_fence(file, None)
            .await
            .map_err(|reason| refuse(E::Unavailable, reason))?;
        let mime = crate::source_input::file_range::file_content_type(&file.path);
        report.stage = "growing.head_input";
        let reopened = source
            .reopen(file)
            .await
            .map_err(|reason| refuse(E::Unavailable, reason))?;
        let input = crate::source_input::SourceInput::open_background_held(
            reopened,
            mime,
            Arc::clone(&budget) as Arc<dyn crate::source_budget::SourceBudget>,
        )
        .await
        .map_err(|reason| refuse(E::Unavailable, reason))?;
        report.stage = "growing.copy_head_census";
        let head_started = Instant::now();
        let census = run_source_census(
            input,
            source.object_version().to_owned(),
            file,
            video,
            CopyGenerationOwner::Rehearsal,
            Arc::new(crate::prodrun::ProducerSlot::new()),
            &self.runtime_cache,
            Some(deadline),
            stop,
        )
        .await;
        report.head_wall_ms = Some(head_started.elapsed().as_millis() as u64);
        let census = census.map_err(|error| refuse(E::copy_failure(&error), error))?;
        report.stage = "growing.copy_head_clock";
        if census.format_start.is_none() {
            return Err(refuse(E::CopyClockUnknown, "copy_clock_unknown"));
        }
        if census.source_object_version != source.object_version() {
            report.stage = "growing.object_version";
            return Err(refuse(E::RescanRequired, "source_object_changed"));
        }
        report.stage = "growing.normalization_contract";
        let contract = Arc::new(
            crate::copy_normalization::CopyNormalizationContract::from_head(
                file,
                video,
                &census.raw_canonical_init,
                &census.raw_canonical_fragment,
            )
            .map_err(|error| refuse(E::Unsupported, error.to_string()))?,
        );
        report.stage = "growing.copy_head_begin";
        let head = contract
            .begin(
                census.raw_canonical_init.clone(),
                census.raw_av_init.clone(),
            )
            .map_err(head_begin_refusal)?;
        report.stage = "growing.copy_head_caps";
        if let Ok(facts) = plurx_core::fmp4::copy_video_sample_entry_facts(head.canonical_init()) {
            report.head = Some(head_facts(&facts));
        }
        prepared
            .validate_copy_head(head.canonical_init())
            .map_err(|error| refuse(E::from(&error), error.condition()))?;
        drop(head);
        report.stage = "growing.primary_input";
        let reopened = source
            .reopen(file)
            .await
            .map_err(|reason| refuse(E::Unavailable, reason))?;
        let input = crate::source_input::SourceInput::open_background_held(reopened, mime, budget)
            .await
            .map_err(|reason| refuse(E::Unavailable, reason))?;
        report.stage = "growing.eligible_window";
        // As `run_source_growing_owner`: a fresh shared start is at 1x.
        let policy = if request.transport.as_deref() == Some("hlsjs") {
            RollingStartupPolicy::FirstReloadWindow
        } else {
            RollingStartupPolicy::NativePresentationWindow
        };
        let forward_ms = policy.bootstrap_ms(1.0) as u64;
        report.first_window_needed_ms = Some(forward_ms);
        let window = rehearse_start_window(
            StartWindowRehearsal {
                file,
                recipe: &recipe,
                contract,
                census: &census,
                hdr10plus,
                memory,
                start_seconds: request.start_seconds,
                forward_ms,
                link_kbps: prepared.link_down_kbps,
                runtime_cache: &self.runtime_cache,
                stop,
                deadline,
            },
            input,
        )
        .await
        .map_err(|error| refuse(E::copy_failure(&error), error))?;
        report.first_window_needed_ms = Some(window.needed_ms);
        report.stage = "growing.source_height";
        if file.height.is_none() {
            return Err(refuse(E::RescanRequired, "source_height_unknown"));
        }
        Ok(window)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A copy head whose own init fails normalization is reported with the
    /// class a viewer's start answers. It was reported as a rescan, which
    /// reads the same bytes again.
    #[test]
    fn a_head_that_fails_normalization_is_not_reported_as_a_rescan() {
        use crate::copy_normalization::CopyNormalizationError;
        for error in [
            CopyNormalizationError::ContractChanged,
            CopyNormalizationError::Init("no hvcC".to_owned()),
        ] {
            let reason = error.to_string();
            let refusal = head_begin_refusal(error);
            assert_eq!(refusal.class, SourceWorkerError::Unsupported);
            assert_eq!(refusal.reason, reason);
        }
    }

    /// A census this run measured is the same JSON value, under the same
    /// key, that the store records for a start, and the stored probe's other
    /// keys survive the graft.
    #[test]
    fn a_measured_census_is_grafted_onto_this_runs_probe_only() {
        use plurx_core::transcode::hevc_census::{self, Census, Verdict};
        let stored = Some(r#"{"streams":[{"codec_name":"hevc"}]}"#.to_owned());
        let census = Census {
            revision: hevc_census::REVISION,
            verdict: Verdict::Varying,
            size: 100,
            mtime: 11,
            samples: 7,
            differing: 6,
            index_attempts: 0,
            reader: 0,
        };
        let grafted = graft_census(stored, &census).expect("a grafted probe");
        let document: serde_json::Value = serde_json::from_str(&grafted).expect("probe JSON");
        assert_eq!(document["streams"][0]["codec_name"], "hevc");
        assert_eq!(
            document[hevc_census::PROBE_KEY],
            serde_json::from_str::<serde_json::Value>(&census.to_json()).expect("census JSON")
        );
        // A file with no stored probe has nothing to graft onto, as the
        // store's own merge has not.
        assert!(graft_census(None, &census).is_none());
    }
}
