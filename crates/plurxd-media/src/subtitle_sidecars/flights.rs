//! The extraction flights shared by subtitle publishers and cache eviction.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

/// A producer and the completed result its waiters can share.
pub struct Extraction {
    pub result: tokio::sync::Mutex<Option<Result<PathBuf, String>>>,
    pub ready: tokio::sync::Notify,
    /// Set once any caller with a viewer waiting starts or joins the flight.
    /// The producer's CPU admission re-reads it while it waits, so a flight a
    /// background caller started stops waiting as background work.
    foreground: std::sync::atomic::AtomicBool,
}

impl Extraction {
    pub fn new(foreground: bool) -> Self {
        Self {
            result: tokio::sync::Mutex::new(None),
            ready: tokio::sync::Notify::new(),
            foreground: std::sync::atomic::AtomicBool::new(foreground),
        }
    }

    pub fn want_foreground(&self) {
        self.foreground
            .store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn foreground_wanted(&self) -> bool {
        self.foreground.load(std::sync::atomic::Ordering::Acquire)
    }
}

type Extractions = tokio::sync::Mutex<HashMap<PathBuf, Arc<Extraction>>>;

/// Registry used for both single-flight publication and eviction checks.
pub fn extractions() -> &'static Extractions {
    static EXTRACTIONS: OnceLock<Extractions> = OnceLock::new();
    EXTRACTIONS.get_or_init(|| tokio::sync::Mutex::new(HashMap::new()))
}

/// Delete one idle sidecar chosen by the shared playback LRU. The budget owns
/// the eviction exclusion; the extraction map adds protection for legacy
/// callers that have not reached their publication reservation yet.
pub async fn evict_playback_sidecar(
    path: &Path,
    parent: &plurx_core::fs_secure::SecureDirectory,
    name: &str,
) -> std::io::Result<bool> {
    if extractions().lock().await.contains_key(path) {
        return Ok(false);
    }
    match parent.unlink_child(name).await {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error),
    }
}
