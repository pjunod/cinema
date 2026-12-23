use super::MediaPoolDeps;
use plurxd_media_core::media_pool::test_support;

#[tokio::test]
async fn fresh_same_protocol_peer_quote_is_offered_and_stale_or_old_protocol_quote_is_not() {
    let state = crate::http::internal_media_sessions::output_capture_test_state();
    test_support::assert_peer_quote_admission(&MediaPoolDeps::from(&state)).await;
    state.shutdown.cancel();
}

#[tokio::test(start_paused = true)]
async fn expired_original_offer_cutoff_reports_zero_budget_and_no_candidate() {
    let state = crate::http::internal_media_sessions::output_capture_test_state();
    test_support::assert_expired_offer_cutoff(&MediaPoolDeps::from(&state)).await;
    state.shutdown.cancel();
}

#[tokio::test(start_paused = true)]
async fn contended_offer_snapshot_stage_keeps_original_activation_allowance() {
    let state = crate::http::internal_media_sessions::output_capture_test_state();
    test_support::assert_contended_offer_cutoff(&MediaPoolDeps::from(&state)).await;
    state.shutdown.cancel();
}
