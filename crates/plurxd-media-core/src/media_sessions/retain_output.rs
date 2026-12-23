use serde::{Deserialize, Serialize};

pub const RETAIN_OUTPUT_PATH: &str = "/internal/cluster/media/sessions/retain-output";
pub const RETAIN_OUTPUT_MAX_BYTES: usize = 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainOutputRelayRequest {
    pub session_id: String,
    pub expected_owner_node_id: String,
}
