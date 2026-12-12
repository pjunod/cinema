//! Bind the M7 publication operations to the same owned rendition directory.
use crate::{
    renditiondir::{RenditionDir, INIT_NAME},
    source_probe::rendition::{RenditionFactory, RenditionInit},
};
use plurx_core::{
    fmp4::{Init, PromotionInputs},
    vod_generation::identity::InitIdentity,
};
use plurxd_base::titlestore::Manifest;
use std::{
    io,
    path::{Path, PathBuf},
};

pub(super) struct RenditionDirs;

#[async_trait::async_trait]
impl RenditionFactory for RenditionDirs {
    async fn create_rendition(&self, root: &Path) -> Result<Box<dyn RenditionInit>, String> {
        let dir = RenditionDir::new(root);
        dir.create().await.map_err(|e| e.to_string())?;
        Ok(Box::new(dir))
    }
}

#[async_trait::async_trait]
impl RenditionInit for RenditionDir {
    fn root(&self) -> &Path {
        self.path()
    }

    fn init_path(&self) -> PathBuf {
        self.path().join(INIT_NAME)
    }

    async fn publish_init(
        &self,
        init: &Init,
        promotion: PromotionInputs,
    ) -> Result<(InitIdentity, Init), String> {
        let identity = InitIdentity::establish(init, promotion).map_err(|e| e.to_string())?;
        let served = identity.served_init_for(init).map_err(|e| e.to_string())?;
        self.write_init(&served.bytes)
            .await
            .map_err(|e| e.to_string())?;
        Ok((identity, served))
    }

    async fn publish_segment(
        &self,
        manifest: &mut Manifest,
        entry: u32,
        bytes: Vec<u8>,
        at_ms: i64,
    ) -> io::Result<()> {
        self.materialize_owned(manifest, entry, bytes, at_ms, None)
            .await
    }
}
