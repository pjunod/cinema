//! The daemon's last word on its children: once it begins to stop, the
//! launcher starts no more of them, and whatever host runs the daemon can
//! learn of each child as it starts.
//!
//! Both launchers hold a [`Permit`] from before the spawn until the child has
//! been reported to the observer. [`close`] waits for every permit in flight,
//! so after it returns the set of children is final and a reap of the
//! daemon's descendants cannot race a new one.
use std::{
    io,
    sync::{OnceLock, PoisonError, RwLock, RwLockReadGuard},
};

type Observer = Box<dyn Fn(u32) + Send + Sync>;

/// Open until the daemon starts to stop; then closed for good.
struct Fence(RwLock<bool>);
impl Fence {
    const fn new() -> Self {
        Self(RwLock::new(false))
    }
    fn permit(&self) -> io::Result<Permit<'_>> {
        let guard = self.0.read().unwrap_or_else(PoisonError::into_inner);
        if *guard {
            return Err(io::Error::other(
                "the daemon is stopping and starts no new child processes",
            ));
        }
        Ok(Permit(guard))
    }
    fn close(&self) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = true;
    }
}

static FENCE: Fence = Fence::new();
static OBSERVER: OnceLock<Observer> = OnceLock::new();

/// Proof that the launcher may start a child. Held only across the
/// synchronous spawn and its report, never across an await.
pub(crate) struct Permit<'a>(#[allow(dead_code)] RwLockReadGuard<'a, bool>);

pub(crate) fn permit() -> io::Result<Permit<'static>> {
    FENCE.permit()
}

impl Permit<'_> {
    /// Report a started child to the observer, if one is installed.
    pub(crate) fn started(&self, pid: Option<u32>) {
        if let (Some(observer), Some(pid)) = (OBSERVER.get(), pid) {
            observer(pid);
        }
    }
}

/// Call `observer` with the pid of every child the launcher starts from now
/// on. One observer per process; returns false if one was already installed.
pub fn observe_spawns(observer: impl Fn(u32) + Send + Sync + 'static) -> bool {
    OBSERVER.set(Box::new(observer)).is_ok()
}

/// Refuse every later spawn, after letting the ones in flight finish and
/// report. Irreversible: only a stopping daemon calls it.
pub fn close() {
    FENCE.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        sync::{mpsc, Arc},
        time::Duration,
    };

    #[test]
    fn closing_waits_for_a_spawn_in_flight_and_refuses_the_next() {
        let fence = Arc::new(Fence::new());
        let (held, release) = (mpsc::channel(), mpsc::channel::<()>());
        let in_flight = {
            let fence = Arc::clone(&fence);
            let (held, release) = (held.0, release.1);
            std::thread::spawn(move || {
                let _permit = fence.permit().expect("open before the stop");
                held.send(()).expect("report");
                release.recv().expect("released");
            })
        };
        held.1.recv().expect("spawn in flight");
        let closer = {
            let fence = Arc::clone(&fence);
            std::thread::spawn(move || fence.close())
        };
        std::thread::sleep(Duration::from_millis(100));
        assert!(!closer.is_finished(), "close waits for the spawn in flight");
        release.0.send(()).expect("release");
        in_flight.join().expect("spawn thread");
        closer.join().expect("closer");
        let refused = fence.permit().err().expect("closed");
        assert!(refused.to_string().contains("stopping"), "{refused}");
    }
}
