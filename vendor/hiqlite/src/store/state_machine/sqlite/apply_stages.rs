//! Where the writer spent the entry it last applied (Plurx patch 40).
//!
//! The slow-apply warning has one wall-clock figure, which cannot tell a
//! statement that was compiled again from one that did more work or a writer
//! that was not running. The writer records these while it serves an entry and
//! the apply loop reads them after that entry's reply. Only the apply loop
//! clears them: the writer also serves snapshots and metadata, which can run
//! between the reply and the read. Applies are serial, so the channel orders
//! the two sides and relaxed atomics are enough.
use rusqlite::{Statement, StatementStatus};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

#[derive(Debug, Default)]
pub(crate) struct ApplyStages {
    prepare_us: AtomicU64,
    execute_us: AtomicU64,
    vm_steps: AtomicU64,
    recompiles: AtomicU64,
}

/// One entry's totals over all its statements.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ApplyStageTotals {
    /// Statement-cache lookup, and compilation when the cache missed.
    pub prepare: Duration,
    /// Binding and stepping, with any recompilation SQLite did in the step.
    pub execute: Duration,
    /// SQLite virtual-machine operations, a measure of work free of the clock.
    pub vm_steps: u64,
    /// Cached statements SQLite had to compile again before running them.
    pub recompiles: u64,
}

impl ApplyStages {
    /// Forget the previous entry. The apply loop calls this before it sends one.
    pub(crate) fn begin(&self) {
        for total in [
            &self.prepare_us,
            &self.execute_us,
            &self.vm_steps,
            &self.recompiles,
        ] {
            total.store(0, Relaxed);
        }
    }

    /// A statement came out of `prepare_cached`, which began at `started`.
    /// Clears its counters, which a cached statement keeps between runs.
    pub(crate) fn prepared(&self, started: Instant, statement: &Statement<'_>) -> Instant {
        statement.reset_status(StatementStatus::VmStep);
        statement.reset_status(StatementStatus::RePrepare);
        let now = Instant::now();
        add(&self.prepare_us, now.duration_since(started));
        now
    }

    /// That statement finished; `prepared` returned `started`.
    pub(crate) fn executed(&self, started: Instant, statement: &Statement<'_>) {
        add(&self.execute_us, started.elapsed());
        for (total, status) in [
            (&self.vm_steps, StatementStatus::VmStep),
            (&self.recompiles, StatementStatus::RePrepare),
        ] {
            // SQLite counts in 32 bits; read a wrapped sign bit as a high count.
            let count = statement.get_status(status).cast_unsigned();
            total.fetch_add(u64::from(count), Relaxed);
        }
    }

    pub(crate) fn totals(&self) -> ApplyStageTotals {
        ApplyStageTotals {
            prepare: Duration::from_micros(self.prepare_us.load(Relaxed)),
            execute: Duration::from_micros(self.execute_us.load(Relaxed)),
            vm_steps: self.vm_steps.load(Relaxed),
            recompiles: self.recompiles.load(Relaxed),
        }
    }
}

fn add(total: &AtomicU64, elapsed: Duration) {
    total.fetch_add(
        u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
        Relaxed,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(connection: &rusqlite::Connection, stages: &ApplyStages) -> ApplyStageTotals {
        stages.begin();
        let started = Instant::now();
        let mut statement = connection
            .prepare_cached("INSERT INTO media(owner) VALUES (?1)")
            .expect("statement");
        let started = stages.prepared(started, &statement);
        statement.execute(["a"]).expect("insert");
        stages.executed(started, &statement);
        stages.totals()
    }

    #[test]
    fn stages_separate_a_recompiled_statement_from_a_cached_one() {
        let connection = rusqlite::Connection::open_in_memory().expect("database");
        connection
            .execute_batch("CREATE TABLE media(owner TEXT); CREATE TABLE log(owner TEXT);")
            .expect("schema");
        let stages = ApplyStages::default();

        let first = run(&connection, &stages);
        let cached = run(&connection, &stages);
        assert_eq!((first.recompiles, cached.recompiles), (0, 0));
        assert!(first.vm_steps > 0);
        assert_eq!(
            first.vm_steps, cached.vm_steps,
            "totals must not accumulate"
        );

        connection
            .execute_batch(
                "CREATE TRIGGER media_log AFTER INSERT ON media BEGIN
                   INSERT INTO log(owner) VALUES (NEW.owner); END;",
            )
            .expect("trigger");
        let recompiled = run(&connection, &stages);
        assert_eq!(recompiled.recompiles, 1);
        assert!(recompiled.vm_steps > cached.vm_steps, "the trigger ran");
        assert_eq!(run(&connection, &stages).recompiles, 0);
    }
}
