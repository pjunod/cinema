//! Bind the M7 publication operations to the same owned rendition directory.
use crate::{
    renditiondir::RenditionDir,
    source_probe::rendition::{RenditionFactory, RenditionInit},
};
use std::path::Path;

pub(super) struct RenditionDirs;

#[async_trait::async_trait]
impl RenditionFactory for RenditionDirs {
    async fn create_rendition(&self, root: &Path) -> Result<Box<dyn RenditionInit>, String> {
        let dir = RenditionDir::new(root);
        dir.create().await.map_err(|e| e.to_string())?;
        Ok(Box::new(dir))
    }
}
