use super::shared::AttachmentPurpose;
use super::*;
use crate::fragment_index_cluster::HeldSource as _;
use crate::transcode::{VodCopyLayout, VodSoundtrackIdentity, VodSplitVideoIdentity};

/// One request's resolved native recipe, before any rendition is attached.
struct PreparedVodRecipe {
    identity: SourceIdentity,
    index: Option<FragmentIndex>,
    recipe: Recipe,
    duration_ms: i64,
    incoming_logical: Option<crate::vodserve::retained_manifest::LogicalOutput>,
}

/// Private publication/storage identity; the canonical recipe remains the
/// source of candidate identity and the stored full-title plan.
fn processed_instance_key(canonical_key: &str, incarnation: &str, nonce: [u8; 16]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"plurx:processed-vod-instance:v1\0");
    hash.update(canonical_key.as_bytes());
    hash.update(incarnation.as_bytes());
    hash.update(crate::ffmpeg::encoded_process_identity().as_bytes());
    hash.update(nonce);
    hex::encode(hash.finalize())
}

/// Bound preparation only. Once the reader graph changes, its existing
/// release and serving owners remain responsible for completion.
async fn before_split_deadline<T>(
    deadline: Option<Instant>,
    work: impl std::future::Future<Output = Result<T, String>>,
) -> Result<T, String> {
    match deadline {
        None => work.await,
        Some(deadline) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            tokio::time::timeout(remaining, work).await.map_err(|_| {
                crate::transcode::vod_refusal_error(
                    "vod_family_invalid",
                    "private split copy preparation timed out",
                )
            })?
        }
    }
}

