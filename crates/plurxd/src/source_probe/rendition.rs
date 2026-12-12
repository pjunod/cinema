//! Publication operations needed by an admitted M7 fitted-copy attempt.
use plurx_core::{
    fmp4::{Init, PromotionInputs},
    vod_generation::identity::InitIdentity,
};
use plurxd_base::titlestore::Manifest;
use std::{
    io,
    path::{Path, PathBuf},
};

#[async_trait::async_trait]
pub(crate) trait RenditionFactory: Send + Sync {
    async fn create_rendition(&self, root: &Path) -> Result<Box<dyn RenditionInit>, String>;
}

#[async_trait::async_trait]
pub(crate) trait RenditionInit: Send + Sync {
    fn root(&self) -> &Path;
    fn init_path(&self) -> PathBuf;
    async fn publish_init(
        &self,
        init: &Init,
        promotion: PromotionInputs,
    ) -> Result<(InitIdentity, Init), String>;
    async fn publish_segment(
        &self,
        manifest: &mut Manifest,
        entry: u32,
        bytes: Vec<u8>,
        at_ms: i64,
    ) -> io::Result<()>;
}
