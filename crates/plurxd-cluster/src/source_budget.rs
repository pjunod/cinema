//! Ambient byte allowance for readers that do not own a source lease.
//! The process-wide pressure signal wakes readers when source demand changes.

use std::{
    future::Future,
    sync::{Arc, OnceLock},
};

#[async_trait::async_trait]
pub trait SourceBudget: Send + Sync {
    async fn allowance(&self, want: usize) -> Result<usize, String>;
}

tokio::task_local! { static SOURCE_BUDGET: Arc<dyn SourceBudget>; }

pub async fn scope<T>(budget: Arc<dyn SourceBudget>, work: impl Future<Output = T>) -> T {
    SOURCE_BUDGET.scope(budget, work).await
}

pub fn current() -> Option<Arc<dyn SourceBudget>> {
    SOURCE_BUDGET.try_with(Arc::clone).ok()
}

/// The revision lets an owner detect a pressure transition that arrived
/// while it was awaiting a Store RPC, when a Notify subscription was absent.
pub struct SourcePressureSignal {
    changed: tokio::sync::Notify,
    revision: std::sync::atomic::AtomicU64,
}
impl SourcePressureSignal {
    pub fn notified(&self) -> impl std::future::Future<Output = ()> + '_ {
        self.changed.notified()
    }
    pub fn notify_waiters(&self) {
        self.revision
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        self.changed.notify_waiters();
    }
    #[cfg(target_os = "linux")]
    pub fn revision(&self) -> u64 {
        self.revision.load(std::sync::atomic::Ordering::Acquire)
    }
}
pub fn source_pressure_changed() -> &'static SourcePressureSignal {
    static CHANGED: OnceLock<SourcePressureSignal> = OnceLock::new();
    CHANGED.get_or_init(|| SourcePressureSignal {
        changed: tokio::sync::Notify::new(),
        revision: std::sync::atomic::AtomicU64::new(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::FutureExt;

    struct Limit(usize);

    #[async_trait::async_trait]
    impl SourceBudget for Limit {
        async fn allowance(&self, want: usize) -> Result<usize, String> {
            Ok(want.min(self.0))
        }
    }

    #[tokio::test]
    async fn nested_scopes_restore_the_original_budget() {
        let outer: Arc<dyn SourceBudget> = Arc::new(Limit(7));
        assert!(current().is_none());
        scope(Arc::clone(&outer), async {
            scope(Arc::new(Limit(3)), async {
                let inner = current().expect("inner budget");
                assert_eq!(inner.allowance(10).await, Ok(3));
            })
            .await;
            let restored = current().expect("outer budget");
            assert!(Arc::ptr_eq(&outer, &restored));
            assert_eq!(restored.allowance(10).await, Ok(7));
        })
        .await;
        assert!(current().is_none());
    }

    #[test]
    fn source_pressure_wakes_all_waiters_on_the_same_signal() {
        let signal = source_pressure_changed();
        let first = signal.notified();
        let second = signal.notified();
        source_pressure_changed().notify_waiters();
        assert!(first.now_or_never().is_some());
        assert!(second.now_or_never().is_some());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn source_pressure_revision_records_changes_without_a_waiter() {
        let signal = SourcePressureSignal {
            changed: tokio::sync::Notify::new(),
            revision: std::sync::atomic::AtomicU64::new(0),
        };
        signal.notify_waiters();
        signal.notify_waiters();
        assert_eq!(signal.revision(), 2);
    }
}
