//! Current-rendition Source controls. Only the actual viewer actor constructs
//! this authority; wire fields cannot mint its assignment or physical fence.
use super::*;
use crate::playback_control::{
    ControlRequestV1, ControlStateError, LocalControlRequest, LocalControlResult, PlaybackDemand,
    PlaybackDemandSnapshot, PreparedSuccessorObservation,
};

#[allow(dead_code)] // Source HTTP control transport follows actual actor qualification.
pub struct SourceOpenedControl {
    result: Result<LocalControlResult, ControlStateError>,
    guard: Arc<SourceResponseGuard>,
    subtitle: Option<(crate::playback_control::SubtitleTrackCache, Option<String>)>,
    projection: Box<(
        MediaSessionRoute,
        crate::transcode::start_response::StartResponse,
        crate::transcode::SessionRequest,
    )>,
}
impl SourceOpenedControl {
    pub fn into_response(
        self,
        request: &ControlRequestV1,
    ) -> (
        Result<crate::playback_control::ControlResponseV1, ControlStateError>,
        Arc<SourceResponseGuard>,
    ) {
        let (route, start, recipe) = *self.projection;
        let response = self.result.map(|result| {
            let mut response = crate::transcode::control_response::source_control_response(
                &route,
                &start,
                &recipe,
                request,
                &result,
                crate::media_sessions::unix_ms(),
            );
            if let Some((cache, revision)) = self.subtitle {
                response.delivery.subtitle_readiness =
                    crate::playback_control::subtitle_readiness_value(
                        &request.selection.subtitle,
                        Some(cache),
                    );
                response.delivery.subtitle_revision = revision;
            }
            response
        });
        (response, self.guard)
    }
    super::super::errors::export_for_test_support! {
        #[allow(dead_code)] // Source HTTP control transport follows actual actor qualification.
        pub(crate) fn into_parts(
            self,
        ) -> (
            Result<LocalControlResult, ControlStateError>,
            Arc<SourceResponseGuard>,
        ) {
            (self.result, self.guard)
        }
    }
}

