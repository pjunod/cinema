use super::*;
use plurx_core::process::bounded::OriginalWorkUncertainty;
use std::{fs::File, sync::Mutex, time::Duration};

type Events = Arc<Mutex<Vec<&'static str>>>;

struct ObservedFile {
    file: Option<File>,
    events: Events,
}

impl ObservedFile {
    fn open(events: Events) -> Self {
        Self {
            file: Some(
                File::open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
                    .expect("actual File"),
            ),
            events,
        }
    }
}

impl Drop for ObservedFile {
    fn drop(&mut self) {
        drop(self.file.take());
        self.events.lock().expect("file events").push("file");
    }
}

struct ObservedKeeper(Events);

impl OriginalWorkKeeper for ObservedKeeper {
    fn retain_uncertainty(&self, _: OriginalWorkUncertainty) {}
}

impl Drop for ObservedKeeper {
    fn drop(&mut self) {
        self.0.lock().expect("keeper events").push("keeper");
    }
}

#[tokio::test]
async fn unentered_whole_input_drops_actual_file_before_same_keeper() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let file = ObservedFile::open(Arc::clone(&events));
    let keeper = Arc::new(ObservedKeeper(Arc::clone(&events)));
    let original = Arc::downgrade(&keeper);
    let input =
        bounded::with_original_work_keeper(
            keeper,
            async move { Retained::new(move || drop(file)) },
        )
        .await;
    assert!(original.upgrade().is_some());
    assert!(events.lock().expect("events").is_empty());
    // Drop the exact prebuilt queued input without ever invoking its closure.
    drop(input);
    assert_eq!(&*events.lock().expect("events"), &["file", "keeper"]);
    assert!(original.upgrade().is_none());
}

#[tokio::test]
async fn completed_unconsumed_file_result_retains_same_keeper_until_result_disposal() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let result_events = Arc::clone(&events);
    let keeper = Arc::new(ObservedKeeper(Arc::clone(&events)));
    let original = Arc::downgrade(&keeper);
    // Retain the ready JoinHandle without ever accepting its result.
    struct Unconsumed<T>(tokio::task::JoinHandle<Retained<T>>);
    let Unconsumed(task) = bounded::with_original_work_keeper(keeper, async move {
        Unconsumed(spawn_retained(move || ObservedFile::open(result_events)))
    })
    .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while !task.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("actual blocking result ready");
    assert!(original.upgrade().is_some());
    assert!(events.lock().expect("events").is_empty());
    drop(task);
    // Weak::upgrade can fail as soon as the keeper's destructor starts.
    tokio::time::timeout(Duration::from_secs(5), async {
        while events.lock().expect("events").len() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("same completed result disposed");
    assert_eq!(&*events.lock().expect("events"), &["file", "keeper"]);
    assert!(original.upgrade().is_none());
}
