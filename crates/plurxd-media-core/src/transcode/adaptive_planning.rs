//! Pure recipe refinement while the admitted P collector remains retained.
//! Source/executable acquisition stays inside core; the same M lease follows
//! all resulting Encoding aliases through dormant prepare and serving.
use super::*;
use plurx_core::adaptive_resources::runtime::planning_probe::FixedProbeMetadataLease;
use plurx_core::transcode::dv_processing::DvPreferences;
use plurx_core::transcode::{VodFrameGrid, VodSourceClock};

pub(super) struct AdaptiveRecipePolicy {
    pub(super) reorder_frames: bool,
    pub(super) dv_preferences: DvPreferences,
}

/// Resolved recipe values before attaching them to the original M lease and
/// the manager's live serving state.
pub(super) struct ResolvedAdaptiveEncodingRecipe {
    pub(super) source_clock: VodSourceClock,
    pub(super) plan: ResolvedTranscode,
    pub(super) resources: TranscodeResourceEstimate,
    pub(super) options: TranscodeOptions,
    pub(super) grid: VodFrameGrid,
    pub(super) policy: AdaptiveRecipePolicy,
}

use plurx_core::playback::candidate::CandidateId;

struct RecipeCandidate {
    id: CandidateId,
    digest: [u8; 32],
    profile: Option<transcode::AutoQualityRateProfile>,
    normalized: bool,
    processed_dv: bool,
}

struct RecipeIntent<'a> {
    audio_index: Option<i64>,
    audio_claim: Option<&'a plurx_core::playback::audio::AudioClaim>,
    audio_delivery: Option<&'a plurx_core::playback::audio::AudioDelivery>,
    presentation: Presentation,
    candidate: Option<RecipeCandidate>,
    finite_bitrate_limit_bps: Option<u32>,
    vod_only: bool,
    passive_vod: bool,
}

impl<'a> From<&'a SessionRequest> for RecipeIntent<'a> {
    fn from(request: &'a SessionRequest) -> Self {
        Self {
            audio_index: request.audio_index,
            audio_claim: request.audio_claim.as_ref(),
            audio_delivery: request.audio_delivery.as_ref(),
            presentation: request.presentation,
            candidate: request
                .candidate_context
                .as_ref()
                .map(|context| RecipeCandidate {
                    id: context.candidate_id,
                    digest: context.recipe_digest,
                    profile: context.profile,
                    normalized: context.normalized_geometry,
                    processed_dv: context.selected_candidate.processed_dv,
                }),
            finite_bitrate_limit_bps: request.finite_bitrate_limit_bps,
            vod_only: request.vod_only,
            passive_vod: request.passive_vod,
        }
    }
}