trait ControlHooks: std::any::Any + Send + Sync {
    fn observed(&self) -> crate::seam_hooks::HookFuture<'_>;
    fn accepting(&self) -> crate::seam_hooks::HookFuture<'_>;
    /// The settlement SQL retry cadence, when a hook sets one.
    fn settlement_retry_delay(&self) -> Option<Duration>;
    /// A Store result to use in place of the settlement write, when a hook
    /// supplies one. The physical settlement and assignment stay actual.
    fn settlement_result_override(
        &self,
        physical: Option<&SourcePhysicalSettlement>,
        assignment: &SourceDispatchAssignment,
    ) -> Option<
        Result<
            plurx_core::sharing_source_sessions::SourceReleaseOutcome,
            plurx_core::error::StoreError,
        >,
    >;
    #[cfg(any(test, feature = "test-support"))]
    fn as_any(&self) -> &dyn std::any::Any;
}
struct NoControlHooks;
impl ControlHooks for NoControlHooks {
    fn observed(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn accepting(&self) -> crate::seam_hooks::HookFuture<'_> {
        Box::pin(crate::seam_hooks::HookReady)
    }
    fn settlement_retry_delay(&self) -> Option<Duration> {
        None
    }
    fn settlement_result_override(
        &self,
        _: Option<&SourcePhysicalSettlement>,
        _: &SourceDispatchAssignment,
    ) -> Option<
        Result<
            plurx_core::sharing_source_sessions::SourceReleaseOutcome,
            plurx_core::error::StoreError,
        >,
    > {
        None
    }
    #[cfg(any(test, feature = "test-support"))]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
static NO_CONTROL_HOOKS: NoControlHooks = NoControlHooks;
pub(super) struct SourceControlHookOwner {
    slot: crate::seam_hooks::HookSlot<dyn ControlHooks>,
}
impl Default for SourceControlHookOwner {
    fn default() -> Self {
        Self {
            slot: crate::seam_hooks::HookSlot::new(&NO_CONTROL_HOOKS),
        }
    }
}
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
struct PausingControlHooks {
    observed: crate::seam_hooks::PauseSlot,
    accepting: crate::seam_hooks::PauseSlot,
    settlement_sql_fault: std::sync::atomic::AtomicU8,
    settlement_sql_attempts: std::sync::atomic::AtomicUsize,
    settlement_registered_proofs: std::sync::atomic::AtomicUsize,
}
#[cfg(any(test, feature = "test-support"))]
impl ControlHooks for PausingControlHooks {
    fn observed(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.observed.hold()
    }
    fn accepting(&self) -> crate::seam_hooks::HookFuture<'_> {
        self.accepting.hold()
    }
    /// Advance the existing retry loop promptly; its real attempt bound and
    /// deadline checks remain unchanged. This never manufactures a timeout.
    fn settlement_retry_delay(&self) -> Option<Duration> {
        (self
            .settlement_sql_fault
            .load(std::sync::atomic::Ordering::Acquire)
            != 0)
            .then_some(Duration::ZERO)
    }
    fn settlement_result_override(
        &self,
        physical: Option<&SourcePhysicalSettlement>,
        assignment: &SourceDispatchAssignment,
    ) -> Option<
        Result<
            plurx_core::sharing_source_sessions::SourceReleaseOutcome,
            plurx_core::error::StoreError,
        >,
    > {
        use std::sync::atomic::Ordering;
        let selected = self.settlement_sql_fault.load(Ordering::Acquire);
        if selected == 0 {
            return None;
        }
        let physical = physical.expect("original Source physical settlement");
        assert!(
            physical.matches(assignment),
            "SQL injection follows actual matching native/preparation closure"
        );
        self.settlement_sql_attempts.fetch_add(1, Ordering::AcqRel);
        if matches!(physical, SourcePhysicalSettlement::Registered(_, _)) {
            self.settlement_registered_proofs
                .fetch_add(1, Ordering::AcqRel);
        }
        Some(match selected {
            1 => Err(plurx_core::error::StoreError::Database(
                "fixture Source SQL failure after original physical settlement".into(),
            )),
            2 => Ok(plurx_core::sharing_source_sessions::SourceReleaseOutcome::Refused),
            _ => unreachable!("test-only SQL fault selector"),
        })
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl SourceControlHookOwner {
    pub(super) fn settlement_retry_delay(&self) -> Option<Duration> {
        self.slot.get().settlement_retry_delay()
    }
    pub(super) fn settlement_result_override(
        &self,
        physical: Option<&SourcePhysicalSettlement>,
        assignment: &SourceDispatchAssignment,
    ) -> Option<
        Result<
            plurx_core::sharing_source_sessions::SourceReleaseOutcome,
            plurx_core::error::StoreError,
        >,
    > {
        self.slot
            .get()
            .settlement_result_override(physical, assignment)
    }
}
#[cfg(any(test, feature = "test-support"))]
impl SourceControlHookOwner {
    pub(super) fn pause(&self, before_write: bool) -> Arc<crate::seam_hooks::AsyncPause> {
        let hooks = self
            .slot
            .get_or_install(|| Box::new(PausingControlHooks::default()))
            .as_any()
            .downcast_ref::<PausingControlHooks>()
            .expect("Source control test hooks");
        if before_write {
            hooks.observed.arm("source_control_observed")
        } else {
            hooks.accepting.arm("source_control_accepting")
        }
    }
}

/// An ordinary Source Store result injected only after the actual original
/// producer/preparation proof has been retained. Neither variant closes work.
#[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
#[derive(Clone, Copy)]
pub enum SourceSettlementSqlFault {
    Transient,
    Refused,
}

#[cfg(any(test, feature = "test-support"))]
impl SourceControlHookOwner {
    #[cfg(target_os = "linux")]
    pub(super) fn fixture_arm_settlement_sql(&self, fault: SourceSettlementSqlFault) {
        let hooks = self
            .slot
            .get_or_install(|| Box::new(PausingControlHooks::default()))
            .as_any()
            .downcast_ref::<PausingControlHooks>()
            .expect("Source settlement test hooks");
        assert_eq!(
            hooks.settlement_sql_fault.swap(
                match fault {
                    SourceSettlementSqlFault::Transient => 1,
                    SourceSettlementSqlFault::Refused => 2,
                },
                std::sync::atomic::Ordering::AcqRel,
            ),
            0,
            "one SQL fault selection per actual owner"
        );
    }

    #[cfg(target_os = "linux")]
    pub(super) fn fixture_settlement_sql_observations(&self) -> (usize, usize) {
        self.slot
            .get()
            .as_any()
            .downcast_ref::<PausingControlHooks>()
            .map_or((0, 0), |hooks| {
                (
                    hooks
                        .settlement_sql_attempts
                        .load(std::sync::atomic::Ordering::Acquire),
                    hooks
                        .settlement_registered_proofs
                        .load(std::sync::atomic::Ordering::Acquire),
                )
            })
    }
}

pub(crate) struct SourceControlAuthority<'a> {
    actor: SourceViewerActor,
    source: &'a crate::fragment_index_cluster::SourceFence,
    proof: Option<Box<plurx_core::sharing_source_sessions::SourceOwnedRouteAuthority>>,
    /// The durable recipe this control validated and will project.
    recipe_json: &'a str,
    deadline: Instant,
}
impl SourceControlAuthority<'_> {
    pub(crate) fn assignment(&self) -> &SourceDispatchAssignment {
        &self.actor.0.assignment
    }
    /// Called while the actual VOD session lifecycle gate is held. A fresh
    /// observation and a guarded write by this owner, both made under that
    /// gate, precede any sequence/activity mutation.
    pub(crate) async fn refresh(
        &mut self,
        control: &LocalControlRequest<'_>,
    ) -> Result<(), ControlStateError> {
        self.validate_physical()?;
        let proof = self
            .actor
            .0
            .gate
            .current_owned(self.assignment())
            .await
            .map_err(|_| ControlStateError::Unavailable)?;
        self.actor.0.control_hooks.slot.get().observed().await;
        self.validate_physical()?;
        let route = self
            .actor
            .0
            .gate
            .renew_with(self.assignment(), &proof)
            .await
            .map_err(|_| ControlStateError::Unavailable)?;
        if route.session_id != control.session_id
            || route.incarnation_id != control.generation
            || route.owner_node_id != control.owner_node_id
            || u64::try_from(route.owner_epoch).ok() != Some(control.owner_epoch)
            || route.publication_ready_at_ms != 0
            || route.recipe_json != self.recipe_json
        {
            return Err(ControlStateError::Unavailable);
        }
        self.proof = Some(proof);
        self.validate()
    }
    fn validate_physical(&self) -> Result<(), ControlStateError> {
        if Instant::now() >= self.deadline
            || !self.source.unchanged_in_place()
            || self
                .actor
                .0
                .state
                .lock()
                .expect("Source worker state")
                .retirement_requested
        {
            return Err(ControlStateError::Unavailable);
        }
        Ok(())
    }
    pub(crate) async fn before_acceptance(&self) {
        self.actor.0.control_hooks.slot.get().accepting().await;
    }
    /// Rechecked after reader-lock acquisition, immediately before acceptance.
    pub(crate) fn validate(&self) -> Result<(), ControlStateError> {
        self.validate_physical()?;
        if self.proof.as_ref().is_none_or(|proof| {
            proof
                .validate_observation_freshness(crate::fragment_index_cluster::unix_ms())
                .is_err()
        }) {
            return Err(ControlStateError::Unavailable);
        }
        Ok(())
    }
}

