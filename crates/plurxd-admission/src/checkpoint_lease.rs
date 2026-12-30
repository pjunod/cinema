//! Back the cluster's durable source checkpoints with the active job claim.

use plurx_core::error::StoreError;
use plurxd_cluster::source_attestation::CheckpointLease;

use crate::background_jobs::JobFence;

#[async_trait::async_trait]
impl CheckpointLease for JobFence {
    async fn checkpoint(&self, checkpoint: serde_json::Value) -> Result<bool, StoreError> {
        JobFence::checkpoint(self, checkpoint).await
    }

    async fn live(&self) -> bool {
        self.snapshot().await.is_some()
    }

    async fn source_checkpoint_artifacts(&self, node_id: &str) -> Result<Vec<String>, StoreError> {
        JobFence::source_checkpoint_artifacts(self, node_id).await
    }
}
