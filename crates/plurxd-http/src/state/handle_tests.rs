//! [`AppState`] is a handle to its fields. These tests hold it to the value
//! semantics it had with the fields inline, and to the shape that keeps the
//! crate cheap to compile.

use std::sync::Arc;

use plurx_core::store::SqliteStore;

use super::{AppState, AppStateFields};

fn state() -> AppState {
    let base = crate::test_temp_path(format!("plurx-state-handle-{}", uuid::Uuid::new_v4()));
    crate::test_state::new(
        "test".into(),
        Arc::new(SqliteStore::open_in_memory().expect("store")),
        crate::dirs::Dirs {
            artwork: base.join("artwork"),
            transcode: base.join("transcode"),
            cache: base.join("cache"),
            subs: base.join("subs"),
            runtime_cache: base.join("runtime"),
            renditions: base.join("renditions"),
        },
        "test-node".into(),
        Default::default(),
        Default::default(),
        Arc::new(crate::logbuf::LogBuffer::new(16)),
    )
}

fn fields_address(state: &AppState) -> *const AppStateFields {
    std::ptr::from_ref::<AppStateFields>(state)
}

#[tokio::test]
async fn a_field_written_through_one_clone_is_not_seen_by_another() {
    let mut writer = state();
    let other = writer.clone();
    assert_eq!(fields_address(&writer), fields_address(&other));

    writer.node_id = "written".into();

    assert_eq!(other.node_id, "test-node");
    assert_eq!(writer.node_id, "written");
    assert_eq!(writer.clone().node_id, "written");
    assert_ne!(fields_address(&writer), fields_address(&other));
    // The copy is of the field set. What the fields point at stays shared.
    assert!(Arc::ptr_eq(&writer.store, &other.store));
    assert!(Arc::ptr_eq(&writer.transcode, &other.transcode));
}

#[tokio::test]
async fn a_handle_nobody_else_holds_is_written_in_place() {
    let mut only = state();
    let before = fields_address(&only);

    only.node_id = "written".into();
    only.https = None;

    assert_eq!(fields_address(&only), before);
    assert_eq!(only.node_id, "written");
}

#[tokio::test]
async fn a_writer_is_written_in_place_once_its_clones_are_gone() {
    let mut writer = state();
    let other = writer.clone();
    writer.node_id = "first".into();
    drop(other);
    let after_copy = fields_address(&writer);

    writer.node_id = "second".into();

    assert_eq!(fields_address(&writer), after_copy);
    assert_eq!(writer.node_id, "second");
}

#[test]
fn the_state_is_a_thread_safe_owned_clone() {
    fn thread_safe_owned_clone<T: Send + Sync + Clone + 'static>() {}
    thread_safe_owned_clone::<AppState>();
    thread_safe_owned_clone::<AppStateFields>();
}

/// The handle is exactly a shared trait object that names `Send + Sync` in
/// its own type. That is what ends the compiler's per-route proof at the
/// handle; a plain `Arc<AppStateFields>` or the fields inline bring the proof
/// back. This fails to compile if the held type changes.
#[tokio::test]
async fn the_handle_is_a_shared_trait_object_that_names_its_thread_safety() {
    let state = state();
    let held: &Arc<dyn super::HeldFields + Send + Sync> = &state.0;
    assert_eq!(Arc::strong_count(held), 1);
    assert_eq!(
        std::mem::size_of::<AppState>(),
        2 * std::mem::size_of::<usize>()
    );
}

#[tokio::test]
async fn a_replacing_helper_leaves_other_clones_as_they_were() {
    let mut writer = state();
    let other = writer.clone();
    let before = Arc::clone(&other.transcode);
    let replacement = Arc::new(crate::transcode::TranscodeManager::new(
        Arc::clone(&writer.store),
        crate::test_temp_path(format!("plurx-state-handle-{}", uuid::Uuid::new_v4())),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    ));

    writer.replace_transcode_for_test(Arc::clone(&replacement));

    assert!(Arc::ptr_eq(&writer.transcode, &replacement));
    assert!(Arc::ptr_eq(&other.transcode, &before));
    assert!(!Arc::ptr_eq(
        &writer.source_http_starts,
        &other.source_http_starts
    ));
}

#[tokio::test]
async fn the_fields_are_released_when_the_last_handle_goes() {
    let first = state();
    let second = first.clone();
    let held = Arc::downgrade(&first.0);
    drop(first);
    assert!(held.upgrade().is_some());
    drop(second);
    assert!(held.upgrade().is_none());
}