impl SourceViewerActor {
    #[allow(dead_code)] // HTTP control transport follows the qualified actor slice.
    pub async fn control(
        &self,
        request: ControlRequestV1,
        deadline: Instant,
    ) -> Result<SourceOpenedControl, SourceWorkerError> {
        if Instant::now() >= deadline {
            return Err(SourceWorkerError::Deadline);
        }
        // A changed selection is accepted and recorded like any other ask.
        // The Source never stages a successor, so the answer says
        // `preparation: none` and a client waiting for a directed change
        // reopens at once with a fresh Start. An acknowledgement can only
        // name a slot this Source never offered, so it is refused exactly;
        // a direct owner has no rendition to control.
        if request.demand == PlaybackDemand::End
            || request.acknowledgement.is_some()
            || request.intent.is_some()
            || self.0.direct
        {
            return Err(SourceWorkerError::Unsupported);
        }
        // Validate immutable wire identity before any authority extension.
        let response = self.wait_ready(deadline).await?;
        request
            .validate(response.duration_ms, self.0.control_target_duration_ms)
            .map_err(|_| SourceWorkerError::Conflict)?;
        let bootstrap = response
            .control
            .as_ref()
            .ok_or(SourceWorkerError::Unavailable)?;
        if request.generation != bootstrap.generation
            || request.control_epoch != bootstrap.control_epoch
        {
            return Err(SourceWorkerError::Conflict);
        }
        if Instant::now() >= deadline {
            return Err(SourceWorkerError::Deadline);
        }
        // Opening the response proved this owner's authority and renewed its
        // lease; use the route that renewal returned. The acceptance fence is
        // the second, fresh proof `refresh` takes under the lifecycle gate.
        let (current_response, guard, route) =
            self.open_start_response_with_route(deadline).await?;
        if current_response.session_id != response.session_id {
            return Err(SourceWorkerError::Unavailable);
        }
        let manager = self
            .0
            .manager
            .upgrade()
            .ok_or(SourceWorkerError::Unavailable)?;
        let recipe: crate::transcode::SessionRequest =
            serde_json::from_str(&route.recipe_json).map_err(|_| SourceWorkerError::Unavailable)?;
        if !crate::media_sessions::source_session_request_is_valid(
            &recipe,
            self.0.assignment.binding().principal(),
        ) || recipe.playback_id != self.0.assignment.binding().playback_id()
            || recipe.file_id.to_string() != self.0.assignment.binding().file_id().as_str()
        {
            return Err(SourceWorkerError::Unavailable);
        }
        let mut authority = SourceControlAuthority {
            actor: self.clone(),
            source: guard
                .source
                .as_ref()
                .ok_or(SourceWorkerError::Unavailable)?,
            proof: None,
            recipe_json: &route.recipe_json,
            deadline,
        };
        let control = LocalControlRequest {
            session_id: &response.session_id,
            generation: &request.generation,
            owner_node_id: &route.owner_node_id,
            owner_epoch: request.control_epoch,
            client_instance_id: &request.client_instance_id,
            sequence: request.sequence,
            snapshot: PlaybackDemandSnapshot::from(&request),
            prepared_successor: PreparedSuccessorObservation::Inactive,
        };
        let deadline_unix_ms = crate::media_sessions::unix_ms().saturating_add(
            i64::try_from(
                deadline
                    .saturating_duration_since(Instant::now())
                    .as_millis(),
            )
            .unwrap_or(i64::MAX),
        );
        #[cfg(unix)]
        let result = if let Some(backing) = self.growing_backing() {
            backing
                .control_current(&mut authority, control, deadline_unix_ms)
                .await
        } else {
            manager
                .vod
                .control_source(&mut authority, control, deadline_unix_ms)
                .await
                .ok_or(SourceWorkerError::Unavailable)?
        };
        #[cfg(not(unix))]
        let result = manager
            .vod
            .control_source(&mut authority, control, deadline_unix_ms)
            .await
            .ok_or(SourceWorkerError::Unavailable)?;
        drop(authority);
        // This HTTP control already runs in its detached owned factory. A
        // selected native demand uses that same counted guard while its actual
        // window readers and children settle; polling an unselected track does
        // no physical work.
        let native = self
            .0
            .state
            .lock()
            .expect("Source native control")
            .native
            .clone();
        let guard = Arc::new(guard);
        let custody = resource::SourceResourceReadCustody::new(
            Arc::clone(&guard),
            Arc::clone(&self.0.resource_hooks),
        );
        let subtitle = match (
            request.selection.subtitle.mode,
            request.selection.subtitle.track,
            native,
        ) {
            (crate::playback_control::SubtitleMode::Native, Some(index), Some(tracks)) => {
                use crate::playback_control::SubtitleTrackCache as Cache;
                let demand = request.seek_target_ms.unwrap_or(request.position_ms).max(0) / 1_000;
                let reserve = Duration::from_millis(250);
                let observe_until = deadline
                    .checked_sub(reserve)
                    .unwrap_or(deadline)
                    .min(Instant::now() + Duration::from_millis(100));
                Some(match u16::try_from(index) {
                    Ok(index) if Instant::now() < observe_until => {
                        let span = tokio::time::timeout_at(
                            observe_until.into(),
                            super::super::source_subtitles::SourceNativeTracks::window_seconds(
                                &manager,
                            ),
                        )
                        .await;
                        match span {
                            Ok(span) => {
                                let readiness = tracks.readiness(index, demand, span, &custody);
                                if result.is_err() || readiness.0 != Cache::Warming {
                                    readiness
                                } else {
                                    let work = self.start_native_window_work(
                                        Arc::clone(&tracks),
                                        Arc::clone(&manager),
                                        index,
                                        demand,
                                        span,
                                        custody.clone(),
                                        deadline,
                                    );
                                    match tokio::time::timeout_at(observe_until.into(), work).await
                                    {
                                        Ok(Ok(Ok(_))) => {
                                            tracks.readiness(index, demand, span, &custody)
                                        }
                                        Ok(Ok(Err(SourceWorkerError::Unsupported))) => {
                                            (Cache::Unavailable, None)
                                        }
                                        Ok(Ok(Err(
                                            SourceWorkerError::Capacity
                                            | SourceWorkerError::Deadline,
                                        ))) => (Cache::Warming, None),
                                        Ok(Ok(Err(error))) => return Err(error),
                                        Ok(Err(_)) => return Err(SourceWorkerError::Unavailable),
                                        Err(_) => tracks.readiness(index, demand, span, &custody),
                                    }
                                }
                            }
                            Err(_) => (Cache::Warming, None),
                        }
                    }
                    Ok(_) => (Cache::Warming, None),
                    Err(_) => (Cache::Unavailable, None),
                })
            }
            _ => None,
        };
        drop(custody);
        Ok(SourceOpenedControl {
            subtitle,
            result,
            guard,
            projection: Box::new((route, current_response, recipe)),
        })
    }
}

