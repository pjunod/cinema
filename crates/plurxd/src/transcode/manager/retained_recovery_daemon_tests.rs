use std::sync::Arc;

#[tokio::test]
async fn cached_output_attachment_skips_preparation_but_cold_candidate_enqueues() {
    crate::transcode::assert_cached_output_attachment_enqueue_for_test(|store, dirs| {
        Arc::new(crate::state::AppState::new(
            "fixture".into(),
            store,
            dirs,
            "fixture".into(),
            Default::default(),
            Default::default(),
            Arc::new(crate::logbuf::LogBuffer::new(64)),
        ))
    })
    .await;
}

#[tokio::test]
async fn first_preparation_seals_actual_choice_and_replay_keeps_owner() {
    crate::transcode::assert_first_preparation_seals_actual_choice_for_test(
        |store, manager| {
            let mut state = crate::http::internal_media_sessions::output_capture_test_state();
            state.store = store;
            state.replace_transcode_for_test(manager);
            state.node_id = "node".into();
            move |body| crate::http::internal_media_sessions::prepare_authorized(state, body)
        },
        crate::media_sessions::takeover_eligible_route,
    )
    .await;
}