impl VodServe {
    /// Finite background obligation in the existing rendition driver. This
    /// never registers a session, reader, wait-pool demand or synthetic GET.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_copy_output(
        &self,
        prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        source_version: &str,
        cap: u64,
        fence: crate::background_jobs::JobFence,
        deadline: Instant,
        admissions: crate::admission::Admissions,
        media_engine: (
            Arc<crate::ffmpeg::EncodedExecutable>,
            crate::ffmpeg::EncodedEngine,
        ),
        still_idle: impl Fn() -> bool,
    ) -> Result<super::copy_preparation::PreparedCopyOutput, crate::background_jobs::PreparationError>
    {
        if prepared.encoding.is_some() {
            return Err(crate::background_jobs::PreparationError::Fail(
                "copy_preparation_with_encoding",
            ));
        }
        self.prepare_complete_output(
            prepared,
            file,
            settings,
            source_version,
            cap,
            fence,
            deadline,
            admissions,
            media_engine,
            still_idle,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_encoded_output(
        &self,
        prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        source_version: &str,
        cap: u64,
        fence: crate::background_jobs::JobFence,
        deadline: Instant,
        admissions: crate::admission::Admissions,
        media_engine: (
            Arc<crate::ffmpeg::EncodedExecutable>,
            crate::ffmpeg::EncodedEngine,
        ),
        still_idle: impl Fn() -> bool,
    ) -> Result<super::copy_preparation::PreparedCopyOutput, crate::background_jobs::PreparationError>
    {
        if prepared.encoding.is_none() {
            return Err(crate::background_jobs::PreparationError::Fail(
                "encoded_preparation_without_plan",
            ));
        }
        self.prepare_complete_output(
            prepared,
            file,
            settings,
            source_version,
            cap,
            fence,
            deadline,
            admissions,
            media_engine,
            still_idle,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn prepare_complete_output(
        &self,
        mut prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        source_version: &str,
        cap: u64,
        fence: crate::background_jobs::JobFence,
        deadline: Instant,
        admissions: crate::admission::Admissions,
        media_engine: (
            Arc<crate::ffmpeg::EncodedExecutable>,
            crate::ffmpeg::EncodedEngine,
        ),
        still_idle: impl Fn() -> bool,
    ) -> Result<super::copy_preparation::PreparedCopyOutput, crate::background_jobs::PreparationError>
    {
        use crate::background_jobs::PreparationError;
        if prepared.root_admission.is_some() {
            return Err(PreparationError::Fail(
                "foreground_preparation_not_persistable",
            ));
        }
        let expected_encoded_plan = prepared
            .encoding
            .as_ref()
            .map(|encoding| encoding.plan.plan_digest().to_owned());
        let attachment_observation = *self
            .shared
            .preparation_attachment
            .lock()
            .expect("attachment observation");
        if !still_idle() {
            return Err(PreparationError::Yield("preempted"));
        }
        if Instant::now() >= deadline {
            return Err(PreparationError::Yield("pass_deadline"));
        }
        // A full retained budget is refused before any media work starts, so
        // queueing again costs one reservation check, never a remux/encode.
        let allowance = super::retained::RetainedArtifactRegistry::reserve_preparation(
            &self.shared,
            cap,
            settings.output_budget_bytes,
        )
        .await
        .ok_or(PreparationError::Yield("retention_capacity"))?;
        let mut storage_run =
            super::preparation_storage::ConstructionOwner::new(Arc::clone(&allowance));
        let (attachment, logical) = self
            .resolve_rendition(
                &mut prepared,
                file,
                settings,
                None,
                Some(Arc::clone(&allowance)),
            )
            .await?;
        let rendition = Arc::clone(&attachment.rendition);
        let logical = logical.ok_or("copy preparation logical facts unavailable")?;
        self.shared.hooks.get().before_preparation_snapshot().await;
        let token = fence
            .snapshot()
            .await
            .ok_or(PreparationError::Yield("lease_lost"))?;
        let readers = rendition.readers.lock().await;
        let manifest = rendition.manifest.lock().await;
        // The readers and manifest locks are held here: check in place, so they are
        // never held while queued for a media slot.
        if !rendition.source.as_ref().is_some_and(|source| {
            source.object_version() == source_version && source.unchanged_in_place()
        }) {
            return Err(PreparationError::Stop("source_changed"));
        }
        if rendition.recipe.retained_logical.as_ref() != Some(&logical) {
            return Err(PreparationError::Fail("retained_logical_changed"));
        }
        if !still_idle()
            || Instant::now() >= deadline
            || !readers.is_empty()
            || manifest.materialized_count() != 0
            || rendition.preparation().is_some()
        {
            // A viewer or another preparation already owns this rendition.
            return Err(PreparationError::Yield("rendition_busy"));
        }
        let preparation = Arc::new(super::copy_preparation::CopyPreparation::new(
            allowance,
            fence,
            token,
            deadline,
            logical,
            source_version.to_owned(),
            expected_encoded_plan,
            admissions,
            media_engine,
            attachment_observation,
        ));
        // Reserve metadata separately from media's RFC numerator and horizon
        // charge. The manifest writer itself is bounded by MAX_MANIFEST.
        let metadata = preparation
            .allowance
            .begin(
                super::retained_manifest::MAX_MANIFEST
                    .checked_add(rendition.playlist.len() as u64)
                    .ok_or(PreparationError::Fail("preparation_metadata_overflow"))?,
            )
            .ok_or(PreparationError::Fail("preparation_metadata_exceeds_cap"))?;
        metadata.commit(false);
        {
            let observation = self
                .shared
                .preparation_attachment
                .lock()
                .expect("attachment observation");
            if *observation != attachment_observation || *observation == u64::MAX {
                return Err(PreparationError::Yield("preempted"));
            }
            *rendition.copy_preparation.lock().expect("copy preparation") =
                Some(Arc::clone(&preparation));
        }
        let run = super::copy_preparation::PreparationRun {
            rendition: Arc::clone(&rendition),
            preparation,
            armed: true,
        };
        drop(manifest);
        drop(readers);
        storage_run.disarm(); // PreparationRun now owns cancellation settlement.
        drop(attachment); // Never hold the attachment gate for full-film work.
        rendition.kick();
        self.wait_prepared_copy(run, still_idle).await
    }

    /// The VOD arm of session create, called by the manager AFTER it has
    /// decided the request opts in (`presentation=="vod" && settings.enabled`).
    ///
    /// Registers a live session handle attached to a (created or resurrected)
    /// rendition and kicks its producer driver. A request that cannot be
    /// VOD-presented returns a stable refusal; it never changes presentation.
    /// `start_seconds` positions the first demand (the entry containing it),
    /// not the plan.
    #[cfg(test)]
    pub(crate) async fn try_create<'a>(
        &self,
        req: impl Into<VodRecipeRequest<'a>>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
    ) -> Result<VodStart, String> {
        self.try_create_with_release_fence(
            req.into(),
            file,
            settings,
            attribution,
            session_id,
            VodCreateFences {
                release_fence: None,
                serving_admission: None,
                viewer: None,
            },
        )
        .await
    }

    /// Cluster-only VOD creation. Unlike the legacy local entrypoint, this
    /// carries a serving admission captured before preparation and fences the
    /// final attachment against the corresponding quorum-loss transition.
    #[cfg(test)]
    pub(crate) async fn try_create_cluster<'a>(
        &self,
        req: impl Into<VodRecipeRequest<'a>>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        serving_admission: VodServingAdmission,
    ) -> Result<VodStart, String> {
        self.try_create_with_release_fence(
            req.into(),
            file,
            settings,
            attribution,
            session_id,
            VodCreateFences {
                release_fence: None,
                serving_admission: Some(serving_admission),
                viewer: None,
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn try_create_cluster_for_viewer<'a>(
        &self,
        req: impl Into<VodRecipeRequest<'a>>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        serving_admission: VodServingAdmission,
        viewer: crate::state::PlaybackViewerDemand,
    ) -> Result<VodStart, String> {
        self.try_create_with_release_fence(
            req.into(),
            file,
            settings,
            attribution,
            session_id,
            VodCreateFences {
                release_fence: None,
                serving_admission: Some(serving_admission),
                viewer: Some(viewer),
            },
        )
        .await
    }

    pub(crate) async fn try_create_for_viewer<'a>(
        &self,
        req: impl Into<VodRecipeRequest<'a>>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        viewer: crate::state::PlaybackViewerDemand,
    ) -> Result<VodStart, String> {
        self.try_create_with_release_fence(
            req.into(),
            file,
            settings,
            attribution,
            session_id,
            VodCreateFences {
                release_fence: None,
                serving_admission: None,
                viewer: Some(viewer),
            },
        )
        .await
    }

    /// Prepare a resurrection normally, then serialize only its final
    /// lifecycle/reader/registry attachment against public release. The
    /// release bit is checked while that exact transition is held, so slow
    /// Store/index/rendition work never delays a DELETE tombstone.
    pub(crate) async fn try_create_before_release<'a>(
        &self,
        req: impl Into<VodRecipeRequest<'a>>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        release_fence: VodReleaseFence<'_>,
    ) -> Result<VodStart, String> {
        let _preparing = self.begin_preparing_session(&session_id);
        self.try_create_with_release_fence(
            req.into(),
            file,
            settings,
            attribution,
            session_id,
            VodCreateFences {
                release_fence: Some(release_fence),
                serving_admission: None,
                viewer: None,
            },
        )
        .await
    }

    pub(crate) fn begin_preparing_session(&self, session_id: &str) -> VodPreparationGuard {
        *self
            .shared
            .preparing_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(session_id.to_owned())
            .or_insert(0) += 1;
        VodPreparationGuard {
            shared: Arc::clone(&self.shared),
            session_id: session_id.to_owned(),
        }
    }

    pub(crate) async fn owns_or_preparing(&self, session_id: &str) -> bool {
        if self
            .shared
            .preparing_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(session_id)
        {
            return true;
        }
        self.shared.sessions.lock().await.contains_key(session_id)
    }

    pub(crate) async fn live_or_preparing_session_ids(&self) -> Vec<String> {
        let mut ids = self
            .shared
            .sessions
            .lock()
            .await
            .iter()
            .filter(|(_, session)| session.renewable())
            .map(|(session_id, _)| session_id.clone())
            .collect::<Vec<_>>();
        ids.extend(
            self.shared
                .preparing_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .keys()
                .cloned(),
        );
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    /// Resolve immutable media without attaching a public playback handle.
    /// The returned build guard protects the lookup/reader-attachment gap;
    /// callers must commit their parent-owned reader graph before dropping it.
    pub(super) async fn resolve_rendition(
        &self,
        prepared: &mut VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        viewer: Option<&crate::state::PlaybackViewerDemand>,
        private_preparation: Option<Arc<super::copy_preparation::PreparationAllowance>>,
    ) -> Result<
        (
            RenditionAttachment,
            Option<crate::vodserve::retained_manifest::LogicalOutput>,
        ),
        String,
    > {
        self.resolve_rendition_for_purpose(
            prepared,
            file,
            settings,
            viewer,
            private_preparation,
            AttachmentPurpose::Playback,
        )
        .await
    }

    pub(super) async fn resolve_rendition_for_purpose(
        &self,
        prepared: &mut VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        viewer: Option<&crate::state::PlaybackViewerDemand>,
        private_preparation: Option<Arc<super::copy_preparation::PreparationAllowance>>,
        purpose: AttachmentPurpose,
    ) -> Result<
        (
            RenditionAttachment,
            Option<retained_manifest::LogicalOutput>,
        ),
        String,
    > {
        self.shared.pool.set_global_cap(settings.blocked_get_cap);
        let PreparedVodRecipe {
            identity,
            index,
            recipe,
            duration_ms,
            incoming_logical,
        } = self
            .prepare_recipe(prepared, file, settings, viewer, purpose)
            .await?;
        let canonical_key = rendition_key(&recipe, &identity);
        if let Some(reuse) = prepared
            .root_admission
            .as_ref()
            .and_then(|root| root.reused_parent.as_ref())
        {
            // Resolve only the captured physical graph. Even a same-key
            // cache replacement must never spend its predecessor's credit.
            let rendition = Arc::clone(&reuse.rendition);
            let gate = self
                .shared
                .rendition_build_gate(&rendition.key)
                .lock_owned()
                .await;
            let cached = self.shared.renditions.lock().await;
            if canonical_key != rendition_key(&rendition.recipe, &identity)
                || !cached
                    .get(&rendition.key)
                    .is_some_and(|current| Arc::ptr_eq(current, &rendition))
                || rendition.closed.load(Acquire)
            {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_preparation_changed",
                    "the captured processing graph changed",
                ));
            }
            drop(cached);
            if recipe.source_telemetry {
                rendition.source_owners.declare_source_telemetry().await?;
            }
            return Ok((
                RenditionAttachment {
                    rendition,
                    _build_guard: gate,
                },
                incoming_logical,
            ));
        }
        let processing_instance = prepared
            .root_admission
            .as_ref()
            .and_then(|admission| admission.instance_nonce);
        let key = if let Some(nonce) = processing_instance {
            let incarnation = prepared
                .request
                .request_id
                .as_deref()
                .ok_or("processed instance requires admitted incarnation")?;
            processed_instance_key(&canonical_key, incarnation, nonce)
        } else {
            private_preparation.as_ref().map_or_else(
                || canonical_key.clone(),
                |nonce| {
                    let mut hash = Sha256::new();
                    hash.update(b"plurx:private-copy-preparation-incarnation:v1\0");
                    hash.update(canonical_key.as_bytes());
                    hash.update(nonce.nonce.as_bytes());
                    hex::encode(hash.finalize())
                },
            )
        };
        let attachment = self
            .shared
            .attach_rendition_with_storage(
                &key,
                &identity,
                index,
                recipe,
                duration_ms,
                settings,
                private_preparation,
                processing_instance.map(|_| {
                    (
                        canonical_key.as_str(),
                        prepared
                            .root_admission
                            .as_ref()
                            .and_then(|admission| admission.instance_allowance.clone()),
                    )
                }),
                purpose,
            )
            .await?
            .ok_or_else(|| {
                crate::transcode::vod_refusal_error(
                    "vod_source_unsupported",
                    "the fragment index produced an empty VOD plan",
                )
            })?;
        Ok((attachment, incoming_logical))
    }

    /// Select the output once for this attachment. New capture and issued
    /// recovery stay distinct; viewer start positions never trim full artifacts.
    pub(super) async fn capture_retained_output(
        &self,
        capture: RetainedOutputCapture,
        rendition: &Arc<Rendition>,
        incoming_logical: &Option<crate::vodserve::retained_manifest::LogicalOutput>,
        req: &SessionRequest,
        file: &MediaFile,
        continuous: bool,
    ) -> Result<Option<Arc<crate::vodserve::retained::RetainedVodArtifact>>, String> {
        Ok(match capture {
            RetainedOutputCapture::Restore(Some(ref expected)) => Some(
                self.shared
                    .retained_artifacts
                    .reacquire_expected_for_request(
                        expected,
                        &self.shared,
                        rendition,
                        incoming_logical,
                        rendition.materialize_budget,
                    )
                    .await
                    .ok_or_else(|| {
                        crate::transcode::vod_refusal_error(
                            "retained_artifact_unavailable",
                            "the issued output artifact cannot be exactly reacquired",
                        )
                    })?,
            ),
            RetainedOutputCapture::Restore(None) | RetainedOutputCapture::ReceiverUnavailable => {
                None
            }
            // A continuous parent serves role-split private children; no
            // complete retained output can stand in for that reader graph.
            RetainedOutputCapture::New if continuous => None,
            RetainedOutputCapture::New => {
                let existing = rendition
                    .output_measurement
                    .lock()
                    .expect("output measurement lock")
                    .complete_rates()
                    .and_then(|rates| self.shared.retained_artifacts.acquire(&rates.identity))
                    .filter(|artifact| artifact.logical == *incoming_logical);
                if existing.is_some() {
                    existing
                } else if req.candidate_context.is_some() {
                    self.shared
                        .retained_artifacts
                        .acquire_prepared_candidate(rendition, incoming_logical, file, req)
                        .await
                } else {
                    self.shared
                        .retained_artifacts
                        .acquire_prepared_manual(rendition, incoming_logical, file)
                        .await
                }
            }
        })
    }

    /// Resolve native prerequisites without reserving a reader or attaching a
    /// rendition. Existing preparation owners may receive copy-index demand.
    pub(crate) async fn preview_recipe(
        &self,
        mut prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        viewer: Option<&crate::state::PlaybackViewerDemand>,
    ) -> Result<Option<Arc<crate::vodencode::Encoding>>, String> {
        self.prepare_recipe(
            &mut prepared,
            file,
            settings,
            viewer,
            AttachmentPurpose::Playback,
        )
        .await
        .map(|prepared| prepared.recipe.encoding)
    }

    async fn prepare_recipe(
        &self,
        prepared: &mut VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        viewer: Option<&crate::state::PlaybackViewerDemand>,
        purpose: AttachmentPurpose,
    ) -> Result<PreparedVodRecipe, String> {
        let req = prepared.request;
        let (aac, preserve_dolby_vision, convert_dolby_vision) = match req.kind {
            SessionKind::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                ..
            } if prepared.encoding.is_none() => (aac, preserve_dolby_vision, convert_dolby_vision),
            _ if prepared.encoding.is_some() => (
                true,
                prepared
                    .encoding
                    .as_ref()
                    .is_some_and(|encoding| encoding.preserves_processed_dv()),
                false,
            ),
            _ => {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_recipe_unresolved",
                    "the encoded VOD request has no resolved encoder recipe",
                ))
            }
        };
        if req.subtitle_burn.is_some() && prepared.encoding.is_none() {
            return Err(crate::transcode::vod_refusal_error(
                "vod_recipe_unresolved",
                "a subtitle burn requires a resolved encoded VOD recipe",
            ));
        }
        // A NULL/unprobed duration cannot be described by a closed film-time
        // playlist. Refuse it honestly; the removed live presentation is not
        // a substitute.
        let Some(duration_ms) = file.duration_ms.filter(|ms| *ms > 0) else {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_unsupported",
                "the file has no probed duration, so no immutable plan can be built",
            ));
        };
        let phase_started = Instant::now();
        let have_dovi = crate::ffmpeg::has_dovi_rpu().await;
        tracing::debug!(target: "plurxd::vodserve", file_id = file.id,
            phase = "pipeline_capability", elapsed_ms = phase_started.elapsed().as_millis(),
            "rendition preparation phase completed");
        // An encoded rendition never carries the source's parameter sets, so
        // only a copy waits on the census.
        let probe_json = if purpose == AttachmentPurpose::SelectedDetail {
            let probe = self
                .shared
                .store
                .get_file_probe_json(file.id)
                .await
                .map_err(|error| format!("reading the file probe: {error}"))?;
            if plurx_core::transcode::hevc_census::needs_census(file, probe.as_deref()) {
                return Err("selected copy needs an HEVC census".into());
            }
            Ok(probe)
        } else if prepared.encoding.is_none() {
            crate::hevc_census::probe_json_for_copy(self.shared.store.as_ref(), file).await
        } else {
            self.shared.store.get_file_probe_json(file.id).await
        }
        .map_err(|error| format!("reading the file probe: {error}"))?;
        let video = copy_video_pipeline(
            file,
            probe_json.as_deref(),
            have_dovi,
            preserve_dolby_vision,
            convert_dolby_vision,
        );
        let (video, dv_refit_gain) = if prepared.encoding.is_none() {
            crate::dv_refit_serving::rendition_refit(
                self.shared.store.as_ref(),
                file,
                video,
                req.dv_refit_digest.as_deref(),
            )
            .await
            .map_err(|error| format!("resolving fitted copy rendition: {error}"))?
        } else {
            (video, None)
        };
        let video = if prepared.encoding.is_none() {
            generated_copy_video(
                self.shared.store.as_ref(),
                file,
                video,
                req.hdr10plus_generated_digest.as_deref(),
            )
            .await
        } else {
            video
        };
        let identity = match prepared.encoding.as_ref() {
            Some(encoding) => encoding.identity(file, duration_ms as f64 / 1_000.0),
            None => crate::fragindex::identity_for(file, video),
        };
        let issued_video = match (prepared.encoding.is_none(), req.vod_copy_layout.as_ref()) {
            (true, Some(VodCopyLayout::SplitV1 { video, .. })) => Some(video),
            _ => None,
        };
        let issued_index = issued_video.and_then(|video| video.index_key.as_deref());
        let issued_v3 = issued_index.filter(|key| key.starts_with("copy-index-v3:"));
        let cluster_cache_enabled = prepared.encoding.is_none()
            && video.hdr10plus_generated().is_none()
            && issued_video.map_or(settings.index_cluster_cache, |_| issued_index.is_some());
        // Fresh sessions prefer the best available index. Recovery picks the
        // index generation that owns the already-issued video and audio cuts.
        // A copy carrying generated HDR10+ is served only from its own local
        // index (`generated_copy_video`): the shared v3 and cluster indexes
        // are built by writers that cannot apply its rewrite.
        let generated = video.hdr10plus_generated().is_some();
        let (copy_index, own_source) = if !generated
            && prepared.encoding.is_none()
            && (issued_video.is_none() || issued_v3.is_some())
        {
            match self
                .try_copy_index_v3_matching(file, video, purpose, issued_v3)
                .await?
            {
                Some(found) => (found.index, Some(found.own)),
                None => (None, None),
            }
        } else {
            (None, None)
        };
        if issued_v3.is_some() && copy_index.is_none() {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "the issued split copy index is unavailable",
            ));
        }
        // A local viewer's copy start without a v3 index asks the Analysis
        // worker to build one, whether or not a legacy or v2 index serves
        // this start: v3 is the index every node shares, and playing a title
        // is what migrates it. This start is unchanged: it plans from the
        // index order below and waits on nothing the demand sets off.
        if let (None, Some(own), Some(viewer)) = (&copy_index, own_source, viewer) {
            let recipe = crate::copy_analysis::CopyRecipe {
                video,
                audio_index: req.audio_index,
                transcode_audio: aac,
                audio_delivery: req.audio_delivery.clone(),
            };
            self.demand_copy_index(file, own, recipe, viewer);
        }
        let copy_index_init_contract = copy_index
            .as_ref()
            .map(|found| found.init_contract_sha256.clone());
        let cluster_index = if let Some(found) = copy_index {
            Ok(Some((
                found.index,
                found.object_version,
                found.rendition_cache_key,
            )))
        } else if prepared.encoding.is_some() {
            Ok(None)
        } else if cluster_cache_enabled {
            self.try_cluster_fragment_index_matching(
                file,
                video,
                viewer,
                purpose,
                issued_index,
                !settings.hevc_unverified_copy,
            )
            .await
        } else {
            Ok(None)
        };
        let needs_attestation = cluster_cache_enabled && matches!(&cluster_index, Ok(None));
        let unavailable_reason = cluster_index.as_ref().err().cloned();
        let (index, source_object_version, cluster_cache_key) = match cluster_index {
            Ok(Some((index, object_version, cache_key))) => {
                (Some(index), Some(object_version), Some(cache_key))
            }
            Ok(None) if prepared.encoding.is_some() => (
                None,
                prepared
                    .encoding
                    .as_ref()
                    .map(|encoding| encoding.source_object_version.clone()),
                None,
            ),
            Ok(None) => (
                self.shared
                    .store
                    .fragment_index(file.id, &identity)
                    .await
                    .map_err(|error| format!("reading the fragment index: {error}"))?,
                None,
                None,
            ),
            Err(reason) if purpose == AttachmentPurpose::SelectedDetail => return Err(reason),
            Err(reason) => {
                // The first rollout phase is write/shadow plus prefer-v2.
                // Per-key fallback preserves an already healthy v1 title
                // until this exact source/pipeline key is fully available.
                tracing::debug!(target: "plurxd::vodserve", file_id = file.id, %reason, "v2 fragment index unavailable; using v1");
                (
                    self.shared
                        .store
                        .fragment_index(file.id, &identity)
                        .await
                        .map_err(|error| format!("reading the fragment index: {error}"))?,
                    None,
                    None,
                )
            }
        };
        if issued_video.is_some()
            && (index.is_none() || cluster_cache_key.as_deref() != issued_index)
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "the issued split copy index no longer resolves exactly",
            ));
        }
        if purpose == AttachmentPurpose::SelectedDetail && index.is_none() {
            return Err("selected copy needs an existing fragment index".into());
        }
        // HEVC safety is established on original headers, before filters can
        // hide updates. Bind the proof to this node's current source object;
        // a peer's filesystem identity is not a local attestation.
        // A copy that keeps its in-band parameter sets cannot decode against
        // stale definitions, so it needs no proof that deleting them is safe.
        let source_object_version = if prepared.encoding.is_none()
            && matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
            && !video.retains_hevc_parameter_sets()
            && !settings.hevc_unverified_copy
        {
            let current = crate::fragment_index_cluster::inspect_source(file)
                .await
                .map_err(|reason| {
                    crate::transcode::vod_refusal_error("hevc_configuration_unverified", reason)
                })?;
            let proof = index
                .as_ref()
                .and_then(|index| index.promotion.hevc_configuration.as_ref());
            if !proof.is_some_and(|proof| {
                proof.permits_on_node(
                    &current,
                    self.shared.cluster_node_id.as_deref().unwrap_or_default(),
                )
            }) {
                let reason = proof
                    .filter(|proof| {
                        proof.source_object_version == current
                            && Some(proof.source_node_id.as_str())
                                == self.shared.cluster_node_id.as_deref()
                    })
                    .and_then(|proof| proof.current_refusal());
                let mut preparation = if cluster_cache_enabled {
                    "HEVC copy needs preparation".to_owned()
                } else {
                    "HEVC copy needs preparation; shared preparation is disabled".to_owned()
                };
                if reason.is_none()
                    && cluster_cache_enabled
                    && purpose == AttachmentPurpose::Playback
                {
                    if let Some(node) = self.shared.cluster_node_id.as_deref() {
                        preparation =
                            match crate::state::enqueue_copy_preparation_for_object_with_viewer(
                                self.shared.store.as_ref(),
                                node,
                                file,
                                video,
                                Some(&current),
                                viewer,
                            )
                            .await
                            {
                                Ok(request) => {
                                    format!("HEVC exact copy preparation is {}", request.state)
                                }
                                Err(error) => {
                                    format!("HEVC copy preparation could not be queued: {error}")
                                }
                            };
                    }
                }
                let detail = reason.map(str::to_owned).unwrap_or_else(|| {
                    format!(
                    "{preparation}; Settings → Developer can enable unverified copy without waiting"
                )
                });
                return Err(crate::transcode::vod_refusal_error(
                    if reason.is_some() {
                        "hevc_configuration_unsupported"
                    } else {
                        "hevc_configuration_unverified"
                    },
                    detail,
                ));
            }
            Some(current)
        } else {
            source_object_version
        };
        if index.is_none() && prepared.encoding.is_none() {
            let reason = if needs_attestation {
                match self.shared.cluster_node_id.as_deref() {
                    Some(node_id) => {
                        match crate::state::enqueue_copy_preparation_for_object_with_viewer(
                            self.shared.store.as_ref(),
                            node_id,
                            file,
                            video,
                            None,
                            viewer,
                        )
                        .await
                        {
                            Ok(request) => format!(
                                "exact copy preparation is {}{}",
                                request.state,
                                if request.last_error_code.is_empty() {
                                    String::new()
                                } else {
                                    format!(": {}", request.last_error_code)
                                }
                            ),
                            Err(error) => {
                                format!("exact copy preparation could not be queued: {error}")
                            }
                        }
                    }
                    None => "this process has no cluster index identity".to_owned(),
                }
            } else {
                // The node-local pass builds this index; what its last
                // attempt found decides the refusal (`local_index_refusal`).
                let (code, reason) = self
                    .shared
                    .local_index_refusal(
                        file.id,
                        &identity,
                        unavailable_reason.unwrap_or_else(|| {
                            "shared preparation is disabled; no matching local index exists"
                                .to_owned()
                        }),
                    )
                    .await;
                return Err(crate::transcode::vod_refusal_error(code, reason));
            };
            // This is a prerequisite refusal, not a claim that a worker is
            // active. The durable analysis row and reason carry its actual
            // queued/running/failed state; the caller keeps rolling first play.
            return Err(crate::transcode::vod_refusal_error(
                "vod_index_pending",
                reason,
            ));
        }
        // The §2 ruling: a single immutable init cannot describe a film whose
        // clean fragments carry varying parameter sets, so the verdict is a
        // scan-time fallback here, never a producer_failed mid-playback.
        if video.retains_hevc_parameter_sets()
            && index
                .as_ref()
                .is_some_and(|index| !index.promotion.dvh1_parameter_sets.is_empty())
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_unsupported",
                "dvh1 completeness repair cannot retain in-band parameter sets",
            ));
        }
        if index
            .as_ref()
            .is_some_and(|index| !index.parameter_sets_constant)
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_unsupported",
                "its parameter sets vary mid-film (the §2 ruling)",
            ));
        }
        // Sharing may return an existing rendition and discard this Recipe.
        // Issued proof compatibility belongs to this incoming resolved request.
        let incoming_logical = Some(crate::vodserve::retained_manifest::LogicalOutput::resolve(
            req,
            prepared.encoding.as_deref(),
            file,
            video,
        ));
        // A split copy binds its shared video to the exact source revision its
        // soundtracks are prepared from, so the family can prove one source.
        let source_object_version = match source_object_version {
            None if prepared.encoding.is_none() && !prepared.split_soundtracks.is_empty() => Some(
                crate::fragment_index_cluster::inspect_source(file)
                    .await
                    .map_err(|reason| {
                        crate::transcode::vod_refusal_error("vod_source_rescan_required", reason)
                    })?,
            ),
            current => current,
        };
        // The source moved between soundtrack preparation and this inspection:
        // refuse before any video is produced; a fresh start re-prepares all.
        if prepared.encoding.is_none()
            && !prepared.split_soundtracks.is_empty()
            && !super::vod_serve_split::split_family_shares_source(
                source_object_version.as_deref(),
                prepared
                    .split_soundtracks
                    .iter()
                    .map(|(_, soundtrack)| soundtrack.source_object_version.as_str()),
            )
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_rescan_required",
                "split video and soundtracks do not share one source revision",
            ));
        }
        let recipe = Recipe {
            source_telemetry: req.source_telemetry
                == Some(crate::transcode::SourceTelemetry::FilmV1),
            retained_logical: incoming_logical.clone(),
            measured_candidate: prepared.measured_candidate.take(),
            file: file.clone(),
            audio_index: req.audio_index,
            aac,
            audio_excluded: !prepared.split_soundtracks.is_empty() && prepared.encoding.is_none(),
            audio_delivery: prepared
                .encoding
                .as_ref()
                .and_then(|encoding| encoding.options.audio.clone())
                .or_else(|| req.audio_delivery.clone()),
            video,
            dv_refit_gain,
            source_object_version,
            cluster_cache_key,
            copy_index_init_contract,
            encoding: prepared.encoding.take(),
        };
        Ok(PreparedVodRecipe {
            identity,
            index,
            recipe,
            duration_ms,
            incoming_logical,
        })
    }

    pub(super) async fn reserve_media_group(
        media: &[Arc<Rendition>],
        priority: crate::admission::Priority,
    ) -> Result<Vec<crate::vodencode::EncodePermit>, String> {
        Self::reserve_media_group_with_policy(media, priority, false).await
    }

    async fn reserve_media_group_with_policy(
        media: &[Arc<Rendition>],
        priority: crate::admission::Priority,
        split: bool,
    ) -> Result<Vec<crate::vodencode::EncodePermit>, String> {
        let refuse = || {
            crate::transcode::vod_refusal_error(
                "vod_family_capacity",
                "the continuous media group cannot be admitted together",
            )
        };
        // Both create and controlled renewal supply sorted unique recipe
        // keys. Enforce that order before acquiring any binding: overlapping
        // groups always lock A before B, and a duplicate cannot self-deadlock.
        if media.is_empty()
            || (!split && media.len() > 3)
            || media.windows(2).any(|pair| pair[0].key >= pair[1].key)
        {
            return Err(refuse());
        }
        let encodings = media
            .iter()
            .map(|rendition| rendition.recipe.encoding.as_ref().ok_or_else(refuse))
            .collect::<Result<Vec<_>, _>>()?;
        let first = encodings.first().ok_or_else(refuse)?;
        if encodings
            .iter()
            .any(|encoding| !first.admissions.shares_pool(&encoding.admissions))
        {
            return Err(refuse());
        }
        let Ok(Ok((hardware, software))) = tokio::time::timeout(
            Duration::from_secs(1),
            first.store.get_setting_pair(
                plurx_core::store::keys::MAX_HW_SESSIONS,
                plurx_core::store::keys::SW_POOL_THREADS,
            ),
        )
        .await
        else {
            return Err(refuse());
        };
        let hardware_limit = hardware
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(crate::admission::DEFAULT_MAX_HW_SESSIONS);
        let software_budget = software
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or_else(crate::admission::software_budget);
        let estimates = encodings
            .iter()
            .map(|encoding| encoding.resources())
            .collect::<Vec<_>>();
        if split
            && estimates
                .iter()
                .try_fold(0_usize, |sum, estimate| {
                    sum.checked_add(estimate.cpu_threads)
                })
                .is_none_or(|threads| threads > software_budget)
        {
            return Err(refuse());
        }
        // Foreground family starts participate in the same preemption protocol
        // as ordinary encoders. Keep the waiter alive across every attempt so
        // background indexing yields and cannot reclaim its released budget.
        // Speculative renewals never preempt an active viewer or wait here.
        let mut waiting = (priority == crate::admission::Priority::Live)
            .then(|| first.admissions.queue_for_slot());
        let deadline = Instant::now() + crate::admission::QUEUE_WAIT;
        loop {
            if let Some(permits) = Self::try_reserve_media_group(
                media,
                &first.admissions,
                hardware_limit,
                software_budget,
                &estimates,
                priority,
            ) {
                return Ok(permits);
            }
            if let Some(waiting) = waiting.as_mut() {
                waiting.mark_capacity_blocked();
            }
            let now = Instant::now();
            if priority != crate::admission::Priority::Live || now >= deadline {
                return Err(refuse());
            }
            tokio::time::sleep(crate::transcode::ADMISSION_POLL.min(deadline - now)).await;
        }
    }

    // One atomic attempt. Binding guards must never survive an await: workers
    // need those bindings to release capacity while a foreground start waits.
    fn try_reserve_media_group(
        media: &[Arc<Rendition>],
        admissions: &crate::admission::Admissions,
        hardware_limit: usize,
        software_budget: usize,
        estimates: &[crate::admission::TranscodeResourceEstimate],
        priority: crate::admission::Priority,
    ) -> Option<Vec<crate::vodencode::EncodePermit>> {
        // The callers hold these renditions' sorted build gates. Stabilize
        // weak bindings as well: an ordinary worker must not substitute a
        // newly acquired, unrelated credit after the pool decision adopts
        // the existing roles. There are no awaits under these short locks.
        let mut bindings = media
            .iter()
            .map(|rendition| rendition.retained_admission.lock_binding())
            .collect::<Vec<_>>();
        let mut retained = bindings
            .iter()
            .map(|binding| binding.current())
            .collect::<Vec<_>>();
        let views = retained
            .iter()
            .map(|permit| {
                permit
                    .as_ref()
                    .map(crate::vodencode::EncodePermit::retained_resources)
            })
            .collect::<Vec<_>>();
        let (family, admitted) = admissions.try_admit_family(
            hardware_limit,
            software_budget,
            estimates,
            &views,
            priority,
        )?;
        let mut admitted = admitted.into_iter();
        for (binding, permit) in bindings.iter_mut().zip(&mut retained) {
            if permit.is_none() {
                *permit = Some(
                    binding.bind(admitted.next().expect("one permit per missing role").into()),
                );
            }
        }
        debug_assert!(
            retained.iter().all(|permit| {
                permit
                    .as_ref()
                    .and_then(crate::vodencode::EncodePermit::family_id)
                    == Some(family)
            }),
            "locked bindings preserve the atomically admitted family"
        );
        Some(
            retained
                .into_iter()
                .map(|permit| permit.expect("every role admitted"))
                .collect(),
        )
    }

    async fn try_create_with_release_fence(
        &self,
        prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        fences: VodCreateFences<'_>,
    ) -> Result<VodStart, String> {
        let encoded_split = prepared
            .request
            .vod_copy_layout
            .as_ref()
            .filter(|layout| layout.encoded() && (layout.pending() || layout.split()))
            .cloned();
        let fallback = (!prepared.split_soundtracks.is_empty()
            && matches!(
                prepared.request.vod_copy_layout,
                Some(VodCopyLayout::PendingV1)
            )
            && prepared.root_admission.is_none())
        .then(|| VodRecipeRequest {
            admission_priority: prepared.admission_priority,
            measured_candidate: prepared.measured_candidate.clone(),
            retained_capture: prepared.retained_capture.clone(),
            ..VodRecipeRequest::from(prepared.request)
        });
        let started = Box::pin(self.attach_vod_session(
            prepared,
            file,
            settings,
            attribution,
            session_id.clone(),
            &fences,
        ))
        .await;
        if let Some(requested) = encoded_split.as_ref() {
            let now = Instant::now();
            let owner_deadline = fences
                .serving_admission
                .as_ref()
                .map(|fence| fence.deadline)
                .or_else(|| {
                    fences
                        .release_fence
                        .as_ref()
                        .and_then(|fence| fence.deadline)
                });
            let budget = owner_deadline.map_or(settings.block_budget, |deadline| {
                let remaining = deadline.saturating_duration_since(now);
                settings.block_budget.min(if requested.pending() {
                    remaining / 2
                } else {
                    remaining
                })
            });
            // Keep encoded settlement out of the common create future's stack.
            return Box::pin(self.settle_encoded_split(
                requested,
                started?,
                now + budget,
                &fences,
                false,
            ))
            .await;
        }
        let Some(fallback) = fallback else {
            return started;
        };
        if let Err(error) = &started {
            if crate::transcode::vod_refusal(error).is_some_and(|(code, _)| {
                matches!(code, "vod_family_invalid" | "vod_family_capacity")
            }) {
                tracing::info!(
                    target: "plurxd::vodserve",
                    file_id = file.id,
                    %error,
                    "split copy refused before publication; preparing muxed copy"
                );
                return Box::pin(self.attach_vod_session(
                    fallback,
                    file,
                    settings,
                    attribution,
                    session_id,
                    &fences,
                ))
                .await;
            }
        }
        started
    }

    async fn attach_vod_session(
        &self,
        mut prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        fences: &VodCreateFences<'_>,
    ) -> Result<VodStart, String> {
        if let Some(viewer) = &fences.viewer {
            viewer.require_local_authority().map_err(str::to_owned)?;
        }
        // The one funnel every create passes through: the plain entry point,
        // the cluster one that every shipped caller actually uses, and the
        // resurrection of a session from its durable route. Applying the
        // ceiling here rather than at construction is what lets an operator
        // change it without a restart — a cap set only in `WaitPool::new`
        // would be frozen at whatever the node booted with — and applying it
        // at `try_create` alone reached no production path at all.
        let req = prepared.request;
        // Resolve may discard the incoming recipe in favour of a healthy
        // cached rendition. Preserve this consumer's purpose before that.
        let nonpreemptive_trial = prepared
            .encoding
            .as_ref()
            .is_some_and(|encoding| encoding.nonpreemptive_trial);
        let admission_priority = prepared.admission_priority;
        let passive_grant = if req.passive_vod {
            if !req.vod_only || req.presentation != crate::transcode::Presentation::Vod {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_passive_policy_invalid",
                    "passive retention requires VOD-only service policy",
                ));
            }
            Some(
                self.shared
                    .passive_grants
                    .reserve(
                        &session_id,
                        attribution.supersession_user,
                        &req.playback_id,
                        req.request_id.as_deref().unwrap_or(""),
                        fences.release_fence.is_some(),
                    )
                    .map_err(|reason| {
                        crate::transcode::vod_refusal_error(
                            match reason {
                                passive_grant::Refusal::Capacity => "vod_passive_capacity",
                                passive_grant::Refusal::InvalidIdentity => {
                                    "vod_passive_policy_invalid"
                                }
                                passive_grant::Refusal::Unavailable => "vod_passive_route_expired",
                            },
                            "passive VOD route admission refused",
                        )
                    })?,
            )
        } else {
            None
        };
        let continuous = req
            .continuous_media
            .as_ref()
            .is_some_and(|media| media.role == crate::transcode::ContinuousMediaRole::Video);
        if prepared.root_admission.is_some() && continuous {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "a root preparation cannot substitute for continuous family admission",
            ));
        }
        if prepared.soundtrack.is_some() && !continuous {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "a shared soundtrack requires a continuous video parent",
            ));
        }
        if continuous && !file.audio_streams.is_empty() && prepared.soundtrack.is_none() {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "the continuous video parent is missing its soundtrack",
            ));
        }
        if continuous {
            let video = prepared.encoding.as_ref().ok_or_else(|| {
                crate::transcode::vod_refusal_error(
                    "vod_family_invalid",
                    "continuous video has no executable recipe",
                )
            })?;
            if video.shared_audio.is_some()
                || video.plan.options().input_has_audio
                || video.options.video_sample_envelope
                    != plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50
                || prepared.soundtrack.as_ref().is_some_and(|audio| {
                    audio.shared_audio.is_none()
                        || audio.source_object_version != video.source_object_version
                        || audio.grid != video.grid
                        || audio.options.audio_index != video.options.audio_index
                })
            {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_family_invalid",
                    "continuous video and soundtrack recipes do not pair",
                ));
            }
        }
        if prepared.companion.is_some()
            != req
                .continuous_media
                .as_ref()
                .is_some_and(|media| media.autonomous_companion.is_some())
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "the autonomous companion was not resolved",
            ));
        }
        if let Some((companion_request, companion)) = prepared.companion.as_ref() {
            let video = prepared.encoding.as_ref().ok_or_else(|| {
                crate::transcode::vod_refusal_error(
                    "vod_family_invalid",
                    "an autonomous companion requires an executable video parent",
                )
            })?;
            if !continuous
                || companion.shared_audio.is_some()
                || companion.plan.options().input_has_audio
                || companion.options.video_sample_envelope
                    != plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50
                || companion.source_object_version != video.source_object_version
                || companion.grid != video.grid
                || companion.options.audio_index != video.options.audio_index
                || companion.plan.output_contract().effective_height()
                    == video.plan.output_contract().effective_height()
                || companion_request
                    .candidate_context
                    .as_ref()
                    .map(|context| context.candidate_id)
                    != req
                        .continuous_media
                        .as_ref()
                        .and_then(|media| media.autonomous_companion)
            {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_family_invalid",
                    "the autonomous video recipes do not pair",
                ));
            }
        }
        let companion_rendition = match prepared.companion.as_ref() {
            Some((request, encoding)) => {
                let attachment = self
                    .resolve_rendition(
                        &mut VodRecipeRequest {
                            split_soundtracks: Vec::new(),
                            admission_priority,
                            root_admission: None,
                            measured_candidate: None,
                            retained_capture: RetainedOutputCapture::New,
                            request,
                            encoding: Some(Arc::clone(encoding)),
                            soundtrack: None,
                            companion: None,
                        },
                        file,
                        settings,
                        fences.viewer.as_ref(),
                        None,
                    )
                    .await?
                    .0;
                let rendition = Arc::clone(&attachment.rendition);
                drop(attachment);
                Some(rendition)
            }
            None => None,
        };
        // Prepare independently, then reacquire all build gates in key order.
        // No public reader exists until the exact cached objects are rechecked.
        let mut audio_request = req.clone();
        audio_request.candidate_context = None;
        if let Some(media) = audio_request.continuous_media.as_mut() {
            media.role = crate::transcode::ContinuousMediaRole::SharedAudio;
            media.autonomous_companion = None;
            media.companion_catalog = None;
            media.companion_context = None;
            media.family_descriptor = None;
        }
        let audio_rendition = match prepared.soundtrack.as_ref() {
            Some(soundtrack) => {
                let attachment = self
                    .resolve_rendition(
                        &mut VodRecipeRequest {
                            split_soundtracks: Vec::new(),
                            admission_priority,
                            root_admission: None,
                            measured_candidate: None,
                            retained_capture: RetainedOutputCapture::New,
                            companion: None,
                            request: &audio_request,
                            encoding: Some(Arc::clone(soundtrack)),
                            soundtrack: None,
                        },
                        file,
                        settings,
                        fences.viewer.as_ref(),
                        None,
                    )
                    .await?
                    .0;
                let rendition = Arc::clone(&attachment.rendition);
                drop(attachment);
                Some(rendition)
            }
            None => None,
        };
        let split = !prepared.split_soundtracks.is_empty();
        let current_split = req.vod_copy_layout.as_ref().is_some_and(|layout| {
            matches!(
                layout,
                VodCopyLayout::PendingV1 | VodCopyLayout::SplitV1 { .. }
            )
        });
        let split_deadline = (current_split && split).then(|| {
            let now = Instant::now();
            let budget = fences
                .serving_admission
                .as_ref()
                .map_or(settings.block_budget, |fence| {
                    let remaining = fence.deadline.saturating_duration_since(now);
                    // Leave part of the same serving grant available for the
                    // muxed retry of a fresh request after split preparation.
                    let available = if matches!(req.vod_copy_layout, Some(VodCopyLayout::PendingV1))
                    {
                        remaining / 2
                    } else {
                        remaining
                    };
                    settings.block_budget.min(available)
                });
            now + budget
        });
        let refuse_split =
            |reason: &str| crate::transcode::vod_refusal_error("vod_family_invalid", reason);
        if split && (continuous || prepared.encoding.is_some()) {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "split soundtracks require an indexed copy video",
            ));
        }
        let video =
            self.resolve_rendition(&mut prepared, file, settings, fences.viewer.as_ref(), None);
        let (attachment, incoming_logical) = before_split_deadline(split_deadline, video)
            .await
            .map_err(|error| {
                if split_deadline.is_some() {
                    refuse_split(&error)
                } else {
                    error
                }
            })?;
        let rendition = Arc::clone(&attachment.rendition);
        drop(attachment);

        if let Some(VodCopyLayout::SplitV1 { video, .. }) = req.vod_copy_layout.as_ref() {
            if rendition.key != video.rendition_id {
                return Err(refuse_split(
                    "split recovery could not reproduce the issued video identity",
                ));
            }
        }

        // Bind every soundtrack to the actual immutable video plan before
        // resolving its own identity and storage.
        let mut split_renditions = Vec::with_capacity(prepared.split_soundtracks.len());
        for (request, mut soundtrack) in std::mem::take(&mut prepared.split_soundtracks) {
            if current_split {
                let duration_ms = file.duration_ms.unwrap_or_default();
                let aligned = Arc::get_mut(&mut soundtrack).and_then(|encoding| {
                    let grid = encoding.grid;
                    let audio = encoding.shared_audio.as_mut()?;
                    if audio
                        .align_to_copy_video(&rendition.plan, duration_ms, grid)
                        .is_some()
                    {
                        return Some(());
                    }
                    if audio.is_source_copy()
                        && matches!(req.vod_copy_layout, Some(VodCopyLayout::PendingV1))
                    {
                        audio.discard_source_copy();
                        return audio.align_to_copy_video(&rendition.plan, duration_ms, grid);
                    }
                    None
                });
                if aligned.is_none() {
                    return Err(refuse_split(
                        "split soundtrack cannot follow the indexed video boundaries",
                    ));
                }
            }
            let mut audio_request = VodRecipeRequest {
                admission_priority,
                root_admission: None,
                measured_candidate: None,
                retained_capture: RetainedOutputCapture::New,
                companion: None,
                request: &request,
                encoding: Some(soundtrack),
                soundtrack: None,
                split_soundtracks: Vec::new(),
            };
            let audio = self.resolve_rendition(
                &mut audio_request,
                file,
                settings,
                fences.viewer.as_ref(),
                None,
            );
            let attachment = before_split_deadline(split_deadline, audio)
                .await
                .map_err(|error| {
                    if current_split {
                        refuse_split(&error)
                    } else {
                        error
                    }
                })?
                .0;
            split_renditions.push(Arc::clone(&attachment.rendition));
            drop(attachment);
        }
        if split && !rendition.recipe.audio_excluded {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "split soundtracks require the video-only copy",
            ));
        }
        let mut media = vec![Arc::clone(&rendition)];
        if let Some(audio) = audio_rendition.as_ref() {
            media.push(Arc::clone(audio));
        }
        media.extend(split_renditions.iter().cloned());
        if let Some(companion) = companion_rendition.as_ref() {
            media.push(Arc::clone(companion));
        }
        media.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        if media.windows(2).any(|pair| pair[0].key == pair[1].key) {
            return Err(crate::transcode::vod_refusal_error(
                "vod_family_invalid",
                "autonomous media roles alias one immutable recipe",
            ));
        }
        let mut build_guards = Vec::with_capacity(media.len());
        for child in &media {
            let gate = self.shared.rendition_build_gate(&child.key);
            build_guards.push(
                before_split_deadline(split_deadline, async { Ok(gate.lock_owned().await) })
                    .await?,
            );
        }
        {
            let cached = self.shared.renditions.lock().await;
            if media.iter().any(|child| {
                child.closed.load(Acquire)
                    || !cached
                        .get(&child.key)
                        .is_some_and(|current| Arc::ptr_eq(current, child))
                    || child
                        .source
                        .as_ref()
                        .is_some_and(|source| !source.unchanged_in_place())
            }) {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_source_rescan_required",
                    "continuous preparation changed before attachment",
                ));
            }
        }
        let mut private_media = if continuous || split {
            let deferred = |child: &Arc<Rendition>| {
                req.continuous_media
                    .as_ref()
                    .is_some_and(|media| media.controlled && media.version == 2)
                    && companion_rendition
                        .as_ref()
                        .is_some_and(|companion| Arc::ptr_eq(companion, child))
            };
            // Encoded roles reserve their credit atomically. A split copy's
            // shared video is a copy and holds no encode credit.
            let unreserved = |child: &Arc<Rendition>| {
                deferred(child)
                    || split
                        && child.recipe.encoding.as_ref().is_none_or(|encoding| {
                            encoding
                                .shared_audio
                                .as_ref()
                                .is_some_and(|audio| audio.is_source_copy())
                        })
            };
            let admitted = media
                .iter()
                .filter(|child| !unreserved(child))
                .cloned()
                .collect::<Vec<_>>();
            let mut permits = if split && admitted.is_empty() {
                Vec::new()
            } else {
                before_split_deadline(
                    split_deadline,
                    Self::reserve_media_group_with_policy(
                        &admitted,
                        admission_priority,
                        current_split,
                    ),
                )
                .await?
            }
            .into_iter();
            media
                .into_iter()
                .map(|child| {
                    let companion_bootstrap = deferred(&child);
                    let permit = if unreserved(&child) {
                        None
                    } else {
                        permits.next()
                    };
                    ParentMediaReader {
                        versioned_family: req
                            .continuous_media
                            .as_ref()
                            .is_some_and(|media| media.version == 2),
                        companion_bootstrap,
                        controlled: req
                            .continuous_media
                            .as_ref()
                            .is_some_and(|media| media.controlled)
                            && child
                                .recipe
                                .encoding
                                .as_ref()
                                .is_some_and(|encoding| encoding.shared_audio.is_none()),
                        candidate_id: if Arc::ptr_eq(&child, &rendition) {
                            req.candidate_context
                                .as_ref()
                                .map(|context| context.candidate_id)
                        } else if companion_rendition
                            .as_ref()
                            .is_some_and(|companion| Arc::ptr_eq(&child, companion))
                        {
                            req.continuous_media
                                .as_ref()
                                .and_then(|media| media.autonomous_companion)
                        } else {
                            None
                        },
                        reader_id: uuid::Uuid::new_v4().to_string(),
                        rendition: child,
                        _reservation: permit,
                    }
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let _split_cache_pins = if current_split && split {
            let pins = std::iter::once(&rendition)
                .chain(&split_renditions)
                .map(|child| crate::playback_cache::pin(child.dir.path()))
                .collect::<io::Result<Vec<_>>>()
                .map_err(|error| refuse_split(&format!("pinning private split group: {error}")))?;
            let verify =
                self.prepare_split_copy_group(&rendition, &split_renditions, req.audio_index);
            before_split_deadline(split_deadline, verify)
                .await
                .map_err(|error| refuse_split(&error))?;
            pins
        } else {
            Vec::new()
        };

        let vod_copy_layout = if current_split && split {
            let mut soundtracks = Vec::with_capacity(split_renditions.len());
            for child in &split_renditions {
                let (Some(source_index), Some(audio)) = (
                    child.recipe.audio_index,
                    child
                        .recipe
                        .encoding
                        .as_ref()
                        .and_then(|encoding| encoding.shared_audio.as_ref()),
                ) else {
                    return Err(refuse_split("soundtrack identity is incomplete"));
                };
                let init_id = child
                    .identity
                    .lock()
                    .await
                    .identity
                    .as_ref()
                    .map(|identity| identity.served_init.clone())
                    .ok_or_else(|| refuse_split("soundtrack init identity is missing"))?;
                soundtracks.push(VodSoundtrackIdentity {
                    source_index,
                    rendition_id: child.key.clone(),
                    init_id,
                    source_copy: audio.is_source_copy(),
                });
            }
            soundtracks.sort_unstable_by_key(|track| track.source_index);
            let issued = VodCopyLayout::SplitV1 {
                video: VodSplitVideoIdentity {
                    rendition_id: rendition.key.clone(),
                    index_key: rendition.recipe.cluster_cache_key.clone(),
                },
                soundtracks,
            };
            if !issued.valid() {
                return Err(refuse_split(
                    "split soundtrack identities exceed the durable recipe contract",
                ));
            }
            Some(issued)
        } else if current_split || matches!(req.vod_copy_layout, Some(VodCopyLayout::Muxed)) {
            Some(VodCopyLayout::Muxed)
        } else {
            req.vod_copy_layout
                .as_ref()
                .filter(|layout| layout.encoded())
                .cloned()
        };
        if matches!(req.vod_copy_layout, Some(VodCopyLayout::SplitV1 { .. }))
            && req.vod_copy_layout != vod_copy_layout
        {
            return Err(refuse_split(
                "split recovery could not reproduce the issued soundtrack identities",
            ));
        }
        // The sorted build gates still pin the exact cached rendition here.
        // Same-key substitution cannot spend another recipe's prepared credit.
        let processed_reuse_scope = prepared
            .root_admission
            .as_ref()
            .and_then(|root| root.reuse_scope);
        let attachment_owner = fences
            .release_fence
            .as_ref()
            .and_then(|fence| fence.attachment_owner);
        let mut reused_parent = None;
        let root_admission = prepared
            .root_admission
            .take()
            .map(|prepared| {
                if !rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .is_some_and(|encoding| Arc::ptr_eq(encoding, &prepared.encoding))
                {
                    return Err(crate::transcode::vod_refusal_error(
                        "vod_preparation_changed",
                        "the admitted executable changed before attachment",
                    ));
                }
                if prepared.reused_parent.is_some()
                    && !rendition
                        .retained_admission
                        .current()
                        .is_some_and(|current| current.same_reservation(&prepared.permit))
                {
                    return Err(crate::transcode::vod_refusal_error(
                        "vod_preparation_changed",
                        "the captured processing reservation changed",
                    ));
                }
                reused_parent = prepared.reused_parent;
                Ok(rendition.retained_admission.bind(prepared.permit))
            })
            .transpose()?;

        let start_entry = entry_containing(&rendition.plan, req.start_seconds);
        let retained_output = if rendition.ephemeral_processing {
            None
        } else {
            self.capture_retained_output(
                prepared.retained_capture,
                &rendition,
                &incoming_logical,
                req,
                file,
                // Neither family serves one complete muxed output.
                continuous || split,
            )
            .await?
        };
        let marker_destinations = stored_marker_destinations(
            self.shared.store.as_ref(),
            file,
            &rendition.plan,
            rendition.seconds_per_segment,
        )
        .await;
        if reused_parent.is_some() {
            let encoding = rendition
                .recipe
                .encoding
                .as_ref()
                .ok_or("processed executable missing")?;
            if !encoding
                .engine
                .is_current_with_executable(&encoding.executable)
                .await
            {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_preparation_changed",
                    "processed executable changed during attachment",
                ));
            }
        }
        let _release_transition = if let Some(release_fence) = fences.release_fence.as_ref() {
            let guard = Arc::clone(&release_fence.transition).lock_owned().await;
            if release_fence.released.load(Acquire) {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_session_released",
                    "the VOD session was released before attachment",
                ));
            }
            Some(guard)
        } else {
            None
        };
        let lifecycle = self.shared.session_lifecycle(&session_id);
        let lifecycle_guard = Arc::clone(&lifecycle).lock_owned().await;
        let duration_ms = plan_duration_ms(&rendition.plan);
        if retained_output.as_ref().is_some_and(|artifact| {
            self.shared
                .retained_artifacts
                .acquire_expected_for_request(&artifact.facts(), &rendition, &incoming_logical)
                .is_none()
        }) {
            return Err(crate::transcode::vod_refusal_error(
                "retained_artifact_unavailable",
                "the exact artifact changed before attachment",
            ));
        }
        let mut replacement = Session {
            children: Vec::new(),
            requested_audio_index: req.audio_index,
            vod_copy_layout: vod_copy_layout.clone(),
            encoded_projection: None,
            root_admission,
            processed_reuse_scope,
            processed_reuse_seed: processed_reuse_scope
                .and_then(|_| ProcessedReuseSeed::from_request(req)),
            preferred_start_ms: super::vod_serve_delivery::preferred_playlist_start_ms(
                req.start_seconds,
                duration_ms,
            ),
            passive_grant: passive_grant.clone(),
            retained_output,
            rendition: Some(Arc::clone(&rendition)),
            rendition_key: rendition.key.clone(),
            file: Arc::new(rendition.recipe.file.clone()),
            playback_id: req.playback_id.clone(),
            user_name: attribution.user_name.to_owned(),
            item_title: attribution.item_title.to_owned(),
            started_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
                .unwrap_or(0),
            target_height: rendition
                .recipe
                .encoding
                .as_ref()
                .map_or(file.height.unwrap_or(0), |encoding| {
                    encoding.options.target_height
                }),
            kind: rendition
                .recipe
                .encoding
                .as_ref()
                .map_or(req.kind, |encoding| SessionKind::Transcode {
                    height: encoding.options.target_height,
                }),
            supersession_user: attribution.supersession_user.to_owned(),
            block_budget: settings.block_budget,
            lifecycle: Arc::clone(&lifecycle),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(Instant::now()),
            // The same decision as `kind` above: an encoded rendition is a
            // transcode whatever the request asked for.
            delivery: Arc::new(crate::meter::Meter::for_method(
                if rendition.recipe.encoding.is_some()
                    || matches!(req.kind, SessionKind::Transcode { .. })
                {
                    "transcode"
                } else {
                    "remux"
                },
            )),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations,
            control_observed_at: None,
            last_control_snapshot: None,
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            terminal_cleanup: None,
            tombstone: None,
        };

        // Acquire every async lock before changing either the reader graph or
        // the registry. Cancellation while resurrecting is therefore a clean
        // no-op; after the final lock is acquired the attachment replacement
        // is one synchronous transaction with no partial externally visible
        // state.
        let mut sessions = self.shared.sessions.lock().await;
        if sessions
            .get(&session_id)
            .is_some_and(|session| session.tombstone.is_some())
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_session_ended",
                "the VOD session already has a terminal tombstone",
            ));
        }
        let previous_rendition = sessions
            .get(&session_id)
            .and_then(|session| session.rendition.as_ref().map(Arc::clone));
        let mut previous_readers = match previous_rendition.as_ref() {
            Some(previous) if !Arc::ptr_eq(previous, &rendition) => {
                Some(previous.readers.lock().await)
            }
            _ => None,
        };
        // Set only where this attachment actually moves the viewer off another
        // rendition. Stopping the flight has to happen after the guards below
        // are dropped — settlement waits on a real ffmpeg, and holding a
        // rendition-wide lock across that would let one viewer's recipe change
        // stall every other reader of the same rendition — so what crosses the
        // drop is the flight's identity, not the decision to stop it.
        let mut obsolete_window_flight: Option<u64> = None;
        let mut audio_readers = match audio_rendition.as_ref() {
            Some(audio)
                if !previous_rendition
                    .as_ref()
                    .is_some_and(|previous| Arc::ptr_eq(previous, audio)) =>
            {
                Some(audio.readers.lock().await)
            }
            _ => None,
        };
        let mut companion_readers = match companion_rendition.as_ref() {
            Some(companion)
                if !previous_rendition
                    .as_ref()
                    .is_some_and(|previous| Arc::ptr_eq(previous, companion)) =>
            {
                Some(companion.readers.lock().await)
            }
            _ => None,
        };
        // Every split soundtrack's readers, in key order like the build gates.
        let mut split_order = split_renditions.iter().collect::<Vec<_>>();
        split_order.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        let mut split_readers = Vec::with_capacity(split_order.len());
        for audio in split_order {
            if !previous_rendition
                .as_ref()
                .is_some_and(|previous| Arc::ptr_eq(previous, audio))
            {
                split_readers.push((Arc::clone(audio), audio.readers.lock().await));
            }
        }
        let mut replacement_readers = rendition.readers.lock().await;
        let _serving_transition = if let Some(admission) = fences.serving_admission.as_ref() {
            Some(admission.commit_guard_before().await.ok_or_else(|| {
                crate::transcode::serving_fence_error(crate::serving_fence::SERVING_FENCED_MESSAGE)
            })?)
        } else {
            None
        };
        if passive_grant.as_ref().is_some_and(|grant| !grant.live()) {
            return Err(crate::transcode::vod_refusal_error(
                "vod_passive_route_expired",
                "passive route expired during preparation",
            ));
        }
        if let Some(reuse) = reused_parent.as_ref() {
            let valid = sessions.get(&reuse.session_id).is_some_and(|previous| {
                replacement
                    .root_admission
                    .as_ref()
                    .is_some_and(|permit| reuse.matches(previous, permit))
            });
            if !valid {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_preparation_changed",
                    "the exact processing predecessor ended or changed",
                ));
            }
        }
        if current_split
            && split
            && private_media.iter().any(|child| {
                child.rendition.closed.load(Acquire)
                    || child.rendition.failure().is_some()
                    || self.source_changed(&child.rendition)
            })
        {
            return Err(refuse_split(
                "split media changed before session attachment",
            ));
        }
        if let Some(previous_readers) = previous_readers.as_mut() {
            previous_readers.remove(&session_id);
            if previous_readers.is_empty() {
                if let Some(previous) = previous_rendition.as_ref() {
                    *previous.dormant_since.lock().expect("dormant lock") = Some(Instant::now());
                }
            }
            // Reattachment removes the reader here rather than through
            // `detach_reader`, so it needs the same wait retirement: this
            // viewer has moved to another rendition, and any request still
            // parked on the one they left has no reader to be ranked against.
            // `playback_demands` would mark it foreground on exactly that
            // absence and keep the old rendition producing for somebody who
            // is no longer watching it.
            if let Some(previous) = previous_rendition.as_ref() {
                self.shared.pool.retire_session(&previous.key, &session_id);
            }
            // The third thing `detach_reader` does, which this path was
            // missing, and which it cannot do the same way. A subtitle window
            // is keyed by session id alone, so the flight this viewer left
            // behind is a live ffmpeg extracting a span for the recipe they
            // just moved off — worth stopping, and `detach_reader`'s comment
            // claims every ending converges here to stop it.
            //
            // It cannot call `release_session_window`, because releasing also
            // fences the id for half a minute and this id belongs to a viewer
            // who is still watching: the fence would refuse the first window
            // of the attachment replacing it and turn a recipe change into
            // half a minute without subtitles. It names the exact flight
            // instead, read here under the same guard that decides it is
            // obsolete, so a successor claiming the session between this read
            // and the stop is left alone.
            obsolete_window_flight = crate::subtitles::session_window_flight(&session_id);
        }
        rendition.revoke_preparation();
        let default_soundtrack = req
            .audio_index
            .filter(|selected| {
                split_renditions
                    .iter()
                    .any(|audio| audio.recipe.audio_index == Some(*selected))
            })
            .or_else(|| {
                split_renditions
                    .iter()
                    .filter_map(|audio| audio.recipe.audio_index)
                    .min()
            });
        for child in &private_media {
            let entry = media_entry_containing_ms(
                &child.rendition.plan,
                (req.start_seconds.max(0.0) * 1000.0) as i64,
            );
            if Arc::ptr_eq(&child.rendition, &rendition) {
                replacement_readers.insert(child.reader_id.clone(), {
                    let mut reader = Reader::with_priority(
                        entry,
                        if child.companion_bootstrap {
                            crate::admission::Priority::Speculative
                        } else {
                            admission_priority
                        },
                    );
                    reader.nonpreemptive_trial = nonpreemptive_trial;
                    reader.companion_bootstrap = child.companion_bootstrap;
                    reader.authority_only = child.companion_bootstrap;
                    reader
                });
            } else {
                let split_reader = split_readers
                    .iter_mut()
                    .find(|(audio, _)| Arc::ptr_eq(audio, &child.rendition))
                    .map(|(_, readers)| readers);
                let readers = if let Some(readers) = split_reader {
                    Some(readers)
                } else if companion_rendition
                    .as_ref()
                    .is_some_and(|companion| Arc::ptr_eq(companion, &child.rendition))
                {
                    companion_readers.as_mut().or(previous_readers.as_mut())
                } else if audio_rendition
                    .as_ref()
                    .is_some_and(|audio| Arc::ptr_eq(audio, &child.rendition))
                {
                    audio_readers.as_mut().or(previous_readers.as_mut())
                } else {
                    previous_readers.as_mut()
                }
                .expect("private media reader guard");
                readers.insert(child.reader_id.clone(), {
                    let mut reader = Reader::with_priority(
                        entry,
                        if child.companion_bootstrap {
                            crate::admission::Priority::Speculative
                        } else {
                            admission_priority
                        },
                    );
                    reader.nonpreemptive_trial = nonpreemptive_trial;
                    reader.companion_bootstrap = child.companion_bootstrap;
                    reader.authority_only = child.companion_bootstrap;
                    reader.on_demand_only = current_split
                        && split
                        && child.rendition.recipe.audio_index != default_soundtrack;
                    reader
                });
                *child.rendition.dormant_since.lock().expect("dormant lock") = None;
            }
        }
        replacement.children = std::mem::take(&mut private_media);
        let mut authority = replacement.attachment_reader(start_entry);
        authority.admission_priority = admission_priority;
        authority.nonpreemptive_trial = nonpreemptive_trial;
        replacement_readers.insert(session_id.clone(), authority);
        *rendition.dormant_since.lock().expect("dormant lock") = None;
        // A live entry with this id is replaced rather than refused, and the
        // replacement carries a fresh `ControlState` — so a staged M6
        // successor belonging to the outgoing attachment would simply vanish
        // while its durable row lived on. Abort it first, and note that the
        // replacement mints a new `incarnation`: a gate held for the outgoing
        // attachment is pinned to the old one and refuses everything from
        // here, rather than taking the newcomer's slot.
        if let Some(outgoing) = sessions.get(&session_id) {
            outgoing.abort_staged_preparation();
        }
        let outgoing_children = sessions
            .get_mut(&session_id)
            .map(|session| std::mem::take(&mut session.children))
            .unwrap_or_default();
        if let Some(sink) = attachment_owner {
            *sink.lock().expect("first preparation owner") = Some(replacement.response_owner());
        }
        let incarnation = Arc::clone(&replacement.incarnation);
        sessions.insert(session_id.clone(), replacement);
        {
            let mut observation = self
                .shared
                .preparation_attachment
                .lock()
                .expect("attachment observation");
            *observation = observation.saturating_add(1);
        }
        // Both reader graphs are committed, so the rendition-wide guards have
        // no further work. They used to live to the end of the function, which
        // was free while nothing here awaited; the window stop below does, and
        // settlement waits on a real ffmpeg. Holding either guard across that
        // would let one viewer's recipe change stall every other reader of the
        // rendition they left or the one they joined.
        drop(replacement_readers);
        drop(split_readers);
        drop(audio_readers);
        drop(companion_readers);
        drop(previous_readers);
        drop(_serving_transition);
        drop(sessions);
        let cleanup_id = session_id.clone();
        let shared = Arc::clone(&self.shared);
        let file_id = file.id;
        let file_height = file.height.unwrap_or(0);
        let kind = req.kind;
        // Wake the committed reader graph before any asynchronous cleanup.
        // Cancellation cannot strand an attached parent without a driver kick.
        rendition.kick();
        if let Some(audio) = audio_rendition.as_ref() {
            audio.kick();
        }
        if let Some(companion) = companion_rendition.as_ref() {
            companion.kick();
        }
        for audio in &split_renditions {
            audio.kick();
        }
        if outgoing_children.is_empty() && obsolete_window_flight.is_none() {
            self.emit_lifecycle(
                &cleanup_id,
                file_id,
                file_height,
                kind,
                "session_start",
                None,
            );
            drop(lifecycle_guard);
        } else {
            let cleanup = spawn_cancellation_independent(async move {
                let _lifecycle = lifecycle_guard;
                // Child identities belong to the outgoing incarnation. Retiring
                // them cannot fence parent captions or remove a new private reader.
                for child in outgoing_children {
                    child.detach(&shared.pool).await;
                }
                if let Some(flight) = obsolete_window_flight {
                    crate::subtitles::abandon_session_window(&cleanup_id, flight).await;
                }
                VodServe { shared }.emit_lifecycle(
                    &cleanup_id,
                    file_id,
                    file_height,
                    kind,
                    "session_start",
                    None,
                );
            });
            let _ = cleanup.await;
        }
        // The reader graph and registry are now one committed attachment.
        // Release does not wait for producer wakeup, tracing or lifecycle
        // event publication, and can tombstone this exact incarnation before
        // the caller attempts to acquire a response owner.
        drop(_release_transition);
        // Reader graph and registry now own the exact handle. Releasing the
        // per-key build gate before this point would let a dormant purge
        // remove it in the lookup/attach gap.
        drop(build_guards);
        tracing::info!(
            target: "plurxd::vodserve",
            session = %session_log_id(&session_id),
            rendition = %rendition.key,
            file = file.id,
            "vod session attached (start entry {start_entry})"
        );
        Ok(VodStart {
            incarnation,
            session_id,
            duration_ms,
            split,
            vod_copy_layout,
        })
    }
}