/// One immutable physical producer; a replacement creates a fresh backing/state.
#[cfg(unix)]
#[derive(Default)]
pub(crate) struct GrowingControlState {
    pub(super) snapshot: Option<PlaybackDemandSnapshot>,
    fence: crate::playback_control::ControlState,
    presented: crate::playback_control::PresentedFrameMilestone,
    lease_expires_at_unix_ms: i64,
}

#[cfg(unix)]
impl SourceGrowingBacking {
    /// Called only by authenticated media acceptance, never readiness polling.
    pub(crate) async fn note_media_served(&self) {
        if self.is_live() {
            self.control
                .lock()
                .await
                .presented
                .activate_at(Instant::now());
        }
    }
    pub(crate) async fn control_current(
        &self,
        authority: &mut SourceControlAuthority<'_>,
        control: LocalControlRequest<'_>,
        deadline_unix_ms: i64,
    ) -> Result<LocalControlResult, ControlStateError> {
        let _lifecycle = self.lifecycle.lock().await;
        if control.session_id != self.session_id || !self.is_live() {
            return Err(growing_refused("session", self.production.failed()));
        }
        authority.refresh(&control).await?;
        let target = control.snapshot.buffer_anchor_ms();
        let files = self.production.files.lock().await;
        let range = crate::copyrange::ProducedRange::of(&files)
            .ok_or_else(|| growing_refused("origin", None))?;
        let (start, end) = super::status::growing_range_bounds(Some(range))
            .map_err(|_| growing_refused("range_bounds", None))?;
        if target < start
            || target > end
            || (target == end && control.snapshot.seek_target_ms.is_some())
            || files.segments().is_empty()
        {
            tracing::warn!(target: "plurxd::transcode", stage = "target_outside_range", target_ms = target, start_ms = start, end_ms = end, seeking = control.snapshot.seek_target_ms.is_some(), "Source growing control refused");
            return Err(ControlStateError::Unavailable);
        }
        drop(files);
        let mut state = self.control.lock().await;
        authority.before_acceptance().await;
        authority.validate()?;
        if !self.is_live()
            || crate::media_sessions::unix_ms() >= deadline_unix_ms
            || !self.owners.contains_live_assignment(authority.assignment())
        {
            return Err(growing_refused("acceptance", self.production.failed()));
        }
        let (disposition, accepted_sequence, action, platform, action_suppressed) =
            state.fence.accept(
                control.generation,
                control.owner_epoch,
                control.client_instance_id,
                control.sequence,
                crate::playback_control::ControlAcceptance::observed(
                    control.snapshot.platform(),
                    &control.prepared_successor,
                    control.snapshot.acknowledgement.as_ref(),
                    control.snapshot.request_fingerprint.as_deref(),
                    &control.snapshot.selection,
                    control.snapshot.capabilities.as_ref(),
                ),
            )?;
        let accepted = disposition == crate::playback_control::ControlDisposition::Accepted;
        let selection = if accepted {
            state.fence.observe(
                &control.snapshot.selection,
                control.snapshot.capabilities.as_ref(),
            )
        } else {
            crate::playback_control::SelectionObservation::default()
        };
        let accepted_demand = accepted.then(|| control.snapshot.clone());
        if accepted {
            let now = Instant::now();
            // This backing never restarts its producer in place. Generation,
            // epoch and the fresh state bind this stable producer-attempt tag.
            state.presented.observe_control(
                now,
                control.generation,
                control.owner_epoch,
                1,
                accepted_sequence,
                &control.snapshot,
            );
            state.snapshot = Some(control.snapshot);
            state.lease_expires_at_unix_ms = crate::media_sessions::unix_ms()
                .saturating_add(i64::from(GROWING_LEASE_TIMEOUT_MS));
        }
        let mark_rendered = state.presented.presented();
        let lease_expires_at_unix_ms = state.lease_expires_at_unix_ms;
        drop(state);
        if let Some(demand) = accepted_demand {
            self.observe_demand(demand)
                .await
                .map_err(|error| growing_refused("observe_demand", Some(error)))?;
        }
        if mark_rendered {
            self.production
                .mark_rendered()
                .await
                .map_err(|error| growing_refused("mark_rendered", Some(error)))?;
        }
        let status = self
            .status_info()
            .await
            .map_err(|_| growing_refused("status", None))?;
        Ok(LocalControlResult {
            disposition,
            accepted_sequence,
            action,
            action_suppressed,
            preparation_directive: None,
            lease_expires_at_unix_ms,
            lease_timeout_ms: GROWING_LEASE_TIMEOUT_MS,
            lease_state: "active",
            status: crate::transcode::HlsSessionInfo::Vod(Box::new(status)),
            platform,
            terminal_handoff: None,
            terminal_commit: None,
            selection,
            #[cfg(target_os = "linux")]
            finite_client_slot: None,
        })
    }
}

