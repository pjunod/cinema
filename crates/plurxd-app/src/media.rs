//! Application services shared by media entry points.

use std::path::Path;
use std::sync::Arc;

use plurx_core::store::Store;
use plurxd_base::{delivery::DirectPlays, trakt::TraktManager};
use plurxd_cluster::cluster::Cluster;
use plurxd_media_core::subtitle_source::{JobsPort, StoreAccess};
use plurxd_telemetry::playstart::{PlaystartDeps, StartAttempts, StartNotifier};

/// Retain the node's shared services for a detached playback-start notification.
pub fn playstart_deps(
    store: &Arc<dyn Store>,
    node_id: &str,
    start_attempts: &Arc<StartAttempts>,
    starts: &Arc<StartNotifier>,
    direct_plays: &Arc<DirectPlays>,
    trakt: &Arc<TraktManager>,
) -> PlaystartDeps {
    PlaystartDeps {
        store: Arc::clone(store),
        node_id: node_id.to_owned(),
        start_attempts: Arc::clone(start_attempts),
        starts: Arc::clone(starts),
        direct_plays: Arc::clone(direct_plays),
        trakt: Arc::clone(trakt),
    }
}

/// Configure stored subtitle access for the node. A lookup reads
/// `subtitles.stored_sources` only when it needs the store, so serving a
/// warm overlay generation does not read the setting.
pub fn subtitle_source_access(
    store: &Arc<dyn Store>,
    runtime_cache: &Path,
    node_id: &str,
    cluster: &Cluster,
    jobs: Arc<dyn JobsPort>,
    admissions: crate::admission::Admissions,
) -> StoreAccess {
    StoreAccess::from_setting(Arc::clone(store), runtime_cache)
        .on_node(Some(node_id))
        .with_cluster(cluster.calls(), cluster.directory())
        .with_jobs(jobs)
        .with_flight_admission(crate::subtitle_source::FlightAdmission::new(
            admissions,
            Arc::clone(store),
        ))
}
