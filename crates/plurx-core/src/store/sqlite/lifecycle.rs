//! Private ownership of SQLite operations and actual connection closure.
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::Connection;

use crate::error::StoreError;

#[derive(Default)]
struct Operations {
    closing: bool,
    active: usize,
    next_write: u64,
    /// Admission order of the writer operations that have not finished.
    writes: BTreeSet<u64>,
}

#[derive(Default)]
pub(super) struct ConnectionLifecycle {
    operations: Mutex<Operations>,
    /// Signalled when a write finishes and when the last operation does.
    finished: tokio::sync::Notify,
    pub(super) close_owner: Mutex<()>,
}
impl ConnectionLifecycle {
    /// Admit work that cannot write: a reader or an integrity check.
    pub(super) fn admit(self: &Arc<Self>) -> Result<Operation, StoreError> {
        self.admit_operation(false)
    }
    /// Admit work on the writer connection.
    pub(super) fn admit_write(self: &Arc<Self>) -> Result<Operation, StoreError> {
        self.admit_operation(true)
    }
    fn admit_operation(self: &Arc<Self>, writes: bool) -> Result<Operation, StoreError> {
        let mut state = self
            .operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closing {
            return Err(StoreError::Task("SQLite store is closing or closed".into()));
        }
        state.active = state
            .active
            .checked_add(1)
            .ok_or_else(|| StoreError::Task("SQLite operation ownership overflow".into()))?;
        let write = writes.then(|| {
            let ticket = state.next_write;
            state.next_write += 1;
            state.writes.insert(ticket);
            ticket
        });
        Ok(Operation {
            lifecycle: Arc::clone(self),
            write,
        })
    }
    pub(super) fn begin_close(&self) {
        self.operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closing = true;
    }
    pub(super) async fn wait_idle(&self) {
        self.wait_until(|state| state.active == 0).await;
    }
    /// Wait for the writes admitted before this call. Readers and later
    /// writes do not extend the wait.
    pub(super) async fn wait_admitted_writes(&self) {
        let next = self
            .operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_write;
        self.wait_until(|state| state.writes.first().is_none_or(|oldest| *oldest >= next))
            .await;
    }
    async fn wait_until(&self, done: impl Fn(&Operations) -> bool) {
        loop {
            let finished = self.finished.notified();
            tokio::pin!(finished);
            finished.as_mut().enable();
            if done(
                &self
                    .operations
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            ) {
                return;
            }
            finished.await;
        }
    }
    #[cfg(test)]
    pub(super) fn is_closing(&self) -> bool {
        self.operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .closing
    }
}

/// Moved into the actual blocking worker, never retained only by its waiter.
pub(super) struct Operation {
    lifecycle: Arc<ConnectionLifecycle>,
    write: Option<u64>,
}
impl Drop for Operation {
    fn drop(&mut self) {
        let mut state = self
            .lifecycle
            .operations
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.active -= 1;
        let wrote = self
            .write
            .is_some_and(|ticket| state.writes.remove(&ticket));
        if wrote || state.active == 0 {
            self.lifecycle.finished.notify_waiters();
        }
    }
}

pub(super) struct ConnectionSlot {
    pub(super) connection: Mutex<Option<Connection>>,
}
impl ConnectionSlot {
    pub(super) fn new(connection: Connection) -> Self {
        Self {
            connection: Mutex::new(Some(connection)),
        }
    }
    /// No operation can still be using this slot when its connection is
    /// consumed. A rusqlite close refusal returns the owned connection to the
    /// slot; it cannot turn into successful shutdown evidence.
    pub(super) fn close(&self) -> Result<(), StoreError> {
        let mut slot = self
            .connection
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(connection) = slot.take() else {
            return Ok(());
        };
        match connection.close() {
            Ok(()) => Ok(()),
            Err((connection, error)) => {
                *slot = Some(connection);
                Err(error.into())
            }
        }
    }
    #[cfg(test)]
    pub(super) fn lock(&self) -> std::sync::LockResult<ConnectionGuard<'_>> {
        match self.connection.lock() {
            Ok(guard) => Ok(ConnectionGuard(guard)),
            Err(error) => Err(std::sync::PoisonError::new(ConnectionGuard(
                error.into_inner(),
            ))),
        }
    }
    #[cfg(test)]
    pub(super) fn is_poisoned(&self) -> bool {
        self.connection.is_poisoned()
    }
}

pub(super) struct ConnectionGuard<'a>(pub(super) MutexGuard<'a, Option<Connection>>);
impl std::ops::Deref for ConnectionGuard<'_> {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        self.0.as_ref().expect("an open connection slot")
    }
}
impl std::ops::DerefMut for ConnectionGuard<'_> {
    fn deref_mut(&mut self) -> &mut Connection {
        self.0.as_mut().expect("an open connection slot")
    }
}

#[cfg(test)]
mod tests;
