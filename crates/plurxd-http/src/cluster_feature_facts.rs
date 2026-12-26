//! The daemon's half of cluster feature visibility: what it reads from its
//! own state for the recorder in `plurxd_cluster::cluster_features`. The
//! recorder, the state rule and the wire shape live in that crate and read
//! nothing of `AppState`; this module gathers the facts and hands them over.

use plurxd_cluster::cluster_features::{
    self, CounterSampler, LocalClusterFeatures, LocalFeatureInputs, NodeAdmission,
};

/// The cluster-features background loop, every 15 s. It samples the
/// `plurx-core` counters into the recorder, and it keeps the ledger's
/// capacity sample fresh off every request path, so a stale Unknown reading
/// does not latch the node out of placement and no reader waits on the
/// observer: request paths read the cached sample. It also samples the
/// feature toggles, which are Store reads, for the cluster status route,
/// which must answer while the Store does not. It holds no lease and waits
/// on nothing but the shutdown token and its own refresh budgets.
pub(crate) async fn background_loop(
    state: crate::state::AppState,
    shutdown: tokio_util::sync::CancellationToken,
) {
    let mut totals = CounterSampler::default();
    let mut tick = tokio::time::interval(ADMISSION_REFRESH_INTERVAL);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            () = shutdown.cancelled() => return,
            _ = tick.tick() => {}
        }
        // The plurx-core counters (replica reads, the clock guard) cannot
        // call the recorder: sample them, so their window counts carry the
        // minute they happened in (to 15 s) whether or not anyone reads.
        totals.sample(
            cluster_features::now_unix(),
            state.catalogue.bounded_read_counts(),
            &state.cluster.clock().refusals_by_cause(),
        );
        if let Some(runtime) = state.resource_runtime.as_ref() {
            let deadline = std::time::Instant::now() + ADMISSION_REFRESH_BUDGET;
            let _ = runtime.refresh_admission_capacity(deadline).await;
        }
        let sample = sample_feature_toggles(&state);
        if tokio::time::timeout(TOGGLE_SAMPLE_BUDGET, sample)
            .await
            .is_err()
        {
            tracing::debug!("sampling the feature toggles timed out; keeping the last sample");
        }
    }
}

/// Read the toggles from the Store and keep them for
/// [`cached_local_features`]. A Store that fails or does not answer leaves
/// the last sample: they are settings, so an old reading is still the best one
/// known, and reading a failure as "off" would hide a refusing feature during
/// the outage the status route is there to diagnose.
pub(crate) async fn sample_feature_toggles(state: &crate::state::AppState) {
    match feature_toggles(state).await {
        Ok(toggles) => state.peer_status_cache.store_feature_toggles(toggles),
        Err(error) => {
            tracing::debug!(%error, "sampling the feature toggles failed; keeping the last sample");
        }
    }
}

const ADMISSION_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
const ADMISSION_REFRESH_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);
const TOGGLE_SAMPLE_BUDGET: std::time::Duration = std::time::Duration::from_secs(2);

/// This node's admission verdict from its resource ledger's cached sample
/// (kept fresh by [`background_loop`], never on a request path).
/// `None` off Linux: the ledger opens there too, but it cannot measure
/// handles, kernel tasks or scratch by design and remote adaptive placement
/// does not run there, so there is no verdict to judge the node on.
pub(crate) fn local_admission(state: &crate::state::AppState) -> Option<NodeAdmission> {
    crate::media_pool::local_admission_from(state.resource_runtime.as_deref())
}

/// The operator toggles this node has for registry features, in one read.
async fn feature_toggles(
    state: &crate::state::AppState,
) -> Result<LocalFeatureInputs, plurx_core::error::StoreError> {
    use plurx_core::store::{keys, stored_switch};

    let values = state
        .applied
        .setting_values(&[
            keys::CLUSTER_MEDIA_POOL_ENABLED,
            keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
            keys::SUBTITLE_STORED_SOURCES,
            keys::BOUNDED_REPLICA_READS,
            keys::LIVE_TV_ENABLED,
        ])
        .await?;
    let value = |key: &str| values.get(key).map(String::as_str);
    let on = |key: &str| value(key) == Some("1");
    Ok(LocalFeatureInputs {
        remote_placement: on(keys::CLUSTER_MEDIA_POOL_ENABLED),
        session_takeover: on(keys::CLUSTER_SESSION_TAKEOVER_ENABLED),
        shared_subtitles: stored_switch(value(keys::SUBTITLE_STORED_SOURCES), true),
        replica_reads: stored_switch(
            value(keys::BOUNDED_REPLICA_READS),
            state.catalogue.bounded_reads_default(),
        ),
        live_tv: on(keys::LIVE_TV_ENABLED),
        ..LocalFeatureInputs::default()
    })
}

/// The inputs this process knows without a read, over `toggles`' settings.
fn with_process_facts(
    state: &crate::state::AppState,
    toggles: LocalFeatureInputs,
) -> LocalFeatureInputs {
    LocalFeatureInputs {
        clock_enforced: state.cluster.clock().is_enforced(),
        live_tv_streams: state.live_tv.held_tuner_streams(),
        resource_ledger: state.resource_runtime.is_some(),
        replica_reader: state.catalogue.bounded_read_counts().is_some(),
        ..toggles
    }
}

/// This node's answer for itself.
pub(crate) async fn local_features(state: &crate::state::AppState) -> LocalClusterFeatures {
    let now = cluster_features::now_unix();
    // An unreadable switch is reported off, as its own consumer treats it.
    let toggles = feature_toggles(state)
        .await
        .unwrap_or_else(|_| LocalFeatureInputs {
            replica_reads: state.catalogue.bounded_reads_default(),
            ..LocalFeatureInputs::default()
        });
    let inputs = with_process_facts(state, toggles);
    cluster_features::local_features(now, state.node_id.clone(), local_admission(state), &inputs)
}

/// [`local_features`] without a Store read: the recorder and the process
/// facts as they are now, over the toggles [`background_loop`] last sampled.
/// `None` until the first sample.
pub(crate) fn cached_local_features(
    state: &crate::state::AppState,
) -> Option<LocalClusterFeatures> {
    let inputs = with_process_facts(state, state.peer_status_cache.feature_toggles()?);
    Some(cluster_features::local_features(
        cluster_features::now_unix(),
        state.node_id.clone(),
        local_admission(state),
        &inputs,
    ))
}
