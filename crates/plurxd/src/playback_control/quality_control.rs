use serde::{Deserialize, Serialize};

pub(crate) const QUALITY_CONTROL_PATH: &str = "/internal/cluster/media/sessions/quality-control";
pub(crate) const QUALITY_CONTROL_MAX_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityIntentIdentity {
    pub generation: String,
    pub control_epoch: u64,
    pub client_instance_id: String,
    pub lifetime_id: String,
    pub recipe_revision: u64,
    pub accepted_sequence: u64,
}

impl QualityIntentIdentity {
    pub(crate) fn from_control(
        request: &crate::playback_control::ControlRequestV1,
    ) -> Option<Self> {
        let intent = request.intent.as_ref()?;
        Some(Self {
            generation: request.generation.clone(),
            control_epoch: request.control_epoch,
            client_instance_id: request.client_instance_id.clone(),
            lifetime_id: intent.lifetime_id.clone(),
            recipe_revision: intent.recipe_revision,
            accepted_sequence: request.sequence,
        })
    }

    fn valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.generation).is_ok()
            && uuid::Uuid::parse_str(&self.client_instance_id).is_ok()
            && self.control_epoch > 0
            && (1..=9_007_199_254_740_991).contains(&self.recipe_revision)
            && (1..=9_007_199_254_740_991).contains(&self.accepted_sequence)
            && !self.lifetime_id.is_empty()
            && self.lifetime_id.len() <= plurx_core::playback::MAX_LIFETIME_ID
            && !self.lifetime_id.bytes().any(|b| b.is_ascii_control())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum QualityControlOperation {
    Discover,
    CancelUnappended,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityControlRequest {
    pub version: u8,
    pub generation: String,
    pub control_epoch: u64,
    pub operation: QualityControlOperation,
    pub identity: Option<QualityIntentIdentity>,
}

impl QualityControlRequest {
    pub(crate) fn valid(&self) -> bool {
        self.version == 1
            && uuid::Uuid::parse_str(&self.generation).is_ok()
            && self.control_epoch > 0
            && match self.operation {
                QualityControlOperation::Discover => self.identity.is_none(),
                QualityControlOperation::CancelUnappended => {
                    self.identity.as_ref().is_some_and(|id| {
                        id.valid()
                            && id.generation == self.generation
                            && id.control_epoch == self.control_epoch
                    })
                }
            }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityControlRelayRequest {
    pub session_id: String,
    pub expected_owner_node_id: String,
    pub deadline_unix_ms: i64,
    pub request: QualityControlRequest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QualityControlResponse {
    pub version: u8,
    pub generation: String,
    pub control_epoch: u64,
    pub features: Vec<String>,
    pub outcome: String,
    pub pending_identity: Option<QualityIntentIdentity>,
}

impl QualityControlResponse {
    pub(crate) fn valid_for(&self, request: &QualityControlRequest) -> bool {
        self.version == 1
            && self.generation == request.generation
            && self.control_epoch == request.control_epoch
            && self
                .features
                .iter()
                .all(|feature| feature == "quality_cancel_v1")
            && self.pending_identity.as_ref().is_none_or(|identity| {
                identity.valid()
                    && identity.generation == request.generation
                    && identity.control_epoch == request.control_epoch
            })
            && self.features.len() <= 1
            && match request.operation {
                QualityControlOperation::Discover => {
                    matches!(self.outcome.as_str(), "supported" | "unsupported")
                }
                QualityControlOperation::CancelUnappended => matches!(
                    self.outcome.as_str(),
                    "cancel_requested" | "cancelled" | "observation_unknown" | "unsupported"
                ),
            }
            && if self.outcome == "unsupported" {
                self.features.is_empty()
            } else {
                self.features == ["quality_cancel_v1"]
            }
    }
}
