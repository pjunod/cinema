// Included only by the daemon and HTTP startup test modules.
fn config_in(dir: &std::path::Path) -> Config {
    let mut config = Config::default();
    config.storage.data_dir = dir.to_path_buf();
    config.server.bind = "127.0.0.1:0".parse().expect("bind");
    config
}

fn store_in(dir: &std::path::Path) -> Arc<dyn plurx_core::store::Store> {
    Arc::new(SqliteStore::open(&dir.join("plurx.db")).expect("store"))
}

/// Run a closure with every event it emits captured, and hand back the log.
///
/// A `tracing` macro only evaluates its fields when a subscriber wants
/// them, so a test with no subscriber is not exercising the log line it
/// thinks it is. Reuses the buffer layer the settings page reads.
fn captured(body: impl FnOnce()) -> Arc<logbuf::LogBuffer> {
    use tracing_subscriber::prelude::*;
    let logs = Arc::new(logbuf::LogBuffer::new(64));
    let subscriber = tracing_subscriber::registry().with(logbuf::BufferLayer(Arc::clone(&logs)));
    tracing::subscriber::with_default(subscriber, body);
    logs
}
