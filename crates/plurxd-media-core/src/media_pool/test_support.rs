//! Fixture operations on the actual snapshot lock and placement budget.
use super::*;

pub(super) fn snapshot(node: &str, decoders: &[&str], max_height: i64) -> MediaNodeSnapshot {
    MediaNodeSnapshot {
        retained_output_receipts: false,
        remote_processed_upgrades: false,
        prepared_output_capture: false,
        node_id: node.to_owned(),
        observed_at_unix_ms: unix_ms(),
        build: "test".to_owned(),
        protocol_version: PROTOCOL_VERSION,
        encoders: vec![EncoderOfferCapability {
            family: "software".to_owned(),
            max_target_height: max_height,
            decoders: decoders.iter().map(|value| (*value).to_owned()).collect(),
        }],
        tone_map: Vec::new(),
        hardware_slots_used: 0,
        hardware_slots_max: 0,
        software_threads_used: 0,
        software_threads_max: 4,
        scratch_bytes_free: 1_000,
        scratch_pressure: PressureBand::Idle,
        source_io_pressure: PressureBand::Idle,
        egress_pressure: PressureBand::Idle,
        io_pressure: None,
        live_waiting: false,
        background_active: false,
        io: MediaIoObservation::default(),
        live_tv_processing: false,
        live_tv_resource_processing: true,
        adaptive_worker_quote: None,
        adaptive_source_scope: false,
        adaptive_fel_prepare: false,
        adaptive_fel_stage: false,
        adaptive_fel_stage_retry: false,
        admission: None,
    }
}

#[cfg(feature = "test-support")]
impl MediaNodeSnapshot {
    pub fn software_placement_for_test(node_id: &str, observed_at_unix_ms: i64) -> Self {
        let mut snapshot = snapshot(node_id, &["h264"], 1080);
        snapshot.observed_at_unix_ms = observed_at_unix_ms;
        snapshot.build = "new-build".to_owned();
        snapshot.live_tv_resource_processing = false;
        snapshot
    }
}

#[cfg(feature = "test-support")]
impl MediaOffer {
    /// The inner option is absent when the reported egress pressure is unknown.
    pub fn observed_egress_pressure_for_test(&self) -> Option<Option<PressureBand>> {
        self.io_pressure
            .as_ref()
            .map(|pressure| pressure.egress_pressure)
    }
}

#[cfg(feature = "test-support")]
pub async fn assert_peer_quote_admission(deps: &MediaPoolDeps) {
    let peer = "peer-with-causal-grant-path";
    let quote = AdaptiveWorkerQuote {
        version: 1,
        owner_id: uuid::Uuid::new_v4(),
        serving_generation: 7,
    };
    let mut observed = snapshot(peer, &["h264"], 1080);
    observed.adaptive_worker_quote = Some(quote.clone());
    assert!(snapshot_is_bounded(&observed, peer));
    deps.media_pool.cache_snapshot_for_test(observed).await;
    // Identity only: the deadline evidence arrives with the causal grant.
    assert_eq!(
        deps.media_pool.adaptive_worker_quote(deps, peer).await,
        Some(quote.clone())
    );
    #[cfg(target_os = "linux")]
    assert!(
        !deps
            .media_pool
            .adaptive_source_scope_supported(&deps.node_id, peer, &quote)
            .await
    );
    let set = |edit: fn(&mut CachedSnapshot)| {
        let pool = std::sync::Arc::clone(&deps.media_pool);
        async move {
            edit(
                pool.snapshots
                    .write()
                    .await
                    .get_mut(peer)
                    .expect("cached peer"),
            );
        }
    };
    set(|cached| cached.snapshot.adaptive_source_scope = true).await;
    #[cfg(target_os = "linux")]
    {
        assert!(
            deps.media_pool
                .adaptive_source_scope_supported(&deps.node_id, peer, &quote)
                .await
        );
        let restarted = AdaptiveWorkerQuote {
            serving_generation: quote.serving_generation + 1,
            ..quote.clone()
        };
        assert!(
            !deps
                .media_pool
                .adaptive_source_scope_supported(&deps.node_id, peer, &restarted)
                .await
        );
    }
    set(|cached| cached.snapshot.protocol_version = PROTOCOL_VERSION - 1).await;
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, peer)
        .await
        .is_none());
    set(|cached| cached.snapshot.protocol_version = PROTOCOL_VERSION).await;
    set(|cached| {
        cached.snapshot.adaptive_worker_quote = Some(AdaptiveWorkerQuote {
            version: 1,
            owner_id: uuid::Uuid::nil(),
            serving_generation: 7,
        })
    })
    .await;
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, peer)
        .await
        .is_none());
    set(|cached| {
        cached.snapshot.adaptive_worker_quote = Some(AdaptiveWorkerQuote {
            version: 1,
            owner_id: uuid::Uuid::from_u128(1),
            serving_generation: 7,
        })
    })
    .await;
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, peer)
        .await
        .is_some());
    // A peer reporting an Unknown ceiling would refuse the attempt: it
    // is not quoted, and placement names why.
    set(|cached| {
        cached.snapshot.admission = Some(crate::cluster_features::NodeAdmission {
            can_admit: false,
            unknown_dimensions: vec!["memory".into()],
            ..Default::default()
        })
    })
    .await;
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, peer)
        .await
        .is_none());
    assert_eq!(
        deps.media_pool.placement_owner_reasons().await.get(peer),
        Some(&Some("cannot_admit"))
    );
    set(|cached| {
        cached.snapshot.admission = Some(crate::cluster_features::NodeAdmission {
            can_admit: true,
            unknown_dimensions: Vec::new(),
            ..Default::default()
        })
    })
    .await;
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, peer)
        .await
        .is_some());
    set(|cached| cached.expires_at = tokio::time::Instant::now() - Duration::from_secs(1)).await;
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, peer)
        .await
        .is_none());
    assert!(deps
        .media_pool
        .adaptive_worker_quote(deps, "never-advertised")
        .await
        .is_none());
}