/// The growing copy's control refusals all answer `Unavailable`; the Source
/// log names which step and, for a stopped producer, its own failure code.
#[cfg(unix)]
fn growing_refused(stage: &'static str, reason: Option<String>) -> ControlStateError {
    tracing::warn!(target: "plurxd::transcode", stage, reason = reason.as_deref().unwrap_or(""), "Source growing control refused");
    ControlStateError::Unavailable
}

#[cfg(all(test, unix))]
mod growing_control_tests {
    use super::*;
    #[test]
    fn growing_presentation_needs_media_and_same_timeline_progress() {
        let mut state = GrowingControlState::default();
        let mut demand =
            PlaybackDemandSnapshot::test_default(crate::playback_control::ClientPlatform::Apple);
        let now = Instant::now();
        state
            .presented
            .observe_control(now, "range-a", 3, 1, 1, &demand);
        demand.position_ms += 300;
        state
            .presented
            .observe_control(now, "range-a", 3, 1, 2, &demand);
        assert!(
            !state.presented.presented(),
            "unserved observations cannot claim D1"
        );
        state.presented.activate_at(now);
        state
            .presented
            .observe_control(now, "range-a", 3, 1, 3, &demand);
        demand.position_ms += 300;
        state
            .presented
            .observe_control(now, "range-b", 3, 1, 4, &demand);
        assert!(
            !state.presented.presented(),
            "a different generation resets progress"
        );
        demand.seek_target_ms = Some(demand.position_ms);
        state
            .presented
            .observe_control(now, "range-b", 3, 1, 5, &demand);
        demand.seek_target_ms = None;
        state
            .presented
            .observe_control(now, "range-b", 3, 1, 6, &demand);
        demand.position_ms += 249;
        state
            .presented
            .observe_control(now, "range-b", 3, 1, 7, &demand);
        assert!(!state.presented.presented());
        demand.position_ms += 250;
        state
            .presented
            .observe_control(now, "range-b", 3, 1, 8, &demand);
        assert!(
            state.presented.presented(),
            "new accepted same-timeline progress crosses D1"
        );
    }
}
