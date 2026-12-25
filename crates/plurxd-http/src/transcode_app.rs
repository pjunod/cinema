//! Daemon-owned transcode HTTP tests use the normal lower library.

pub use plurxd_media_core::transcode::*;
#[path = "transcode_source_actor_app.rs"]
pub(crate) mod source_actor;

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod adaptive_attempts {
    pub(crate) use plurxd_media_core::transcode::adaptive_attempts::*;

    mod tests {
        #[tokio::test]
        async fn actual_causal_grant_endpoint_refuses_full_reply_pool_before_original_grant_mutation(
        ) {
            use crate::http::internal_media_sessions::{
                adaptive_attempt_causal_prepare_for_test, output_capture_test_state,
            };
            use std::sync::Arc;

            let mut state = output_capture_test_state();
            let transcode = Arc::clone(&state.transcode);
            let store = Arc::clone(&state.store);
            let node_id = state.node_id.clone();
            super::assert_causal_grant_endpoint_refuses_full_reply_pool(
                &transcode,
                store.as_ref(),
                &node_id,
                move |runtime| {
                    state.resource_runtime = Some(runtime);
                    state
                },
                adaptive_attempt_causal_prepare_for_test,
            )
            .await;
        }
    }
}

pub(crate) type HlsDeliveryFixture = HlsDeliveryFixtureForHost<crate::state::AppState>;

impl HlsDeliveryFixtureHost for crate::state::AppState {
    fn new_hls_delivery_host(
        store: std::sync::Arc<dyn plurx_core::store::Store>,
        dirs: crate::dirs::Dirs,
        unhooked: bool,
    ) -> Self {
        let new = if unhooked {
            Self::new_unhooked
        } else {
            crate::test_state::new
        };
        new(
            "test".into(),
            store,
            dirs,
            "test-node".into(),
            Default::default(),
            Default::default(),
            std::sync::Arc::new(crate::logbuf::LogBuffer::new(64)),
        )
    }

