use super::*;

/// The points of the [`TranscodeManager`] that a race test can pause at, and
/// the ones it can answer or record (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// The manager holds these in every build, so its layout and the await points
/// of the paths below are the same in the test and release binaries. `Any`
/// is a supertrait only so a test can reach the test hooks behind the
/// manager.
pub trait TranscodeManagerHooks: std::any::Any + Send + Sync {
    /// An admitted processed preparation reached its named ownership boundary.
    fn processed_preparation_boundary(
        &self,
        _session: &str,
        _boundary: &'static str,
    ) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    /// Known descriptions are published before unrelated ordinary planning.
    fn before_quality_catalog_ordinary(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    /// Pause: `serving_fence_loop` has resolved one loss and not yet
    /// published the resolution, the window in which a new loss can land.
    fn after_outage_loss_resolved(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    /// Pause: a subtitle playlist's bytes and exact owner are resolved and its
    /// cues are warm, before the composite response commits.
    fn before_subtitle_playlist_commit(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// Pause: a VOD response's publication was admitted by the serving
    /// authority, before it awaits its owner.
    fn after_vod_publication_admission(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// Pause: the VOD attempt refused with a fallback code and the live
    /// recovery switch allowed the rolling fallback, before the rolling start
    /// reads its source.
    fn before_vod_fallback_start(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// Override: whether plans resolve under the published artifact identity
    /// without per-path contract selection. Production: never.
    fn forces_artifact_qualification(&self) -> bool;
    /// Record: the real artifact-qualification publisher ran; it decides the
    /// identity from here on, so a forced one ends.
    fn artifact_qualification_published(&self);
    /// Record: a public request began rebuilding a VOD session from its
    /// durable recipe.
    fn vod_recipe_resurrection_attempted(&self) {}
    /// Override: the outcome of an offline production of `recipe` in place of
    /// producing it. Production: `None`, so the recipe is produced.
    fn scripted_offline_outcome(&self, recipe: &str) -> Option<OfflineProduceOutcome>;
    /// Fault: the error the offline recovery-budget write fails with in place
    /// of the Store. Production: `None`, so the Store is written.
    fn offline_recovery_begin_fault(&self) -> Option<plurx_core::error::StoreError>;
    /// Record: a generation manifest was published.
    fn manifest_published(&self);
    /// Plumbing: the decode-fact source a plan resolution probes through.
    /// Production returns it unchanged; a test hands it a delay for its own
    /// hooks (`DecodeFactSource`'s, migrated in #556).
    fn decode_fact_source(
        &self,
        source: crate::decode_facts::DecodeFactSource,
    ) -> crate::decode_facts::DecodeFactSource;
    /// Override: the Dolby Vision pixel proof for `file` in place of running
    /// its two ffmpeg probes. Production: `None`, so the probes run.
    fn scripted_dovi_pixel_proof(
        &self,
        file: &plurx_core::domain::MediaFile,
    ) -> Option<crate::ffmpeg::DoviPixelProof>;
    /// Plumbing: what each task owning a local direct slot runs as its last
    /// step, after its work is done and before Tokio can mark it finished.
    /// The task takes it when it is spawned. Production: `None`, nothing runs.
    #[cfg(target_os = "linux")]
    fn local_direct_task_returning(&self) -> local_direct::LocalDirectTaskReturning {
        None
    }
}

/// What production installs: every point is ready, nothing is overridden or
/// injected, and nothing is recorded.
pub struct NoopTranscodeManagerHooks;

impl TranscodeManagerHooks for NoopTranscodeManagerHooks {
    fn before_subtitle_playlist_commit(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_vod_publication_admission(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_vod_fallback_start(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn forces_artifact_qualification(&self) -> bool {
        false
    }

    fn artifact_qualification_published(&self) {}

    fn scripted_offline_outcome(&self, _: &str) -> Option<OfflineProduceOutcome> {
        None
    }

    fn offline_recovery_begin_fault(&self) -> Option<plurx_core::error::StoreError> {
        None
    }

    fn manifest_published(&self) {}

    fn decode_fact_source(
        &self,
        source: crate::decode_facts::DecodeFactSource,
    ) -> crate::decode_facts::DecodeFactSource {
        source
    }

    fn scripted_dovi_pixel_proof(
        &self,
        _: &plurx_core::domain::MediaFile,
    ) -> Option<crate::ffmpeg::DoviPixelProof> {
        None
    }
}

/// The manager's test hooks.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub struct TranscodeManagerTestHooks {
    pub quality_catalog_ordinary: crate::seam_hooks::PauseSlot,
    pub outage_loss_resolved: crate::seam_hooks::PauseSlot,
    pub subtitle_playlist_commit: crate::seam_hooks::PauseSlot,
    pub vod_publication_admission: crate::seam_hooks::PauseSlot,
    pub vod_fallback_start: crate::seam_hooks::PauseSlot,
    /// Tests that exercise receipt enforcement without installing a real
    /// diagnostic policy can explicitly force the old all-plan identity. The
    /// production path is always contract-scoped.
    pub(super) force_artifact_qualification: std::sync::atomic::AtomicBool,
    /// Deterministic offline coordinator outcomes, and the exact recipe
    /// reference each scripted attempt received. Production always enters
    /// `produce_normalized`; tests use this only to prove the durable
    /// primary-to-alternate transition without depending on host hardware.
    pub(super) offline_produce_script:
        std::sync::Mutex<std::collections::VecDeque<OfflineProduceOutcome>>,
    pub(super) offline_produced_recipes: std::sync::Mutex<Vec<String>>,
    /// Inject the authority-write failure at the exact primary-fault boundary.
    pub(super) fail_next_offline_recovery_begin: std::sync::atomic::AtomicBool,
    /// How many generation manifests this manager has published.
    ///
    /// The only durable trace a manifest leaves on a refused generation is the
    /// generation itself, and a refusal quarantines that — so without this
    /// counter no test can tell a manifest that was written and thrown away
    /// from one that was never written, and the milestone's central change
    /// would revert green.
    pub(super) manifests_published: std::sync::atomic::AtomicUsize,
    /// How many VOD rebuilds from a durable recipe public requests began. A
    /// refused rebuild and one never begun answer the same retryable 503.
    pub(super) vod_recipe_resurrections: std::sync::atomic::AtomicUsize,
    pub(super) decode_source_final_identity_delay: std::sync::Mutex<Option<Duration>>,
    /// The next Dolby Vision pixel proofs, in order, and how many proofs ran.
    /// Empty means the real probes run.
    pub dovi_pixel_proof_script:
        std::sync::Mutex<std::collections::VecDeque<crate::ffmpeg::DoviPixelProof>>,
    pub dovi_pixel_proofs_run: std::sync::atomic::AtomicUsize,
    /// Set before a range opens, to hold its owner tasks as they return.
    #[cfg(target_os = "linux")]
    pub local_direct_task_returning: std::sync::Mutex<local_direct::LocalDirectTaskReturning>,
}

#[cfg(any(test, feature = "test-support"))]
impl TranscodeManagerHooks for TranscodeManagerTestHooks {
    fn processed_preparation_boundary(
        &self,
        session: &str,
        boundary: &'static str,
    ) -> crate::seam_hooks::HookFuture<'static> {
        #[cfg(all(test, target_os = "linux"))]
        {
            let session = session.to_owned();
            Box::pin(async move {
                TranscodeManager::processed_preparation_test_boundary(&session, boundary).await;
            })
        }
        #[cfg(not(all(test, target_os = "linux")))]
        {
            let _ = (session, boundary);
            Box::pin(crate::seam_hooks::HookReady)
        }
    }

    fn before_quality_catalog_ordinary(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.quality_catalog_ordinary.hold()
    }
    fn after_outage_loss_resolved(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.outage_loss_resolved.hold()
    }
    fn before_subtitle_playlist_commit(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.subtitle_playlist_commit.hold()
    }

    fn after_vod_publication_admission(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.vod_publication_admission.hold()
    }

    fn before_vod_fallback_start(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.vod_fallback_start.hold()
    }

    fn forces_artifact_qualification(&self) -> bool {
        self.force_artifact_qualification
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    fn artifact_qualification_published(&self) {
        self.force_artifact_qualification
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }

    fn scripted_offline_outcome(&self, recipe: &str) -> Option<OfflineProduceOutcome> {
        let scripted = self
            .offline_produce_script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()?;
        self.offline_produced_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(recipe.to_owned());
        Some(scripted)
    }

    fn offline_recovery_begin_fault(&self) -> Option<plurx_core::error::StoreError> {
        self.fail_next_offline_recovery_begin
            .swap(false, std::sync::atomic::Ordering::SeqCst)
            .then(|| {
                plurx_core::error::StoreError::Database(
                    "injected offline recovery-begin failure".to_owned(),
                )
            })
    }

    fn manifest_published(&self) {
        self.manifests_published
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn vod_recipe_resurrection_attempted(&self) {
        self.vod_recipe_resurrections
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn decode_fact_source(
        &self,
        source: crate::decode_facts::DecodeFactSource,
    ) -> crate::decode_facts::DecodeFactSource {
        match *self
            .decode_source_final_identity_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Some(delay) => source.with_final_identity_delay(delay),
            None => source,
        }
    }

    fn scripted_dovi_pixel_proof(
        &self,
        _: &plurx_core::domain::MediaFile,
    ) -> Option<crate::ffmpeg::DoviPixelProof> {
        self.dovi_pixel_proofs_run
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.dovi_pixel_proof_script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front()
    }

    #[cfg(target_os = "linux")]
    fn local_direct_task_returning(&self) -> local_direct::LocalDirectTaskReturning {
        self.local_direct_task_returning
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

#[cfg(any(test, feature = "test-support"))]
impl TranscodeManager {
    /// The manager's test hooks, installed on first use.
    pub fn test_hooks(&self) -> &TranscodeManagerTestHooks {
        let hooks: &dyn std::any::Any = self
            .hooks
            .get_or_install(|| Box::new(TranscodeManagerTestHooks::default()));
        hooks
            .downcast_ref()
            .expect("the manager's hook slot holds TranscodeManagerTestHooks")
    }
}
