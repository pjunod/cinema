//! Compose daemon-only test state and install the HLS route test policy.

use std::sync::Arc;

use plurx_core::{
    adaptive_resources::runtime::NodeResourceRuntime, store::Store, transcode::EncoderCaps,
};

use crate::{dirs::Dirs, logbuf::LogBuffer, state::AppState, system_info::SystemInfo};

/// Stage admitted HLS preparation candidates without priming their
/// successors. Tests can opt in with
/// [`crate::http::hls::prime_prepared_successors`].
/// [`AppState::new_unhooked`] keeps the production no-op hooks.
pub(crate) fn new(
    server_name: String,
    store: Arc<dyn Store>,
    dirs: Dirs,
    node_id: String,
    encoder_caps: EncoderCaps,
    system: SystemInfo,
    logs: Arc<LogBuffer>,
) -> AppState {
    new_with_runtime(
        server_name,
        store,
        dirs,
        node_id,
        encoder_caps,
        system,
        logs,
        None,
    )
}

/// The same HLS test policy with the daemon's finite-serving runtime.
#[allow(clippy::too_many_arguments)]
pub(crate) fn new_with_runtime(
    server_name: String,
    store: Arc<dyn Store>,
    dirs: Dirs,
    node_id: String,
    encoder_caps: EncoderCaps,
    system: SystemInfo,
    logs: Arc<LogBuffer>,
    resource_runtime: Option<Arc<NodeResourceRuntime>>,
) -> AppState {
    let state = AppState::new_unhooked_with_runtime(
        server_name,
        store,
        dirs,
        node_id,
        encoder_caps,
        system,
        logs,
        resource_runtime,
    );
    crate::http::hls::prime_prepared_successors(&state, false);
    state
}