pub(super) fn offer_request_for_original_budget_test() -> MediaOfferRequest {
    let mut request = MediaOfferRequest {
        protocol_version: PROTOCOL_VERSION,
        request_fingerprint: String::new(),
        file_id: 1,
        source_size: 1,
        source_mtime: 1,
        decoder: "h264".into(),
        target_height: 720,
        start_millis: 0,
        audio_index: None,
        subtitle_index: None,
        hdr10: false,
        output_contract: "hls-mpegts-v1".into(),
        scratch_bytes_required: 1,
        bounded_planning: false,
        finite_service: None,
        copy: None,
    };
    request.request_fingerprint = request.fingerprint();
    assert!(request.is_valid());
    request
}

#[cfg(feature = "test-support")]
pub async fn assert_expired_offer_cutoff(deps: &MediaPoolDeps) {
    let request = offer_request_for_original_budget_test();
    let budget = CreateStartupBudget::new(10_000);
    let original = budget.deadline - CREATE_ACTIVATION_ALLOWANCE;
    let offers = budget
        .scope(async {
            tokio::time::advance(Duration::from_millis(9_800)).await;
            assert!(tokio::time::Instant::now() > original);
            assert!(tokio::time::Instant::now() < budget.deadline);
            deps.media_pool.offers(deps, request).await
        })
        .await;
    assert_eq!(
        offers.budget_ms, 0,
        "expired placement cannot advertise a fresh200ms budget"
    );
    assert!(offers.offers.is_empty());
    assert!(offers.selected_node_id.is_none());
    assert!(
        tokio::time::Instant::now() < budget.deadline,
        "original activation time remains"
    );
}

#[cfg(feature = "test-support")]
pub async fn assert_contended_offer_cutoff(deps: &MediaPoolDeps) {
    use std::future::Future;
    use std::task::Poll;

    let competing = deps.media_pool.snapshots.write().await;
    let budget = CreateStartupBudget::new(1_000);
    budget
        .scope(async {
            tokio::time::advance(Duration::from_millis(600)).await;
            let request = offer_request_for_original_budget_test();
            let mut original = Box::pin(deps.media_pool.offers(deps, request));
            std::future::poll_fn(|cx| {
                assert!(
                    matches!(original.as_mut().poll(cx), Poll::Pending),
                    "the real original offer waits on its contended snapshot stage"
                );
                Poll::Ready(())
            })
            .await;
            tokio::time::advance(Duration::from_millis(150)).await;
            let result =
                tokio::time::timeout_at(budget.deadline - Duration::from_millis(1), original)
                    .await
                    .expect("snapshot contention cannot consume activation allowance");
            assert_eq!(result.budget_ms, 0);
            assert!(result.offers.is_empty());
            assert!(result.selected_node_id.is_none());
            assert!(tokio::time::Instant::now() < budget.deadline);
            assert!(
                deps.media_pool.snapshots.try_read().is_err(),
                "the same competing writer is still held, not artificially released"
            );
        })
        .await;
    drop(competing);
}
