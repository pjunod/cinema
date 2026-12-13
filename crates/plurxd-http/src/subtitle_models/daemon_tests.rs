use std::path::Path;

use crate::state::AppState;
use plurx_core::store::SqliteStore;

fn state(root: &Path) -> AppState {
    crate::test_state::new(
        "Subtitle manager test".into(),
        std::sync::Arc::new(SqliteStore::open_in_memory().expect("SQLite")),
        crate::dirs::Dirs {
            artwork: root.join("artwork"),
            transcode: root.join("transcode"),
            cache: root.join("cache"),
            subs: root.join("subs"),
            runtime_cache: root.join("runtime"),
            renditions: root.join("renditions"),
        },
        "worker-one".into(),
        Default::default(),
        Default::default(),
        std::sync::Arc::new(crate::logbuf::LogBuffer::new(64)),
    )
}
#[tokio::test]
async fn managed_worker_keeps_claim_execution_off_its_poll_frame() {
    let root = tempfile::tempdir().expect("subtitle worker fixture");
    let state = state(root.path());
    let shutdown = tokio_util::sync::CancellationToken::new();
    let pass = crate::background_work::box_background_work(|| {
        crate::subtitle_translation_app::worker::model_pass(&state, &shutdown)
    });
    let bytes = std::mem::size_of_val(pass.as_ref().get_ref());
    eprintln!("managed worker future: {bytes} bytes");
    assert!(
        bytes < 64 * 1024,
        "managed worker future holds {bytes} bytes before the first receipt read"
    );
}