pub(super) struct PreparedVodRendition {
    pub(super) attachment: RenditionAttachment,
    start_entry: u32,
    marker_destinations: Vec<MarkerDestination>,
}

/// Private build result. Physical admission and fresh first activation still
/// precede any viewer attachment or driver demand. No wire constructor.
#[allow(dead_code)] // The owned Source actor is the only planned consumer.
pub(crate) struct PreparedSourceVodRendition {
    prepared: PreparedVodRendition,
    root_admission: Option<crate::vodencode::EncodePermit>,
    processed_reuse_scope: Option<[u8; 32]>,
    request: SessionRequest,
    file: MediaFile,
    settings: VodSettings,
    assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
}

/// A pending Source VOD rendition and its real physical reservation.
/// Dropping this before attachment returns only that reservation; it never
/// retires the immutable database assignment or certifies a spawned child.
#[allow(dead_code)] // The private Source actor consumes this first-start handoff.
pub(crate) struct AdmittedSourceVodRendition {
    pending: PreparedSourceVodRendition,
    permit: crate::vodencode::EncodePermit,
}

/// Actual admitted rendition facts before the actor's blocked activation.
/// This observation is neither producer readiness nor publication authority.
pub(crate) struct SourcePendingStartInfo {
    info: crate::transcode::StartInfo,
}
impl SourcePendingStartInfo {
    pub(crate) fn start_info(&self) -> &crate::transcode::StartInfo {
        &self.info
    }
}

