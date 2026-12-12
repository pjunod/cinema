//! Queue the exact preparation required for a VOD copy.

use crate::background_work::{analysis_request_generation, wake_fragment_analysis};
use crate::clock::clock_ms;
use crate::playback_viewer_demand::PlaybackViewerDemand;
use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::store::{AnalysisRequest, NewAnalysisRequest, Store};

/// Persist the exact copy recipe needed by a playback request before any
/// source read. The existing analysis worker owns attestation, indexing and
/// retries; playback keeps its usable rolling fallback while that work waits.
/// A viewer joins the resulting exact generation through a separate expiring
/// interest; ordinary discovery keeps its maintenance request class.
pub(crate) async fn enqueue_copy_preparation_for_object_with_viewer(
    store: &dyn Store,
    node_id: &str,
    file: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
    object_version: Option<&str>,
    viewer: Option<&PlaybackViewerDemand>,
) -> Result<AnalysisRequest, StoreError> {
    if let Some(viewer) = viewer {
        viewer
            .require_local_authority()
            .map_err(|error| StoreError::Task(error.to_owned()))?;
    }
    let pipeline_version = crate::ffmpeg::fragment_index_engine_digest().await;
    let video_identity = crate::fragindex::identity_for(file, video).argv_fingerprint;
    let base = analysis_request_generation(
        file,
        "fragment_index",
        &pipeline_version,
        &video_identity,
        false,
    );
    let requested_generation = match object_version {
        Some(version) => plurx_core::segplan::argv_fingerprint(&[base, version.to_owned()]),
        None => base,
    };
    let now = clock_ms();
    let live = crate::background_jobs::analysis_reconcile::live_engines_snapshot();
    let request = store
        .enqueue_analysis_request_with(
            &NewAnalysisRequest {
                request_id: uuid::Uuid::new_v4().to_string(),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                component: "fragment_index".to_owned(),
                requested_generation,
                pipeline_version,
                video_identity,
                // A viewer waiting on this preparation makes it foreground work:
                // the row says so, and the queue's playback headroom admits it
                // even when background discovery has filled the active ceiling.
                priority: if viewer.is_some() {
                    "foreground"
                } else {
                    "normal"
                }
                .to_owned(),
                trigger: if viewer.is_some() {
                    "playback"
                } else {
                    "background"
                }
                .to_owned(),
                force_rebuild: false,
                target_node_id: node_id.to_owned(),
                not_before_ms: now,
                created_at_ms: now,
            },
            live.as_deref(),
        )
        .await?;
    if let Some(viewer) = viewer {
        store
            .join_analysis_viewer(plurx_core::store::AnalysisViewerInterest {
                analysis_request_id: request.request_id.clone(),
                requested_generation: request.requested_generation.clone(),
                pipeline_version: request.pipeline_version.clone(),
                video_identity: request.video_identity.clone(),
                target_node_id: request.target_node_id.clone(),
                principal: viewer.principal.clone(),
                playback_id: viewer.playback_id.clone(),
                now_ms: clock_ms(),
            })
            .await?;
    }
    wake_fragment_analysis();
    Ok(request)
}
