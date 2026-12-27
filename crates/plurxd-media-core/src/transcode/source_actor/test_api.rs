//! The daemon fixture drives the same Source manager, actor, and reservations
//! that serve production. Keep access to their private test observations here.
use super::*;

pub use crate::transcode::source_subtitles::SourceNativeTracks;
pub use crate::vodserve::AdmittedSourceVodRendition;
#[cfg(target_os = "linux")]
pub use control::SourceSettlementSqlFault;
pub use resource::SourceResourceJobPause;

pub const SOURCE_SETTLEMENT_ATTEMPTS: u32 = super::SOURCE_SETTLEMENT_ATTEMPTS;

pub fn source_dovi_pixel_proof_purpose_for_test() -> &'static str {
    super::super::source_preparation::SOURCE_DOVI_PIXEL_PROOF.purpose
}

impl SourceViewerActor {
    /// `control` for a fixture that calls it many times in one function.
    ///
    /// The control future is 27 KB, and an unoptimized `.await` keeps two
    /// stack slots for the future it awaits, so each inline call adds 54 KB
    /// to the frame of the function that makes it. Boxed here, in a function
    /// that is not `async`, a call adds a pointer.
    pub fn control_boxed(
        &self,
        request: crate::playback_control::ControlRequestV1,
        deadline: Instant,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<control::SourceOpenedControl, SourceWorkerError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(self.control(request, deadline))
    }
}

impl TranscodeManager {
    pub fn source_index_hooks_for_test(&self) -> &crate::fragindex::SourceIndexHookOwner {
        &self.source_workers.index_hooks
    }

    pub fn source_probe_hooks_for_test(
        &self,
    ) -> &super::super::source_preparation::SourceProbeHookOwner {
        &self.source_workers.probe_hooks
    }

    pub fn source_native_hooks_for_test(
        &self,
    ) -> &super::super::source_preparation::SourceProbeHookOwner {
        &self.source_workers.native_hooks
    }

    #[cfg(target_os = "linux")]
    pub fn source_runtime_for_test(
        &self,
    ) -> Option<&Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>> {
        self.resource_runtime.as_ref()
    }