pub(crate) struct ReservedSourceVodRendition {
    pending: Option<PreparedSourceVodRendition>,
    permit: Option<crate::vodencode::EncodePermit>,
    owner: Arc<source_lifetime::SourceRenditionOwner>,
    rendition: Arc<Rendition>,
    assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    session_id: Option<String>,
}

pub(crate) struct SourceCopyReadiness {
    assignment: plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    _registration: crate::prodrun::ProducerRegistration,
    _init_identity: String,
    _source: crate::fragment_index_cluster::SourceFence,
}
#[allow(dead_code)] // Consumed by the private owned Source actor, pending HTTP integration.
impl SourceCopyReadiness {
    pub(crate) fn matches(
        &self,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    ) -> bool {
        self.assignment.same_identity(assignment) && self._source.unchanged_in_place()
    }
}

#[allow(dead_code)] // Consumed by the private owned Source actor, pending HTTP integration.
impl ReservedSourceVodRendition {
    pub(crate) fn start_info(&self, session_id: &str) -> Result<SourcePendingStartInfo, String> {
        let uuid = uuid::Uuid::parse_str(session_id)
            .map_err(|_| "invalid actual Source session UUID".to_owned())?;
        if uuid.get_version() != Some(uuid::Version::Random) || uuid.to_string() != session_id {
            return Err("invalid actual Source session UUID".into());
        }
        let pending = self
            .pending
            .as_ref()
            .ok_or_else(|| "Source attachment has already committed".to_owned())?;
        Ok(SourcePendingStartInfo {
            info: crate::transcode::StartInfo {
                hdr10plus_carried: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .is_some_and(|encoding| encoding.hdr10plus.is_some()),
                hdr10plus_generated: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .is_some_and(|encoding| encoding.hdr10plus_generated.is_some()),
                vod_copy_layout: None,
                rolling_hls_layout: None,
                processed_dv_profile: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .filter(|encoding| encoding.preserves_processed_dv())
                    .map(|_| 8),
                processed_fel: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .and_then(|encoding| encoding.processed_fel()),
                degraded_processing: None,
                session_id: session_id.into(),
                // A split copy's entry point is its family master: the
                // video-only index alone would play without any soundtrack.
                playlist_url: if self.rendition.recipe.audio_excluded || pending.request.split_audio
                {
                    format!("/api/v1/hls/{session_id}/master.m3u8")
                } else {
                    format!("/api/v1/hls/{session_id}/index.m3u8")
                },
                duration_ms: Some(plan_duration_ms(&self.rendition.plan)),
                start_seconds: 0.0,
                media_origin_seconds: 0.0,
                target_height: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .map_or(self.rendition.recipe.file.height.unwrap_or(0), |encoding| {
                        encoding.options.target_height
                    }),
                kind: pending.request.kind,
                encoder: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .map_or("vod", |encoding| encoding.plan.encoder().label()),
                grade: self
                    .rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .map_or(plurx_core::transcode::OutputGrade::Sdr, |encoding| {
                        encoding.delivered_output_grade()
                    }),
                vod: true,
                retained_output: None,
                audio_delivery: self.rendition.recipe.audio_delivery.clone(),
                control_lease_timeout_ms: crate::playback_control::VOD_LEASE_TIMEOUT_MS,
            },
        })
    }