    fn transcode(&self) -> &std::sync::Arc<TranscodeManager> {
        &self.transcode
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #[cfg(all(unix, feature = "cluster-integration-tests"))]
    include!("transcode/rolling_grid_daemon_tests.rs");

    pub(crate) use super::activate_control_route;

    #[tokio::test]
    async fn reap_loop_finishes_a_dropped_retirement_with_truthful_cause_and_cleanup() {
        let work = crate::test_tempdir().expect("fixture root");
        super::assert_reap_loop_retirement_for_test::<crate::state::AppState>(
            work.path(),
            #[cfg(target_os = "linux")]
            crate::state::AppState::source_start_compactor,
        )
        .await;
    }

    #[tokio::test]
    async fn a_planned_chain_answers_one_revision_while_a_setting_changes() {
        let work = crate::test_tempdir().expect("work");
        super::assert_planned_chain_at_ingress_for_test(
            work.path().to_path_buf(),
            crate::http::hls::start_plan::ingress_plan,
        )
        .await;
    }

    async fn offering_worker(
        root: &std::path::Path,
    ) -> (crate::state::AppState, crate::media_pool::MediaOfferRequest) {
        let mut state = crate::http::source_actor_test_state();
        let source = root.join("source.mkv");
        std::fs::write(&source, b"source presence fixture").expect("source fixture");
        let file_id = super::seed_file_with_probe_at(
            &state.store,
            source.to_str().expect("UTF-8 source path"),
            plurx_core::domain::ProbeResult {
                container: Some("mkv".into()),
                video_codec: Some("h264".into()),
                width: Some(1280),
                height: Some(720),
                duration_ms: Some(60_000),
                ..Default::default()
            },
        )
        .await;
        let file = state
            .store
            .get_file(file_id)
            .await
            .expect("file read")
            .expect("file");
        assert!(state.availability.is_present(file_id, &source).await);
        let manager = super::media_offer_manager_for_test(
            std::sync::Arc::clone(&state.store),
            root.join("scratch"),
        );
        state.replace_transcode_for_test(manager);
        let request =
            crate::media_pool::MediaOfferRequest::new(&file, 720, 0, None, None, false, false)
                .expect("valid offer request");
        (state, request)
    }

    #[tokio::test]
    async fn active_sessions_do_not_refuse_an_eligible_media_offer() {
        let root = crate::test_tempdir().expect("offer fixture");
        let (state, request) = offering_worker(root.path()).await;

        let idle = crate::media_pool::local_offer(
            &crate::media_pool::MediaPoolDeps::from(&state),
            &request,
        )
        .await;
        assert!(idle.eligible, "fixture must offer: {:?}", idle.refusal_code);
        state
            .transcode
            .set_active_session_count_for_test(usize::MAX);
        let occupied = crate::media_pool::local_offer(
            &crate::media_pool::MediaPoolDeps::from(&state),
            &request,
        )
        .await;
        assert!(
            occupied.eligible,
            "active sessions refused the offer: {:?}",
            occupied.refusal_code
        );
        assert_eq!(occupied.refusal_code, None);
        assert_eq!(
            occupied
                .observed_egress_pressure_for_test()
                .expect("worker pressure observation"),
            None
        );
        let snapshot =
            crate::media_pool::local_snapshot(&crate::media_pool::MediaPoolDeps::from(&state))
                .await;
        assert_eq!(crate::media_pool::placement_refusal(&snapshot), None);
    }

    /// A drain refuses new placement and advertises no worker. Cancelling the
    /// drain returns the same worker to the pool.
    #[tokio::test]
    async fn a_draining_worker_offers_nothing_until_its_drain_is_cancelled() {
        let root = crate::test_tempdir().expect("offer fixture");
        let (state, request) = offering_worker(root.path()).await;
        let deps = crate::media_pool::MediaPoolDeps::from(&state);
        let offer = async || crate::media_pool::local_offer(&deps, &request).await;
        assert!(offer().await.eligible);

        let expiry = u64::try_from(crate::media_sessions::unix_ms()).expect("clock") + 60_000;
        let token = state
            .cluster
            .operations()
            .prepare_restart_fence(expiry)
            .await
            .expect("restart drain");
        let draining = offer().await;
        assert!(!draining.eligible);
        assert_eq!(draining.refusal_code.as_deref(), Some("serving_fenced"));
        assert!(draining.whole_planner_quote.is_none());
        assert!(crate::media_pool::local_snapshot(&deps)
            .await
            .adaptive_worker_quote
            .is_none());

        state
            .cluster
            .operations()
            .cancel_outage_fence(token, 0)
            .await;
        assert!(offer().await.eligible);
    }

    /// Two nodes that disagree about the request, or about the file behind it,
    /// place nothing on each other.
    #[tokio::test]
    async fn a_worker_refuses_an_offer_from_another_protocol_or_file_revision() {
        let root = crate::test_tempdir().expect("offer fixture");
        let (state, request) = offering_worker(root.path()).await;
        let deps = crate::media_pool::MediaPoolDeps::from(&state);
        let mut other_protocol = request.clone();
        other_protocol.protocol_version += 1;
        let file = state
            .store
            .get_file(request.file_id)
            .await
            .expect("file read")
            .expect("file");
        let rebuilt = |edit: fn(&mut plurx_core::domain::MediaFile)| {
            let mut file = file.clone();
            edit(&mut file);
            crate::media_pool::MediaOfferRequest::new(&file, 720, 0, None, None, false, false)
                .expect("valid offer request")
        };
        for (request, refusal) in [
            (other_protocol, "invalid_request"),
            (rebuilt(|file| file.mtime += 1), "stale_source"),
            (rebuilt(|file| file.id += 1_000), "file_missing"),
        ] {
            let offer = crate::media_pool::local_offer(&deps, &request).await;
            assert!(!offer.eligible, "{refusal}");
            assert_eq!(offer.refusal_code.as_deref(), Some(refusal));
        }
    }

    /// Use the real lower admission path while the first scratch grant is held.
    #[tokio::test]
    async fn scratch_charge_real_refusal_answers_503_through_the_http_mapper() {
        let work = crate::test_tempdir().expect("work");
        super::with_full_scratch_budget_for_test(work.path().to_path_buf(), |refusal| {
            assert_eq!(
                crate::http::hls::session_start_error_status_for_test(7, refusal),
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            );
        })
        .await;
    }
}

#[cfg(all(test, target_os = "linux"))]
mod manager_start {
    mod rolling_admission_tests {
        #[test]
        fn a_busy_node_refuses_rolling_copy_as_retryable_capacity() {
            let busy = super::super::rolling_busy_refusal_for_test();
            assert_eq!(
                crate::http::hls::session_start_error_status_for_test(3, busy),
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            );
        }
    }
}

/// A rolling start whose registration the fence refused is this node
/// losing serving authority before publication. The create answers it as
/// the serving-fence 503 it may re-admit after the outage, not the untyped
/// 500 one lab3 cold start got.
#[cfg(test)]
#[test]
fn a_fence_refused_registration_is_a_serving_fence_503() {
    assert_eq!(
        crate::http::hls::session_start_error_status_for_test(
            1,
            fence_refused_registration_error_for_test()
        ),
        axum::http::StatusCode::SERVICE_UNAVAILABLE
    );
}

#[cfg(test)]
mod manager_create {
    mod retained_recovery_tests {
        include!("transcode/manager/retained_recovery_daemon_tests.rs");
    }
}

#[cfg(test)]
mod manager_candidates {
    mod snapshot_catalog_regression {
        #[tokio::test]
        async fn prepared_sdr_and_hdr_candidates_survive_hints_selection_and_hls_admission() {
            let root = crate::test_tempdir().expect("prepared candidate projection");
            crate::transcode::assert_prepared_candidates_at_hls_admission_for_test(
                root.path(),
                crate::http::hls::processed_candidate_kept,
            )
            .await;
        }
    }
}
