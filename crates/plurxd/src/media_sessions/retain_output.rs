use serde::{Deserialize, Serialize};

pub(crate) const RETAIN_OUTPUT_PATH: &str = "/internal/cluster/media/sessions/retain-output";
pub(crate) const RETAIN_OUTPUT_MAX_BYTES: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RetainOutputRelayRequest {
    pub session_id: String,
    pub expected_owner_node_id: String,
}
