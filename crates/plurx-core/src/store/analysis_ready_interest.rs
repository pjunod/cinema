//! A finished index request gives up its place in a build that has not ended.
//!
//! Publishing an index marks every submitted request for that key and target
//! `ready`, but settles only the publishing job's own waiters. When the
//! publisher is another job, such as a delivery from a peer, the request's
//! build stayed queued for a request that was already answered. A server that
//! still makes that recipe claims it and finishes at once; when none does, no
//! claim, sweep or deadline ever ended it.
//!
//! The trigger settles that waiter with its request. A queued build that
//! nobody else waits for succeeds at once. A running one is asked to stop, as
//! when its last waiter is cancelled. The finished server's row is unmapped from the build first,
//! because the build's projection writes every mapped row and would show a
//! server that has the index as queued again. The updates after the trigger
//! repair rows stranded before it existed, in the transaction that adds it.
//!
//! This is a trigger of its own because `background_job_dispatch` refuses a
//! catalogue whose publication triggers differ from its own, so editing one
//! would stop an older voter from starting. Older nodes apply this one like
//! any other.
//!
//! Standalone SQLite installs it as migration v181, Hiqlite through an
//! idempotent install step. The statement is frozen: a change needs a new
//! trigger name.

pub(crate) const SCHEMA: &str = include_str!("analysis_ready_interest.sql");

/// The trigger, then the repairs, as committed.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) fn statements() -> Vec<&'static str> {
    SCHEMA
        .split("-- next statement")
        .map(|sql| sql.trim().trim_end_matches(';'))
        .collect()
}