    /// Wait for the registered producer's init, on the rendition's own signals.
    ///
    /// The init demand is registered the way an init GET registers it, so
    /// the driver has been kicked once and the materialize clock bounds the
    /// wait. Init landing, a recorded failure and that clock's expiry all wake
    /// `init_notify`; a producer registration wakes the owner when its
    /// dispatch settles. Both are armed before the checks, so a wake between
    /// a check and the wait is not lost. Every wake re-checks the physical
    /// fence; the init is re-read only when it may have changed, which is an
    /// identity this wait has not yet compared or a fresh init landing.
    pub(crate) async fn wait_ready(
        &self,
        serve: &VodServe,
        deadline: Instant,
    ) -> Result<SourceCopyReadiness, String> {
        let demand = serve
            .shared
            .arm_materialize_watchdog(&self.rendition, INIT_DEMAND_INDEX);
        self.rendition.kick();
        let mut compared: Option<String> = None;
        loop {
            let landed = self.rendition.init_notify.notified();
            tokio::pin!(landed);
            landed.as_mut().enable();
            let registered = self.owner.dispatch_settled();
            tokio::pin!(registered);
            registered.as_mut().enable();
            if Instant::now() >= deadline {
                return Err("Source materialization timed out".into());
            }
            if let Some(cause) = self.rendition.failure_cause() {
                return Err(cause);
            }
            if self.rendition.source.as_ref().missing_or_changed().await {
                return Err("Source physical identity changed before readiness".into());
            }
            if let Some(verdict) = demand.expired_verdict().await {
                return Err(verdict.message().to_owned());
            }
            if let Some(registration) = self.owner.registered_readiness() {
                let identity = self
                    .rendition
                    .identity
                    .lock()
                    .await
                    .identity
                    .as_ref()
                    .map(|identity| identity.served_init.clone())
                    .filter(|identity| compared.as_ref() != Some(identity));
                if let Some(identity) = identity {
                    if self.init_matches(&identity).await {
                        let held = self
                            .rendition
                            .source
                            .as_ref()
                            .ok_or_else(|| "Source physical fence is absent".to_owned())?;
                        let source = crate::fragment_index_cluster::open_source_playback_fence(
                            &self.rendition.recipe.file,
                            Some(held.object_version()),
                        )
                        .await?;
                        return Ok(SourceCopyReadiness {
                            assignment: self.assignment.clone(),
                            _registration: registration,
                            _init_identity: identity,
                            _source: source,
                        });
                    }
                    compared = Some(identity);
                }
            }
            let woke = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async {
                tokio::select! {
                    () = &mut landed => true,
                    () = &mut registered => false,
                }
            })
            .await;
            match woke {
                Err(_) => return Err("Source materialization timed out".into()),
                // New init bytes may carry an identity already compared.
                Ok(true) => compared = None,
                Ok(false) => {}
            }
        }
    }

    /// Whether the rendition's `init.mp4` on disk is exactly `identity`.
    async fn init_matches(&self, identity: &str) -> bool {
        let path = self.rendition.dir.path().join(INIT_NAME);
        match tokio::fs::metadata(&path).await {
            Ok(metadata)
                if metadata.is_file()
                    && metadata.len() > 0
                    && metadata.len() <= HEAD_REGENERATION_MAX_BYTES as u64 =>
            {
                tokio::fs::read(&path)
                    .await
                    .is_ok_and(|bytes| hex::encode(Sha256::digest(&bytes)) == identity)
            }
            _ => false,
        }
    }

    /// Resolves with the cause once this rendition records a failure.
    ///
    /// `record_failure` publishes the cause and then wakes `init_notify`; init
    /// landing and init-demand expiry wake it too, so each wake re-checks.
    pub(crate) async fn failed(&self) -> String {
        loop {
            let notified = self.rendition.init_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(cause) = self.rendition.failure_cause() {
                return cause;
            }
            notified.await;
        }
    }

    pub(crate) async fn retire(
        &mut self,
        serve: &VodServe,
    ) -> Result<source_lifetime::SourceProducerAssociationsSettled, String> {
        if let Some(session_id) = self.session_id.as_deref() {
            serve.end(session_id, Terminal::Replaced).await;
        }
        self.owner.begin_detach();
        self.owner.wait_dispatches().await;
        if let Some(registration) = self.rendition.source_owners.terminal_registration() {
            self.rendition
                .slot
                .request_registered_retirement(&registration)
                .await
                .map_err(|_| "Source producer retirement is unresolved".to_owned())?;
        }
        Ok(self.owner.detach_and_wait().await)
    }
}

