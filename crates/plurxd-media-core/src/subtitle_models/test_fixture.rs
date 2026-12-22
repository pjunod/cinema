use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use plurx_core::{
    cluster::coordination::ClusterJobAuthority,
    store::Store,
    transcode::{EncoderCaps, Pipeline},
};
use tokio_util::sync::CancellationToken;

use crate::{
    cluster::{Cluster, ClusterParts},
    subtitle_translation::{LocalWorker, ReadServices},
    transcode::TranscodeManager,
};

use super::{ModelWorker, Runtime};

#[derive(Clone)]
pub(crate) struct SubtitleWorkerFixture {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) node_id: String,
    pub(crate) runtime_cache_dir: PathBuf,
    pub(crate) shutdown: CancellationToken,
    pub(crate) subtitle_models: Arc<Runtime>,
    pub(crate) transcode: Arc<TranscodeManager>,
    server_name: String,
    cluster: Cluster,
    authority: Arc<dyn ClusterJobAuthority>,
}

impl SubtitleWorkerFixture {
    pub(crate) fn new(
        root: &Path,
        store: Arc<dyn Store>,
        node_id: &str,
        server_name: &str,
    ) -> Self {
        let cluster = Cluster::compose(
            ClusterParts::standalone(),
            &plurx_core::store::AppliedView::authority(Arc::clone(&store)),
        );
        let authority = Arc::new(cluster.jobs().clone());
        let runtime_cache_dir = root.join("runtime");
        let transcode = Arc::new(
            TranscodeManager::new(
                Arc::clone(&store),
                root.join("transcode"),
                EncoderCaps::default(),
                Pipeline::Cpu,
            )
            .with_cache_layout(
                root.join("cache"),
                runtime_cache_dir.clone(),
                root.join("subs"),
                root.join("renditions"),
                String::new(),
                node_id.to_owned(),
                Some(cluster.calls()),
                Some(cluster.directory()),
                None,
            )
            .with_serving_authority(cluster.authority()),
        );
        Self {
            store,
            node_id: node_id.to_owned(),
            runtime_cache_dir,
            shutdown: CancellationToken::new(),
            subtitle_models: Arc::new(Runtime::new(Path::new(""))),
            transcode,
            server_name: server_name.to_owned(),
            cluster,
            authority,
        }
    }

    /// The same fixture under another execution authority, such as a
    /// learner's.
    pub(crate) fn with_authority(mut self, authority: Arc<dyn ClusterJobAuthority>) -> Self {
        self.authority = authority;
        self
    }

    pub(crate) fn execution_authority(&self) -> Arc<dyn ClusterJobAuthority> {
        Arc::clone(&self.authority)
    }

    pub(crate) fn local_worker(&self) -> LocalWorker<'_> {
        LocalWorker {
            store: &self.store,
            node_id: &self.node_id,
            server_name: &self.server_name,
            models: &self.subtitle_models,
            transcode: self.transcode.as_ref(),
            reads: self.transcode.clone(),
            shutdown: &self.shutdown,
            authority: self.execution_authority(),
            cache_root: &self.runtime_cache_dir,
        }
    }

    pub(crate) fn read_services(&self) -> ReadServices<'_> {
        ReadServices {
            store: &self.store,
            runtime: &self.subtitle_models.translation,
            transcode: self.transcode.clone(),
            node_id: &self.node_id,
            boot_id: &self.subtitle_models.boot_id,
            shutdown: &self.shutdown,
        }
    }

    pub(crate) fn model_worker(&self) -> ModelWorker<'_> {
        ModelWorker {
            local: self.local_worker(),
            cluster: &self.cluster,
        }
    }
}