impl TranscodeManager {
    /// Resolve the supported finite software route using fresh admitted facts.
    /// The worker keeps the original P owner active through this method and
    /// the prepared recipe capacity check. This method performs no source
    /// open, engine capture, or native probe.
    #[allow(clippy::too_many_arguments)] // Source rate is private to its admitted recipe.
    pub(super) async fn resolve_adaptive_encoding_from_probe(
        &self,
        request: &SessionRequest,
        file: &plurx_core::domain::MediaFile,
        planning: &plurx_core::store::PlaybackPlanningSnapshot,
        report: FixedProbeMetadataLease,
        shared_rung: Option<Rung>,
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
        let bounded_worker = worker.is_some() && !request.is_exact_adaptive_fel();
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let default_threads = if bounded_worker {
            self.finite_planner_software_threads
        } else {
            crate::admission::software_budget()
        };
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let default_threads = crate::admission::software_budget();
        let encoder = Encoder::Software;
        let limits = super::CapacityLimits::of_snapshot(&planning.capacity, &planning.settings);
        let software_threads = crate::vodencode::frozen_software_threads(
            &Workload::of(file, target_height),
            if limits.software_saved {
                limits.software
            } else {
                default_threads
            },
        );
        let mut options = self.live_lookup_options(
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
        if let Some(rung) = shared_rung {
            apply_shared_rung(&mut options, rung)?;
        }
        let constrained_baseline =
            Self::selected_constrained_baseline(request.candidate_context.as_deref());
        if constrained_baseline {
            Self::apply_constrained_baseline_options(&mut options);
        }
        let policy = AdaptiveRecipePolicy {
            reorder_frames: !constrained_baseline && Self::vod_reorder_from_snapshot(planning),
            dv_preferences: Self::vod_dv_preferences_from_snapshot(planning),
        };
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let movie = if bounded_worker {
            self.finite_movie_plan_policy()
        } else {
            self.movie_plan_policy(None)
        };
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let movie = self.movie_plan_policy(None);
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let recipe = if let Some((entry, deadline, copy_video)) = worker {
            if request.is_exact_adaptive_fel() {
                Self::resolve_adaptive_encoding_recipe(
                    &request.into(),
                    file,
                    report.facts(),
                    probe_documents_in_daemon(stored, report.document())?,
                    options,
                    &movie,
                    policy,
                )?
            } else {
                let worker_request = super::planner_worker::RecipeRequestFrame::new(
                    request,
                    file,
                    report.facts(),
                    &options,
                    &movie,
                    policy.reorder_frames,
                )?;
                let receipt = entry
                    .run_adaptive_recipe_worker(
                        stored,
                        report.document(),
                        file.into(),
                        &worker_request,
                        deadline,
                    )
                    .await?;
                let (recipe, facts) =
                    worker_request.accept(receipt, file, report.facts(), policy)?;
                *copy_video = Some(facts);
                recipe
            }
        } else {
            Self::resolve_adaptive_encoding_recipe(
                &request.into(),
                file,
                report.facts(),
                probe_documents_in_daemon(stored, report.document())?,
                options,
                &movie,
                policy,
            )?
        };
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let recipe = Self::resolve_adaptive_encoding_recipe(
            &request.into(),
            file,
            report.facts(),
            probe_documents_in_daemon(stored, report.document())?,
            options,
            &movie,
            policy,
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
        intent: &RecipeIntent<'_>,
        file: &plurx_core::domain::MediaFile,
        facts: &DecodeFacts,
        timing: (VodSourceClock, VodFrameGrid),
        options: TranscodeOptions,
        movie: &manager_plan::MoviePlanPolicy<'_>,
        policy: AdaptiveRecipePolicy,
    ) -> Result<ResolvedAdaptiveEncodingRecipe, String> {
        let options = Self::adaptive_recipe_options(intent, file, options)?;
        let plan = BoundPlanCaller::Vod.finish(movie.resolve(
            file,
            &options,
            Encoder::Software,
            facts,
            &AttemptRestrictions::none(),
        ))?;
        Self::finish_adaptive_recipe(
            intent,
            file,
            timing,
            options,
            plan,
            policy,
            movie.cache_build(),
            |plan, cadence, idr| movie.qualify_output(plan, cadence, idr),
        )
    }

    fn adaptive_recipe_options(
        intent: &RecipeIntent<'_>,
        file: &plurx_core::domain::MediaFile,
        options: TranscodeOptions,
    ) -> Result<TranscodeOptions, String> {
        let mut options = Self::encoded_audio_options(
            file,
            intent.audio_index,
            intent.audio_claim,
            intent.audio_delivery,
            options,
        )?;
        if let Some(candidate) = intent.candidate.as_ref().filter(|_| {
            options.video_sample_envelope != transcode::VideoSampleEnvelope::AvcConstrainedBaseline
        }) {
            options.normalized_geometry = candidate.normalized;
            if let Some(profile) = candidate.profile {
                options.auto_quality_rate_profile = Some(profile);
                options.video_bitrate_kbps = profile.video_bitrate_kbps();
                options.effective_rate_control = EffectiveRateControl::Vbr;
            }
        }
        // Ordinary adaptive planning fixes the encoder to Software, which
        // always resolves H.264 for the selected SDR output.
        options.output_codec = None;
        manager_create::constrain_finite_vod_rate_policy(
            intent.finite_bitrate_limit_bps,
            intent.vod_only,
            intent.passive_vod,
            intent.candidate.is_some(),
            file,
            &mut options,
        )?;
        Ok(options)
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_adaptive_recipe(
        intent: &RecipeIntent<'_>,
        file: &plurx_core::domain::MediaFile,
        (source_clock, mut grid): (VodSourceClock, VodFrameGrid),
        mut options: TranscodeOptions,
        plan: ResolvedTranscode,
        policy: AdaptiveRecipePolicy,
        cache_build: Option<&str>,
        qualify: impl FnOnce(ResolvedTranscode, Option<transcode::Rational>, bool) -> ResolvedTranscode,
    ) -> Result<ResolvedAdaptiveEncodingRecipe, String> {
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
        let plan = qualify(plan, cadence, options.force_idr);
        if let Some(candidate) = intent.candidate.as_ref() {
            Self::validate_candidate_recipe_identity(
                cache_build,
                &plan,
                intent.presentation,
                policy.reorder_frames,
                candidate.processed_dv,
                candidate.digest,
                candidate.id,
            )?;
        }
        let resources =
            TranscodeResourceEstimate::of(&plan, &Workload::of(file, options.target_height));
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

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(super) fn resolve_worker_recipe(
    input: super::planner_worker::recipe_input::RecipeInput<'_>,
    facts: &DecodeFacts,
    timing: (VodSourceClock, VodFrameGrid),
) -> Result<ResolvedAdaptiveEncodingRecipe, String> {
    let request = input.request;
    let intent = RecipeIntent {
        audio_index: request.audio_index,
        audio_claim: request.audio_claim.as_deref(),
        audio_delivery: request.audio_delivery.as_deref(),
        presentation: request.presentation,
        candidate: request.candidate.as_ref().map(|candidate| RecipeCandidate {
            id: candidate.candidate_id(),
            digest: candidate.recipe_digest,
            profile: candidate.profile(),
            normalized: candidate.normalized_geometry,
            processed_dv: candidate.processed_dv,
        }),
        finite_bitrate_limit_bps: request.finite_bitrate_limit_bps,
        vod_only: request.vod_only,
        passive_vod: request.passive_vod,
    };
    let movie = manager_plan::FiniteMoviePolicy::decode(input.movie_policy)
        .map_err(|error| error.to_string())?;
    let file = input.file;
    let options = TranscodeManager::adaptive_recipe_options(&intent, &file, input.options)?;
    let (request, capabilities, policy) = movie.inputs(&file, &options, facts)?;
    let plan = BoundPlanCaller::Vod.finish(
        transcode::resolve_transcode(
            &request,
            facts,
            &capabilities,
            &policy,
            &AttemptRestrictions::none(),
        )
        .map_err(|error| error.to_string()),
    )?;
    TranscodeManager::finish_adaptive_recipe(
        &intent,
        &file,
        timing,
        options,
        plan,
        AdaptiveRecipePolicy {
            reorder_frames: input.reorder_frames,
            // These serving-only preferences are attached by the original M
            // owner. Recipe resolution consumes only the reorder intent.
            dv_preferences: DvPreferences {
                hdr_processing: false,
                fel_reencode: false,
                conversion_permitted: false,
                planning_input_generation: 0,
            },
        },
        movie.cache_build(),
        |plan, cadence, idr| plan.with_sdr_avc_qualification(&movie.caps, cadence, idr),
    )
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
            // This adaptive software recipe emits SDR H.264.
            hdr10plus: None,
            hdr10plus_generated: None,
            source_object_version,
            source_clock: self.source_clock,
            plan: self.plan,
            resources: self.resources,
            options: self.options,
            grid: self.grid,
            dv_processing,
            dv_runtime: None,
            shared_audio: None,
            #[cfg(unix)]
            prepared_truehd: None,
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