#[cfg(test)]
impl AdmittedSourceVodRendition {
    pub(crate) async fn assert_no_demand_or_child(&self) {
        let rendition = &self.pending.prepared.attachment.rendition;
        assert!(rendition.readers.lock().await.is_empty());
        assert_eq!(rendition.last_child_pid.load(Relaxed), 0);
        assert!(matches!(
            rendition.slot.belief().await,
            Producer::Absent { .. }
        ));
    }
}

impl VodServe {
    #[allow(dead_code)] // The private owned Source actor is the sole consumer.
    pub(crate) fn reserve_source_vod(
        &self,
        admitted: AdmittedSourceVodRendition,
    ) -> Result<ReservedSourceVodRendition, String> {
        let rendition = Arc::clone(&admitted.pending.prepared.attachment.rendition);
        let assignment = admitted.pending.assignment.clone();
        let owner = rendition
            .source_owners
            .attach(&assignment)
            .map_err(str::to_owned)?;
        Ok(ReservedSourceVodRendition {
            pending: Some(admitted.pending),
            permit: Some(admitted.permit),
            owner,
            rendition,
            assignment,
            session_id: None,
        })
    }

    #[allow(dead_code)] // The private owned Source actor is the sole consumer.
    pub(crate) async fn commit_source_vod(
        &self,
        reserved: &mut ReservedSourceVodRendition,
        session_id: &str,
        producer_gate: &Arc<crate::transcode::source_actor::SourceProducerAuthority>,
        admissions: &crate::admission::Admissions,
    ) -> Result<VodStart, String> {
        let permit = reserved
            .permit
            .take()
            .ok_or_else(|| "Source physical reservation has already transferred".to_owned())?;
        if let Err(permit) = reserved.rendition.source_owners.arm_initial_permit(
            &reserved.owner,
            permit,
            admissions,
            producer_gate,
        ) {
            reserved.permit = Some(permit);
            return Err("Source first-start reservation is busy".into());
        }
        let pending = reserved
            .pending
            .take()
            .ok_or_else(|| "Source attachment has already committed".to_owned())?;
        reserved.session_id = Some(session_id.into());
        let principal_scope = crate::transcode::principal_supersession_scope(
            pending.assignment.binding().principal(),
        );
        Box::pin(self.commit_source_rendition(
            &pending.request,
            &pending.file,
            &pending.settings,
            VodAttribution {
                user_name: "Shared viewer",
                item_title: "Shared playback",
                supersession_user: &principal_scope,
            },
            session_id.into(),
            VodCreateFences {
                release_fence: None,
                serving_admission: None,
                viewer: Some(crate::state::PlaybackViewerDemand {
                    principal: pending.assignment.binding().principal().clone(),
                    playback_id: pending.request.playback_id.clone(),
                }),
            },
            pending.prepared,
            pending.root_admission,
            pending.processed_reuse_scope,
        ))
        .await
    }

    pub(crate) async fn settle_source_vod_split(
        &self,
        start: VodStart,
        deadline: Instant,
    ) -> Result<(), String> {
        let fences = VodCreateFences {
            release_fence: None,
            serving_admission: None,
            viewer: None,
        };
        Box::pin(self.settle_encoded_split(
            &VodCopyLayout::PendingEncodedV1,
            start,
            deadline,
            &fences,
            true,
        ))
        .await
        .map(|_| ())
    }

