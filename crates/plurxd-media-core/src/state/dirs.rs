use std::path::PathBuf;

/// The daemon's managed directories across the configured storage roots.
///
/// Grouped rather than passed loose because the distinction between them
/// matters and is easy to get backwards positionally: `transcode` is scratch
/// and is wiped at every boot, while `cache` holds finished pre-transcodes
/// and must survive restarts — swapping the two would erase the cache on
/// startup and leave stale segments behind forever.
#[derive(Clone, Debug, Default)]
pub struct Dirs {
    pub artwork: PathBuf,
    pub transcode: PathBuf,
    pub cache: PathBuf,
    /// Extracted-subtitle cache (review §3.3). A sibling of the transcode
    /// cache under `cache/`, for the same reason that one is: it survives
    /// restarts, and the transcode scratch — which is cleared at boot and
    /// swept for orphans — must not contain it.
    pub subs: PathBuf,
    /// Disposable ffmpeg bookkeeping. It may be regenerated, but it must be
    /// resolved and fenced separately from live-session scratch so a symlink
    /// or bind alias cannot put scratch cleanup over another managed root.
    pub runtime_cache: PathBuf,
    /// Persistent VOD rendition bytes, including admitted copy-cache entries.
    /// Unlike `runtime_cache`, these survive restarts and cache relocation.
    pub renditions: PathBuf,
}

/// Paths belonging to the daemon's configured media storage namespaces.
pub fn configured_dirs(storage: &plurx_core::config::StorageConfig) -> Dirs {
    let (artwork, cache_root) = if storage.cache_dir.as_os_str().is_empty() {
        (
            storage.data_dir.join("artwork"),
            storage.data_dir.join("cache"),
        )
    } else {
        (storage.cache_dir.join("artwork"), storage.cache_dir.clone())
    };
    let transcode = if storage.transcode_dir.as_os_str().is_empty() {
        storage.data_dir.join("transcode")
    } else {
        storage.transcode_dir.clone()
    };
    Dirs {
        artwork,
        transcode,
        cache: cache_root.join("transcode"),
        subs: cache_root.join("subs"),
        runtime_cache: cache_root.join("runtime"),
        renditions: cache_root.join("renditions"),
    }
}
