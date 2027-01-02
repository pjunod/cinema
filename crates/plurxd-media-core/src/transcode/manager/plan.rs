use super::*;
use crate::decode_facts::WithSourceScope as _;
use plurx_core::transcode::ArtifactQualification;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "finite_worker_policy.rs"]
mod finite_worker_policy;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(in crate::transcode) use finite_worker_policy::FiniteMoviePolicy;

#[derive(Clone, Copy)]
enum MovieArtifactPolicy {
    Forced(ArtifactQualification),
    Published { requested: bool },
}

/// Preparation-time inputs for both movie decoder resolution passes. The
/// decoder inventory, diagnostic contracts and caps are fixed at startup.
pub(super) struct MoviePlanPolicy<'a> {
    cache_build: Option<&'a str>,
    decoders: &'a [String],
    measured_decoders: &'a plurx_core::transcode::decoder_inventory::MeasuredDecoders,
    diagnostic_policy: &'a crate::decoder_health::DiagnosticPolicy,
    caps: &'a EncoderCaps,
    decode: DecodePolicySnapshot,
    artifacts: MovieArtifactPolicy,
}

/// The daemon's one read of the operator's hardware-decode compatibility
/// override. The per-request movie plan and the finite planner's frozen
/// decode snapshot both take it from here, so they resolve one contract.
pub(super) fn hardware_decode_compatibility() -> Option<String> {
    std::env::var("PLURX_HWDECODE").ok()
}

impl TranscodeManager {
    /// The representative comparison uses the same resolved movie plan as
    /// production, including the currently qualified native processing context.
    pub(crate) fn representative_comparison_plan(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        probe: &str,
    ) -> Result<ResolvedTranscode, String> {
        self.resolve_movie_plan_from_probe(file, options, encoder, Some(probe))
    }

    /// This node's output identity, for naming a transcode.
    pub(super) fn digest(&self) -> Option<PipelineDigest> {
        self.recipe_cache_build().map(|build| PipelineDigest {
            ffmpeg_build: build.to_owned(),
        })
    }

    pub(super) fn recipe_cache_build(&self) -> Option<&str> {
        self.cache.as_ref().map(|cache| cache.ffmpeg_build.as_str())
    }

    /// The stored-probe path has no descriptor to fingerprint, so it derives a
    /// stable placeholder from the catalog row. This is *not* evidence that the
    /// file still holds the bytes that were probed; plans built this way carry
    /// [`PlanSourceBinding::CatalogRow`] and callers that need proof must
    /// refuse them. It no longer enters any artifact key — the key uses
    /// [`DecodeCacheIdentity`], which every path computes identically.
    pub(super) fn plan_source_identity(
        file: &plurx_core::domain::MediaFile,
    ) -> Result<DecodeSourceIdentity, String> {
        let mut digest = Sha256::new();
        for value in [
            file.id.to_string(),
            file.size.to_string(),
            file.mtime.to_string(),
        ] {
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        DecodeSourceIdentity::from_sha256(hex::encode(digest.finalize()))
            .map_err(|error| error.to_string())
    }

    /// What the catalog row alone can say about the source, as FFprobe would
    /// have said it.
    ///
    /// `probe_json IS NULL` is an expected, first-class row state — the scan's
    /// repair pass and the probe retry job exist for exactly those rows — so a
    /// missing probe cannot be allowed to mean "this title is unplayable".
    /// Before decode planning, such a file transcoded fine: the command named
    /// no decoder and FFmpeg read the container. Planning has to be able to say
    /// the same thing.
    ///
    /// Everything here is a value the scan actually recorded. There is no frame
    /// rate, because the row has none and inventing 24 fps would be exactly the
    /// silent default the plan forbids; the facts carry it as unknown. The
    /// resulting plan differs from a stored-probe plan and therefore names a
    /// different artifact, which is correct — they are different measurements,
    /// and the one made from real probe output wins the moment it exists.
    pub(super) fn catalog_plan_probe(file: &plurx_core::domain::MediaFile) -> serde_json::Value {
        let transfer = match transcode::routing_hdr(file) {
            Some("hdr10" | "hdr10plus" | "dolby_vision") => Some("smpte2084"),
            Some("hlg") => Some("arib-std-b67"),
            _ => Some("bt709"),
        };
        serde_json::json!({
            "streams": [{
                "index": 0,
                "codec_type": "video",
                "codec_name": file.video_codec,
                "profile": file.video_profile,
                "width": file.width,
                "height": file.height,
                "pix_fmt": if file.bit_depth.unwrap_or(8) >= 10 { "yuv420p10le" } else { "yuv420p" },
                "color_transfer": transfer,
                "disposition": {"attached_pic": 0}
            }]
        })
    }

    pub(super) async fn resolve_movie_plan(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
    ) -> Result<ResolvedTranscode, String> {
        self.resolve_restricted_movie_plan(file, options, encoder, &AttemptRestrictions::none())
            .await
    }

    /// The same resolution, under a decode restriction.
    ///
    /// Separate from [`Self::resolve_movie_plan`] rather than a parameter on
    /// it, because every existing caller wants the unrestricted answer and a
    /// fourth positional argument spelled `&AttemptRestrictions::none()` at
    /// two dozen call sites is a place for the wrong value to be pasted.
    ///
    /// A restricted plan is a **different artifact**: the decode backend feeds
    /// `plan_digest`, so a generation produced under a restriction has its own
    /// cache identity and the cache cannot serve one for the other. That is
    /// intended.
    ///
    /// It also changes `TranscodeResourceEstimate::of`, because forcing
    /// software decode rewrites what the pipeline costs. The session is
    /// already paying for what it reserved at admission, so what a mid-session
    /// alternate owes is the *difference* — `build` records the restricted
    /// plan's whole estimate as `cpu_total` and the executor takes
    /// `cpu_total - software_threads_held()`. Asking for the whole estimate
    /// again would make the session pay twice to end up owning once, and on a
    /// box where twice does not fit the recovery would fail over capacity it
    /// already held.
    ///
    /// And it can rewrite the renderer, because a vendor-native graph accepts
    /// only its own decoder. That is why
    /// [`PrepublicationTranscodeRetry::prepare_decode_restricted`] reads the
    /// pipeline off the plan this returns rather than off the options it was
    /// given.
    pub(super) async fn resolve_restricted_movie_plan(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        restrictions: &AttemptRestrictions,
    ) -> Result<ResolvedTranscode, String> {
        self.resolve_movie_plan_with_processing_exclusion(
            file,
            options,
            encoder,
            restrictions,
            None,
            None,
        )
        .await
    }

    pub(super) async fn resolve_movie_processing_retry(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        failed_pipeline: Pipeline,
    ) -> Result<ResolvedTranscode, String> {
        self.resolve_movie_plan_with_processing_exclusion(
            file,
            options,
            encoder,
            &AttemptRestrictions::none(),
            Some(failed_pipeline),
            None,
        )
        .await
    }

    async fn resolve_movie_plan_with_processing_exclusion(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        restrictions: &AttemptRestrictions,
        excluded_pipeline: Option<Pipeline>,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> Result<ResolvedTranscode, String> {
        // The create's plan read this revision's probe with the file (D3b).
        let stored_probe = match plan.and_then(|plan| plan.probe_for(file)) {
            Some(probe) => probe.map(str::to_owned),
            None => self
                .store
                .get_file_probe_json(file.id)
                .await
                .map_err(|error| format!("reading decoder planning facts: {error}"))?,
        };
        let facts = Self::planning_facts(file, stored_probe.as_deref())?;
        let context = self
            .macos_video_report()
            .context(self.macos_video_processing_enabled())
            .map(|context| context.with_hevc_output_enabled(self.macos_hevc_output_enabled()))
            .map(|context| match excluded_pipeline {
                Some(pipeline) => context.excluding_pipeline(pipeline),
                None => context,
            });
        self.resolve_movie_plan_with_processing_context(
            file,
            options,
            encoder,
            &facts,
            restrictions,
            context.as_ref(),
        )
    }

    /// [`Self::resolve_movie_plan`] from the stored probe a caller already
    /// read with the file (a rolling start reads both, and its settings, in
    /// one statement).
    pub(super) fn resolve_movie_plan_from_probe(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        stored_probe: Option<&str>,
    ) -> Result<ResolvedTranscode, String> {
        let facts = Self::planning_facts(file, stored_probe)?;
        self.resolve_movie_plan_with_facts(
            file,
            options,
            encoder,
            &facts,
            &AttemptRestrictions::none(),
        )
    }

    /// Decoder planning facts from the stored probe, or from the catalog row
    /// when there is none.
    fn planning_facts(
        file: &plurx_core::domain::MediaFile,
        stored_probe: Option<&str>,
    ) -> Result<DecodeFacts, String> {
        // One expression for both builds: a row without probe output plans
        // from what the scan recorded rather than refusing to play.
        let probe: serde_json::Value = match stored_probe {
            Some(encoded) => serde_json::from_str(encoded)
                .map_err(|error| format!("decoder planning facts are invalid: {error}"))?,
            None => Self::catalog_plan_probe(file),
        };
        let source_identity = Self::plan_source_identity(file)?;
        let catalog = DecodeCatalogMetadata::from_media_file(file)
            .map_err(|error| format!("decoder catalog facts are invalid: {error}"))?;
        // The same stream the bound route selects, by the same rule. This used
        // to ask for "the first playable video stream" while the bound route
        // asked for FFmpeg's `0:v:0`. On a file carrying cover art those are
        // two different streams, so the producer and the player planned
        // different work and named different artifacts — and only one of them
        // matched the command the shipping builder emits. One rule, and it is
        // the one the command uses.
        let index = crate::decode_facts::absolute_video_ordinal(&probe, 0)
            .ok_or_else(|| "decoder planning facts name no video stream".to_owned())?;
        let facts = crate::decode_facts::legacy_ordinal_facts(
            &probe,
            source_identity,
            index,
            Some(&catalog),
        )
        .map_err(|error| format!("decoder planning facts are incompatible: {error}"))?;
        Ok(facts)
    }

    pub(super) fn resolve_movie_plan_with_facts(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        facts: &DecodeFacts,
        restrictions: &AttemptRestrictions,
    ) -> Result<ResolvedTranscode, String> {
        let context = self
            .macos_video_report()
            .context(self.macos_video_processing_enabled())
            .map(|context| context.with_hevc_output_enabled(self.macos_hevc_output_enabled()));
        self.resolve_movie_plan_with_processing_context(
            file,
            options,
            encoder,
            facts,
            restrictions,
            context.as_ref(),
        )
    }

    pub(super) fn resolve_movie_plan_with_processing_context(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        facts: &DecodeFacts,
        restrictions: &AttemptRestrictions,
        macos_context: Option<&plurx_core::transcode::MacosProcessingContext>,
    ) -> Result<ResolvedTranscode, String> {
        self.movie_plan_policy(macos_context)
            .resolve(file, options, encoder, facts, restrictions)
    }

    pub(super) fn movie_plan_policy(
        &self,
        macos_context: Option<&plurx_core::transcode::MacosProcessingContext>,
    ) -> MoviePlanPolicy<'_> {
        let compatibility = hardware_decode_compatibility();
        let mut decode =
            DecodePolicySnapshot::new(DecodePlanPolicy::Legacy, compatibility.as_deref());
        #[cfg(target_os = "linux")]
        if let Some(context) = self.macos_video_probe.linux_snapshot().context() {
            decode = decode.with_linux_dolby(context);
        }
        if let Some(context) = macos_context {
            decode = decode.with_macos_processing(context.clone());
        }
        self.movie_plan_policy_with_decode(decode)
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    pub(super) fn finite_movie_plan_policy(&self) -> MoviePlanPolicy<'_> {
        self.movie_plan_policy_with_decode(self.finite_planner_decode_policy.clone())
    }

    fn movie_plan_policy_with_decode(&self, decode: DecodePolicySnapshot) -> MoviePlanPolicy<'_> {
        let force_artifacts = self.hooks.get().forces_artifact_qualification();
        let artifact = self
            .artifact_qualification
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let artifacts = if force_artifacts {
            MovieArtifactPolicy::Forced(artifact.effective)
        } else {
            MovieArtifactPolicy::Published {
                requested: artifact.requested,
            }
        };
        drop(artifact);
        MoviePlanPolicy {
            cache_build: self.recipe_cache_build(),
            decoders: &self.decoders,
            measured_decoders: &self.measured_decoders,
            diagnostic_policy: &self.diagnostic_policy,
            caps: &self.caps,
            decode,
            artifacts,
        }
    }
}