    /// No codec/FFprobe/burn work is hidden in this copy-only preparation.
    /// The real reservation is held before first durable blocked activation.
    #[allow(dead_code)] // Source actor integration is deliberately incremental.
    #[allow(clippy::too_many_arguments)] // same admitted Source inputs as the VOD preparation API
    pub(crate) async fn prepare_admitted_source_copy(
        &self,
        source: &crate::http::hls::PreparedSourcePlayback,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        settings: &VodSettings,
        admissions: &crate::admission::Admissions,
        store: &dyn plurx_core::store::Store,
        deadline: Instant,
        have_dovi: bool,
    ) -> Result<AdmittedSourceVodRendition, String> {
        Box::pin(self.prepare_admitted_source_vod(
            source, assignment, settings, admissions, store, deadline, None, have_dovi,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_admitted_source_vod(
        &self,
        source: &crate::http::hls::PreparedSourcePlayback,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        settings: &VodSettings,
        admissions: &crate::admission::Admissions,
        store: &dyn plurx_core::store::Store,
        deadline: Instant,
        encoding: Option<Arc<crate::vodencode::Encoding>>,
        have_dovi: bool,
    ) -> Result<AdmittedSourceVodRendition, String> {
        self.prepare_admitted_source_vod_with_processed_root(
            source, assignment, settings, admissions, store, deadline, encoding, have_dovi, None,
        )
        .await
    }

    /// A processed trial already owns physical capacity. Its exact reservation
    /// is transferred to this Source rendition without queueing for a second.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prepare_admitted_source_vod_with_processed_root(
        &self,
        source: &crate::http::hls::PreparedSourcePlayback,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        settings: &VodSettings,
        admissions: &crate::admission::Admissions,
        store: &dyn plurx_core::store::Store,
        deadline: Instant,
        encoding: Option<Arc<crate::vodencode::Encoding>>,
        have_dovi: bool,
        processed_root: Option<PreparedRootAdmission>,
    ) -> Result<AdmittedSourceVodRendition, String> {
        // A burn is always encoded; its sidecar is owned by the encoding the
        // Source preparation built, never looked up here.
        if !source.matches_assignment(assignment)
            || (encoding.is_some()
                != crate::transcode::source_actor::source_recipe_is_encoded(source.request()))
            || encoding.as_ref().is_some_and(|encoding| {
                source.request().subtitle_burn.is_some() != encoding.subtitle.is_some()
            })
        {
            return Err("Source VOD preparation requires its exact recipe assignment".into());
        }
        if processed_root.as_ref().is_some_and(|root| {
            !encoding
                .as_ref()
                .is_some_and(|encoding| Arc::ptr_eq(encoding, &root.encoding))
                || root.reuse_scope.is_none()
                || (root.reused_parent.is_some() == root.instance_nonce.is_some())
                || (root.reused_parent.is_none() && root.instance_allowance.is_none())
        }) {
            return Err("Source processed root differs from its admitted recipe".into());
        }
        // One live wait, bounded by the start deadline and the foreground
        // queue wait together. Either way the waiter stays registered across
        // attempts: the copy wait holds its own guard, and an encoding keeps
        // the waiter `try_permit` registered until it is granted.
        let admission_deadline = deadline.min(Instant::now() + crate::admission::QUEUE_WAIT);
        let admission = if let Some(root) = processed_root.as_ref() {
            Ok(crate::vodencode::SourceCopyPermitRead::Admitted(
                root.permit.clone(),
            ))
        } else {
            tokio::time::timeout_at(tokio::time::Instant::from_std(admission_deadline), async {
                let Some(encoding) = &encoding else {
                    return crate::vodencode::EncodePermit::admit_source_copy(
                        admissions,
                        store,
                        admission_deadline,
                    )
                    .await;
                };
                loop {
                    if let Some(permit) = encoding.try_permit().await {
                        return crate::vodencode::SourceCopyPermitRead::Admitted(permit);
                    }
                    let now = Instant::now();
                    if now >= admission_deadline {
                        return crate::vodencode::SourceCopyPermitRead::Capacity;
                    }
                    tokio::time::sleep(
                        crate::transcode::ADMISSION_POLL.min(admission_deadline - now),
                    )
                    .await;
                }
            })
            .await
        };
        let permit = match admission {
            Ok(crate::vodencode::SourceCopyPermitRead::Admitted(permit)) => permit,
            Ok(crate::vodencode::SourceCopyPermitRead::Unavailable) => {
                return Err("Source physical admission policy is unavailable".into());
            }
            Ok(crate::vodencode::SourceCopyPermitRead::Capacity) => {
                return Err("Source physical VOD capacity is unavailable".into());
            }
            Err(_) => return Err("Source physical VOD admission timed out".into()),
        };
        let pending = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            Box::pin(self.prepare_source_vod_rendition_with_processed_root(
                source,
                assignment,
                settings,
                encoding,
                have_dovi,
                processed_root,
            )),
        )
        .await
        .map_err(|_| "Source VOD preparation timed out".to_owned())??;
        Ok(AdmittedSourceVodRendition { pending, permit })
    }

    /// Prepare only current opaque Source planning input; no Source viewer is
    /// attached here. Ordinary Shared creation continues to refuse.
    #[allow(dead_code)] // Consumed by the finite owned Source actor stage.
    pub(crate) async fn prepare_source_vod_rendition(
        &self,
        source: &crate::http::hls::PreparedSourcePlayback,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        settings: &VodSettings,
        encoding: Option<Arc<crate::vodencode::Encoding>>,
        have_dovi: bool,
    ) -> Result<PreparedSourceVodRendition, String> {
        self.prepare_source_vod_rendition_with_processed_root(
            source, assignment, settings, encoding, have_dovi, None,
        )
        .await
    }

    async fn prepare_source_vod_rendition_with_processed_root(
        &self,
        source: &crate::http::hls::PreparedSourcePlayback,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
        settings: &VodSettings,
        encoding: Option<Arc<crate::vodencode::Encoding>>,
        have_dovi: bool,
        root_admission: Option<PreparedRootAdmission>,
    ) -> Result<PreparedSourceVodRendition, String> {
        if !source.matches_assignment(assignment) {
            return Err("Source prepared request differs from its immutable assignment".to_owned());
        }
        let mut file = source.file().clone();
        file.audio_offset_ms = if file.audio_streams.is_empty() {
            0
        } else {
            source.request().audio_offset_ms.clamp(-15_000, 15_000)
        };
        let fences = VodCreateFences {
            release_fence: None,
            serving_admission: None,
            viewer: None,
        };
        let processed_reuse_scope = root_admission.as_ref().and_then(|root| root.reuse_scope);
        let root_permit = root_admission.as_ref().map(|root| root.permit.clone());
        let prepared = Box::pin(self.prepare_source_rendition(
            VodRecipeRequest {
                root_admission,
                request: source.request(),
                encoding,
                ..source.request().into()
            },
            &file,
            settings,
            &fences,
            Some(assignment.binding()),
            have_dovi,
        ))
        .await?;
        Ok(PreparedSourceVodRendition {
            prepared,
            root_admission: root_permit,
            processed_reuse_scope,
            request: source.request().clone(),
            file,
            settings: settings.clone(),
            assignment: assignment.clone(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn commit_source_rendition(
        &self,
        req: &SessionRequest,
        file: &MediaFile,
        settings: &VodSettings,
        attribution: VodAttribution<'_>,
        session_id: String,
        fences: VodCreateFences<'_>,
        prepared: PreparedVodRendition,
        prepared_root_admission: Option<crate::vodencode::EncodePermit>,
        processed_reuse_scope: Option<[u8; 32]>,
    ) -> Result<VodStart, String> {
        let PreparedVodRendition {
            attachment,
            start_entry,
            marker_destinations,
        } = prepared;
        let rendition = Arc::clone(&attachment.rendition);
        let _release_transition = if let Some(release_fence) = fences.release_fence {
            let guard = release_fence.transition.lock_owned().await;
            if release_fence.released.load(Acquire) {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_session_released",
                    "the VOD session was released before attachment",
                ));
            }
            Some(guard)
        } else {
            None
        };
        let lifecycle = self.shared.session_lifecycle(&session_id);
        let _lifecycle = lifecycle.lock().await;
        let duration_ms = plan_duration_ms(&rendition.plan);
        let root_admission = prepared_root_admission
            .map(|permit| {
                if !rendition.ephemeral_processing
                    || rendition.recipe.encoding.is_none()
                    || rendition
                        .retained_admission
                        .current()
                        .is_some_and(|current| !current.same_reservation(&permit))
                {
                    return Err(crate::transcode::vod_refusal_error(
                        "vod_preparation_changed",
                        "the admitted Source processing graph changed before attachment",
                    ));
                }
                Ok(rendition.retained_admission.bind(permit))
            })
            .transpose()?;
        let replacement = Session {
            children: Vec::new(),
            requested_audio_index: req.audio_index,
            vod_copy_layout: None,
            encoded_projection: None,
            root_admission,
            processed_reuse_scope,
            processed_reuse_seed: None,
            preferred_start_ms: super::vod_serve_delivery::preferred_playlist_start_ms(
                req.start_seconds,
                duration_ms,
            ),
            passive_grant: None,
            retained_output: None,
            rendition: Some(Arc::clone(&rendition)),
            rendition_key: rendition.key.clone(),
            file: Arc::new(rendition.recipe.file.clone()),
            playback_id: req.playback_id.clone(),
            user_name: attribution.user_name.to_owned(),
            item_title: attribution.item_title.to_owned(),
            started_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
                .unwrap_or(0),
            target_height: rendition
                .recipe
                .encoding
                .as_ref()
                .map_or(file.height.unwrap_or(0), |encoding| {
                    encoding.options.target_height
                }),
            kind: rendition
                .recipe
                .encoding
                .as_ref()
                .map_or(req.kind, |encoding| SessionKind::Transcode {
                    height: encoding.options.target_height,
                }),
            supersession_user: attribution.supersession_user.to_owned(),
            block_budget: settings.block_budget,
            lifecycle: Arc::clone(&lifecycle),
            incarnation: Arc::new(()),
            last_touch: StdMutex::new(Instant::now()),
            // The same decision as `kind` above: an encoded rendition is a
            // transcode whatever the request asked for.
            delivery: Arc::new(crate::meter::Meter::for_method(
                if rendition.recipe.encoding.is_some()
                    || matches!(req.kind, SessionKind::Transcode { .. })
                {
                    "transcode"
                } else {
                    "remux"
                },
            )),
            control: StdMutex::new(crate::playback_control::ControlState::default()),
            marker_destinations,
            control_observed_at: None,
            last_control_snapshot: None,
            control_end: None,
            control_end_snapshot: None,
            prepared_incarnation: None,
            terminal_cleanup: None,
            tombstone: None,
        };

        // Acquire every async lock before changing either the reader graph or
        // the registry. Cancellation while resurrecting is therefore a clean
        // no-op; after the final lock is acquired the attachment replacement
        // is one synchronous transaction with no partial externally visible
        // state.
        let mut sessions = self.shared.sessions.lock().await;
        if sessions
            .get(&session_id)
            .is_some_and(|session| session.tombstone.is_some())
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_session_ended",
                "the VOD session already has a terminal tombstone",
            ));
        }
        let previous_rendition = sessions
            .get(&session_id)
            .and_then(|session| session.rendition.as_ref().map(Arc::clone));
        let mut previous_readers = match previous_rendition.as_ref() {
            Some(previous) if !Arc::ptr_eq(previous, &rendition) => {
                Some(previous.readers.lock().await)
            }
            _ => None,
        };
        // Set only where this attachment actually moves the viewer off another
        // rendition. Stopping the flight has to happen after the guards below
        // are dropped — settlement waits on a real ffmpeg, and holding a
        // rendition-wide lock across that would let one viewer's recipe change
        // stall every other reader of the same rendition — so what crosses the
        // drop is the flight's identity, not the decision to stop it.
        let mut obsolete_window_flight: Option<u64> = None;
        let mut replacement_readers = rendition.readers.lock().await;
        let _serving_transition = if let Some(admission) = fences.serving_admission.as_ref() {
            Some(admission.commit_guard_before().await.ok_or_else(|| {
                crate::transcode::serving_fence_error(crate::serving_fence::SERVING_FENCED_MESSAGE)
            })?)
        } else {
            None
        };
        if let Some(previous_readers) = previous_readers.as_mut() {
            previous_readers.remove(&session_id);
            if previous_readers.is_empty() {
                if let Some(previous) = previous_rendition.as_ref() {
                    *previous.dormant_since.lock().expect("dormant lock") = Some(Instant::now());
                }
            }
            // Reattachment removes the reader here rather than through
            // `detach_reader`, so it needs the same wait retirement: this
            // viewer has moved to another rendition, and any request still
            // parked on the one they left has no reader to be ranked against.
            // `playback_demands` would mark it foreground on exactly that
            // absence and keep the old rendition producing for somebody who
            // is no longer watching it.
            if let Some(previous) = previous_rendition.as_ref() {
                self.shared.pool.retire_session(&previous.key, &session_id);
            }
            // The third thing `detach_reader` does, which this path was
            // missing, and which it cannot do the same way. A subtitle window
            // is keyed by session id alone, so the flight this viewer left
            // behind is a live ffmpeg extracting a span for the recipe they
            // just moved off — worth stopping, and `detach_reader`'s comment
            // claims every ending converges here to stop it.
            //
            // It cannot call `release_session_window`, because releasing also
            // fences the id for half a minute and this id belongs to a viewer
            // who is still watching: the fence would refuse the first window
            // of the attachment replacing it and turn a recipe change into
            // half a minute without subtitles. It names the exact flight
            // instead, read here under the same guard that decides it is
            // obsolete, so a successor claiming the session between this read
            // and the stop is left alone.
            obsolete_window_flight = crate::subtitles::session_window_flight(&session_id);
        }
        replacement_readers.insert(session_id.clone(), Reader::new(start_entry));
        *rendition.dormant_since.lock().expect("dormant lock") = None;
        // A live entry with this id is replaced rather than refused, and the
        // replacement carries a fresh `ControlState` — so a staged M6
        // successor belonging to the outgoing attachment would simply vanish
        // while its durable row lived on. Abort it first, and note that the
        // replacement mints a new `incarnation`: a gate held for the outgoing
        // attachment is pinned to the old one and refuses everything from
        // here, rather than taking the newcomer's slot.
        if let Some(outgoing) = sessions.get(&session_id) {
            outgoing.abort_staged_preparation();
        }
        let incarnation = Arc::clone(&replacement.incarnation);
        sessions.insert(session_id.clone(), replacement);
        // Both reader graphs are committed, so the rendition-wide guards have
        // no further work. They used to live to the end of the function, which
        // was free while nothing here awaited; the window stop below does, and
        // settlement waits on a real ffmpeg. Holding either guard across that
        // would let one viewer's recipe change stall every other reader of the
        // rendition they left or the one they joined.
        drop(replacement_readers);
        drop(previous_readers);
        drop(_serving_transition);
        drop(sessions);
        if let Some(flight) = obsolete_window_flight {
            crate::subtitles::abandon_session_window(&session_id, flight).await;
        }
        self.emit_lifecycle(
            &session_id,
            file.id,
            file.height.unwrap_or(0),
            req.kind,
            "session_start",
            None,
        );
        drop(_lifecycle);
        // The reader graph and registry are now one committed attachment.
        // Release does not wait for producer wakeup, tracing or lifecycle
        // event publication, and can tombstone this exact incarnation before
        // the caller attempts to acquire a response owner.
        drop(_release_transition);
        // Reader graph and registry now own the exact handle. Releasing the
        // per-key build gate before this point would let a dormant purge
        // remove it in the lookup/attach gap.
        drop(attachment);
        rendition.kick();
        tracing::info!(
            target: "plurxd::vodserve",
            session = %session_log_id(&session_id),
            rendition = %rendition.key,
            file = file.id,
            "vod session attached (start entry {start_entry})"
        );
        Ok(VodStart {
            incarnation,
            session_id,
            duration_ms,
            split: false,
            vod_copy_layout: None,
        })
    }

