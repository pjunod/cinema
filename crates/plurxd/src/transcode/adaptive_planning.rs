//! Pure recipe refinement while the admitted P collector remains retained.
//! Source/executable acquisition stays inside core; the same M lease follows
//! all resulting Encoding aliases through dormant prepare and serving.
use super::*;
use plurx_core::adaptive_resources::runtime::planning_probe::FixedProbeMetadataLease;
use plurx_core::transcode::dv_processing::DvPreferences;
use plurx_core::transcode::{VodFrameGrid, VodSourceClock};

struct AdaptiveRecipePolicy {
    reorder_frames: bool,
    dv_preferences: DvPreferences,
}

/// Resolved recipe values before attaching them to the original M lease and
/// the manager's live serving state.
struct ResolvedAdaptiveEncodingRecipe {
    source_clock: VodSourceClock,
    plan: ResolvedTranscode,
    resources: TranscodeResourceEstimate,
    options: TranscodeOptions,
    grid: VodFrameGrid,
    policy: AdaptiveRecipePolicy,
}

impl TranscodeManager {
    /// Resolve the supported finite software route using fresh admitted facts.
    /// The worker keeps the original P owner active through this method and
    /// the prepared recipe capacity check. This method performs no source
    /// open, engine capture, or native probe.
    pub(crate) async fn resolve_adaptive_encoding_from_probe(
        &self,
        request: &SessionRequest,
        file: &plurx_core::domain::MediaFile,
        planning: &plurx_core::store::PlaybackPlanningSnapshot,
        report: FixedProbeMetadataLease,
        placement_request_digest: Option<[u8; 32]>,
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))] worker: Option<(
            &super::adaptive_attempts::AttemptEntry,
            std::time::Instant,
            &mut Option<plurx_core::transcode::CopyVideoProbeFacts>,
        )>,
    ) -> Result<Arc<crate::vodencode::Encoding>, String> {
        if request.file_id != file.id
            || planning.file.id != file.id
            || planning.file.size != file.size
            || planning.file.mtime != file.mtime
            || report.source_file_id() != file.id.to_string()
            || report.source_path() != file.path
            || report.scanner_size() != file.size
            || report.scanner_mtime() != file.mtime
        {
            return Err(vod_refusal_error(
                "vod_source_rescan_required",
                "the admitted planning source differs from the selected catalog row",
            ));
        }
        if request.subtitle_burn.is_some()
            || request.continuous_media.is_some()
            || request.dv_processing_destination.is_some()
            || !file.dolby_vision.is_empty()
        {
            return Err(vod_refusal_error(
                "vod_decoder_plan_refused",
                "this route requires a different owned planning profile",
            ));
        }
        let source_height = file.height.filter(|height| *height >= 2).ok_or_else(|| {
            vod_refusal_error(
                "vod_video_geometry_unknown",
                "the source has no usable video height",
            )
        })?;
        let target_height = match request.kind {
            SessionKind::Transcode { height } if height > 0 => {
                if request.candidate_context.is_some() {
                    height
                } else {
                    height.min(source_height)
                }
            }
            _ => {
                return Err(vod_refusal_error(
                    "vod_invalid_height",
                    "adaptive finite planning requires an encoded video request",
                ))
            }
        }
        .max(2)
            & !1;
        if transcode::output_size(file, target_height).is_none() {
            return Err(vod_refusal_error(
                "vod_video_geometry_unknown",
                "the source has no usable video dimensions",
            ));
        }
        if request
            .audio_index
            .is_some_and(|index| index < 0 || index as usize >= file.audio_streams.len())
        {
            return Err(vod_refusal_error(
                "vod_audio_track_missing",
                "the selected audio track is missing",
            ));
        }
        let stored = planning.probe_json.as_deref().ok_or_else(|| {
            vod_refusal_error(
                "vod_source_rescan_required",
                "this file has no stored probe; reanalyze it before playback",
            )
        })?;
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let observed = if let Some((entry, deadline, copy_video)) = worker {
            entry
                .run_adaptive_probe_worker(stored, report.document(), file.into(), deadline)
                .await?
                .map(|reply| (reply, copy_video))
        } else {
            None
        };
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let timing = match observed {
            Some((reply, copy_video)) => {
                if reply.admitted_on_reporter_drift {
                    crate::ffmpeg::note_reporter_drift_admission();
                }
                let facts = reply
                    .result
                    .map_err(super::planner_worker::ProbeRefusal::into_recipe_error)?;
                *copy_video = Some(facts.copy_video);
                (facts.source_clock, facts.grid)
            }
            None => probe_documents_in_daemon(stored, report.document())?,
        };
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let timing = probe_documents_in_daemon(stored, report.document())?;
        let encoder = Encoder::Software;
        let software_threads = crate::vodencode::frozen_software_threads(
            &Workload::of(file, target_height),
            Self::num_from(
                &planning.settings,
                keys::SW_POOL_THREADS,
                crate::admission::software_budget(),
            ),
        );
        let options = self.live_lookup_options(
            self.rate_control_snapshot(),
            encoder,
            file,
            target_height,
            0.0,
            request.audio_index,
            None,
            Some(software_threads),
            OutputGrade::Sdr,
        );
        let recipe = Self::resolve_adaptive_encoding_recipe(
            request,
            file,
            report.facts(),
            timing,
            options,
            &self.movie_plan_policy(None),
            AdaptiveRecipePolicy {
                reorder_frames: Self::vod_reorder_from_snapshot(planning),
                dv_preferences: Self::vod_dv_preferences_from_snapshot(planning),
            },
        )?;
        recipe.attach(
            self,
            request,
            &planning.file.dolby_vision,
            report,
            placement_request_digest,
        )
    }

    fn resolve_adaptive_encoding_recipe(
        request: &SessionRequest,
        file: &plurx_core::domain::MediaFile,
        facts: &DecodeFacts,
        (source_clock, mut grid): (VodSourceClock, VodFrameGrid),
        options: TranscodeOptions,
        movie: &manager_plan::MoviePlanPolicy<'_>,
        policy: AdaptiveRecipePolicy,
    ) -> Result<ResolvedAdaptiveEncodingRecipe, String> {
        let encoder = Encoder::Software;
        let target_height = options.target_height;
        let mut options = Self::encoded_audio_options(
            file,
            request.audio_index,
            request.audio_claim.as_ref(),
            request.audio_delivery.as_ref(),
            options,
        )?;
        if let Some(context) = request.candidate_context.as_ref() {
            options.normalized_geometry = context.normalized_geometry;
            if let Some(profile) = context.profile {
                options.auto_quality_rate_profile = Some(profile);
                options.video_bitrate_kbps = profile.video_bitrate_kbps();
                options.effective_rate_control = EffectiveRateControl::Vbr;
            }
        }
        options.output_codec =
            Self::selected_output_codec(request.candidate_context.as_deref(), encoder);
        manager_create::constrain_finite_vod_rate(request, file, &mut options)?;
        let plan = BoundPlanCaller::Vod.finish(movie.resolve(
            file,
            &options,
            encoder,
            facts,
            &AttemptRestrictions::none(),
        ))?;
        options.pipeline = plan.options().pipeline;
        options.strict_dolby = plan.options().strict_dolby.clone();
        if plan.decode().backend() != transcode::DecodeBackend::Software
            || plan.output_contract().output_codec() != "h264"
            || options.strict_dolby.is_some()
            || plan.macos_processing_identity().is_some()
        {
            return Err(vod_refusal_error(
                "vod_decoder_plan_refused",
                "the locally resolved plan requires a different owned execution profile",
            ));
        }
        if let Some(rate) = plan
            .output_contract()
            .normalized_geometry()
            .and_then(|geometry| geometry.rate_profile.and(geometry.frame_rate))
        {
            grid = transcode::VodFrameGrid::new(rate.numerator(), rate.denominator()).ok_or_else(
                || {
                    vod_refusal_error(
                        "vod_frame_cadence_unknown",
                        "the normalized output cadence is invalid",
                    )
                },
            )?;
        }
        let output = plan.output_contract();
        let same_raster = transcode::output_size(file, options.target_height)
            == output
                .effective_width()
                .zip(output.effective_height())
                .map(|(width, height)| (i64::from(width), i64::from(height)));
        let cadence = same_raster
            .then(|| transcode::Rational::new(grid.numerator, grid.denominator))
            .flatten();
        let plan = movie.qualify_output(plan, cadence, options.force_idr);
        if let Some(context) = request.candidate_context.as_ref() {
            Self::validate_prepared_candidate_recipe_for_build(
                movie.cache_build(),
                &plan,
                request.presentation,
                policy.reorder_frames,
                context,
            )?;
        }
        let resources = TranscodeResourceEstimate::of(&plan, &Workload::of(file, target_height));
        Ok(ResolvedAdaptiveEncodingRecipe {
            source_clock,
            plan,
            resources,
            options,
            grid,
            policy,
        })
    }
}