    #[cfg(target_os = "linux")]
    pub fn source_preparation_slot_for_test(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.processed_preparation_slot)
    }

    #[cfg(target_os = "linux")]
    pub async fn settled_source_recipe_observer_for_test(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> (PathBuf, impl Fn() -> bool) {
        let (path, encoding) = self
            .vod
            .settled_source_recipe_for_actor_test(assignment)
            .await;
        (path, move || encoding.upgrade().is_some())
    }

    pub fn source_vod_for_test(&self) -> &Arc<crate::vodserve::VodServe> {
        &self.vod
    }

    pub fn source_copy_options_for_test(
        &self,
        file: &plurx_core::domain::MediaFile,
        probe: Option<&str>,
        preserve: bool,
        convert: bool,
    ) -> plurx_core::transcode::CopyVideoOptions {
        self.source_copy_video_options(file, probe, preserve, convert)
    }

    pub fn source_lookup_for_test(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Option<SourceViewerActor> {
        self.lookup_source_worker(assignment)
    }

    pub async fn source_start_budget_for_test(
        &self,
        request: &SessionRequest,
    ) -> Result<Duration, String> {
        self.source_start_budget_for_request(request).await
    }

    pub async fn source_vod_settings_for_test(
        &self,
        request: &SessionRequest,
    ) -> Result<Option<crate::vodserve::VodSettings>, String> {
        self.vod_settings(request).await
    }

    pub fn source_dovi_verdict_for_test(
        &self,
        file: &plurx_core::domain::MediaFile,
    ) -> Option<bool> {
        self.dovi_proofs.verdict(&Self::dovi_proof_key(file))
    }

    #[cfg(target_os = "linux")]
    pub async fn reconcile_source_fixture_attempts(&self) {
        self.reconcile_adaptive_attempt_tasks().await;
    }
}

impl SourceViewerActor {
    pub fn same_source_worker_for_test(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn source_changed_for_test(&self) -> &tokio::sync::Notify {
        &self.0.changed
    }

    pub fn source_body_count_for_test(&self) -> usize {
        self.0.state.lock().expect("Source worker state").bodies
    }

    pub fn source_writer_count_for_test(&self) -> usize {
        self.0
            .state
            .lock()
            .expect("Source worker state")
            .writers
            .len()
    }

    /// Let the whole idle bound pass for a direct session's activity clock.
    pub fn expire_direct_activity_for_test(&self) {
        self.0
            .state
            .lock()
            .expect("Source worker state")
            .direct_activity = Instant::now().checked_sub(direct::SOURCE_DIRECT_IDLE);
    }

    pub fn direct_idle_for_test(&self) -> bool {
        self.0
            .state
            .lock()
            .expect("Source worker state")
            .direct_idle()
    }

    pub fn source_finished_for_test(&self) -> bool {
        self.0.state.lock().expect("Source worker state").finished
    }

    pub fn source_native_tracks_for_test(&self) -> Option<Arc<SourceNativeTracks>> {
        self.0
            .state
            .lock()
            .expect("Source worker state")
            .native
            .clone()
    }

    pub fn retained_ingress_for_test(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Option<SourceIngressAdmissionPermission> {
        self.0.gate.retained_ingress(assignment)
    }

    pub async fn authorize_generation_for_test(
        &self,
        permissions: &[SourceIngressAdmissionPermission],
    ) -> Result<(), String> {
        self.0
            .gate
            .authorize_generation(permissions)
            .await
            .map(|_| ())
    }

    pub async fn current_source_owner_for_test(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<(), LiveRefusal> {
        self.0.gate.current_owned(assignment).await.map(|_| ())
    }

    /// Renewals that used the lease this same owner had just extended.
    pub fn adopted_renewals_for_test(&self) -> usize {
        self.0
            .gate
            .adopted_renewals
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn request_source_retirement_for_test(&self) {
        self.request_retirement();
    }

    pub fn pause_source_control_for_test(
        &self,
        before_write: bool,
    ) -> Arc<crate::seam_hooks::AsyncPause> {
        self.0.control_hooks.pause(before_write)
    }

    pub fn pause_source_status_for_test(
        &self,
        after_read: bool,
    ) -> Arc<crate::seam_hooks::AsyncPause> {
        self.0.status_hooks.pause(after_read)
    }

    pub fn pause_source_resource_for_test(&self) -> &SourceResourceJobPause {
        self.0.resource_hooks.pause()
    }

    pub fn source_resource_custody_for_test(
        &self,
        guard: Arc<SourceResponseGuard>,
    ) -> resource::SourceResourceReadCustody {
        resource::SourceResourceReadCustody::new(guard, Arc::clone(&self.0.resource_hooks))
    }

    #[cfg(target_os = "linux")]
    pub fn fixture_arm_settlement_sql(&self, fault: SourceSettlementSqlFault) {
        self.0.control_hooks.fixture_arm_settlement_sql(fault);
    }

    #[cfg(target_os = "linux")]
    pub fn fixture_settlement_sql_observations(&self) -> (usize, usize) {
        self.0.control_hooks.fixture_settlement_sql_observations()
    }
}

impl SourceResponseGuard {
    pub fn source_fence_for_test(&self) -> Option<&crate::fragment_index_cluster::SourceFence> {
        self.source.as_ref()
    }
}

impl crate::transcode::source_playback::PreparedSourcePlayback {
    pub fn source_matches_assignment_for_test(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> bool {
        self.matches_assignment(assignment)
    }
}

pub struct FixtureSourceProducerAuthority(SourceProducerAuthority);

impl FixtureSourceProducerAuthority {
    pub fn new(
        store: Arc<dyn Store>,
        members: crate::cluster::SourceMembers,
        master: Arc<plurx_core::secrets::CredentialKey>,
        boot: uuid::Uuid,
        permission: SourceIngressAdmissionPermission,
        scope: plurx_core::sharing_source_sessions::SourcePreparationScope,
    ) -> Self {
        Self(SourceProducerAuthority::new(
            store, members, master, boot, permission, scope,
        ))
    }

    pub fn retained_ingress(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Option<SourceIngressAdmissionPermission> {
        self.0.retained_ingress(assignment)
    }

    pub async fn validate_preparing_generation(
        &self,
        permissions: &[SourceIngressAdmissionPermission],
    ) -> Result<Result<(), String>, String> {
        let authority = self.0.authorize_preparing_generation(permissions).await?;
        Ok(authority.validate_before_spawn())
    }

    pub async fn current_preparation(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<(), SourceWorkerError> {
        self.0.current_preparation(assignment).await.map(|_| ())
    }

    pub async fn commit(
        self,
        vod: &crate::vodserve::VodServe,
        reserved: &mut crate::vodserve::ReservedSourceVodRendition,
        session_id: &str,
        admissions: &crate::admission::Admissions,
    ) -> Result<crate::vodserve::VodStart, String> {
        vod.commit_source_vod(reserved, session_id, &Arc::new(self.0), admissions)
            .await
    }
}

impl crate::vodserve::ReservedSourceVodRendition {
    pub async fn retire_for_assignment_test(
        &mut self,
        vod: &crate::vodserve::VodServe,
        assignment: &SourceDispatchAssignment,
    ) -> Result<bool, String> {
        self.retire(vod)
            .await
            .map(|settled| settled.matches(assignment))
    }
}

#[cfg(target_os = "linux")]
pub async fn retire_processed_source_child_for_test(
    producer: &crate::prodrun::ProducerSlot,
) -> std::io::Result<()> {
    producer.retire_storage().await
}

pub async fn source_processed_assignment_settlement(
    assignment: &SourceDispatchAssignment,
    another: &SourceDispatchAssignment,
) {
    use tokio::io::AsyncReadExt;
    let (spawned_tx, spawned_rx) = tokio::sync::oneshot::channel();
    let (reader_closed_tx, reader_closed_rx) = tokio::sync::oneshot::channel();
    let (reader_release_tx, reader_release_rx) = tokio::sync::oneshot::channel();
    let operation = super::super::source_preparation::start_source_processed(
        assignment.clone(),
        Instant::now() + Duration::from_secs(30),
        move |producer, cancel| async move {
            #[allow(clippy::disallowed_methods)] // The fixture checks producer reap and reader EOF.
            let mut child = tokio::process::Command::new("sleep")
                .arg("30")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .map_err(|error| error.to_string())?;
            let mut stdout = child.stdout.take().expect("actual child stdout");
            producer.attach_owned(child, 0, None).await;
            let reader = tokio::spawn(async move {
                let mut drained = Vec::new();
                stdout
                    .read_to_end(&mut drained)
                    .await
                    .map_err(|error| error.to_string())?;
                let _ = reader_closed_tx.send(());
                reader_release_rx
                    .await
                    .map_err(|_| "reader release dropped".to_owned())?;
                Ok::<(), String>(())
            });
            let _ = spawned_tx.send(());
            cancel.cancelled().await;
            producer
                .retire_storage()
                .await
                .map_err(|error| error.to_string())?;
            reader.await.map_err(|error| error.to_string())??;
            Err("cancelled after actual child and reader settlement".to_owned())
        },
    );
    tokio::time::timeout(Duration::from_secs(5), spawned_rx)
        .await
        .expect("actual child spawn deadline")
        .expect("child spawned");
    operation.cancel();
    tokio::time::timeout(Duration::from_secs(5), reader_closed_rx)
        .await
        .expect("actual child reap and reader EOF deadline")
        .expect("reader reached EOF");
    assert!(
        tokio::time::timeout(Duration::from_millis(50), operation.settle())
            .await
            .is_err(),
        "the receipt waits for the retained reader, even after its child exits"
    );
    reader_release_tx.send(()).expect("release actual reader");
    let receipt = tokio::time::timeout(Duration::from_secs(5), operation.settle())
        .await
        .expect("processed operation settlement deadline");
    assert!(receipt.matches(assignment));
    assert!(
        !receipt.matches(another),
        "a separate actual Source assignment cannot settle with this receipt"
    );
    assert!(
        operation.outcome().await.is_err(),
        "cancelled trial does not claim a processed root"
    );
}

#[cfg(target_os = "linux")]
pub async fn source_processed_deadline_settlement(
    assignment: &SourceDispatchAssignment,
    another: &SourceDispatchAssignment,
    preparation_slot: Arc<tokio::sync::Semaphore>,
) {
    use tokio::io::AsyncReadExt;
    let (spawned_tx, spawned_rx) = tokio::sync::oneshot::channel();
    let (deadline_tx, deadline_rx) = tokio::sync::oneshot::channel();
    let (reader_closed_tx, reader_closed_rx) = tokio::sync::oneshot::channel();
    let (reader_release_tx, reader_release_rx) = tokio::sync::oneshot::channel();
    let deadline = Instant::now() + Duration::from_millis(150);
    let slot_for_assertions = Arc::clone(&preparation_slot);
    let operation = super::super::source_preparation::start_source_processed(
        assignment.clone(),
        deadline,
        move |producer, cancel| async move {
            let _permit = Arc::clone(&preparation_slot)
                .acquire_owned()
                .await
                .map_err(|error| error.to_string())?;
            #[allow(clippy::disallowed_methods)] // The fixture checks producer reap and reader EOF.
            let mut child = tokio::process::Command::new("sleep")
                .arg("30")
                .stdout(std::process::Stdio::piped())
                .spawn()
                .map_err(|error| error.to_string())?;
            let mut stdout = child.stdout.take().expect("actual child stdout");
            producer.attach_owned(child, 0, None).await;
            let reader = tokio::spawn(async move {
                let mut drained = Vec::new();
                stdout
                    .read_to_end(&mut drained)
                    .await
                    .map_err(|error| error.to_string())?;
                let _ = reader_closed_tx.send(());
                reader_release_rx
                    .await
                    .map_err(|_| "reader release dropped".to_owned())?;
                Ok::<(), String>(())
            });
            let _ = spawned_tx.send(());
            cancel.cancelled().await;
            let _ = deadline_tx.send(());
            producer
                .retire_storage()
                .await
                .map_err(|error| error.to_string())?;
            reader.await.map_err(|error| error.to_string())??;
            Err("deadline after actual child and reader settlement".to_owned())
        },
    );
    tokio::time::timeout(Duration::from_secs(5), spawned_rx)
        .await
        .expect("actual child spawn deadline")
        .expect("child spawned before deadline");
    tokio::time::timeout(Duration::from_secs(5), deadline_rx)
        .await
        .expect("constructor deadline cancellation")
        .expect("deadline cancellation observed by owned closure");
    tokio::time::timeout(Duration::from_secs(5), reader_closed_rx)
        .await
        .expect("actual child reap and reader EOF deadline")
        .expect("reader reached EOF after deadline retirement");
    assert!(
        tokio::time::timeout(Duration::from_millis(50), operation.settle())
            .await
            .is_err(),
        "deadline receipt waits for the retained reader"
    );
    assert!(
        Arc::clone(&slot_for_assertions)
            .try_acquire_owned()
            .is_err(),
        "the actual preparation slot remains held while the reader is retained"
    );
    reader_release_tx.send(()).expect("release actual reader");
    let receipt = tokio::time::timeout(Duration::from_secs(5), operation.settle())
        .await
        .expect("deadline operation settlement deadline");
    assert!(receipt.matches(assignment));
    assert!(!receipt.matches(another));
    assert!(operation.outcome().await.is_err());
    let _permit = tokio::time::timeout(Duration::from_secs(1), slot_for_assertions.acquire_owned())
        .await
        .expect("preparation slot released after physical settlement")
        .expect("preparation semaphore remains open");
}

pub fn copy_video_pipeline_for_test(
    file: &plurx_core::domain::MediaFile,
    probe: Option<&str>,
    have_dovi: bool,
    preserve: bool,
    convert: bool,
) -> plurx_core::transcode::CopyVideoOptions {
    crate::vodserve::copy_video_pipeline(file, probe, have_dovi, preserve, convert)
}

#[cfg(target_os = "linux")]
pub async fn run_source_fixed_planning_fixture(
    fixed_case: u8,
    runtime: Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>,
    manager: &TranscodeManager,
    prepared: &super::super::source_playback::PreparedSourcePlayback,
    assignment: &SourceDispatchAssignment,
) {
    match fixed_case {
        0 => {
            super::super::source_preparation::source_fixed_planning_fixture(
                runtime, manager, prepared, assignment,
            )
            .await
        }
        2 => {
            super::super::source_preparation::source_native_cancelled_collector_cleanup_fixture(
                runtime, manager, prepared, assignment,
            )
            .await
        }
        3 => {
            super::super::source_preparation::source_before_reservation_refusal_fixture(
                runtime, manager, prepared, assignment,
            )
            .await
        }
        4 => {
            super::super::source_preparation::source_application_lease_refusal_cleanup_fixture(
                runtime, manager, prepared, assignment,
            )
            .await
        }
        _ => panic!("unknown fixed Source fixture case"),
    }
}