    pub(super) async fn prepare_source_rendition(
        &self,
        prepared: VodRecipeRequest<'_>,
        file: &MediaFile,
        settings: &VodSettings,
        fences: &VodCreateFences<'_>,
        source_binding: Option<&plurx_core::sharing_source_sessions::SourceBindingHandle>,
        // The node's boot-measured `dovi_rpu` (`TranscodeManager::dv_strippable`),
        // the same value local index analysis builds its identity from.
        have_dovi: bool,
    ) -> Result<PreparedVodRendition, String> {
        // The one funnel every create passes through: the plain entry point,
        // the cluster one that every shipped caller actually uses, and the
        // resurrection of a session from its durable route. Applying the
        // ceiling here rather than at construction is what lets an operator
        // change it without a restart — a cap set only in `WaitPool::new`
        // would be frozen at whatever the node booted with — and applying it
        // at `try_create` alone reached no production path at all.
        self.shared.pool.set_global_cap(settings.blocked_get_cap);
        let binding = source_binding
            .ok_or_else(|| "Source rendition requires exact typed binding".to_owned())?;
        let source_binding = Some(binding);
        let req = prepared.request;
        let (aac, preserve_dolby_vision, convert_dolby_vision) = match req.kind {
            SessionKind::Copy {
                aac,
                preserve_dolby_vision,
                convert_dolby_vision,
                ..
            } if prepared.encoding.is_none() => (aac, preserve_dolby_vision, convert_dolby_vision),
            _ if prepared.encoding.is_some() => (
                true,
                prepared
                    .encoding
                    .as_ref()
                    .is_some_and(|encoding| encoding.preserves_processed_dv()),
                false,
            ),
            _ => {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_recipe_unresolved",
                    "the encoded VOD request has no resolved encoder recipe",
                ))
            }
        };
        if req.subtitle_burn.is_some() && prepared.encoding.is_none() {
            return Err(crate::transcode::vod_refusal_error(
                "vod_recipe_unresolved",
                "a subtitle burn requires a resolved encoded VOD recipe",
            ));
        }
        // A NULL/unprobed duration cannot be described by a closed film-time
        // playlist. Refuse it honestly; the removed live presentation is not
        // a substitute.
        let Some(duration_ms) = file.duration_ms.filter(|ms| *ms > 0) else {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_unsupported",
                "the file has no probed duration, so no immutable plan can be built",
            ));
        };
        // An encoded rendition never carries the source's parameter sets, so
        // only a copy waits on the census.
        let probe_json = if prepared.encoding.is_some() && source_binding.is_some() {
            // Encoded identity comes from the verified held-probe recipe;
            // source parameter sets are unused by that identity.
            Ok(None)
        } else if prepared.encoding.is_none() && source_binding.is_none() {
            crate::hevc_census::probe_json_for_copy(self.shared.store.as_ref(), file).await
        } else {
            self.shared.store.get_file_probe_json(file.id).await
        }
        .map_err(|error| format!("reading the file probe: {error}"))?;
        let video = copy_video_pipeline(
            file,
            probe_json.as_deref(),
            have_dovi,
            preserve_dolby_vision,
            convert_dolby_vision,
        );
        let (video, dv_refit_gain) = if prepared.encoding.is_none() {
            crate::dv_refit_serving::rendition_refit(
                self.shared.store.as_ref(),
                file,
                video,
                prepared.request.dv_refit_digest.as_deref(),
            )
            .await
            .map_err(|error| format!("resolving fitted source copy rendition: {error}"))?
        } else {
            (video, None)
        };
        let video = if prepared.encoding.is_none() {
            generated_copy_video(
                self.shared.store.as_ref(),
                file,
                video,
                prepared.request.hdr10plus_generated_digest.as_deref(),
            )
            .await
        } else {
            video
        };
        let identity = match prepared.encoding.as_ref() {
            Some(encoding) => encoding.identity(file, duration_ms as f64 / 1_000.0),
            None => crate::fragindex::identity_for(file, video),
        };
        let cluster_cache_enabled = prepared.encoding.is_none()
            && video.hdr10plus_generated().is_none()
            && self
                .shared
                .store
                .get_setting(plurx_core::store::keys::VOD_INDEX_CLUSTER_CACHE)
                .await
                .map_err(|error| format!("reading the cluster index gate: {error}"))?
                .is_some_and(|value| {
                    matches!(
                        value.trim().to_ascii_lowercase().as_str(),
                        "1" | "true" | "yes" | "on"
                    )
                });
        // The origin's published v3 copy index serves a Source rendition too:
        // reading it queues nothing and joins no local viewer interest.
        let copy_index = if prepared.encoding.is_none() && video.hdr10plus_generated().is_none() {
            self.try_copy_index_v3(file, video, AttachmentPurpose::Playback)
                .await?
                .and_then(|found| found.index)
        } else {
            None
        };
        let copy_index_init_contract = copy_index
            .as_ref()
            .map(|found| found.init_contract_sha256.clone());
        let cluster_index = if let Some(found) = copy_index {
            Ok(Some((
                found.index,
                found.object_version,
                found.rendition_cache_key,
            )))
        } else if prepared.encoding.is_some() || source_binding.is_some() {
            Ok(None)
        } else if cluster_cache_enabled {
            self.try_cluster_fragment_index(
                file,
                video,
                fences.viewer.as_ref(),
                AttachmentPurpose::Playback,
                !settings.hevc_unverified_copy,
            )
            .await
        } else {
            Ok(None)
        };
        let needs_attestation = cluster_cache_enabled && matches!(&cluster_index, Ok(None));
        let unavailable_reason = cluster_index.as_ref().err().cloned();
        let (index, source_object_version, cluster_cache_key) = match cluster_index {
            Ok(Some((index, object_version, cache_key))) => {
                (Some(index), Some(object_version), Some(cache_key))
            }
            Ok(None) if prepared.encoding.is_some() => (
                None,
                prepared
                    .encoding
                    .as_ref()
                    .map(|encoding| encoding.source_object_version.clone()),
                None,
            ),
            Ok(None) => (
                self.shared
                    .store
                    .fragment_index(file.id, &identity)
                    .await
                    .map_err(|error| format!("reading the fragment index: {error}"))?,
                None,
                None,
            ),
            Err(reason) => {
                // The first rollout phase is write/shadow plus prefer-v2.
                // Per-key fallback preserves an already healthy v1 title
                // until this exact source/pipeline key is fully available.
                tracing::debug!(target: "plurxd::vodserve", file_id = file.id, %reason, "v2 fragment index unavailable; using v1");
                (
                    self.shared
                        .store
                        .fragment_index(file.id, &identity)
                        .await
                        .map_err(|error| format!("reading the fragment index: {error}"))?,
                    None,
                    None,
                )
            }
        };
        // HEVC safety is established on original headers, before filters can
        // hide updates. Bind the proof to this node's current source object;
        // a peer's filesystem identity is not a local attestation.
        // A copy that keeps its in-band parameter sets cannot decode against
        // stale definitions, so it needs no proof that deleting them is safe.
        let source_object_version = if prepared.encoding.is_none()
            && matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
            && !video.retains_hevc_parameter_sets()
            && !settings.hevc_unverified_copy
        {
            let current = crate::fragment_index_cluster::inspect_source(file)
                .await
                .map_err(|reason| {
                    crate::transcode::vod_refusal_error("hevc_configuration_unverified", reason)
                })?;
            let proof = index
                .as_ref()
                .and_then(|index| index.promotion.hevc_configuration.as_ref());
            if !proof.is_some_and(|proof| {
                proof.permits_on_node(
                    &current,
                    self.shared.cluster_node_id.as_deref().unwrap_or_default(),
                )
            }) {
                let reason = proof
                    .filter(|proof| {
                        proof.source_object_version == current
                            && Some(proof.source_node_id.as_str())
                                == self.shared.cluster_node_id.as_deref()
                    })
                    .and_then(|proof| proof.current_refusal());
                let mut preparation = if cluster_cache_enabled {
                    "HEVC copy needs preparation".to_owned()
                } else {
                    "HEVC copy needs preparation; shared preparation is disabled".to_owned()
                };
                if reason.is_none() && cluster_cache_enabled && source_binding.is_none() {
                    if let Some(node) = self.shared.cluster_node_id.as_deref() {
                        preparation =
                            match crate::state::enqueue_copy_preparation_for_object_with_viewer(
                                self.shared.store.as_ref(),
                                node,
                                file,
                                video,
                                Some(&current),
                                fences.viewer.as_ref(),
                            )
                            .await
                            {
                                Ok(request) => {
                                    format!("HEVC exact copy preparation is {}", request.state)
                                }
                                Err(error) => {
                                    format!("HEVC copy preparation could not be queued: {error}")
                                }
                            };
                    }
                }
                let detail = reason.map(str::to_owned).unwrap_or_else(|| {
                    format!(
                    "{preparation}; Settings → Developer can enable unverified copy without waiting"
                )
                });
                return Err(crate::transcode::vod_refusal_error(
                    if reason.is_some() {
                        "hevc_configuration_unsupported"
                    } else {
                        "hevc_configuration_unverified"
                    },
                    detail,
                ));
            }
            Some(current)
        } else {
            source_object_version
        };
        if index.is_none() && prepared.encoding.is_none() {
            let reason = if needs_attestation && source_binding.is_none() {
                match self.shared.cluster_node_id.as_deref() {
                    Some(node_id) => {
                        match crate::state::enqueue_copy_preparation_for_object_with_viewer(
                            self.shared.store.as_ref(),
                            node_id,
                            file,
                            video,
                            None,
                            fences.viewer.as_ref(),
                        )
                        .await
                        {
                            Ok(request) => format!(
                                "exact copy preparation is {}{}",
                                request.state,
                                if request.last_error_code.is_empty() {
                                    String::new()
                                } else {
                                    format!(": {}", request.last_error_code)
                                }
                            ),
                            Err(error) => {
                                format!("exact copy preparation could not be queued: {error}")
                            }
                        }
                    }
                    None => "this process has no cluster index identity".to_owned(),
                }
            } else {
                // The node-local pass builds this index; what its last
                // attempt found decides the refusal (`local_index_refusal`).
                let (code, reason) = self
                    .shared
                    .local_index_refusal(
                        file.id,
                        &identity,
                        unavailable_reason.unwrap_or_else(|| {
                            "shared preparation is disabled; no matching local index exists"
                                .to_owned()
                        }),
                    )
                    .await;
                return Err(crate::transcode::vod_refusal_error(code, reason));
            };
            // This is a prerequisite refusal, not a claim that a worker is
            // active. The durable analysis row and reason carry its actual
            // queued/running/failed state; the caller keeps rolling first play.
            return Err(crate::transcode::vod_refusal_error(
                "vod_index_pending",
                reason,
            ));
        }
        // The §2 ruling: a single immutable init cannot describe a film whose
        // clean fragments carry varying parameter sets, so the verdict is a
        // scan-time fallback here, never a producer_failed mid-playback.
        if video.retains_hevc_parameter_sets()
            && index
                .as_ref()
                .is_some_and(|index| !index.promotion.dvh1_parameter_sets.is_empty())
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_unsupported",
                "dvh1 completeness repair cannot retain in-band parameter sets",
            ));
        }
        if index
            .as_ref()
            .is_some_and(|index| !index.parameter_sets_constant)
        {
            return Err(crate::transcode::vod_refusal_error(
                "vod_source_unsupported",
                "its parameter sets vary mid-film (the §2 ruling)",
            ));
        }
        // A split copy binds its shared video to the exact source revision its
        // soundtracks are prepared from, so the family can prove one source.
        let source_object_version = match source_object_version {
            None if prepared.encoding.is_none() && !prepared.split_soundtracks.is_empty() => Some(
                crate::fragment_index_cluster::inspect_source(file)
                    .await
                    .map_err(|reason| {
                        crate::transcode::vod_refusal_error("vod_source_rescan_required", reason)
                    })?,
            ),
            current => current,
        };
        let recipe = Recipe {
            source_telemetry: req.source_telemetry
                == Some(crate::transcode::SourceTelemetry::FilmV1),
            measured_candidate: None,
            retained_logical: None,
            audio_delivery: prepared
                .encoding
                .as_ref()
                .and_then(|encoding| encoding.options.audio.clone())
                .or_else(|| req.audio_delivery.clone()),
            file: file.clone(),
            audio_index: req.audio_index,
            aac,
            // A Source rendition serves a remote receiver's muxed copy; it
            // attaches no split soundtracks, so it never excludes audio.
            audio_excluded: false,
            video,
            dv_refit_gain,
            source_object_version,
            cluster_cache_key,
            copy_index_init_contract,
            encoding: prepared.encoding,
        };
        let canonical_key = source_binding.map_or_else(
            || rendition_key(&recipe, &identity),
            |binding| source_rendition_key(binding, &recipe, &identity),
        );
        if let Some(root) = prepared
            .root_admission
            .as_ref()
            .filter(|root| root.reused_parent.is_some())
        {
            let reuse = root.reused_parent.as_ref().expect("captured root");
            let rendition = Arc::clone(&reuse.rendition);
            let gate = self
                .shared
                .rendition_build_gate(&rendition.key)
                .lock_owned()
                .await;
            let cached = self.shared.renditions.lock().await;
            if source_binding.is_none_or(|binding| {
                canonical_key != source_rendition_key(binding, &rendition.recipe, &identity)
            }) || !cached
                .get(&rendition.key)
                .is_some_and(|current| Arc::ptr_eq(current, &rendition))
                || rendition.closed.load(Acquire)
                || !rendition.ephemeral_processing
                || !rendition
                    .recipe
                    .encoding
                    .as_ref()
                    .is_some_and(|encoding| Arc::ptr_eq(encoding, &root.encoding))
                || !rendition
                    .retained_admission
                    .current()
                    .is_some_and(|current| current.same_reservation(&root.permit))
            {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_preparation_changed",
                    "the captured Source processing graph changed",
                ));
            }
            drop(cached);
            if !root
                .encoding
                .engine
                .is_current_with_executable(&root.encoding.executable)
                .await
            {
                return Err(crate::transcode::vod_refusal_error(
                    "vod_preparation_changed",
                    "the captured Source processing executable changed",
                ));
            }
            let start_entry = entry_containing(&rendition.plan, req.start_seconds);
            let marker_destinations = stored_marker_destinations(
                self.shared.store.as_ref(),
                file,
                &rendition.plan,
                rendition.seconds_per_segment,
            )
            .await;
            return Ok(PreparedVodRendition {
                attachment: RenditionAttachment {
                    rendition,
                    _build_guard: gate,
                },
                start_entry,
                marker_destinations,
            });
        }
        let processing_instance = prepared
            .root_admission
            .as_ref()
            .and_then(|root| root.instance_nonce);
        let key = if let Some(nonce) = processing_instance {
            processed_instance_key(&canonical_key, &binding.incarnation_id().to_string(), nonce)
        } else {
            canonical_key.clone()
        };
        let attachment = self
            .shared
            .attach_rendition_with_storage(
                &key,
                &identity,
                index,
                recipe,
                duration_ms,
                settings,
                None,
                processing_instance.map(|_| {
                    (
                        canonical_key.as_str(),
                        prepared
                            .root_admission
                            .as_ref()
                            .and_then(|root| root.instance_allowance.clone()),
                    )
                }),
                AttachmentPurpose::Playback,
            )
            .await?
            .ok_or_else(|| {
                crate::transcode::vod_refusal_error(
                    "vod_source_unsupported",
                    "the fragment index produced an empty VOD plan",
                )
            })?;
        let rendition = Arc::clone(&attachment.rendition);

        let start_entry = entry_containing(&rendition.plan, req.start_seconds);
        let marker_destinations = stored_marker_destinations(
            self.shared.store.as_ref(),
            file,
            &rendition.plan,
            rendition.seconds_per_segment,
        )
        .await;
        Ok(PreparedVodRendition {
            attachment,
            start_entry,
            marker_destinations,
        })
    }
}

#[cfg(test)]
impl VodServe {
    /// Move only the fixture's actual last-media clock past the existing idle
    /// allowance, then run the unmodified production maintenance/reap path.
    pub(crate) async fn expire_source_viewer_for_actor_test(
        &self,
        session_id: &str,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    ) {
        {
            let sessions = self.shared.sessions.lock().await;
            let session = sessions.get(session_id).expect("actual Source viewer");
            assert_eq!(
                session.supersession_user,
                crate::transcode::principal_supersession_scope(assignment.binding().principal())
            );
            assert!(session
                .live_rendition()
                .expect("live Source rendition")
                .key
                .starts_with("source-"));
            *session.last_touch.lock().expect("actual media clock") =
                Instant::now() - SESSION_IDLE_TTL - Duration::from_secs(1);
        }
        self.maintain().await;
    }
}

#[cfg(test)]
mod principal_demand_tests {
    use super::*;
    use plurx_core::domain::ProbeResult;
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
    use plurx_core::playback_principal::PlaybackPrincipal;
    use plurx_core::store::SqliteStore;

    #[test]
    fn processed_instance_storage_is_frozen_per_admission_and_separate_from_recipe() {
        let canonical = "a".repeat(64);
        let first = processed_instance_key(&canonical, "incarnation-a", [1; 16]);
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_eq!(
            first,
            processed_instance_key(&canonical, "incarnation-a", [1; 16]),
            "retry of one admitted preparation keeps its private storage"
        );
        assert_ne!(first, canonical, "canonical recipe remains separate");
        assert_ne!(
            first,
            processed_instance_key(&canonical, "incarnation-a", [2; 16])
        );
        assert_ne!(
            first,
            processed_instance_key(&canonical, "incarnation-b", [1; 16])
        );
        assert_ne!(
            first,
            processed_instance_key(&"b".repeat(64), "incarnation-a", [1; 16])
        );
    }

    #[tokio::test]
    async fn shared_vod_demand_refuses_before_pool_queue_or_session_allocation() {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "Demand refusal".to_owned(),
                kind: LibraryKind::Movies,
                paths: Vec::new(),
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Absent source".to_owned(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let file_id = store
            .upsert_file(
                item,
                "/absent/shared-demand.mkv",
                100,
                1,
                &ProbeResult::default(),
            )
            .await
            .expect("file");
        let file = store
            .get_file(file_id)
            .await
            .expect("read file")
            .expect("file row");
        let root = crate::test_tempdir().expect("VOD root");
        let serve = VodServe::new_cluster(
            root.path().to_path_buf(),
            store.clone(),
            "node-a".to_owned(),
            root.path().join("index"),
            None,
            None,
        );
        let request = SessionRequest {
            split_audio: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            source_telemetry: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            control_sequence: None,
            file_id,
            playback_id: "shared-demand".to_owned(),
            request_id: None,
            automatic: false,
            previous_session_id: None,
            reopen_reason: None,
            kind: SessionKind::Copy {
                aac: true,
                preserve_dolby_vision: false,
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            },
            start_seconds: 0.0,
            audio_index: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: Default::default(),
            block_budget_secs: None,
            transport: None,
            continuous_media: None,
            passive_vod: false,
            vod_only: false,
            finite_bitrate_limit_bps: None,
            audio_claim: None,
            audio_delivery: None,
            dv_processing_destination: None,
            retain_output: None,
            dv_refit_digest: None,
            hdr10plus_generated_digest: None,
        };
        let initial_cap = serve.shared.pool.global_cap();
        let settings = VodSettings {
            working_set_bytes: 8 << 30,
            completed_cache_bytes: 50 << 30,
            block_budget: Duration::from_secs(30),
            materialize_budget: Duration::from_secs(30),
            blocked_get_cap: initial_cap + 7,
            index_cluster_cache: false,
            hevc_unverified_copy: false,
            live_recovery: true,
            output_preparation: OutputPreparation::Off,
            output_budget_bytes: 50 << 30,
            source_burst_secs: crate::transcode::HLS_BURST_SECS_DEFAULT,
        };
        let viewer = crate::state::PlaybackViewerDemand {
            principal: PlaybackPrincipal::sharing(uuid::Uuid::new_v4(), &"a".repeat(64))
                .expect("sharing principal"),
            playback_id: request.playback_id.clone(),
        };
        let refusal = serve
            .try_create_for_viewer(
                &request,
                &file,
                &settings,
                VodAttribution {
                    user_name: "recipient viewer",
                    item_title: "Absent source",
                    supersession_user: "shared-demand",
                },
                "00000000-0000-4000-a000-000000000190".to_owned(),
                viewer.clone(),
            )
            .await
            .expect_err("Shared create needs source admission");
        assert_eq!(
            refusal,
            "sharing playback demand requires typed source authority"
        );
        let index_refusal = serve
            .try_cluster_fragment_index(
                &file,
                CopyVideoOptions::new(true, false),
                Some(&viewer),
                AttachmentPurpose::Playback,
                true,
            )
            .await
            .expect_err("Shared index needs source admission");
        assert_eq!(index_refusal, refusal);
        assert_eq!(serve.shared.pool.global_cap(), initial_cap);
        assert!(serve
            .shared
            .preparing_sessions
            .lock()
            .expect("preparing sessions")
            .is_empty());
        assert!(serve.shared.sessions.lock().await.is_empty());
        assert!(serve.shared.renditions.lock().await.is_empty());
        assert!(store
            .analysis_requests(10)
            .await
            .expect("no preparation queue")
            .is_empty());
    }
}

/// A stripped copy carrying the session's pinned generated HDR10+, when its
/// own index is already built on this node; otherwise the plain strip copy,
/// so a session never waits on the carrying index (the indexer builds it in
/// the background, `hdr10plus_copy_serving::index_digest`).
async fn generated_copy_video(
    store: &dyn plurx_core::store::Store,
    file: &plurx_core::domain::MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    pinned: Option<&str>,
) -> plurx_core::transcode::CopyVideoOptions {
    let carrying = match crate::hdr10plus_copy_serving::rendition_generated(
        store, file, video, pinned,
    )
    .await
    {
        Ok((carrying, Some(_))) => carrying,
        Ok(_) => return video.with_hdr10plus_generated(None),
        Err(error) => {
            tracing::warn!(%error, file_id = file.id, "resolving the generated HDR10+ copy");
            return video.with_hdr10plus_generated(None);
        }
    };
    match store
        .fragment_index(file.id, &crate::fragindex::identity_for(file, carrying))
        .await
    {
        Ok(Some(_)) => carrying,
        _ => video.with_hdr10plus_generated(None),
    }
}