impl ResolvedAdaptiveEncodingRecipe {
    fn attach(
        self,
        manager: &TranscodeManager,
        request: &SessionRequest,
        dolby_vision: &plurx_core::domain::DolbyVisionFacts,
        report: FixedProbeMetadataLease,
        placement_request_digest: Option<[u8; 32]>,
    ) -> Result<Arc<crate::vodencode::Encoding>, String> {
        let (executable, engine, ffmpeg_build) =
            crate::ffmpeg::EncodedEngine::from_fixed_planning_attestation(report.engine())?;
        let source_object_version = report.source_object_version().to_owned();
        let dv_processing = TranscodeManager::vod_dv_processing_with_preferences(
            request,
            self.policy.dv_preferences,
            dolby_vision,
        )?;
        Ok(Arc::new(crate::vodencode::Encoding {
            source_object_version,
            source_clock: self.source_clock,
            plan: self.plan,
            resources: self.resources,
            options: self.options,
            grid: self.grid,
            dv_processing,
            dv_runtime: None,
            shared_audio: None,
            reorder_frames: self.policy.reorder_frames,
            subtitle: None,
            subtitle_digest: None,
            ffmpeg_build,
            executable,
            engine,
            admissions: manager.admissions.clone(),
            store: Arc::clone(&manager.store),
            nonpreemptive_trial: request.automatic && request.candidate_context.is_some(),
            candidate_recipe: request
                .candidate_context
                .as_ref()
                .map(|context| context.recipe_digest),
            production_proofs: Arc::clone(&manager.candidate_production_proofs),
            active_production: std::sync::Mutex::new(
                crate::vodencode::ActiveProductionWindow::default(),
            ),
            speculative: AtomicBool::new(false),
            queued: std::sync::Mutex::new(None),
            policy_retry: AtomicBool::new(false),
            handoff_wait: AtomicBool::new(false),
            last_refusal: std::sync::Mutex::new(None),
            handoff_claim: std::sync::Mutex::new(None),
            hooks: Box::new(crate::vodencode::NoopEncodingHooks),
            planning_metadata: Some(report),
            placement_request_digest,
        }))
    }
}

fn probe_documents_in_daemon(
    stored: &str,
    held: &str,
) -> Result<
    (
        plurx_core::transcode::VodSourceClock,
        plurx_core::transcode::VodFrameGrid,
    ),
    String,
> {
    let comparison = crate::ffmpeg::compare_probe_documents(stored, held)
        .map_err(|error| vod_refusal_error("vod_source_rescan_required", error))?;
    if !comparison.same {
        return Err(vod_refusal_error(
            "vod_source_rescan_required",
            format!(
            "the stored probe differs from the source at {}; reanalyze this item before playback",
            comparison.rendered_differences(),
        ),
        ));
    }
    if comparison.admitted_on_reporter_drift {
        crate::ffmpeg::note_reporter_drift_admission();
    }
    let source_clock = crate::transcode::source_preparation::held_source_clock(held)
        .map_err(|error| vod_refusal_error("vod_source_rescan_required", error))?;
    let grid = crate::vodencode::frame_grid(Some(stored)).ok_or_else(|| {
        vod_refusal_error(
            "vod_frame_cadence_unknown",
            "the source probe has no usable video cadence; rescan the file",
        )
    })?;
    Ok((source_clock, grid))
}
