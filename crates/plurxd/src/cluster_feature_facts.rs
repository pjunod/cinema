//! The daemon's half of cluster feature visibility: what it reads from its
//! own state for the recorder in `plurxd_cluster::cluster_features`. The
//! recorder, the state rule and the wire shape live in that crate and read
//! nothing of `AppState`; this module gathers the facts and hands them over.

use plurxd_cluster::cluster_features::{
    self, admission_verdict, CounterSampler, LocalClusterFeatures, LocalFeatureInputs,
    NodeAdmission,
};

/// The cluster-features background loop, every 15 s. It samples the
/// `plurx-core` counters into the recorder, and it keeps the ledger's
/// capacity sample fresh off every request path, so a stale Unknown reading
/// does not latch the node out of placement and no reader waits on the
/// observer: request paths read the cached sample. It holds no lease and
/// waits on nothing but the shutdown token and its own refresh budget.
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
    }
}

const ADMISSION_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);
const ADMISSION_REFRESH_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);

/// This node's admission verdict from its resource ledger's cached sample
/// (kept fresh by [`background_loop`], never on a request path).
/// `None` off Linux: the ledger opens there too, but it cannot measure
/// handles, kernel tasks or scratch by design and remote adaptive placement
/// does not run there, so there is no verdict to judge the node on.
pub(crate) fn local_admission(state: &crate::state::AppState) -> Option<NodeAdmission> {
    local_admission_from(state.resource_runtime.as_ref())
}

/// [`local_admission`] from the resource runtime alone, for callers that
/// hold the runtime handle rather than AppState.
pub(crate) fn local_admission_from(
    runtime: Option<&std::sync::Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
) -> Option<NodeAdmission> {
    let runtime = runtime?;
    admission_verdict(
        cfg!(target_os = "linux"),
        runtime
            .accounting()
            .as_ref()
            .map(|snapshot| &snapshot.capacity)
            .map_err(|_| ()),
    )
}

/// The operator toggles and applicability this node has for registry
/// features, read once per answer.
async fn feature_toggles(state: &crate::state::AppState) -> LocalFeatureInputs {
    let on = |key: &'static str| async move {
        state.applied.setting(key).await.ok().flatten().as_deref() == Some("1")
    };
    let live_tv = state.live_tv.config().await.ok().map(|config| {
        (
            config.enabled,
            config.owner_node_id == state.node_id,
            state.live_tv.device_ready(),
        )
    });
    LocalFeatureInputs {
        remote_placement: on(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED).await,
        session_takeover: on(plurx_core::store::keys::CLUSTER_SESSION_TAKEOVER_ENABLED).await,
        shared_subtitles: crate::subtitle_source::enabled(state.store.as_ref()).await,
        replica_reads: plurx_core::store::stored_switch(
            state
                .applied
                .setting(plurx_core::store::keys::BOUNDED_REPLICA_READS)
                .await
                .ok()
                .flatten()
                .as_deref(),
            state.catalogue.bounded_reads_default(),
        ),
        clock_enforced: state.cluster.clock().is_enforced(),
        live_tv,
        resource_ledger: state.resource_runtime.is_some(),
        replica_reader: state.catalogue.bounded_read_counts().is_some(),
    }
}

/// This node's answer for itself.
pub(crate) async fn local_features(state: &crate::state::AppState) -> LocalClusterFeatures {
    let now = cluster_features::now_unix();
    let inputs = feature_toggles(state).await;
    cluster_features::local_features(now, state.node_id.clone(), local_admission(state), &inputs)
}