impl MoviePlanPolicy<'_> {
    pub(super) fn cache_build(&self) -> Option<&str> {
        self.cache_build
    }

    pub(super) fn qualify_output(
        &self,
        plan: ResolvedTranscode,
        cadence: Option<transcode::Rational>,
        forced_idr: bool,
    ) -> ResolvedTranscode {
        plan.with_sdr_avc_qualification(self.caps, cadence, forced_idr)
            .with_vaapi_hdr_policy(self.caps)
    }

    pub(super) fn resolve(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        facts: &DecodeFacts,
        restrictions: &AttemptRestrictions,
    ) -> Result<ResolvedTranscode, String> {
        let requested = match self.artifacts {
            MovieArtifactPolicy::Forced(qualification) => {
                return self.resolve_with_qualification(
                    file,
                    options,
                    encoder,
                    facts,
                    restrictions,
                    qualification,
                );
            }
            MovieArtifactPolicy::Published { requested } => requested,
        };

        // Resolve once under the stable identity every node already has. The
        // decode backend does not depend on artifact qualification, and this
        // gives us the exact path whose contract must be checked without
        // guessing from the encoder or the host.
        let unqualified = self.resolve_with_qualification(
            file,
            options,
            encoder,
            facts,
            restrictions,
            ArtifactQualification::Unqualified,
        )?;
        if !requested {
            return Ok(unqualified);
        }
        let Some(codec) = unqualified.decode().input_codec() else {
            return Ok(unqualified);
        };
        let backend = unqualified.decode().backend();
        let Some(decoder) = self.measured_decoders.implementation(codec, backend) else {
            return Ok(unqualified);
        };
        if self
            .diagnostic_policy
            .contract_for(
                codec,
                decoder,
                backend.name(),
                crate::decoder_health::QUALIFIED_STDERR_MODE,
            )
            .is_none()
        {
            return Ok(unqualified);
        }

        let qualified = self.resolve_with_qualification(
            file,
            options,
            encoder,
            facts,
            restrictions,
            ArtifactQualification::HealthQualified,
        )?;
        if qualified.decode().backend() != backend
            || qualified.decode().input_codec() != Some(codec)
        {
            tracing::warn!(
                target: "plurxd::transcode",
                codec,
                backend = backend.name(),
                "artifact qualification changed the resolved decode path; keeping its stable identity"
            );
            return Ok(unqualified);
        }
        Ok(qualified)
    }

    fn resolve_with_qualification(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        facts: &DecodeFacts,
        restrictions: &AttemptRestrictions,
        qualification: ArtifactQualification,
    ) -> Result<ResolvedTranscode, String> {
        // Recheck the same contract against the facts actually used by this
        // plan. A stale catalogue preview cannot admit a different held source
        // into the fixed-level encoder or its already-named artifact.
        if encoder == Encoder::Vaapi
            && options.pipeline.output_grade() == OutputGrade::Hdr10
            && !TranscodeManager::vaapi_hdr10_facts_fit(file, options.target_height, facts)
        {
            return Err("VAAPI HDR10 level 4 requires a known cadence at most 30 fps".into());
        }
        let build = self.cache_build().unwrap_or("unconfigured-ffmpeg");
        let identity = DecodeCapabilitySnapshotIdentity::new(
            hex::encode(Sha256::digest(build.as_bytes())),
            "legacy-unqualified-node".to_owned(),
            None,
        )
        .map_err(|error| error.to_string())?;
        let qualifying = qualification.enforces_receipt();
        let capabilities = DecodeCapabilities::new(
            identity,
            self.measured_decoders.operational_request_capabilities(),
            self.decoders
                .iter()
                .cloned()
                // A measured name, or none — never the family. This node's
                // advertised inventory is family names, and a family is not an
                // implementation: naming `av1` here would force `-c:v av1`
                // where FFmpeg would otherwise choose `libdav1d`, and bake
                // that different, slower decoder into the artifact's identity.
                //
                // The measurement is read only under the qualified identity.
                // Naming a decoder changes an artifact's name, so letting a
                // boot probe do it for every node would rotate an unqualified
                // fleet's whole cache in exchange for a value nothing there
                // enforces. Under the qualified identity it is the point: a
                // diagnostic contract is qualified against a *named* decoder,
                // so a plan that names none can never be matched to one, and
                // an attempt nothing can classify can never be certified.
                .map(|codec| SoftwareDecoder {
                    implementation: qualifying
                        .then(|| {
                            self.measured_decoders.implementation(
                                &codec,
                                plurx_core::transcode::DecodeBackend::Software,
                            )
                        })
                        .flatten()
                        .map(str::to_owned),
                    codec,
                })
                .collect(),
        )
        .map_err(|error| format!("decoder capability snapshot is invalid: {error}"))?;
        let policy = self.decode.clone().qualifying_artifacts(qualification);
        let request = TranscodeRequest::new(
            encoder,
            TranscodeMediaOptions::from_options_with_facts(file, options, facts),
        );
        let request = if options.normalized_geometry {
            request.with_normalized_geometry()
        } else {
            request
        };
        let request = match options.auto_quality_rate_profile {
            Some(profile) => request.with_auto_quality_rate_profile(profile),
            None => request,
        };
        transcode::resolve_transcode(&request, facts, &capabilities, &policy, restrictions)
            .map(|plan| {
                if let Some(selection) = plan.macos_processing_selection() {
                    let identity_digest = plan
                        .macos_processing_identity()
                        .map(|identity| identity.digest());
                    tracing::debug!(target: "plurxd::transcode", selection = selection.name(),
                        pipeline = plan.options().pipeline.name(),
                        strict_dolby = plan.options().strict_dolby.is_some(),
                        macos_identity_digest = identity_digest.as_deref().unwrap_or("none"),
                        "resolved Mac processing for new movie plan");
                }
                let frame_rate = facts.frame_rate();
                let cadence = (frame_rate.provenance() != transcode::FrameRateProvenance::Variable)
                    .then(|| frame_rate.value())
                    .flatten();
                self.qualify_output(plan, cadence, options.force_idr)
            })
            .map_err(|error| format!("decoder plan refused: {error}"))
    }
}

