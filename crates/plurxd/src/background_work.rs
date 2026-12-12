//! Free helpers for background work that need nothing from the job
//! manager: future boxing outside the caller's frame, and the analysis
//! request generation fingerprint with its attestation token.

use plurx_core::domain::MediaFile;
use std::future::Future;
use std::pin::Pin;

// Construct each future outside its caller's poll frame. In debug builds,
// constructing worker futures by value can use stack space even on paths
// that return before reaching the construction.
#[inline(never)]
pub(crate) fn box_background_work<F: Future>(make: impl FnOnce() -> F) -> Pin<Box<F>> {
    Box::pin(make())
}

/// The attestation regime a non-forced request belongs to.
///
/// `enqueue_analysis_request` refuses a request whose `requested_generation`
/// already exists in **any** state, terminal included, so a row that failed
/// under a broken queue blocks every later request for the same file forever.
/// Moving this token moves every non-forced generation once, which lets
/// discovery re-request a library whose rows are stranded — without deleting
/// or editing a single row, so the tombstones stay as history.
///
/// Change it only when the attestation itself changes meaning, and change it
/// alongside `ATTESTATION_REGIME` and `SAMPLE_DOMAIN` in
/// `fragment_index_cluster`: this token reopens the request, and that one
/// invalidates the memo the reopened request would otherwise short-circuit to.
pub(crate) const ANALYSIS_ATTESTATION_GENERATION: &str = "source-attestation/sampled-v1";

pub(crate) fn analysis_request_generation(
    file: &MediaFile,
    component: &str,
    pipeline_version: &str,
    video_identity: &str,
    force_rebuild: bool,
) -> String {
    if force_rebuild {
        uuid::Uuid::new_v4().to_string()
    } else {
        plurx_core::segplan::argv_fingerprint(&[
            "analysis-request".to_owned(),
            file.id.to_string(),
            file.size.to_string(),
            file.mtime.to_string(),
            component.to_owned(),
            pipeline_version.to_owned(),
            // Only fragment-index work attests a source, so only its
            // generations belong to an attestation regime. Stamping this
            // on `skip_markers` as well would re-request every semantic
            // pass and republish its annotations under a new generation
            // id, for a change that has nothing to do with them.
            if component == "fragment_index" {
                ANALYSIS_ATTESTATION_GENERATION.to_owned()
            } else {
                String::new()
            },
            // The identity is part of the generation, which is what lets
            // one file hold one request per identity instead of one
            // request that tombstones the rest.
            video_identity.to_owned(),
        ])
    }
}
