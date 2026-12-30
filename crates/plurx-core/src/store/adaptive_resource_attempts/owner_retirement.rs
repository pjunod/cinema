//! Deleting an account that has adaptive playback history.
//!
//! The ledger outlives the account: its rows are receipts, and the triggers in
//! [`super::schema`] refuse any write to a native request or lease that a
//! ledger row still names. Deleting a user runs `media_sessions_local_owner_delete`,
//! which fails the account's requests and expires its leases, so those
//! triggers aborted the deletion of every account that had ever used adaptive
//! playback, however long ago it ended.
//!
//! Once every attempt is closed and its route has ended there is nothing left
//! to protect. The deletion then detaches the two triggers in its way and puts
//! them back in the same transaction, as the session-layout rebuild does. The
//! committed schema never changes, so a node running an older build, which
//! compares these objects byte for byte, is unaffected, and so is a rollback.
//! While any attempt is still open the account is not deleted at all.
use super::schema::{self, Layout, OutageFence};

/// [`ledger_sql`]: this database has no adaptive ledger.
pub(crate) const ABSENT: i64 = 0;
/// [`ledger_sql`]: the ledger has exactly the objects this build knows. Any
/// other shape keeps all its fences.
pub(crate) const RECOGNIZED: i64 = 2;

/// Whether account `$1` has any adaptive history. Only for a ledger that is
/// [`RECOGNIZED`].
pub(crate) const HAS_HISTORY: &str =
    "SELECT EXISTS(SELECT 1 FROM media_resource_requests WHERE owner_key='local:'||$1) AS count";

/// An attempt of account `$1` that a worker may still be running or releasing.
const OPEN_WORK: &str =
    "EXISTS(SELECT 1 FROM media_resource_attempts a WHERE a.owner_key='local:'||$1 \
     AND (a.phase!='closed' OR EXISTS(SELECT 1 FROM media_sessions s \
       WHERE s.incarnation_id=a.route_incarnation_id AND s.state!='ended')))";

/// Whether account `$1` has such an attempt. Only for a ledger that is not
/// [`ABSENT`].
pub(crate) fn has_open_work() -> String {
    format!("SELECT {OPEN_WORK} AS count")
}

/// The triggers on the rows an account deletion changes.
const IN_THE_WAY: [&str; 2] = ["media_resource_root_update", "media_resource_lease_update"];

/// One account deletion: `delete` binds the user ID as `$1`, the others bind
/// nothing, and all of it is one transaction.
pub(crate) struct Plan {
    pub before: Vec<String>,
    pub delete: String,
    pub after: Vec<String>,
}

/// Which ledger this database has. It reads only the catalog, so it is valid
/// whether or not the optional tables exist.
pub(crate) fn ledger_sql(outage: OutageFence) -> String {
    format!(
        "SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='media_resource_attempts') THEN {ABSENT} \
         WHEN ({}) AND ({}) THEN {RECOGNIZED} ELSE 1 END AS count",
        schema::exact_objects_guard_for(Layout::Principal, outage),
        schema::session_shape_guard_for(Layout::Principal, outage),
    )
}

pub(crate) fn plan(outage: OutageFence, ledger: i64, has_history: bool, delete: &str) -> Plan {
    let mut plan = Plan {
        before: Vec::new(),
        delete: delete.to_owned(),
        after: Vec::new(),
    };
    if ledger != ABSENT {
        plan.delete = format!("{delete} AND NOT {OPEN_WORK}");
    }
    if ledger == RECOGNIZED && has_history {
        let intact = schema::assertion(&schema::ready_guard_for(Layout::Principal, outage));
        plan.before.push(intact.clone());
        for (name, sql) in schema::trigger_objects(Layout::Principal) {
            if IN_THE_WAY.contains(&name.as_str()) {
                plan.before.push(format!("DROP TRIGGER {name}"));
                plan.after.push(sql);
            }
        }
        plan.after.push(intact);
    }
    plan
}