impl TranscodeManager {
    pub(super) async fn resolve_bound_movie_plan(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        source: &Arc<BoundPretranscodeSource>,
        deadline: Instant,
        cancelled: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ResolvedTranscode, String> {
        BoundPlanCaller::Pretranscode.finish(
            self.resolve_held_movie_plan(
                file,
                options,
                encoder,
                BoundPlanCaller::Pretranscode.decode_fact_source(
                    Arc::clone(&source.handle),
                    Arc::clone(&source.offset_gate),
                ),
                deadline,
                cancelled,
            )
            .await,
        )
    }

    /// A single sealed, descriptor-bound collection supplies both current
    /// source verification and decoder planning. No full document is cached.
    pub(super) async fn probe_vod_source_once(
        &self,
        file: &plurx_core::domain::MediaFile,
        handle: Arc<std::fs::File>,
        probe: Option<&crate::decode_facts::DecodeProbeIdentity>,
    ) -> Result<Option<crate::decode_facts::FreshSourceProbe>, String> {
        self.probe_vod_source_with_budget(file, handle, Duration::from_secs(5), false, probe)
            .await
    }

    pub(super) fn probe_vod_source_with_budget(
        &self,
        file: &plurx_core::domain::MediaFile,
        handle: Arc<std::fs::File>,
        budget: Duration,
        join_collection: bool,
        probe: Option<&crate::decode_facts::DecodeProbeIdentity>,
    ) -> impl std::future::Future<
        Output = Result<Option<crate::decode_facts::FreshSourceProbe>, String>,
    > + Send
           + 'static {
        let inputs = probe.cloned().map(|probe| {
            let catalog = DecodeCatalogMetadata::from_media_file(file).map_err(|error| {
                vod_refusal_error("vod_source_rescan_required", error.to_string())
            })?;
            let source = self
                .hooks
                .get()
                .decode_fact_source(
                    BoundPlanCaller::Vod
                        .decode_fact_source(handle, Arc::new(tokio::sync::Semaphore::new(1)))
                        .with_source_scope(
                            self.planning_source_request(file),
                            crate::background_jobs::source_budget(),
                        ),
                )
                .with_joined_collection(join_collection);
            Ok::<_, String>((probe, source, catalog))
        });
        let facts = Arc::clone(&self.decode_facts);
        async move {
            let Some((probe, source, catalog)) = inputs.transpose()? else {
                return Ok(None);
            };
            facts
                .probe_source_document(
                    &probe,
                    source,
                    Some(&catalog),
                    crate::decode_facts::ProbeStreamSelection::LegacyVideoOrdinal(0),
                    budget,
                    None,
                )
                .await
                .map(Some)
                .map_err(|error| held_source_unverified(&error))
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn source_frame_probe(
        &self,
        file: &plurx_core::domain::MediaFile,
        handle: Arc<std::fs::File>,
        offsets: Arc<tokio::sync::Semaphore>,
        prepared: &crate::decode_facts::FreshSourceProbe,
        absolute_stream: u32,
    ) -> Result<Option<Arc<crate::decode_facts::SourceFrameProbe>>, String> {
        let Some(probe) = self.decode_probe_identity.identity() else {
            return Ok(None);
        };
        let catalog =
            DecodeCatalogMetadata::from_media_file(file).map_err(|error| error.to_string())?;
        let source = self.hooks.get().decode_fact_source(
            BoundPlanCaller::Vod
                .decode_fact_source(handle, offsets)
                .with_source_scope(
                    self.planning_source_request(file),
                    crate::background_jobs::source_budget(),
                ),
        );
        self.decode_facts
            .source_frame_probe(probe, source, Some(catalog), prepared, absolute_stream)
            .map(Some)
            .map_err(|error| error.to_string())
    }

    /// Target identity must include the actual source's mastering fallback
    /// before candidate/lease identity freezes. Compare the ordinary document
    /// first; the bounded frame document remains a separate held-source fact.
    #[cfg(target_os = "linux")]
    async fn held_mastering_probe_for_policy(
        &self,
        file: &plurx_core::domain::MediaFile,
        stored: &str,
    ) -> Result<
        (
            serde_json::Value,
            Option<Arc<crate::decode_facts::SourceFrameProbe>>,
        ),
        String,
    > {
        let source = crate::fragment_index_cluster::open_source_playback_fence(file, None).await?;
        let handle = match source.handle {
            crate::fragment_index_cluster::SourceHandle::Legacy(file) => Arc::new(file),
            #[cfg(unix)]
            crate::fragment_index_cluster::SourceHandle::Retained(_) => {
                return Err(
                    "display frame probe requires its original retained-source adapter".into(),
                );
            }
        };
        let prepared = self
            .probe_vod_source_once(
                file,
                Arc::clone(&handle),
                self.decode_probe_identity.settled().await,
            )
            .await?
            .ok_or("display targeting requires a bound held-source probe")?;
        let comparison = crate::ffmpeg::compare_probe_documents(stored, &prepared.document)?;
        if !comparison.same {
            return Err(vod_refusal_error(
                "vod_source_rescan_required",
                format!(
                    "the stored probe differs from the held source at {}",
                    comparison.rendered_differences()
                ),
            ));
        }
        let document: serde_json::Value =
            serde_json::from_str(&prepared.document).map_err(|error| error.to_string())?;
        let selected = prepared
            .absolute_video_stream()
            .ok_or("held video stream unavailable")?;
        let stream = document
            .get("streams")
            .and_then(serde_json::Value::as_array)
            .and_then(|streams| {
                streams.iter().find(|stream| {
                    stream.get("index").and_then(serde_json::Value::as_u64)
                        == Some(u64::from(selected))
                })
            })
            .ok_or("held video stream unavailable")?;
        let frames = self.source_frame_probe(
            file,
            handle,
            Arc::new(tokio::sync::Semaphore::new(1)),
            &prepared,
            selected,
        )?;
        Ok((stream.clone(), frames))
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn held_mastering_for_policy(
        &self,
        file: &plurx_core::domain::MediaFile,
        stored: &str,
    ) -> Result<Option<plurx_core::transcode::dv_processing::DvSourceMastering>, String> {
        let (stream, frames) = self.held_mastering_probe_for_policy(file, stored).await?;
        crate::vodencode::dv_runtime::held_source_mastering(
            plurx_core::transcode::dv_processing::source_mastering_metadata(&stream),
            frames.as_deref(),
            None,
        )
        .await
    }

    #[cfg(target_os = "linux")]
    pub(super) async fn held_minimum_for_policy(
        &self,
        file: &plurx_core::domain::MediaFile,
        stored: &str,
    ) -> Result<Option<u32>, String> {
        let (stream, frames) = self.held_mastering_probe_for_policy(file, stored).await?;
        crate::vodencode::dv_runtime::held_source_minimum(
            plurx_core::transcode::dv_processing::source_mastering_minimum(&stream),
            frames.as_deref(),
            None,
        )
        .await
    }

    pub(super) async fn resolve_vod_prepared_source(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        handle: Arc<std::fs::File>,
        prepared: crate::decode_facts::FreshSourceProbe,
        font_digest: Option<&str>,
    ) -> Result<ResolvedTranscode, String> {
        let probe = self.decode_probe_identity.identity().ok_or_else(|| {
            vod_refusal_error(
                "vod_decoder_plan_refused",
                "bound probe identity disappeared",
            )
        })?;
        let catalog = DecodeCatalogMetadata::from_media_file(file)
            .map_err(|error| vod_refusal_error("vod_decoder_plan_refused", error.to_string()))?;
        let source = self.hooks.get().decode_fact_source(
            BoundPlanCaller::Vod
                .decode_fact_source(handle, Arc::new(tokio::sync::Semaphore::new(1)))
                .with_source_scope(
                    self.planning_source_request(file),
                    crate::background_jobs::source_budget(),
                ),
        );
        let facts = self
            .decode_facts
            .refine_source_document(
                probe,
                source,
                Some(&catalog),
                prepared,
                DECODE_PLAN_PROBE_BUDGET,
                None,
            )
            .await;
        if let Err(
            error @ (crate::decode_facts::DecodeFactError::SourceChanged
            | crate::decode_facts::DecodeFactError::ProbeChanged
            | crate::decode_facts::DecodeFactError::CacheInvariant),
        ) = &facts
        {
            return Err(vod_refusal_error(
                "vod_decoder_plan_refused",
                error.to_string(),
            ));
        }
        let result = match facts {
            Ok(facts) => {
                let context = self
                    .macos_video_report()
                    .context_for_fonts(self.macos_video_processing_enabled(), font_digest)
                    .map(|context| {
                        context.with_hevc_output_enabled(self.macos_hevc_output_enabled())
                    });
                self.resolve_movie_plan_with_processing_context(
                    file,
                    options,
                    encoder,
                    &facts,
                    &AttemptRestrictions::none(),
                    context.as_ref(),
                )
            }
            Err(error) => {
                self.resolve_held_movie_plan_facts(file, options, encoder, Err(error))
                    .await
            }
        };
        BoundPlanCaller::Vod.finish(result)
    }

    /// The VOD start's decoder plan, through the descriptor it holds, within
    /// `DECODE_PLAN_PROBE_BUDGET` and with the viewer's class on its probes.
    pub(super) async fn resolve_vod_movie_plan(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        held_plan_handle: Arc<std::fs::File>,
    ) -> Result<ResolvedTranscode, String> {
        self.resolve_vod_movie_plan_with_fonts(
            file,
            options,
            encoder,
            held_plan_handle,
            None,
            None,
            self.decode_probe_identity.settled().await,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)] // The held probe binding is captured alongside the source.
    pub(super) async fn resolve_vod_movie_plan_with_fonts(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        held_plan_handle: Arc<std::fs::File>,
        font_digest: Option<&str>,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
        probe: Option<&crate::decode_facts::DecodeProbeIdentity>,
    ) -> Result<ResolvedTranscode, String> {
        BoundPlanCaller::Vod.finish(
            self.resolve_held_movie_plan_with_fonts(
                file,
                options,
                encoder,
                BoundPlanCaller::Vod
                    .decode_fact_source(held_plan_handle, Arc::new(tokio::sync::Semaphore::new(1)))
                    .with_source_scope(
                        self.planning_source_request(file),
                        crate::background_jobs::source_budget(),
                    ),
                Instant::now() + DECODE_PLAN_PROBE_BUDGET,
                None,
                font_digest,
                plan,
                probe,
            )
            .await,
        )
    }

    /// Resolve decoder facts through the exact source description the caller
    /// already owns. Both background artifacts and immutable VOD use this
    /// seam; neither is allowed to derive its key from scanner-time facts and
    /// later run a different object opened by name.
    pub(super) async fn resolve_held_movie_plan(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        fact_source: crate::decode_facts::DecodeFactSource,
        deadline: Instant,
        cancelled: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<ResolvedTranscode, String> {
        use crate::decode_facts::DecodeFactError;

        // Background work waits here holding the shared producer lane, so a
        // cancelled or expired job must not sit out a slow FFprobe discovery.
        // It ends as it would had the probe itself been cut short.
        let stopped = async {
            match cancelled {
                Some(cancelled) => cancelled.cancelled().await,
                None => std::future::pending().await,
            }
        };
        let probe = tokio::select! {
            biased;
            probe = self.decode_probe_identity.settled() => Ok(probe),
            () = stopped => Err(DecodeFactError::Cancelled),
            () = tokio::time::sleep_until(deadline.into()) => Err(DecodeFactError::Deadline),
        };
        let probe = match probe {
            Ok(probe) => probe,
            Err(error) => {
                return self
                    .resolve_held_movie_plan_facts(file, options, encoder, Err(error))
                    .await;
            }
        };
        self.resolve_held_movie_plan_with_fonts(
            file,
            options,
            encoder,
            fact_source,
            deadline,
            cancelled,
            None,
            None,
            probe,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)] // Existing held-source inputs plus its captured font authority.
    async fn resolve_held_movie_plan_with_fonts(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        fact_source: crate::decode_facts::DecodeFactSource,
        deadline: Instant,
        cancelled: Option<&tokio_util::sync::CancellationToken>,
        font_digest: Option<&str>,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
        probe: Option<&crate::decode_facts::DecodeProbeIdentity>,
    ) -> Result<ResolvedTranscode, String> {
        // A node with no bound FFprobe (none configured, or discovery failed
        // at startup) plans from its stored probe, normalized geometry
        // included. The candidate catalog plans every rendition from stored
        // facts on every node (`quality_facts_from_probe`, then
        // `resolve_movie_plan_with_facts`), so this is the plan it advertised;
        // `validate_prepared_candidate_recipe` refuses the start with
        // `candidate_recipe_changed` if the two ever differ.
        let Some(probe) = probe else {
            return self
                .resolve_movie_plan_with_processing_exclusion(
                    file,
                    options,
                    encoder,
                    &AttemptRestrictions::none(),
                    None,
                    plan,
                )
                .await;
        };
        let catalog = DecodeCatalogMetadata::from_media_file(file)
            .map_err(|error| format!("decoder catalog facts are invalid: {error}"))?;
        let fact_source = self.hooks.get().decode_fact_source(fact_source);
        let facts = self
            .decode_facts
            .get_or_probe(
                probe,
                fact_source,
                Some(&catalog),
                crate::decode_facts::ProbeStreamSelection::LegacyVideoOrdinal(0),
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(DECODE_PLAN_PROBE_BUDGET),
                cancelled,
            )
            .await;
        self.resolve_held_movie_plan_facts_with_fonts(file, options, encoder, facts, font_digest)
            .await
    }

    pub(super) async fn resolve_held_movie_plan_facts(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        facts: Result<plurx_core::transcode::DecodeFacts, crate::decode_facts::DecodeFactError>,
    ) -> Result<ResolvedTranscode, String> {
        self.resolve_held_movie_plan_facts_with_fonts(file, options, encoder, facts, None)
            .await
    }

    pub(super) async fn resolve_held_movie_plan_facts_with_fonts(
        &self,
        file: &plurx_core::domain::MediaFile,
        options: &TranscodeOptions,
        encoder: Encoder,
        facts: Result<plurx_core::transcode::DecodeFacts, crate::decode_facts::DecodeFactError>,
        font_digest: Option<&str>,
    ) -> Result<ResolvedTranscode, String> {
        match facts {
            Ok(facts) => {
                let context = self
                    .macos_video_report()
                    .context_for_fonts(self.macos_video_processing_enabled(), font_digest)
                    .map(|context| {
                        context.with_hevc_output_enabled(self.macos_hevc_output_enabled())
                    });
                self.resolve_movie_plan_with_processing_context(
                    file,
                    options,
                    encoder,
                    &facts,
                    &AttemptRestrictions::none(),
                    context.as_ref(),
                )
            }
            // A probe that could not finish inside its budget, or a node with
            // no probe artifact at all, must not make the title unproducible.
            // Fall back to the same stored-probe plan live and offline already
            // use; the plan records `CatalogRow` so nothing downstream can
            // mistake it for a descriptor-bound measurement.
            Err(error) => {
                use crate::decode_facts::DecodePlanFallbackReason;

                let reason = error.fallback_reason();
                self.decode_facts.metrics().record_fallback(reason);
                match reason {
                    DecodePlanFallbackReason::Deadline | DecodePlanFallbackReason::Cancelled => {}
                    DecodePlanFallbackReason::ProbeChanged => {
                        if PROBE_CHANGED_WARNING_EMITTED
                            .compare_exchange(false, true, AcqRel, Acquire)
                            .is_ok()
                        {
                            tracing::warn!(
                                target: "plurxd::transcode",
                                file_id = file.id,
                                reason = reason.label(),
                                "the configured ffprobe changed on disk after startup; bound facts are refused until plurxd restarts"
                            );
                        }
                    }
                    DecodePlanFallbackReason::RefusedSourceChanged => {
                        tracing::warn!(
                            target: "plurxd::transcode",
                            file_id = file.id,
                            reason = reason.label(),
                            %error,
                            "bound decoder planning refused changed source facts"
                        );
                        return Err(
                            "the held source changed during decoder probing; rescan before playback"
                                .to_owned(),
                        );
                    }
                    DecodePlanFallbackReason::ProbeFailed
                    | DecodePlanFallbackReason::IdentityIo => {
                        tracing::warn!(
                            target: "plurxd::transcode",
                            file_id = file.id,
                            reason = reason.label(),
                            %error,
                            "bound decoder planning fell back to stored probe facts"
                        );
                    }
                    DecodePlanFallbackReason::Invariant => {
                        tracing::error!(
                            target: "plurxd::transcode",
                            file_id = file.id,
                            reason = reason.label(),
                            %error,
                            "bound decoder planning invariant failed; using stored probe facts"
                        );
                    }
                }
                tracing::debug!(
                    target: "plurxd::transcode",
                    file_id = file.id,
                    reason = reason.label(),
                    %error,
                    "bound decoder planning fell back to stored probe facts"
                );
                // Normalized geometry too: the catalog advertised this
                // rendition from the same stored facts, and the start's recipe
                // check still guards the match.
                self.resolve_movie_plan(file, options, encoder).await
            }
        }
    }

    /// Whether a plan describes the request it is sitting next to.
    ///
    /// Several call paths still carry `file` and `opts` alongside the plan
    /// because they need values the plan does not hold — the source path, the
    /// resume position, the scratch directory. Nothing checked that the two
    /// described the same work, which is the fault `Recipe::new` used to have
    /// one layer down: the key comes from the plan and the advertised shape
    /// from the options, so a mis-wired caller could look up one title and
    /// describe another. Cheap to check, and it fails closed.
    pub(super) fn plan_matches_request(
        plan: &ResolvedTranscode,
        file: &plurx_core::domain::MediaFile,
        opts: &TranscodeOptions,
    ) -> bool {
        plan.cache_identity() == &DecodeCacheIdentity::from_media_file(file)
            && plan.options().target_height == opts.target_height
            && plan.options().audio_index == opts.audio_index
            && plan.options().effective_rate_control == opts.effective_rate_control
    }

    /// The only constructor for a content-addressed transcode recipe.
    ///
    /// `opts` is already normalized and contains only validated effective rate
    /// control. Setting the encoder here prevents live lookup, speculative
    /// production, and offline production from drifting into different names
    /// for the same output. The manager-level pipeline remains byte-for-byte
    /// where the legacy recipe put it; changing that is a separate cache
    /// contract, not part of N1.
    pub(super) fn effective_recipe<'a>(
        &self,
        digest: &'a PipelineDigest,
        plan: &'a ResolvedTranscode,
        audio_copied: bool,
    ) -> Recipe<'a> {
        Recipe::new(digest, plan, audio_copied)
    }

    /// Full conditional identity. Delivery namespace is distinct from the
    /// legacy MPEG-TS cache key even when the encoder recipe is equal.
    pub(super) fn candidate_recipe_digest(
        &self,
        plan: &ResolvedTranscode,
        presentation: super::Presentation,
        reorder_frames: bool,
    ) -> Result<[u8; 32], String> {
        Self::candidate_recipe_digest_for_build(
            self.recipe_cache_build(),
            plan,
            presentation,
            reorder_frames,
        )
    }

    pub(super) fn candidate_recipe_digest_for_build(
        cache_build: Option<&str>,
        plan: &ResolvedTranscode,
        presentation: super::Presentation,
        reorder_frames: bool,
    ) -> Result<[u8; 32], String> {
        let digest = PipelineDigest {
            ffmpeg_build: cache_build
                .ok_or_else(|| "candidate recipe identity unavailable".to_owned())?
                .to_owned(),
        };
        let recipe = Recipe::new(&digest, plan, false).hash();
        let mut hash = Sha256::new();
        hash.update(b"plurx:auto-quality-route:v1\0");
        hash.update(match presentation {
            super::Presentation::Vod => b"encoded-fmp4-vod".as_slice(),
            super::Presentation::Live => b"rolling-mpegts".as_slice(),
        });
        hash.update(recipe.as_bytes());
        if presentation == super::Presentation::Vod {
            hash.update(b"\0plurx:encoded-vod-reorder:v1\0");
            hash.update([u8::from(reorder_frames)]);
        }
        Ok(hash.finalize().into())
    }

    /// Which audio track a session carries, and which subtitle it burns.
    ///
    /// One function, called by the live path and by the producer, because the
    /// answer is part of the recipe: two sessions differing only in audio track
    /// are different bytes. A producer that skipped this and a playback that
    /// did it would compute two different names for the same film, and the
    /// symptom is a cache that fills forever and never hits — which looks
    /// exactly like a cache that is merely cold. It was, in fact, the first
    /// thing that went wrong when the producer was wired up.
    pub(super) async fn select_tracks(
        &self,
        file: &plurx_core::domain::MediaFile,
        audio_override: Option<i64>,
        subtitle_override: Option<i64>,
        base_is_hdr: bool,
    ) -> Tracks {
        let prefs = self.lang_prefs().await;
        Self::select_tracks_with_prefs(file, audio_override, subtitle_override, &prefs, base_is_hdr)
    }

    pub(super) fn select_tracks_with_prefs(
        file: &plurx_core::domain::MediaFile,
        audio_override: Option<i64>,
        subtitle_override: Option<i64>,
        prefs: &plurx_core::tracks::LangPrefs,
        base_is_hdr: bool,
    ) -> Tracks {
        use plurx_core::tracks::{
            is_native_text_subtitle, lang_matches, select_tracks, select_tracks_with,
            subtitle_kind, SubtitleKind,
        };

        let audio_index =
            audio_override.or_else(|| select_tracks(&file.audio_streams, &[], prefs).audio_index);
        let burn_index = match subtitle_override {
            Some(index) => Some(index).filter(|index| *index >= 0),
            // Retain styled dialogue subtitles for viewers who prefer Japanese
            // audio. An audio-only request cannot opt a session into a burn.
            None if audio_override.is_none() && !base_is_hdr => file
                .audio_streams
                .iter()
                .find(|track| Some(track.index) == audio_index)
                .filter(|track| {
                    lang_matches(&track.language, "jpn")
                        && lang_matches(&track.language, &prefs.audio_lang)
                        && !lang_matches(&track.language, &prefs.sub_lang)
                })
                .and_then(|audio| {
                    let subtitles = &file.subtitle_streams;
                    let preferred_styled = |track: &plurx_core::domain::SubtitleStream| {
                        subtitle_kind(&track.codec) == SubtitleKind::StyledText
                            && lang_matches(&track.language, &prefs.sub_lang)
                    };
                    let selection = select_tracks_with(
                        std::slice::from_ref(audio),
                        subtitles,
                        prefs,
                        |track| is_native_text_subtitle(&track.codec),
                    );
                    if selection.subtitle_index.is_some() {
                        return None;
                    }
                    select_tracks_with(
                        std::slice::from_ref(audio),
                        subtitles,
                        prefs,
                        preferred_styled,
                    )
                    .subtitle_index
                }),
            None => None,
        };
        Tracks {
            audio_index,
            // An undeliverable selection plans no burn: session creation
            // refuses it plainly (`vod_subtitle_undeliverable`) rather than
            // this plan building a graph nothing can decode.
            subtitle_burn: burn_index.and_then(|idx| {
                let stream = file.subtitle_streams.get(idx as usize)?;
                plurx_core::transcode::SubtitleBurn::for_codec(idx, &stream.codec).ok()
            }),
        }
    }

    /// The audio index a live session would carry for `file`, without starting
    /// one.
    ///
    /// Item detail, `/decision` and the offline quote all answer over HTTP, so
    /// a test can compare them directly; the session's own choice otherwise
    /// only becomes observable once ffmpeg is running. This exposes it so one
    /// regression can hold all four surfaces to a single track policy. Test
    /// visibility only — the recipe stays the caller's business in a build.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn session_audio_index(&self, file: &plurx_core::domain::MediaFile) -> Option<i64> {
        self.select_tracks(file, None, None, false)
            .await
            .audio_index
    }

    /// Whether this file needs RPU-driven reshaping rather than the ordinary
    /// HDR10 base-layer route. Unknown and unsupported non-compatible
    /// profiles are refused instead of being guessed through zscale.
    pub(super) fn needs_dovi_reshape(file: &plurx_core::domain::MediaFile) -> Result<bool, String> {
        if file.hdr.as_deref() != Some("dolby_vision") {
            return Ok(false);
        }
        if file.hdr_format.as_deref().is_some_and(|label| {
            label.contains("HDR10-compatible") || label.contains("HLG-compatible")
        }) {
            return Ok(false);
        }
        match plurx_core::playback::dolby_vision_profile(file) {
            Some(5) => Ok(true),
            Some(profile) => Err(unsupported_build_error(format!(
                "Dolby Vision Profile {profile} has no compatible base and no proven renderer; rescan after upgrading ffprobe or use a compatible source"
            ))),
            None => Err(unsupported_build_error(
                "Dolby Vision profile/base compatibility is unknown; rescan after upgrading ffprobe rather than producing untrusted colors",
            )),
        }
    }

    pub(super) fn dovi_proof_key(file: &plurx_core::domain::MediaFile) -> String {
        format!("{}:{}:{}", file.path.display(), file.size, file.mtime)
    }

    /// Read the cached Profile 5 pixel verdict without starting a proof.
    /// A preview may rule out a known failure. Only a Start can establish
    /// a missing verdict for shared playback.
    pub fn dovi_proof_verdict(&self, file: &plurx_core::domain::MediaFile) -> Option<bool> {
        self.dovi_proofs.verdict(&Self::dovi_proof_key(file))
    }

    /// `class` is the caller's: the per-source proof runs two 30-second
    /// FFmpeg probes and memoizes its verdict, so a session start that is
    /// waiting on it must not run them at the background class — nor wait on
    /// a background caller's proof ([`DoviProofs::prove`]). A proof that
    /// did not finish is not a verdict: it is not memoized and the start is
    /// refused as transient ([`source_proof_pending_error`]), so the next
    /// start measures again. Only callers that need the verdict to do the
    /// work call this; an advisory answer reads the remembered verdict
    /// ([`Self::dovi_reshape_encoder_advisory_with_preference`]).
    async fn require_dovi_renderer(
        &self,
        file: &plurx_core::domain::MediaFile,
        class: crate::process_control::ChildClass,
    ) -> Result<bool, String> {
        self.require_dovi_renderer_with_offline(file, class, None)
            .await
    }

    async fn require_dovi_renderer_with_offline(
        &self,
        file: &plurx_core::domain::MediaFile,
        class: crate::process_control::ChildClass,
        offline: Option<(String, i64, tokio_util::sync::CancellationToken)>,
    ) -> Result<bool, String> {
        let required = Self::needs_dovi_reshape(file)?;
        if required && !self.dovi_reshape {
            return Err(unsupported_build_error(
                "this ffmpeg did not prove the Dolby-aware tonemapx renderer required for Profile 5",
            ));
        }
        if required {
            let proof = self
                .dovi_proofs
                .prove(Self::dovi_proof_key(file), class, || {
                    let scripted = self.hooks.get().scripted_dovi_pixel_proof(file);
                    let file = file.clone();
                    // The proof is single-flight in an existing independent
                    // supervisor. Task-local read ownership is captured here,
                    // then explicitly restored in that actual operation.
                    let background = crate::background_jobs::source_budget();
                    let foreground = crate::source_custody::current_request().or_else(|| {
                        (class == crate::process_control::ChildClass::Realtime).then(||
                            self.planning_source_request(&file)).flatten()
                    });
                    let store = Arc::clone(&self.store);
                    let node_id = self.cache.as_ref().map_or_else(String::new,|cache|cache.node_id.clone());
                    async move {
                        if let Some(proof) = scripted { return proof; }
                        let mut custody = None;
                        let background = match (background, offline) {
                            (Some(budget), _) => Some(budget),
                            (None, Some((package_id, claim_generation, cancel))) => {
                                use plurx_core::store::background_jobs_resources::{BackgroundSourceOwner,BackgroundSourceRegistration};
                                let owner=BackgroundSourceOwner::Offline{package_id,node_id,claim_generation};
                                match store.register_background_source_custody(owner,crate::clock::clock_ms()).await {
                                    Ok(BackgroundSourceRegistration::Registered(token)) => {
                                        let budget=crate::background_jobs::SourceReadBudget::from_existing_custody(Arc::clone(&store),&token,cancel);
                                        custody=Some(token);Some(budget)
                                    }
                                    Ok(_) => return crate::ffmpeg::DoviPixelProof::Inconclusive("offline source proof admission deferred".into()),
                                    Err(error) => return crate::ffmpeg::DoviPixelProof::Inconclusive(format!("offline source proof admission: {error}")),
                                }
                            }
                            (None,None)=>None,
                        };
                        let proof=if let Some(budget)=background {
                            crate::background_jobs::budgeted(budget,crate::ffmpeg::dovi_reshape_changes_pixels(&file,class)).await
                        } else {
                            crate::source_custody::with_request(foreground,crate::ffmpeg::dovi_reshape_changes_pixels(&file,class)).await
                        };
                        if let Some(custody)=custody {
                            // The proof's child and source bridge have joined.
                            crate::background_jobs::settle_joined_source_custody(&store, custody).await;
                        }
                        proof
                    }
                })
                .await;
            match proof {
                crate::ffmpeg::DoviPixelProof::Proved => {}
                crate::ffmpeg::DoviPixelProof::Refuted => {
                    return Err(unsupported_build_error("this source did not prove that Dolby Vision RPU application changes pixels through the production renderer"));
                }
                crate::ffmpeg::DoviPixelProof::Inconclusive(reason) => {
                    return Err(source_proof_pending_error(reason));
                }
            }
        }
        Ok(required)
    }

    /// The grade this session will actually encode at.
    ///
    /// `requested` is the client's `hdr10t=1` carried through the create body.
    /// Everything else here is a refusal, and each one is load-bearing:
    ///
    /// - **Not asked for.** Absent means not proven (the wire contract), and
    ///   not proven means today's tone-mapped SDR rung.
    /// - **Not a source with an RPU to apply.** The passthrough filter is
    ///   Dolby-Vision-input-only: given a plain HDR10 source it emits a broken
    ///   picture — crushed shadows, clipping above roughly 70% — at exit 0,
    ///   with correct-looking tags (measured). The gate is real Dolby Vision
    ///   detection, never a config flag, and it is narrowed further to the
    ///   profiles the RPU renderer is actually built for
    ///   ([`plurx_core::playback::dolby_vision_needs_rpu_render`], which is
    ///   `needs_dovi_reshape` without the refusal messages).
    /// - **Not a measured encoder/geometry pair.** See [`HDR10_HEIGHT`] and
    ///   [`HDR10_4K_HEIGHT`].
    /// - **Not proved by this build**, or **not proved by this source**: the
    ///   boot probe says the graph runs, and `require_dovi_renderer` says
    ///   this file's RPU actually changes pixels through it. The second is the
    ///   one that cannot be inferred, and it is the same proof the SDR reshape
    ///   rung already demands.
    ///
    /// Every refusal degrades to [`OutputGrade::Sdr`], which is exactly
    /// today's behaviour — an HDR10 rung that cannot be proved is not an
    /// error, it is the ladder that already exists.
    #[cfg(test)]
    pub(super) async fn hdr10_grade_for(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: bool,
        target_height: i64,
        encoder: Encoder,
        subtitle_burn: bool,
    ) -> Result<OutputGrade, String> {
        self.hdr10_grade_for_with_preference(
            file,
            requested,
            target_height,
            encoder,
            subtitle_burn,
            self.encoder().await,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn hdr10_grade_for_with_preference(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: bool,
        target_height: i64,
        encoder: Encoder,
        subtitle_burn: bool,
        preferred: Encoder,
    ) -> Result<OutputGrade, String> {
        let Some(route) = plurx_core::playback::hdr_route(file) else {
            return Ok(OutputGrade::Sdr);
        };
        if !requested || !hdr10_rung_fits(file, target_height, encoder) {
            return Ok(OutputGrade::Sdr);
        }
        // libass and `overlay` draw nominal white at the CODE value, which on
        // a PQ output is the top of the curve — nominally 10,000 nits. An
        // HDR10 burn therefore converts the subtitle's colours first
        // (`plurx_core::transcode::burn_color`). A node that cannot tone-maps
        // and burns into the SDR frame.
        if subtitle_burn
            && (encoder == Encoder::VideoToolbox || !crate::pipeprobe::burn_filters().await.hdr10)
        {
            tracing::info!(
                target: "plurxd::transcode",
                file = file.id,
                "this node cannot draw a subtitle into an HDR10 encode; tone-mapping instead"
            );
            return Ok(OutputGrade::Sdr);
        }
        if encoder == Encoder::VideoToolbox {
            use plurx_core::transcode::{MacosProcessingAvailability, MacosProcessingGraph};
            let report = self.macos_video_report();
            let observed = report
                .context(self.macos_video_processing_enabled())
                .is_some_and(|context| {
                    context.graph(MacosProcessingGraph::HevcHdr10Host)
                        == MacosProcessingAvailability::Available
                        || (self.macos_video_processing_enabled()
                            && context.graph(MacosProcessingGraph::HevcHdr10)
                                == MacosProcessingAvailability::Available)
                });
            return Ok(
                if self.macos_hevc_output_enabled()
                    && observed
                    && route == plurx_core::playback::HdrRoute::Passthrough
                    && transcode::routing_hdr(file) == Some("hdr10")
                {
                    OutputGrade::Hdr10
                } else {
                    OutputGrade::Sdr
                },
            );
        }
        // A hardware encoder this rung has no recipe for must not silently
        // fall back to software. Plain HDR additionally has a VAAPI Main10
        // route; Dolby reshaping still supports software/QSV only. Others would
        // fall back to software x265 — measured at 11 fps for 1080p on two
        // cores, under realtime, against the 20.3 fps the SDR chain it
        // replaced runs at. Losing the grade is a worse picture; losing
        // realtime is a stall, and the viewer notices that one. VAAPI can take
        // the same software Dolby renderer's ten-bit frames through its
        // independently proved P010/Main10 upload at the bounded 1080p point.
        if !matches!(preferred, Encoder::Software | Encoder::Qsv)
            && !(preferred == Encoder::Vaapi && encoder == Encoder::Vaapi)
        {
            tracing::info!(
                target: "plurxd::transcode",
                file = file.id,
                encoder = preferred.label(),
                "this node's encoder has no measured Main10 route; tone-mapping to SDR rather \
                 than dropping to software x265"
            );
            return Ok(OutputGrade::Sdr);
        }
        if route == plurx_core::playback::HdrRoute::Passthrough {
            if encoder != Encoder::Vaapi && !self.hdr10_passthrough {
                tracing::info!(
                    target: "plurxd::transcode",
                    file = file.id,
                    "this ffmpeg did not prove the HDR10 passthrough encode; tone-mapping to SDR"
                );
                return Ok(OutputGrade::Sdr);
            }
            // The QSV half is proved on its own. `dovi_passthrough_qsv` looks
            // like it would do — it is the same P010 upload into `hevc_qsv`
            // Main10 — but it short-circuits on `tonemapx` declaring
            // `apply_dovi`, a jellyfin filter this route neither uses nor
            // needs. Reusing it would take the 4K rung away from every QSV
            // node running stock ffmpeg, with no log line naming the reason.
            if encoder == Encoder::Qsv && !self.hdr10_passthrough_qsv {
                tracing::info!(
                    target: "plurxd::transcode",
                    file = file.id,
                    "this node did not prove the QSV Main10 encode for a plain HDR source; using \
                     the measured software/SDR route"
                );
                return Ok(OutputGrade::Sdr);
            }
            if encoder == Encoder::Vaapi
                && (!self.hdr10_passthrough_vaapi()
                    || !self.vaapi_hdr10_source_fits(file, target_height).await)
            {
                return Ok(OutputGrade::Sdr);
            }
            // No RPU to prove: this graph needs the encode capability proof and,
            // for the fixed VAAPI level, the source cadence contract. `require_dovi_renderer` below is a
            // per-source check that this file's RPU actually changes pixels,
            // which is a question this route never asks.
            return Ok(OutputGrade::Hdr10);
        }
        if encoder == Encoder::Qsv && !self.dovi_passthrough_qsv {
            tracing::info!(
                target: "plurxd::transcode",
                file = file.id,
                "this node did not prove the Dolby Vision HDR10 QSV encode graph; using the measured software/SDR route"
            );
            return Ok(OutputGrade::Sdr);
        }
        if encoder == Encoder::Vaapi
            && (!self.hdr10_passthrough_vaapi()
                || !self.vaapi_hdr10_source_fits(file, target_height).await)
        {
            return Ok(OutputGrade::Sdr);
        }
        if !self.dovi_passthrough {
            tracing::info!(
                target: "plurxd::transcode",
                file = file.id,
                "this ffmpeg did not prove the Dolby Vision HDR10 passthrough renderer; \
                 using the tone-mapped SDR rung"
            );
            return Ok(OutputGrade::Sdr);
        }
        // The same per-source proof the SDR reshape rung demands: that the
        // decoder really exports RPU side data for THIS file and that
        // applying it really changes pixels. A `hdr=dolby_vision` column is a
        // scan's opinion; this is a measurement.
        // Only `encoder_and_grade_for` asks for a grade, and every one of its
        // callers is a session start or a peer's offer for one.
        if !self
            .require_dovi_renderer(file, SESSION_START_CLASS)
            .await?
        {
            return Ok(OutputGrade::Sdr);
        }
        Ok(OutputGrade::Hdr10)
    }

    /// The advertised VAAPI Main10 point is level 4 at at most 30 fps.
    /// Keep source cadence intact: unknown, variable or higher rates use the
    /// existing SDR route instead of dropping frames to make HDR fit.
    pub(super) fn vaapi_hdr10_facts_fit(
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        facts: &DecodeFacts,
    ) -> bool {
        hdr10_rung_fits(file, target_height, Encoder::Vaapi)
            && facts.frame_rate().value().is_some_and(|rate| {
                u64::from(rate.numerator()) <= 30 * u64::from(rate.denominator())
            })
    }

    pub(super) async fn vaapi_hdr10_source_fits(
        &self,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
    ) -> bool {
        let Ok(Some(raw)) = self.store.get_file_probe_json(file.id).await else {
            return false;
        };
        let Ok(probe) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return false;
        };
        let Some(index) = crate::decode_facts::absolute_video_ordinal(&probe, 0) else {
            return false;
        };
        let Ok(identity) = Self::plan_source_identity(file) else {
            return false;
        };
        let Ok(catalog) = DecodeCatalogMetadata::from_media_file(file) else {
            return false;
        };
        crate::decode_facts::legacy_ordinal_facts(&probe, identity, index, Some(&catalog))
            .is_ok_and(|facts| Self::vaapi_hdr10_facts_fit(file, target_height, &facts))
    }

    /// The grade a session would deliver, without building one.
    ///
    /// A projection of [`Self::encoder_and_grade_for`] rather than a second
    /// resolver: the encoder and the grade are one measured route, and a
    /// preview that re-derived the grade on its own is exactly the drift seam
    /// `resolve_plan`'s doc warns about. Callers that only need the grade get
    /// the same answer `start` will, because it is literally the same call.
    ///
    /// `subtitle_burn: None` asks the question the HDR subtitle guard needs —
    /// *what would this session deliver with no burn?* — which is the only
    /// grade a burn may be judged against. Passing the burn answers what is
    /// left once it is drawn: `Sdr` on a node that cannot draw into HDR10.
    ///
    /// An encoder the node cannot resolve degrades to `Sdr`, the same way
    /// every refusal inside `hdr10_grade_for` does: a grade nobody can prove
    /// is not an HDR delivery, so a burn into it takes nothing away.
    pub async fn grade_preview(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested_hdr10: bool,
        target_height: i64,
        subtitle_burn: Option<i64>,
    ) -> OutputGrade {
        self.encoder_and_grade_for(
            file,
            requested_hdr10,
            target_height,
            subtitle_burn.is_some_and(|index| index >= 0),
        )
        .await
        .map(|(_, grade)| grade)
        .unwrap_or(OutputGrade::Sdr)
    }

    /// [`Self::grade_preview`] under an encoder preference the caller read.
    pub(super) async fn grade_preview_with_preference(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested_hdr10: bool,
        target_height: i64,
        subtitle_burn: Option<i64>,
        preference: &str,
    ) -> OutputGrade {
        self.encoder_and_grade_for_with_preference(
            file,
            requested_hdr10,
            target_height,
            subtitle_burn.is_some_and(|index| index >= 0),
            preference,
        )
        .await
        .map(|(_, grade)| grade)
        .unwrap_or(OutputGrade::Sdr)
    }

    /// Resolve grade and encoder together. The HDR filter and encoder are one
    /// measured route: choosing QSV through the ordinary SDR selector first
    /// could pair a PQ graph with H.264, while pinning every HDR request to
    /// software would throw away the node's proved 4K route.
    pub(super) async fn encoder_and_grade_for(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: bool,
        target_height: i64,
        subtitle_burn: bool,
    ) -> Result<(Encoder, OutputGrade), String> {
        let preference = self
            .store
            .get_setting(keys::HWACCEL)
            .await
            .map_err(|error| error.to_string())?
            .unwrap_or_default();
        self.encoder_and_grade_for_with_preference(
            file,
            requested,
            target_height,
            subtitle_burn,
            &preference,
        )
        .await
    }

    /// [`Self::encoder_and_grade_for`], from `preference` when the caller
    /// already holds the HWACCEL value and from the store when it does not.
    pub(super) async fn encoder_and_grade_preferring(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: bool,
        target_height: i64,
        subtitle_burn: bool,
        preference: Option<&str>,
    ) -> Result<(Encoder, OutputGrade), String> {
        match preference {
            Some(preference) => {
                self.encoder_and_grade_for_with_preference(
                    file,
                    requested,
                    target_height,
                    subtitle_burn,
                    preference,
                )
                .await
            }
            None => {
                self.encoder_and_grade_for(file, requested, target_height, subtitle_burn)
                    .await
            }
        }
    }

    pub(super) async fn encoder_and_grade_for_with_preference(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: bool,
        target_height: i64,
        subtitle_burn: bool,
        preference: &str,
    ) -> Result<(Encoder, OutputGrade), String> {
        let hdr_candidate = if requested
            && plurx_core::playback::hdr_route(file).is_some()
            && matches!(target_height, HDR10_HEIGHT | HDR10_4K_HEIGHT)
        {
            let preferred = self.encoder_for_preference(preference);
            let qsv_proved = match plurx_core::playback::hdr_route(file) {
                Some(plurx_core::playback::HdrRoute::DolbyVisionRpu) => self.dovi_passthrough_qsv,
                _ => self.hdr10_passthrough_qsv,
            };
            if preferred == Encoder::VideoToolbox
                && self.macos_hevc_output_enabled()
                && target_height == HDR10_HEIGHT
            {
                Encoder::VideoToolbox
            } else if preferred == Encoder::Qsv && qsv_proved {
                Encoder::Qsv
            } else if preferred == Encoder::Vaapi
                && self.hdr10_passthrough_vaapi()
                && target_height == HDR10_HEIGHT
            {
                Encoder::Vaapi
            } else {
                Encoder::Software
            }
        } else {
            self.encoder_for_file_with_preference(file, preference, SESSION_START_CLASS)
                .await?
        };
        let grade = self
            .hdr10_grade_for_with_preference(
                file,
                requested,
                target_height,
                hdr_candidate,
                subtitle_burn,
                self.encoder_for_preference(preference),
            )
            .await?;
        if grade == OutputGrade::Hdr10 {
            Ok((hdr_candidate, grade))
        } else {
            Ok((
                self.encoder_for_file_with_preference(file, preference, SESSION_START_CLASS)
                    .await?,
                grade,
            ))
        }
    }

    pub(super) fn planning_source_request(
        &self,
        file: &plurx_core::domain::MediaFile,
    ) -> Option<crate::source_custody::SourceRequest> {
        crate::source_custody::current_request().or_else(|| {
            self.foreground_source_request(
                file,
                "source-planning",
                uuid::Uuid::new_v4(),
                plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Transfer,
            )
        })
    }

    pub(super) async fn encoder_for_offline_package(
        &self,
        file: &plurx_core::domain::MediaFile,
        package: &OfflinePackage,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Encoder, String> {
        let requested = self
            .store
            .get_setting(keys::HWACCEL)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        if self
            .require_dovi_renderer_with_offline(
                file,
                crate::process_control::ChildClass::Background,
                Some((package.id.clone(), package.claim_generation, cancel.clone())),
            )
            .await?
        {
            Ok(self.dovi_reshape_encoder(&requested).await)
        } else {
            Ok(self.encoder_for_preference(&requested))
        }
    }

    #[cfg(test)]
    pub(super) async fn encoder_for_file(
        &self,
        file: &plurx_core::domain::MediaFile,
        class: crate::process_control::ChildClass,
    ) -> Result<Encoder, String> {
        let requested = self
            .store
            .get_setting(keys::HWACCEL)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        self.encoder_for_file_with_preference(file, &requested, class)
            .await
    }

    pub(super) async fn encoder_for_file_with_preference(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: &str,
        class: crate::process_control::ChildClass,
    ) -> Result<Encoder, String> {
        if self.require_dovi_renderer(file, class).await? {
            Ok(self.dovi_reshape_encoder(requested).await)
        } else {
            Ok(self.encoder_for_preference(requested))
        }
    }

    /// The encoder a Profile 5 reshape runs on once its source is proved.
    ///
    /// Software decode is forced by the pipeline itself
    /// (`requires_software_decode`) — that is what preserves the RPU AVFrame
    /// side data the tonemapx graph consumes. The ENCODER is free to be the
    /// node's real one, provided that exact pairing has been proved at boot;
    /// an unproved pairing falls back to software rather than failing in
    /// front of a viewer. Pinning it to x264 used to cap 4K Dolby Vision at
    /// 720p for every non-DV client.
    ///
    /// Reads the boot record only. The pairing used to be probed lazily here,
    /// so the first Profile 5 reshape on a hardware-preferring node spawned a
    /// capability child that no session or job owned.
    async fn dovi_reshape_encoder(&self, requested: &str) -> Encoder {
        let preferred = self.encoder_for_preference(requested);
        if preferred != Encoder::Software && self.dovi_reshape_hardware.contains(&preferred) {
            preferred
        } else {
            Encoder::Software
        }
    }

    /// The encoder a Profile 5 reshape of `file` would reach, for an answer
    /// that only describes it (the advertised ladder's ceiling). It reads the
    /// remembered pixel verdict and never starts a proof: the proof is two
    /// 30-second probes, and an advisory caller ahead of a session start used
    /// to run them at the background class inside the viewer's create.
    ///
    /// No verdict yet reports the encoder the reshape reaches once proved —
    /// the only outcome in which any rung is served (a refuted source is
    /// refused outright at the start, whatever the ladder said). A refuted
    /// source, or a node without the renderer, reports software, which is
    /// what the probing path answered for either.
    ///
    /// The caller holds the [`keys::HWACCEL`] preference (a create's planning
    /// snapshot), so this reads nothing but the remembered verdict.
    pub(super) async fn dovi_reshape_encoder_advisory_with_preference(
        &self,
        file: &plurx_core::domain::MediaFile,
        requested: &str,
    ) -> Encoder {
        if !self.dovi_reshape
            || self.dovi_proofs.verdict(&Self::dovi_proof_key(file)) == Some(false)
        {
            return Encoder::Software;
        }
        self.dovi_reshape_encoder(requested).await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn options_for_tone_map(
        &self,
        encoder: Encoder,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        start_seconds: f64,
        audio_index: Option<i64>,
        subtitle_burn: Option<plurx_core::transcode::SubtitleBurn>,
        software_threads: Option<u32>,
        tone_map: ToneMap,
        grade: OutputGrade,
    ) -> TranscodeOptions {
        let subtitle_file = self.subtitle_file(file, subtitle_burn.as_ref(), grade);
        let dovi_reshape = Self::needs_dovi_reshape(file).unwrap_or(false);
        let hdr10 = grade == OutputGrade::Hdr10;
        TranscodeOptions {
            auto_quality_rate_profile: None,
            normalized_geometry: false,
            target_height,
            software_threads,
            video_bitrate_kbps: bitrate_for_height(target_height),
            // Quality mode is an H.264 measurement. The node sweep that
            // produced the per-family CRF/QVBR defaults never ran against
            // x265, where the same number means a different bitrate, so the
            // HDR10 rung takes the bounded VBR every rung had before N1.
            effective_rate_control: if hdr10 {
                EffectiveRateControl::Vbr
            } else {
                self.effective_rate_control(encoder)
            },
            audio_index,
            start_seconds,
            // The HDR10 rung does not tone-map at all — that is what it is
            // for — so `ToneMap::None` is the honest recipe value. It is also
            // inert: `Pipeline::DoviPassthrough` owns the whole graph, and
            // `video_filters` returns before the tone-map branch is reached.
            tone_map: if hdr10 {
                ToneMap::None
            } else if dovi_reshape {
                ToneMap::Tonemapx
            } else {
                tone_map
            },
            // The node proved a graph; this session may still not be entitled
            // to it (HLG, non-compatible Dolby Vision, a light source, an
            // encoder it cannot feed). This chooses the candidate; resolution
            // owns its final scan-dependent graph, which later execution and
            // diagnostics retain. Routed by `routing_hdr`
            // rather than the raw column: a DV base layer that is
            // HDR10-compatible is an hdr10 stream to a tone-map, and a bitmap
            // subtitle burn keeps the GPU graph (it downloads once for
            // libass/overlay after the expensive scale + tone-map is done).
            pipeline: if hdr10 {
                // Admitted by `hdr10_grade_for`, which has already established
                // which renderer this source's HDR needs. The two are not
                // interchangeable: the Dolby graph applies an RPU and emits a
                // broken picture at exit 0 on ordinary PQ frames, and the
                // plain graph would render a Profile 5 base layer as garbage.
                // Nothing below this line may select either from a column
                // alone.
                match plurx_core::playback::hdr_route(file) {
                    Some(plurx_core::playback::HdrRoute::DolbyVisionRpu) => {
                        Pipeline::DoviPassthrough
                    }
                    Some(plurx_core::playback::HdrRoute::Passthrough) => Pipeline::Hdr10Passthrough,
                    // Not reachable: `hdr10_grade_for` answers Sdr for a
                    // source with no route, and `hdr10` is its answer. Spelled
                    // out rather than left to a catch-all, because a catch-all
                    // here would hand an SDR or HLG source the PQ graph.
                    None => Pipeline::Cpu,
                }
            } else if dovi_reshape {
                Pipeline::DoviTonemapx
            } else {
                // This is a candidate graph. Descriptor-bound decode facts
                // decide deinterlace in resolve_transcode; a catalog flag can
                // be overruled by idet and must not discard the graph here.
                Pipeline::for_session(
                    self.pipeline,
                    encoder,
                    transcode::routing_hdr(file),
                    transcode::heavy_source(file),
                    subtitle_burn.as_ref().is_some_and(|b| !b.bitmap),
                )
            },
            subtitle_burn,
            subtitle_file,
            // Only where the startup probe proved this build takes it. A
            // family that needs the flag and cannot have it still works; its
            // segments just follow the encoder's GOP, which is slower to start
            // and is logged as such at boot.
            force_idr: self.caps.forced_idr.wanted_by(encoder),
            ..Default::default()
        }
    }

    /// Normalize one path's inputs with the effective rate control that path
    /// captured. Keeping the final overwrite here is load-bearing: the base
    /// builder reads the manager's current snapshot, which may have changed
    /// since a live/speculative generation was captured and must never replace
    /// an offline package's durable value.
    #[allow(clippy::too_many_arguments)]
    fn options_for_effective_rate_control(
        &self,
        encoder: Encoder,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        start_seconds: f64,
        audio_index: Option<i64>,
        subtitle_burn: Option<plurx_core::transcode::SubtitleBurn>,
        software_threads: Option<u32>,
        tone_map: ToneMap,
        effective_rate_control: EffectiveRateControl,
        grade: OutputGrade,
    ) -> TranscodeOptions {
        let mut opts = self.options_for_tone_map(
            encoder,
            file,
            target_height,
            start_seconds,
            audio_index,
            subtitle_burn,
            software_threads,
            tone_map,
            grade,
        );
        // Not for the HDR10 rung: `options_for_tone_map` pinned it to VBR
        // because x265 has no measured quality-mode setting, and a captured
        // snapshot must not put one back.
        if opts.pipeline.output_grade() == OutputGrade::Sdr {
            opts.effective_rate_control = effective_rate_control;
        }
        opts
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn live_lookup_options(
        &self,
        rate_control: RateControlSnapshot,
        encoder: Encoder,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        start_seconds: f64,
        audio_index: Option<i64>,
        subtitle_burn: Option<plurx_core::transcode::SubtitleBurn>,
        software_threads: Option<u32>,
        grade: OutputGrade,
    ) -> TranscodeOptions {
        self.options_for_effective_rate_control(
            encoder,
            file,
            target_height,
            start_seconds,
            audio_index,
            subtitle_burn,
            software_threads,
            tone_map_pref(),
            rate_control.effective_for(encoder),
            grade,
        )
    }

    pub(super) fn speculative_producer_options(
        &self,
        rate_control: RateControlSnapshot,
        encoder: Encoder,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        audio_index: Option<i64>,
        subtitle_burn: Option<plurx_core::transcode::SubtitleBurn>,
    ) -> TranscodeOptions {
        let options = self.options_for_effective_rate_control(
            encoder,
            file,
            target_height,
            0.0,
            audio_index,
            subtitle_burn,
            None,
            tone_map_pref(),
            rate_control.effective_for(encoder),
            // Speculative pre-transcodes have no client to have proved a
            // Main10 PQ decoder, so they produce the SDR ladder — the rung
            // every client can take.
            OutputGrade::Sdr,
        );
        // Typed audio, through the one resolver a live rolling start uses and
        // on the route the artifact is served through. Every current client
        // sends audio sinks, so its lookup key carries the resolved delivery;
        // an untyped producer key was one no client computes. The ffmpeg
        // arguments are built from `options.audio`, so the bytes match the key.
        self.rolling_start_audio_options(
            file,
            options,
            Some(&plurx_core::playback::audio::canonical_producer_claim()),
            None,
        )
    }

    pub(super) fn offline_package_options(
        &self,
        encoder: Encoder,
        file: &plurx_core::domain::MediaFile,
        spec: &OfflineSpec,
        subtitle_burn: Option<plurx_core::transcode::SubtitleBurn>,
    ) -> TranscodeOptions {
        let mut options = self.options_for_effective_rate_control(
            encoder,
            file,
            spec.target_height,
            0.0,
            spec.audio_index,
            subtitle_burn,
            None,
            ToneMap::Zscale,
            spec.effective_rate_control,
            // An offline package is downloaded for playback anywhere later;
            // the SDR rung is the one that plays everywhere.
            OutputGrade::Sdr,
        );
        if let Some(audio) = &spec.audio_delivery {
            options.set_audio_delivery(audio.clone());
        }
        options
    }

    /// A lossless-enough sidecar for simple text codecs. ASS/SSA remains
    /// embedded because converting it to WebVTT would discard positioning,
    /// styles, and the release's authored typography.
    fn subtitle_file(
        &self,
        file: &plurx_core::domain::MediaFile,
        burn: Option<&plurx_core::transcode::SubtitleBurn>,
        grade: OutputGrade,
    ) -> Option<PathBuf> {
        let burn = burn.filter(|burn| !burn.bitmap)?;
        // Every text track is converted for HDR10, so none is read in place.
        if grade == OutputGrade::Hdr10 {
            return Some(PathBuf::from("/dev/fd/5"));
        }
        let codec = file
            .subtitle_streams
            .get(burn.subtitle_index as usize)?
            .codec
            .to_lowercase();
        matches!(codec.as_str(), "subrip" | "srt" | "webvtt" | "mov_text")
            .then(|| PathBuf::from("/dev/fd/5"))
    }

    /// Materialise a text subtitle before ffmpeg opens the video pipeline.
    /// libass reopening the MKV itself reads the entire movie before frame one;
    /// the small cached VTT opens immediately and is shared with `/subs`.
    ///
    /// `work` is the caller's: a session start waits on this extraction.
    pub(super) async fn ensure_text_subtitle(
        &self,
        file: &plurx_core::domain::MediaFile,
        burn: Option<&plurx_core::transcode::SubtitleBurn>,
        grade: OutputGrade,
        work: crate::process_control::ChildWork,
    ) -> Result<Option<std::fs::File>, String> {
        let Some(burn) = burn else {
            return Ok(None);
        };
        if self.subtitle_file(file, Some(burn), grade).is_none() {
            return Ok(None);
        }
        let stored = self.subtitle_source_access();
        if grade == OutputGrade::Hdr10 {
            return match crate::subtitles::ensure_burn_source(
                &self.subtitle_cache,
                file,
                burn.subtitle_index,
                None,
                crate::subtitles::SIDECAR_JOIN_BUDGET,
                &stored,
                work.class,
            )
            .await?
            {
                crate::subtitles::BurnSource::File(sidecar) => crate::subtitles::hdr10_text_burn(
                    &self.subtitle_cache,
                    file,
                    burn.subtitle_index,
                    &sidecar,
                    work.class,
                )
                .await
                .map(Some),
                // The options already name the file, so an empty one stands in.
                crate::subtitles::BurnSource::Nothing => {
                    tokio::task::spawn_blocking(crate::subtitles::empty_hdr10_text_burn)
                        .await
                        .map_err(|error| error.to_string())?
                        .map(Some)
                }
            };
        }
        crate::subtitles::ensure_vtt_file_with_store(
            &self.subtitle_cache,
            file,
            burn.subtitle_index,
            &stored,
            work,
        )
        .await
        .map(Some)
    }
}
