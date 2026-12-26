#[cfg(test)]
use std::{
    sync::{atomic::AtomicUsize, Arc},
    time::Duration,
};

pub(crate) use plurxd_app::hls_route_hooks::HlsRouteHooks;

#[cfg(test)]
use plurxd_app::hls_route_hooks;
#[cfg(test)]
pub(super) use plurxd_app::hls_route_hooks::{HlsRouteTestHooks, NoopHlsRouteHooks};

#[cfg(test)]
use super::AppState;
#[cfg(test)]
use crate::seam_hooks::AsyncPause;

/// Records that the detached preparation candidate for one incarnation has
/// finished, when it is dropped on any of the candidate's exits.
pub(super) struct PreparationCandidateFinished<'a> {
    pub(super) hooks: &'a dyn HlsRouteHooks,
    pub(super) incarnation_id: &'a str,
}

impl Drop for PreparationCandidateFinished<'_> {
    fn drop(&mut self) {
        self.hooks
            .preparation_candidate_finished(self.incarnation_id);
    }
}

#[cfg(test)]
pub(super) fn wait_for_the_dispatched_candidate(state: &AppState, playback_id: &str) {
    hls_route_hooks::wait_for_the_dispatched_candidate(&state.hls_route_hooks, playback_id, |id| {
        super::preparation::pending_candidate_for_playback(id).is_some()
    });
}

#[cfg(test)]
pub(crate) fn pause_create_after_ask_recorded(state: &AppState) -> Arc<AsyncPause> {
    hls_route_hooks::pause_create_after_ask_recorded(&state.hls_route_hooks)
}

#[cfg(test)]
pub(crate) fn prime_prepared_successors(state: &AppState, primes: bool) {
    hls_route_hooks::prime_prepared_successors(&state.hls_route_hooks, primes)
}

#[cfg(test)]
pub(super) fn fail_next_staged_read(state: &AppState, incarnation_id: &str) {
    hls_route_hooks::fail_next_staged_read(&state.hls_route_hooks, incarnation_id)
}

#[cfg(test)]
pub(super) fn pause_before_dispatch_answer(state: &AppState, playback_id: &str) -> Arc<AsyncPause> {
    hls_route_hooks::pause_before_dispatch_answer(&state.hls_route_hooks, playback_id)
}

#[cfg(test)]
pub(super) fn delay_next_preparation_settlement(
    state: &AppState,
    incarnation_id: &str,
    delay: Duration,
) {
    hls_route_hooks::delay_next_preparation_settlement(
        &state.hls_route_hooks,
        incarnation_id,
        delay,
    )
}

#[cfg(test)]
pub(super) fn pause_before_preparation_settlement(
    state: &AppState,
    incarnation_id: &str,
) -> Arc<AsyncPause> {
    hls_route_hooks::pause_before_preparation_settlement(&state.hls_route_hooks, incarnation_id)
}

#[cfg(test)]
pub(super) fn fail_next_preparation_settlements(
    state: &AppState,
    incarnation_id: &str,
    count: usize,
) {
    hls_route_hooks::fail_next_preparation_settlements(
        &state.hls_route_hooks,
        incarnation_id,
        count,
    )
}

#[cfg(test)]
pub(super) fn untaken_preparation_settlement_faults(
    state: &AppState,
    incarnation_id: &str,
) -> usize {
    hls_route_hooks::untaken_preparation_settlement_faults(&state.hls_route_hooks, incarnation_id)
}

#[cfg(test)]
pub(super) fn take_preparation_candidate_completion(
    state: &AppState,
    incarnation_id: &str,
) -> bool {
    hls_route_hooks::take_preparation_candidate_completion(&state.hls_route_hooks, incarnation_id)
}

#[cfg(test)]
pub(super) fn fault_preparation_planning(
    state: &AppState,
    playback_id: &str,
    delay: Duration,
    refuse: bool,
) {
    hls_route_hooks::fault_preparation_planning(&state.hls_route_hooks, playback_id, delay, refuse)
}

#[cfg(test)]
pub(super) fn delay_preparation_registration(state: &AppState, playback_id: &str, delay: Duration) {
    hls_route_hooks::delay_preparation_registration(&state.hls_route_hooks, playback_id, delay)
}

#[cfg(test)]
pub(super) fn pause_before_preparation_registered(
    state: &AppState,
    playback_id: &str,
) -> Arc<AsyncPause> {
    hls_route_hooks::pause_before_preparation_registered(&state.hls_route_hooks, playback_id)
}

#[cfg(test)]
pub(super) fn pause_release_after_fence(state: &AppState, session: &str) -> Arc<AsyncPause> {
    hls_route_hooks::pause_release_after_fence(&state.hls_route_hooks, session)
}

#[cfg(test)]
pub(super) fn pause_release_after_tombstone(state: &AppState, session: &str) -> Arc<AsyncPause> {
    hls_route_hooks::pause_release_after_tombstone(&state.hls_route_hooks, session)
}

#[cfg(test)]
pub(super) fn inject_release_error(state: &AppState, session: &str) {
    hls_route_hooks::inject_release_error(&state.hls_route_hooks, session)
}

#[cfg(test)]
pub(super) fn observe_status_lookups(state: &AppState, session: &str) -> Arc<AtomicUsize> {
    hls_route_hooks::observe_status_lookups(&state.hls_route_hooks, session)
}

#[cfg(test)]
pub(super) fn pause_link_claim_after_source_validation(state: &AppState) -> Arc<AsyncPause> {
    hls_route_hooks::pause_link_claim_after_source_validation(&state.hls_route_hooks)
}

#[cfg(test)]
pub(super) fn pause_staged_link_route_result(state: &AppState) -> Arc<AsyncPause> {
    hls_route_hooks::pause_staged_link_route_result(&state.hls_route_hooks)
}
