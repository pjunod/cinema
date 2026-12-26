//! Binge plans, cinema side (docs/features/PIPELINE-CONTRACT-BINGE.md,
//! phase 2): the replicated tables that say which shows have an open plan,
//! who is in which plan, who invited whom, and what goes on the outbox when a
//! person starts, joins, leaves or ends a plan.
//!
//! - **`binge_plan_show`** mirrors Curator's `plan_shows`: one row per open
//!   plan with its show's ids. It is replaced whole, in one transaction, from
//!   a successful read, so a show leaves the mirror only when Curator stopped
//!   naming it. The same transaction ends what belonged to the plans that
//!   left: their members, holder refs and holder sends go, and their pending
//!   invitations expire. `plan_shows` does not say who started a plan, so
//!   `requested_by` (the requester's wire user id) comes from the per-show
//!   `binge_status` read (`requested_by.user_id`) through
//!   [`BingeStore::binge_plan_set_requester`], and survives later refreshes.
//! - **`binge_member`** is Cinema's own record of consent. A row is
//!   `requested` from the moment a person asks to join (or accepts an
//!   invitation) until a per-user read shows them active in the plan, and
//!   only an `active` row is consent: a pending request may never be
//!   approved, so until then that person is "anyone else" (Fable D3).
//! - **`binge_invitation`** keeps who was invited; Curator only learns a
//!   count. An invitation joins only the plan it is bound to. It is bound
//!   when made for a plan the inviter started, or later, when the mirror
//!   shows an open plan for its show whose `requested_by` is the inviter. When
//!   the show's open plan was started by someone else, the inviter's start
//!   was absorbed into that plan, and the invitation expires: the inviter
//!   cannot invite people into another person's plan. An accept records a
//!   `requested` member and, if asked, queues the `binge_join` in the same
//!   transaction.
//! - **`binge_skip`** is a member's *Skip this episode*.
//! - **`binge_join_queued`** (version 2) records each `(plan, user)` whose
//!   `binge_join` settled successfully, in the settle transaction, so a user delete sends
//!   `binge_leave` only for a plan Curator may have seen them in.
//! - **`binge_holder_ref`** holds each person's precomputed `holder_ref` per
//!   open plan (an HMAC computed outside SQL), and **`binge_holder_sent`**
//!   when a `holder` event was last queued for an episode. Both are derived
//!   from state the poller recomputes, so an import does not copy them.
//!
//! Deleting a user deletes every row that names them: `users.id` can be
//! reused. The trigger reads and writes only binge tables, which no other
//! `AFTER DELETE ON users` trigger touches, so it does not depend on the
//! order SQLite fires those triggers in. The `binge_leave` a deleted member
//! sends is queued before the delete, by the watch-signal set's
//! `watch_signal_user_leave` (`watch_signal.rs`), which reads these rows and
//! the wire id while both still exist.
//!
//! The watch-signal triggers (object-set version 2) read `binge_plan_show`,
//! `binge_member` and `binge_holder_ref` to decide consent and `holder`
//! events, so both install paths install this set before them.
//!
//! All times are Unix seconds. Times and ids are always parameters; nothing
//! here calls a clock or a random generator in SQL, so every voter writes
//! the same rows.
//!
//! **Plan events** go on the watched outbox through [`BingeStore::enqueue_plan_event`]:
//! one `INSERT ... SELECT` with the phase-1 `seq` formula, then the trigger's
//! own counter catch-up, in one transaction, so a plan event is ordered with
//! the person's watch events for the show (`seq` rises per user, never below
//! the event's time in milliseconds). A plan event is the person's own
//! action, so its row carries `consent = 'action'` and is not re-checked
//! against "Send watch state to Curator" at delivery.
//!
//! **Versioned objects.** The tables, the invitee index and the user-delete
//! trigger are one set with a version in `binge_schema`, installed by the
//! shared rules of `object_set.rs`, like the watch signals.

use super::sharing::{Backend, Statement};
use crate::error::StoreError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// The SQLite migration that introduces the binge tables.
pub(crate) const SQLITE_INTRODUCED_SCHEMA: i64 = 170;

/// A pending invitation with no plan to join expires this long after it was
/// made (Fable D2).
pub const INVITATION_UNPLANNED_TTL_SECS: i64 = 7 * 86_400;

/// The rolling capability each heartbeat of a binary that sends plan-show
/// rows by the phase-2 rules advertises (`cluster_node_capabilities`). An
/// older drain re-checks the setting on every row and would fail member and
/// holder rows, so the poller fills the plan-show mirror only while every
/// node still in the cluster, any of which may come to hold the outbox
/// lease, advertises it on its current heartbeat (Fable D7). Version 2: the
/// lease owner also builds `binge_sync` snapshots, refreshes holders, and
/// re-checks a snapshot before sending it, which a `binge_v1` drain would
/// fail with the setting off or send unchecked with it on.
pub const BINGE_CAPABILITY: &str = "binge_v2";

/// A plan's `binge_sync` snapshot is replaced once it is this old. Three
/// 5-minute polls make the 15-minute cadence despite poll jitter (a 900 s
/// gate would slip to 20 minutes); Curator counts a snapshot fresh for an
/// hour from when it received it.
pub const SYNC_MIN_AGE_SECS: i64 = 840;

/// A `holder` for an episode still in progress is sent again at most this
/// often, and only when the progress moved since the last one.
pub const HOLDER_REFRESH_SECS: i64 = 86_400;

/// How long Curator keeps a hold after the last `holder` for it (its
/// `HoldFor`): progress older than this holds nothing.
pub const HOLD_SECS: i64 = 21 * 86_400;

/// The domain tag that opens every `holder_ref` HMAC input, so the key can
/// never produce the same MAC for another purpose.
const HOLDER_REF_DOMAIN: &[u8] = b"plurx/binge/holder_ref/v1";

/// A person's `holder_ref` for one plan under one watch-sync setting epoch:
/// HMAC-SHA256 under the replicated holder key of the domain tag, the plan
/// id, the person's wire user id and the epoch, each length-prefixed or
/// fixed-width so no two inputs encode alike. Stable per person, plan and
/// epoch, and the same on every node, which all read the same key. `None`
/// only for a key HMAC cannot take (it takes any length).
pub fn holder_ref(key: &[u8], plan_id: i64, user_wire_id: &str, epoch: i64) -> Option<String> {
    use hmac::{Hmac, Mac};
    let mut mac = <Hmac<sha2::Sha256> as Mac>::new_from_slice(key).ok()?;
    mac.update(&(HOLDER_REF_DOMAIN.len() as u64).to_be_bytes());
    mac.update(HOLDER_REF_DOMAIN);
    mac.update(&plan_id.to_be_bytes());
    mac.update(&(user_wire_id.len() as u64).to_be_bytes());
    mac.update(user_wire_id.as_bytes());
    mac.update(&epoch.to_be_bytes());
    Some(format!("h_{}", hex::encode(mac.finalize().into_bytes())))
}

macro_rules! plan_show_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_plan_show (\
         plan_id INTEGER PRIMARY KEY, tmdb INTEGER, imdb TEXT, requested_by TEXT, \
         refreshed_at INTEGER NOT NULL, CHECK (tmdb IS NOT NULL OR imdb IS NOT NULL)) STRICT"
    };
}
macro_rules! member_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_member (\
         plan_id INTEGER NOT NULL, user_id INTEGER NOT NULL, \
         from_season INTEGER NOT NULL, from_episode INTEGER NOT NULL, joined_at INTEGER NOT NULL, \
         state TEXT NOT NULL CHECK (state IN ('requested', 'active')), \
         PRIMARY KEY (plan_id, user_id)) STRICT"
    };
}
macro_rules! invitation_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_invitation (\
         id TEXT PRIMARY KEY, show_tmdb INTEGER, show_imdb TEXT, show_item INTEGER NOT NULL, \
         inviter INTEGER NOT NULL, invitee INTEGER NOT NULL, plan_id INTEGER, created_at INTEGER NOT NULL, \
         state TEXT NOT NULL CHECK (state IN ('pending', 'accepted', 'declined', 'expired')), \
         CHECK (show_tmdb IS NOT NULL OR show_imdb IS NOT NULL)) STRICT"
    };
}
macro_rules! invitee_index {
    () => {
        "CREATE INDEX IF NOT EXISTS binge_invitation_invitee ON binge_invitation(invitee, state)"
    };
}
macro_rules! skip_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_skip (\
         user_id INTEGER NOT NULL, item_id INTEGER NOT NULL, at INTEGER NOT NULL, \
         PRIMARY KEY (user_id, item_id)) STRICT"
    };
}
macro_rules! holder_ref_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_holder_ref (\
         plan_id INTEGER NOT NULL, user_id INTEGER NOT NULL, ref TEXT NOT NULL, \
         PRIMARY KEY (plan_id, user_id)) STRICT"
    };
}
macro_rules! holder_sent_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_holder_sent (\
         plan_id INTEGER NOT NULL, user_id INTEGER NOT NULL, item_id INTEGER NOT NULL, at INTEGER NOT NULL, \
         PRIMARY KEY (plan_id, user_id, item_id)) STRICT"
    };
}
/// A successful join stays known after outbox expiry. The marker belongs
/// to this membership and is deleted with it. Missing outbox rows alone
/// cannot distinguish a delivered join from a rejected one.
macro_rules! join_delivered_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_join_delivered AFTER UPDATE OF status ON watched_outbox \
         WHEN NEW.event='binge_join' AND OLD.status='pending' AND NEW.status='ok' BEGIN\n\
         INSERT OR IGNORE INTO binge_join_queued(plan_id,user_id) \
         SELECT plan_id,user_id FROM binge_member WHERE plan_id=NEW.plan_ref \
         AND user_id=NEW.user_ref AND joined_at<=NEW.created_at;\n\
         END"
    };
}
macro_rules! join_queued_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_join_queued (\
         plan_id INTEGER NOT NULL, user_id INTEGER NOT NULL, \
         PRIMARY KEY (plan_id, user_id)) STRICT"
    };
}
/// A deleted user's binge rows go with the user: the id can be reused, and
/// the rows name someone who is no longer there. It touches only binge
/// tables, so the firing order of the other user-delete triggers does not
/// matter. Version 1, as v170 published it.
macro_rules! user_delete_trigger_v1 {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_user_delete AFTER DELETE ON users BEGIN\n\
         DELETE FROM binge_member WHERE user_id=OLD.id;\n\
         DELETE FROM binge_invitation WHERE invitee=OLD.id OR inviter=OLD.id;\n\
         DELETE FROM binge_skip WHERE user_id=OLD.id;\n\
         DELETE FROM binge_holder_ref WHERE user_id=OLD.id;\n\
         DELETE FROM binge_holder_sent WHERE user_id=OLD.id;\n\
         END"
    };
}
/// Version 2, as v172 published it: also the user's queued-join records.
macro_rules! user_delete_trigger_v2 {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_user_delete AFTER DELETE ON users BEGIN\n\
         DELETE FROM binge_member WHERE user_id=OLD.id;\n\
         DELETE FROM binge_join_queued WHERE user_id=OLD.id;\n\
         DELETE FROM binge_invitation WHERE invitee=OLD.id OR inviter=OLD.id;\n\
         DELETE FROM binge_skip WHERE user_id=OLD.id;\n\
         DELETE FROM binge_holder_ref WHERE user_id=OLD.id;\n\
         DELETE FROM binge_holder_sent WHERE user_id=OLD.id;\n\
         END"
    };
}
/// Version 3: also the user's start intents that Curator never saw (the
/// ones it may have seen were detached by `binge_user_start_leave` before
/// the delete, so they no longer name the user).
macro_rules! user_delete_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_user_delete AFTER DELETE ON users BEGIN\n\
         DELETE FROM binge_member WHERE user_id=OLD.id;\n\
         DELETE FROM binge_join_queued WHERE user_id=OLD.id;\n\
         DELETE FROM binge_start_intent WHERE user_id=OLD.id;\n\
         DELETE FROM binge_invitation WHERE invitee=OLD.id OR inviter=OLD.id;\n\
         DELETE FROM binge_skip WHERE user_id=OLD.id;\n\
         DELETE FROM binge_holder_ref WHERE user_id=OLD.id;\n\
         DELETE FROM binge_holder_sent WHERE user_id=OLD.id;\n\
         END"
    };
}
/// Version 3: a plan a person started. Curator makes the sender of
/// `binge_start` an active member at once, but the plan id is unknown when
/// the start is queued, so the start is kept here until the poller's
/// per-show read names this person (`wire_id`) as the plan's requester.
/// `settled` is set when the start is delivered (`binge_start_settled`); the
/// poller then turns a settled intent into a `requested` member with its
/// join marker, and the usual per-user read activates it. `left_plan` marks
/// a start the person withdrew (or a deleted user's) after Curator may have
/// seen it: the poller sends `binge_leave` by `wire_id` once the plan id is
/// known. `user_id` is `NULL` once the user is deleted (ids are reused).
macro_rules! start_intent_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_start_intent (\
         start_id TEXT PRIMARY KEY, user_id INTEGER, wire_id TEXT NOT NULL, show_item INTEGER NOT NULL, \
         show_tmdb INTEGER, show_imdb TEXT, from_season INTEGER NOT NULL, from_episode INTEGER NOT NULL, \
         at INTEGER NOT NULL, settled INTEGER NOT NULL DEFAULT 0 CHECK (settled IN (0, 1)), \
         left_plan INTEGER NOT NULL DEFAULT 0 CHECK (left_plan IN (0, 1)), \
         CHECK (show_tmdb IS NOT NULL OR show_imdb IS NOT NULL)) STRICT"
    };
}
/// One live start per person and show (a detached intent has no user).
macro_rules! start_intent_index {
    () => {
        "CREATE UNIQUE INDEX IF NOT EXISTS binge_start_intent_user ON binge_start_intent(user_id, show_item)"
    };
}
/// A delivered `binge_start` settles the person's intent for that show.
macro_rules! start_settled_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_start_settled AFTER UPDATE OF status ON watched_outbox \
         WHEN NEW.event='binge_start' AND OLD.status='pending' AND NEW.status='ok' BEGIN\n\
         UPDATE binge_start_intent SET settled=1 WHERE user_id=NEW.user_ref AND show_item=NEW.show_ref \
         AND at<=NEW.created_at;\n\
         END"
    };
}
/// A `binge_start` Curator refused (or an older Curator ignored) opens no
/// plan: the unsettled intent goes, and the invitations it made expire.
macro_rules! start_failed_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_start_failed AFTER UPDATE OF status ON watched_outbox \
         WHEN NEW.event='binge_start' AND OLD.status='pending' AND NEW.status='failed' BEGIN\n\
         UPDATE binge_invitation SET state='expired' WHERE inviter=NEW.user_ref AND show_item=NEW.show_ref \
         AND plan_id IS NULL AND state='pending' AND EXISTS(SELECT 1 FROM binge_start_intent x \
         WHERE x.user_id=NEW.user_ref AND x.show_item=NEW.show_ref AND x.settled=0 AND x.at<=NEW.created_at);\n\
         DELETE FROM binge_start_intent WHERE user_id=NEW.user_ref AND show_item=NEW.show_ref \
         AND settled=0 AND at<=NEW.created_at;\n\
         END"
    };
}
/// Before a user is deleted: a start Curator may have seen (settled, being
/// sent, or already withdrawn) is detached from the user id, which can be
/// reused, and marked left, so the poller still tells Curator they left.
/// The rest go with the user (`binge_user_delete`).
macro_rules! user_start_leave_trigger {
    () => {
        "CREATE TRIGGER IF NOT EXISTS binge_user_start_leave BEFORE DELETE ON users BEGIN\n\
         UPDATE binge_start_intent SET left_plan=1,user_id=NULL WHERE user_id=OLD.id AND (left_plan=1 \
         OR settled=1 OR EXISTS(SELECT 1 FROM watched_outbox o WHERE o.user_ref=OLD.id \
         AND o.event='binge_start' AND o.show_ref=binge_start_intent.show_item AND o.status='pending' \
         AND o.created_at>=binge_start_intent.at AND (o.claim_until<>0 OR o.attempts>0)));\n\
         END"
    };
}

/// Outbox columns, each with the name `pragma_table_info` reports for it.
/// `plan_ref` is the Curator plan a plan event names; `consent` says why a
/// row may be sent: `setting` (the server-wide switch, re-checked at
/// delivery, the default for every watch event so far), `member` (an active
/// member's own show), `anonymous` (a `holder` row, which names no one) or
/// `action` (the person's own plan action).
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const COLUMNS: [(&str, &str, &str); 2] = [
    (
        "watched_outbox",
        "plan_ref",
        "ALTER TABLE watched_outbox ADD COLUMN plan_ref INTEGER",
    ),
    (
        "watched_outbox",
        "consent",
        "ALTER TABLE watched_outbox ADD COLUMN consent TEXT NOT NULL DEFAULT 'setting' CHECK (consent IN ('setting', 'member', 'anonymous', 'action'))",
    ),
];

/// Which of [`COLUMNS`] exist, by `table.column`.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const COLUMN_PRESENT_SQL: &str = "SELECT 'watched_outbox.' || name AS name \
     FROM pragma_table_info('watched_outbox') WHERE name IN ('plan_ref', 'consent')";

/// The version of the object set below. A release that changes any object
/// raises it (and, for SQLite, ships a migration that installs the new set).
/// Version 2 adds `binge_join_queued` (SQLite v172); version 3 the start
/// intents (SQLite v173).
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const OBJECT_SET_VERSION: i64 = 3;
macro_rules! object_set_version {
    () => {
        "3"
    };
}

macro_rules! marker_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_schema (\
         singleton INTEGER PRIMARY KEY CHECK (singleton = 1), version INTEGER NOT NULL) STRICT"
    };
}
macro_rules! marker_set {
    () => {
        marker_set!(object_set_version!())
    };
    ($version:expr) => {
        concat!(
            "INSERT INTO binge_schema(singleton, version) VALUES (1, ",
            $version,
            ") ON CONFLICT(singleton) DO UPDATE SET version = excluded.version \
             WHERE binge_schema.version < excluded.version"
        )
    };
}
/// Fails, by the marker's own `CHECK (singleton = 1)`, when the stored
/// version is higher than this binary's.
macro_rules! version_guard {
    () => {
        concat!(
            "INSERT INTO binge_schema(singleton, version) VALUES (1, 0) \
             ON CONFLICT(singleton) DO UPDATE SET singleton = \
             CASE WHEN binge_schema.version > ",
            object_set_version!(),
            " THEN 0 ELSE 1 END"
        )
    };
}

/// The statements every install transaction starts with.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const INSTALL_GUARD: [&str; 2] = [marker_table!(), version_guard!()];

/// The installed object-set version, as `count`.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const VERSION_SQL: &str =
    "SELECT version AS count FROM binge_schema WHERE singleton = 1";

/// The installed text of every object in [`OBJECTS`] and of the marker.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const SHAPE_SQL: &str = "SELECT name, sql FROM sqlite_master WHERE name IN \
     ('binge_plan_show', 'binge_member', 'binge_invitation', 'binge_invitation_invitee', \
      'binge_skip', 'binge_holder_ref', 'binge_holder_sent', 'binge_user_delete', \
      'binge_join_queued', 'binge_join_delivered', 'binge_start_intent', 'binge_start_intent_user', \
      'binge_start_settled', 'binge_start_failed', 'binge_user_start_leave', 'binge_schema')";

/// The marker's table name in [`SHAPE_SQL`].
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const MARKER_NAME: &str = "binge_schema";

/// The objects, in install order, after the columns.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const OBJECTS: [(&str, &str, &str); 15] = [
    ("binge_plan_show", "TABLE", plan_show_table!()),
    ("binge_member", "TABLE", member_table!()),
    ("binge_invitation", "TABLE", invitation_table!()),
    ("binge_invitation_invitee", "INDEX", invitee_index!()),
    ("binge_skip", "TABLE", skip_table!()),
    ("binge_holder_ref", "TABLE", holder_ref_table!()),
    ("binge_holder_sent", "TABLE", holder_sent_table!()),
    ("binge_user_delete", "TRIGGER", user_delete_trigger!()),
    ("binge_join_queued", "TABLE", join_queued_table!()),
    ("binge_join_delivered", "TRIGGER", join_delivered_trigger!()),
    ("binge_start_intent", "TABLE", start_intent_table!()),
    ("binge_start_intent_user", "INDEX", start_intent_index!()),
    ("binge_start_settled", "TRIGGER", start_settled_trigger!()),
    ("binge_start_failed", "TRIGGER", start_failed_trigger!()),
    (
        "binge_user_start_leave",
        "TRIGGER",
        user_start_leave_trigger!(),
    ),
];

/// The binge object set, installed by the shared versioned-set rules.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) const SET: super::object_set::ObjectSet = super::object_set::ObjectSet {
    label: "binge",
    columns: &COLUMNS,
    column_present_sql: COLUMN_PRESENT_SQL,
    backfill: None,
    objects: &OBJECTS,
    version: OBJECT_SET_VERSION,
    guard: &INSTALL_GUARD,
    marker_set: marker_set!(),
    marker_name: MARKER_NAME,
    version_sql: VERSION_SQL,
    shape_sql: SHAPE_SQL,
};

/// The SQLite migration step that introduced the set (v170, version 1).
/// Published: its text never changes.
pub(crate) const SQLITE_MIGRATION: &str = concat!(
    "ALTER TABLE watched_outbox ADD COLUMN plan_ref INTEGER;\n",
    "ALTER TABLE watched_outbox ADD COLUMN consent TEXT NOT NULL DEFAULT 'setting' CHECK (consent IN ('setting', 'member', 'anonymous', 'action'));\n",
    plan_show_table!(),
    ";\n",
    member_table!(),
    ";\n",
    invitation_table!(),
    ";\n",
    invitee_index!(),
    ";\n",
    skip_table!(),
    ";\n",
    holder_ref_table!(),
    ";\n",
    holder_sent_table!(),
    ";\n",
    user_delete_trigger_v1!(),
    ";\n",
    marker_table!(),
    ";\n",
    marker_set!("1"),
    ";\n",
);

/// The SQLite migration that installs version 2 over version 1.
pub(crate) const SQLITE_V2_SCHEMA: i64 = 172;

/// The v172 step: the queued-join table, the user-delete trigger replaced,
/// the marker raised.
pub(crate) const SQLITE_V2_MIGRATION: &str = concat!(
    join_queued_table!(),
    ";\n",
    join_delivered_trigger!(),
    ";\n",
    "DROP TRIGGER IF EXISTS binge_user_delete;\n",
    user_delete_trigger_v2!(),
    ";\n",
    marker_set!("2"),
    ";\n",
);

/// The SQLite migration that installs version 3 over version 2.
pub(crate) const SQLITE_V3_SCHEMA: i64 = 173;

/// The v173 step: the start intents, their index and triggers, the
/// user-delete trigger replaced, the marker raised.
pub(crate) const SQLITE_V3_MIGRATION: &str = concat!(
    start_intent_table!(),
    ";\n",
    start_intent_index!(),
    ";\n",
    start_settled_trigger!(),
    ";\n",
    start_failed_trigger!(),
    ";\n",
    user_start_leave_trigger!(),
    ";\n",
    "DROP TRIGGER IF EXISTS binge_user_delete;\n",
    user_delete_trigger!(),
    ";\n",
    marker_set!(),
    ";\n",
);

/// The SQL expression an import uses for an outbox column a source older
/// than [`SQLITE_INTRODUCED_SCHEMA`] does not have: no plan, and the
/// server-wide setting as the reason, which is what every row queued before
/// binge plans was sent under.
#[cfg_attr(not(feature = "hiqlite-store"), allow(dead_code))]
pub(crate) fn import_projection(
    table: &str,
    column: &str,
    schema_version: i64,
) -> Option<&'static str> {
    if schema_version >= SQLITE_INTRODUCED_SCHEMA {
        return None;
    }
    match (table, column) {
        ("watched_outbox", "plan_ref") => Some("NULL"),
        ("watched_outbox", "consent") => Some("'setting'"),
        _ => None,
    }
}

/// A season and episode, as the wire's `from`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingeEpisode {
    pub season: i64,
    pub episode: i64,
}

/// One row of Curator's `plan_shows`: an open plan and its show's ids, and
/// its requester's wire user id once a `binge_status` read has named it
/// (`plan_shows` itself does not carry it).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingePlanShow {
    pub plan_id: i64,
    pub tmdb: Option<i64>,
    pub imdb: Option<String>,
    #[serde(default)]
    pub requested_by: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BingeMemberState {
    /// Asked to join (or accepted an invitation); not consent yet.
    Requested,
    /// Shown active in the plan by Curator: consent for the plan's show.
    Active,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingeMember {
    pub plan_id: i64,
    pub user_id: i64,
    pub from: BingeEpisode,
    pub joined_at: i64,
    pub state: BingeMemberState,
}

/// What an invitation write records. The id is made by the caller. The
/// show's ids are copied from `show_item` by the store, so the plan check,
/// the binding and the join event all use the same show. With a `plan_id`,
/// the plan must be open, for that show, and started by the inviter;
/// without one, the invitation is bound later (see the module docs).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NewBingeInvitation<'a> {
    pub id: &'a str,
    pub show_item: i64,
    pub inviter: i64,
    pub invitee: i64,
    pub plan_id: Option<i64>,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BingeInvitationState {
    Pending,
    Accepted,
    Declined,
    Expired,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingeInvitation {
    pub id: String,
    pub show_item: i64,
    pub show_tmdb: Option<i64>,
    pub show_imdb: Option<String>,
    pub inviter: i64,
    pub invitee: i64,
    pub plan_id: Option<i64>,
    pub created_at: i64,
    pub state: BingeInvitationState,
}

/// The outcome of answering an invitation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InvitationAnswer {
    /// Accepted into this plan (the member row is `requested`), or declined
    /// (`plan_id` is the invitation's, if it had one).
    Done { plan_id: Option<i64> },
    /// The invitation is not bound to an open plan (the inviter's plan has
    /// not opened yet, or its show item is gone): nothing changed, ask again
    /// later.
    NoOpenPlan,
    /// Already accepted, declined or expired.
    NotPending,
    /// No invitation with this id for this person.
    NotFound,
}

/// One person's precomputed `holder_ref` for one open plan.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct BingeHolderRef {
    pub plan_id: i64,
    pub user_id: i64,
    #[serde(rename = "ref")]
    pub holder_ref: String,
}

/// A holder ref to store, with the wire id it was computed from. It is
/// stored only while that is still the person's live wire id, so a ref
/// computed for a deleted user never lands on a new user given the same
/// local id.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct WiredHolderRef {
    #[serde(flatten)]
    pub holder: BingeHolderRef,
    pub wire_id: String,
}

/// A person starting a plan on a show (`start_id` is made by the caller).
/// `invitations` are `(invitation id, invitee)`, deduplicated and capped by
/// the caller; the store drops the starter and missing users.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BingeStartRequest<'a> {
    pub start_id: &'a str,
    pub user_id: i64,
    pub show_item: i64,
    pub from: BingeEpisode,
    pub invitations: &'a [(String, i64)],
    pub at: i64,
}

/// What a start did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BingeStartOutcome {
    /// Queued, with this many invitations made.
    Started { invitations: i64 },
    /// The show already has an open plan: join it instead.
    PlanExists,
    /// This person's earlier start on the show is still waiting for
    /// Curator (or for their leave to reach it).
    AlreadyStarting,
    /// Not a show Curator can match, or the person has no wire id.
    NotStartable,
}

/// What a join did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BingeJoinOutcome {
    /// Asked to join (or resumed in) this plan.
    Asked { plan_id: i64 },
    /// The show has no open plan, or the person no wire id.
    NoOpenPlan,
    /// This person withdrew a start on the show and its leave has not
    /// reached Curator yet; a join now would be undone by that leave.
    Leaving,
}

/// What a leave did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BingeLeaveOutcome {
    /// Left this many plans on the show.
    Left { plans: usize },
    /// Withdrew a start Curator never saw: nothing is sent.
    StartCancelled,
    /// Withdrew a start Curator may have seen: `binge_leave` follows once
    /// the plan id is known.
    StartLeft,
    /// Not in a plan on the show and not starting one.
    NotMember,
}

/// A person's start that Curator has not named them requester of yet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingeStartIntent {
    pub start_id: String,
    pub show_item: i64,
    pub from: BingeEpisode,
    pub at: i64,
    /// Curator accepted the `binge_start`.
    pub settled: bool,
    /// The person withdrew it; a `binge_leave` follows once the plan is known.
    pub left: bool,
}

/// An accepted start on a show the mirror has no open plan for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingeUnplannedStart {
    pub start_id: String,
    pub tmdb: Option<i64>,
    pub imdb: Option<String>,
}

/// A plan event, as the person who acts sends it
/// (Curator `PIPELINE_CONTRACT.md` §4.8, "Plan events").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BingePlanEvent<'a> {
    /// The sender becomes the requester from `from`; who was invited stays
    /// here, Curator learns only how many.
    Start {
        from: BingeEpisode,
        invitations: i64,
    },
    /// Accept an invitation, resume a paused membership, or ask to join.
    Join {
        plan_id: i64,
        from: BingeEpisode,
        invitation: Option<&'a str>,
    },
    Leave {
        plan_id: i64,
    },
    /// From the requester, or from a Cinema admin (`admin`), who sends
    /// their own identity with `"admin": true`.
    End {
        plan_id: i64,
        admin: bool,
    },
}

impl BingePlanEvent<'_> {
    fn wire_name(&self) -> &'static str {
        match self {
            Self::Start { .. } => "binge_start",
            Self::Join { .. } => "binge_join",
            Self::Leave { .. } => "binge_leave",
            Self::End { .. } => "binge_end",
        }
    }

    /// The event's own fields. The identity, show ids, `at` and `seq` are
    /// added in SQL and win over anything named the same here.
    fn body(&self) -> serde_json::Value {
        match *self {
            Self::Start { from, invitations } => {
                serde_json::json!({"from": from, "invitations": invitations})
            }
            Self::Join {
                plan_id,
                from,
                invitation,
            } => {
                let mut body = serde_json::json!({"plan_id": plan_id, "from": from});
                if let Some(invitation) = invitation {
                    body["invitation"] = invitation.into();
                }
                body
            }
            Self::Leave { plan_id } => serde_json::json!({"plan_id": plan_id}),
            Self::End { plan_id, admin } => {
                let mut body = serde_json::json!({"plan_id": plan_id});
                if admin {
                    body["admin"] = true.into();
                }
                body
            }
        }
    }
}

/// Replicated binge-plan state, on both backends through the shared
/// [`Backend`]. Every time (`at`, `now`, `refreshed_at`, `joined_at`,
/// `created_at`) is Unix seconds.
#[async_trait]
pub trait BingeStore: Send + Sync {
    /// The open plans' shows, as last mirrored. `requested_by` is for the
    /// store's own binding: a route must not show it to anyone who is not a
    /// member of the plan.
    async fn binge_plan_shows(&self) -> Result<Vec<BingePlanShow>, StoreError>;
    /// Replace the mirror with `shows` (from a successful `plan_shows` read
    /// begun at `refreshed_at`), and end what belonged to plans that left:
    /// their holder refs and holder sends, their members who joined before
    /// the read (`joined_at < refreshed_at`; a member who joined in the
    /// read's own second is left for the next read), and their pending
    /// invitations made before the read (expired). A show without ids is
    /// skipped; a repeated plan id keeps its first row. A plan that stays
    /// keeps its known `requested_by` unless `shows` names one. Then binds
    /// and absorbs unbound invitations (see the module docs).
    async fn replace_plan_shows(
        &self,
        shows: &[BingePlanShow],
        refreshed_at: i64,
    ) -> Result<(), StoreError>;
    /// Record an open plan's requester, from the per-show `binge_status`
    /// read begun at `refreshed_at` (`requested_by.user_id`, the requester's
    /// wire user id), then bind and absorb unbound invitations for its show:
    /// one made by the requester is bound to the plan; one made by anyone
    /// else before the read expires. `false` when the plan is not mirrored.
    async fn binge_plan_set_requester(
        &self,
        plan_id: i64,
        requested_by: &str,
        refreshed_at: i64,
    ) -> Result<bool, StoreError>;

    /// The plan's members, by user id.
    async fn binge_members(&self, plan_id: i64) -> Result<Vec<BingeMember>, StoreError>;
    /// Record a join request: a new row is `requested`; an existing row keeps
    /// its state and moves its `from`. `false` when the user does not exist.
    async fn binge_member_request(
        &self,
        plan_id: i64,
        user_id: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<bool, StoreError>;
    /// Curator shows the person active in the plan: the row becomes (or is
    /// created) `active`. `true` when it changed.
    async fn binge_member_activate(
        &self,
        plan_id: i64,
        user_id: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<bool, StoreError>;
    /// The poller saw Curator show a `requested` member active at `at`: the
    /// row becomes `active` only if it is still `requested` and Curator
    /// accepted its join (`binge_join_queued`). Never creates a row, so a
    /// member who left, or a reused user id, during the read is not brought
    /// back. In the same transaction the member's history on the plan's show
    /// is queued as their own events (Curator reads positions from events
    /// only): a `watched` (`source` `mark`) for each regular episode from
    /// their `from` on that they have watched, and for one they are watching
    /// again, a `started` after it. `true` when it changed.
    async fn binge_member_confirm_active(
        &self,
        plan_id: i64,
        user_id: i64,
        at: i64,
    ) -> Result<bool, StoreError>;
    /// Remove the person from the plan. `true` when they were in it.
    async fn binge_member_leave(&self, plan_id: i64, user_id: i64) -> Result<bool, StoreError>;

    /// Record a pending invitation. `false` for a repeated id, a missing
    /// user, someone inviting themselves, a `show_item` that is not a show
    /// with an id Curator can match, or a `plan_id` that is not an open plan for the show started by the
    /// inviter. Whether the inviter may see the invitee and the show is
    /// checked by the caller (PR4's invite route), not here.
    async fn binge_invitation_create(
        &self,
        invitation: &NewBingeInvitation<'_>,
    ) -> Result<bool, StoreError>;
    /// The person's pending invitations, newest first.
    async fn binge_invitation_list_for(
        &self,
        invitee: i64,
    ) -> Result<Vec<BingeInvitation>, StoreError>;
    /// Accept into the open plan the invitation is bound to (never another
    /// plan on the show); the person becomes a `requested` member from
    /// `from`. With `queue_join`, the person's `binge_join` (naming the plan
    /// and the invitation) is queued in the same transaction, so the member
    /// row and the outbox row commit together or not at all.
    async fn binge_invitation_accept(
        &self,
        id: &str,
        invitee: i64,
        from: BingeEpisode,
        at: i64,
        queue_join: bool,
    ) -> Result<InvitationAnswer, StoreError>;
    async fn binge_invitation_decline(
        &self,
        id: &str,
        invitee: i64,
    ) -> Result<InvitationAnswer, StoreError>;
    /// Expire pending invitations still bound to no plan a week after they
    /// were made, whatever else is open on the show. Returns how many
    /// expired.
    async fn binge_invitation_expire(&self, now: i64) -> Result<usize, StoreError>;

    /// A member's *Skip this episode* (membership is checked by the caller).
    async fn binge_skip_set(&self, user_id: i64, item_id: i64, at: i64) -> Result<(), StoreError>;
    /// `true` when there was a skip to clear.
    /// It also tells Curator to wait for this person again: an `unwatched`
    /// for the episode, in the same transaction, when they are an active
    /// member and have not watched it (a watch keeps counting without the
    /// skip).
    async fn binge_skip_clear(
        &self,
        user_id: i64,
        item_id: i64,
        at: i64,
    ) -> Result<bool, StoreError>;
    /// The person's skips, as `(item_id, at)`.
    async fn binge_skips(&self, user_id: i64) -> Result<Vec<(i64, i64)>, StoreError>;

    async fn binge_holder_ref(
        &self,
        plan_id: i64,
        user_id: i64,
    ) -> Result<Option<String>, StoreError>;
    /// Every stored holder ref, by plan and user.
    async fn binge_holder_refs(&self) -> Result<Vec<BingeHolderRef>, StoreError>;
    /// Insert holder refs that are missing (or differ), only while the
    /// stored watch-sync setting epoch (`binge.watch_sync_epoch`, absent is
    /// 0) is still `epoch`: refs computed under an epoch a setting change has
    /// since replaced are never written. Nothing is deleted: within an epoch
    /// a ref never changes, the epoch change deletes them all, and a plan's
    /// or user's refs go where those end, so merges commute and one computed
    /// before a user existed cannot remove that user's ref. Refs for a plan
    /// that is not open, or whose wire id is not the user's live one (a
    /// user deleted since, whose id a new user may have), are dropped.
    /// `false` when the epoch has moved.
    async fn merge_holder_refs(
        &self,
        refs: &[WiredHolderRef],
        epoch: i64,
    ) -> Result<bool, StoreError>;
    /// Write "Send watch state to Curator" (`monarr.watched_sync`), and when
    /// that changes its value (absent is off), in the same transaction bump
    /// the watch-sync setting epoch and delete every holder ref, so no
    /// `holder` goes under a ref from before the change (Fable Q1). The
    /// caller recomputes the refs. `true` when the value changed.
    async fn put_watch_sync_setting(&self, on: bool, at: i64) -> Result<bool, StoreError>;
    /// The `requested` members of the plan whose `binge_join` for it
    /// Curator accepted: `binge_join_queued` records a join that settled
    /// `ok` for this membership, and outlives the outbox row's expiry, so a
    /// rejected join, even once purged, is never read as delivered.
    /// Only these are read by their own id, to see whether they are active.
    async fn binge_members_awaiting_activation(
        &self,
        plan_id: i64,
    ) -> Result<Vec<BingeMember>, StoreError>;
    /// Whether every node still in the cluster advertises
    /// [`BINGE_CAPABILITY`] on its current heartbeat. A server with no
    /// cluster roster always does.
    async fn binge_cluster_ready(&self) -> Result<bool, StoreError>;
    /// Whether the outbox row `outbox_id`, queued under `member` consent,
    /// still has it: its person is an active member of its plan now. A
    /// person who left (or whose plan went) since it was queued has not
    /// consented to it being sent by name.
    async fn binge_member_consent_holds(&self, outbox_id: i64) -> Result<bool, StoreError>;

    /// Start a plan on `show_item`: the start intent, the invitations and
    /// the `binge_start` (counting exactly the invitations made) in one
    /// transaction. Refused while the show has an open plan or the person
    /// already has a start on it.
    async fn binge_start(
        &self,
        start: &BingeStartRequest<'_>,
    ) -> Result<BingeStartOutcome, StoreError>;
    /// Ask to join (or resume in) the show's open plan with the lowest id:
    /// the member row (a new one `requested`; an existing one keeps its
    /// state and moves its `from`) and the `binge_join`, in one transaction.
    /// Refused while a start the person withdrew on this show still waits
    /// to send its leave, which would undo the join.
    async fn binge_join(
        &self,
        user_id: i64,
        show_item: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<BingeJoinOutcome, StoreError>;
    /// Leave every open plan on `show_item`, or withdraw a start, in one
    /// transaction whose conditions are SQL: `binge_leave` for a plan
    /// Curator may have seen the person in (active, a join it accepted, or a
    /// join being sent), a never-claimed pending join dropped instead, the
    /// member row and its marker deleted.
    async fn binge_leave(
        &self,
        user_id: i64,
        show_item: i64,
        at: i64,
    ) -> Result<BingeLeaveOutcome, StoreError>;
    /// An active member's *Skip this episode* on a regular episode of a
    /// show with an open plan: the skip and the `skipped` event in one
    /// transaction, the event only when the skip is new to this membership
    /// (a skip from before the member joined is replaced). `true` when it was.
    async fn binge_skip(
        &self,
        user_id: i64,
        episode_item: i64,
        at: i64,
    ) -> Result<bool, StoreError>;
    /// The inviter takes back a pending invitation. `true` when there was one.
    async fn binge_invitation_withdraw(&self, id: &str, inviter: i64) -> Result<bool, StoreError>;
    /// The inviter's own pending invitations, newest first.
    async fn binge_invitations_sent(
        &self,
        inviter: i64,
    ) -> Result<Vec<BingeInvitation>, StoreError>;
    /// The person's starts Curator has not named them requester of yet.
    async fn binge_start_intents(&self, user_id: i64) -> Result<Vec<BingeStartIntent>, StoreError>;
    /// After a per-show read begun at `refreshed_at` named `requested_by`
    /// (a wire id) as the requester of the open plan `plan_id`, in one
    /// transaction: a withdrawn start by that person sends `binge_leave` by
    /// wire id; a settled one becomes a `requested` member with its join
    /// marker (the per-user read then activates it); both intents go; and
    /// any other person's start on the show made before the read was
    /// absorbed into this plan and goes. Returns how many members it made.
    async fn binge_start_intents_resolve(
        &self,
        plan_id: i64,
        requested_by: &str,
        refreshed_at: i64,
    ) -> Result<usize, StoreError>;
    /// After a per-show read begun at `refreshed_at` showed the open plan
    /// `plan_id` opened by the owner (`"open": true`, no requester; Curator
    /// ADR 0033 §2 amended 2026-12-19), in one transaction: every start on
    /// its show made before the read and no longer waiting to be sent was
    /// absorbed into it ("the existing plan stands") and goes, withdrawn or
    /// not, with no `binge_leave`, since Curator made nobody a member of it;
    /// and every pending invitation on the show that is bound to no plan and
    /// was made before the read expires, since no requester will ever bind
    /// it. Their people see the opened plan and join it directly. Returns
    /// how many starts went.
    async fn binge_plan_opened(&self, plan_id: i64, refreshed_at: i64)
        -> Result<usize, StoreError>;
    /// Drop starts made a week or more before `now` that no plan named
    /// (called only after a supported read). Returns how many.
    async fn binge_start_intent_expire(&self, now: i64) -> Result<usize, StoreError>;
    /// The plans the person's `binge_leave` is still on its way to.
    async fn binge_leaving(&self, user_id: i64) -> Result<Vec<i64>, StoreError>;
    /// The starts Curator accepted whose show has no open plan in the mirror:
    /// the plan is newer than the mirror, or was over before a poll saw it.
    async fn binge_starts_unplanned(&self) -> Result<Vec<BingeUnplannedStart>, StoreError>;
    /// The plan of this accepted start is over and no poll ever named it, so
    /// nobody is in it and no leave is owed: the start goes, withdrawn or
    /// not, and the invitations it made that no plan took expire.
    async fn binge_start_over(&self, start_id: &str) -> Result<bool, StoreError>;
    /// Whether Curator took a `binge_start` from this person (under the wire
    /// id they have now) for the show in the last 30 days, which is how long
    /// a delivered outbox row is kept, they have not left the show's plan
    /// since, and the mirror has no open plan for it. Curator then already
    /// knows they asked, and may have declined.
    async fn binge_start_answered(
        &self,
        user_id: i64,
        tmdb: Option<i64>,
        imdb: Option<&str>,
    ) -> Result<bool, StoreError>;
    /// Queue a `binge_sync` snapshot for each open plan that has an active
    /// member with a wire id and no snapshot row younger than
    /// [`SYNC_MIN_AGE_SECS`], after deleting snapshot rows of plans that left
    /// the mirror and rows that old, whatever their status: at most one row
    /// per plan. Returns how many were queued.
    async fn binge_sync_enqueue(&self, now: i64) -> Result<usize, StoreError>;
    /// Whether the snapshot row `outbox_id` is still true: its plan is still
    /// open and every person it names is still an active member of it, by
    /// the same wire id, with no event newer than the entry's `seq`.
    async fn binge_sync_current(&self, outbox_id: i64) -> Result<bool, StoreError>;
    /// Delete the pending snapshot row `outbox_id`, which is no longer
    /// current. The replacement is the next [`Self::binge_sync_enqueue`]'s,
    /// made by the poller only while Curator has plans and the cluster is
    /// ready. `true` when a row was deleted.
    async fn binge_sync_drop(&self, outbox_id: i64) -> Result<bool, StoreError>;
    /// Delete every pending snapshot row: while a node in the cluster lacks
    /// the binge capability, an older drain that may take the lease would
    /// send one without checking it. Returns how many were deleted.
    async fn binge_sync_clear(&self) -> Result<usize, StoreError>;
    /// Queue a `holder` (`finished: false`) for each episode someone who is
    /// not an active member of the show's plan is watching (progress in the
    /// last [`HOLD_SECS`]) that has had no `holder` yet (they started before
    /// the plan or their ref existed), or whose last one is
    /// [`HOLDER_REFRESH_SECS`] old with progress since, and record it as
    /// sent. Returns how many were queued.
    async fn binge_holder_reconcile(&self, now: i64) -> Result<usize, StoreError>;
    /// Queue a plan event for `user_id` about the show item `show_id`, at
    /// `at` (unix seconds). `false` when the user or show does not exist or
    /// the show has no id Curator can match.
    async fn enqueue_plan_event(
        &self,
        user_id: i64,
        show_id: i64,
        event: &BingePlanEvent<'_>,
        at: i64,
    ) -> Result<bool, StoreError>;
}

fn invalid() -> StoreError {
    StoreError::Database("invalid binge plan value".into())
}

fn json<T: Serialize + ?Sized>(value: &T) -> Result<String, StoreError> {
    serde_json::to_string(value).map_err(|_| invalid())
}

fn decode<T: serde::de::DeserializeOwned>(row: &str) -> Result<T, StoreError> {
    serde_json::from_str(row).map_err(|_| invalid())
}

const MEMBER_JSON: &str = "json_object('plan_id',plan_id,'user_id',user_id,\
     'from',json_object('season',from_season,'episode',from_episode),\
     'joined_at',joined_at,'state',state)";
const INVITATION_JSON: &str = "json_object('id',id,'show_item',show_item,'show_tmdb',show_tmdb,\
     'show_imdb',show_imdb,'inviter',inviter,'invitee',invitee,'plan_id',plan_id,\
     'created_at',created_at,'state',state)";

/// For a row of `binge_invitation`: the inviter's live wire user id, the id
/// Curator knows them by and names as a plan's `requested_by`.
const INVITER_WIRE: &str = "(SELECT j.wire_id FROM jellyfin_entity_ids j \
     WHERE j.entity_kind='user' AND j.native_id=binge_invitation.inviter AND j.retired=0)";

/// For a row `p` of `binge_plan_show` and a row of `binge_invitation`: the
/// plan is for the invitation's show.
const SAME_SHOW: &str = "(p.tmdb=binge_invitation.show_tmdb OR p.imdb=binge_invitation.show_imdb)";

/// For a row of `binge_invitation`: its show item is still a show Curator
/// can match.
const SHOW_ITEM: &str = "EXISTS (SELECT 1 FROM items s WHERE s.id=binge_invitation.show_item \
     AND s.kind='show' AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL))";

/// Bind each pending, unbound invitation to the open plan for its show that
/// its inviter started; then expire one made before the read (`$1`) whose
/// show's open plan was started by someone else (the inviter's start was
/// absorbed). A plan whose requester is not known yet decides nothing.
fn bind_and_absorb(refreshed_at: i64) -> Vec<Statement> {
    vec![
        (
            format!(
                "UPDATE binge_invitation SET plan_id=(SELECT p.plan_id FROM binge_plan_show p \
                 WHERE {SAME_SHOW} AND p.requested_by={INVITER_WIRE} ORDER BY p.plan_id LIMIT 1) \
                 WHERE state='pending' AND plan_id IS NULL AND EXISTS (SELECT 1 FROM binge_plan_show p \
                 WHERE {SAME_SHOW} AND p.requested_by={INVITER_WIRE})"
            ),
            vec![],
        ),
        (
            format!(
                "UPDATE binge_invitation SET state='expired' \
                 WHERE state='pending' AND plan_id IS NULL AND created_at<$1 \
                 AND EXISTS (SELECT 1 FROM binge_plan_show p WHERE {SAME_SHOW} \
                 AND p.requested_by IS NOT NULL AND p.requested_by IS NOT {INVITER_WIRE})"
            ),
            vec![refreshed_at.into()],
        ),
    ]
}

/// The outbox insert for a plan event. `source` is the `FROM ... WHERE ...`
/// tail and must name the show item `s`, the user `u` and the user's live
/// wire id `j` (left-joined). `$1` is the user id and `$2` the time, as the
/// shared `seq` formula reads them; `body` is the event's own fields and
/// `plan_ref` the plan it names.
fn plan_event_insert(body: &str, plan_ref: &str, source: &str) -> String {
    let next_seq = super::watch_signal::NEXT_SEQ_FOR_PARAMS;
    format!(
        "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
         updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) \
         SELECT json_patch(json_patch('{{}}',{body}),json_object('event',$4,'kind','show',\
         'tmdb',s.tmdb_id,'imdb',s.imdb_id,'at',$2,'seq',{next_seq},'user',u.username,\
         'user_id',j.wire_id,'issuer',(SELECT value FROM settings WHERE key='instance.id'))),\
         0,'','pending',$2,$2,$2,0,$4,u.id,s.id,{next_seq},1,{plan_ref},'action' {source}"
    )
}

/// The user's live wire id, for a user row `u`.
const USER_WIRE_JOIN: &str = "LEFT JOIN jellyfin_entity_ids j \
     ON j.entity_kind='user' AND j.native_id=u.id AND j.retired=0";

/// The episode `$3` a skip is for.
const SKIP_EPISODE: &str = "i.id=$3 AND i.kind='episode' AND i.season_number>0";

/// From an episode `i` to its show `s`, the open plans `p` on that show and
/// user `$1`'s active membership `m` of each.
fn skip_plan() -> String {
    format!(
        "FROM items i JOIN items s ON s.id={SHOW_OF_EPISODE} \
         JOIN binge_plan_show p ON (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id) \
         JOIN binge_member m ON m.plan_id=p.plan_id AND m.user_id=$1 AND m.state='active'"
    )
}

/// Queue a member's own event about the episode `$3` at `$2` for user `$1`,
/// once, when `due` holds: `skipped`, or `unwatched` when they take the skip
/// back. That one carries `skip_undone`, so Curator can tell it from an
/// ordinary mark-unwatched, which leaves a skip in place here as there.
fn skip_event_insert(event: &str, due: &str) -> String {
    let next_seq = super::watch_signal::NEXT_SEQ_FOR_PARAMS;
    let plan = skip_plan();
    // `json_patch` drops a null.
    let undone = if event == "unwatched" {
        "json('true')"
    } else {
        "NULL"
    };
    format!(
        "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
         updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) \
         SELECT json_patch('{{}}',json_object('event','{event}','kind','episode',\
         'tmdb',s.tmdb_id,'imdb',s.imdb_id,'season',i.season_number,'episode',i.episode_number,\
         'at',$2,'seq',{next_seq},'user',u.username,'user_id',j.wire_id,\
         'skip_undone',{undone},\
         'issuer',(SELECT value FROM settings WHERE key='instance.id'))),\
         0,'','pending',$2,$2,$2,0,'{event}',u.id,s.id,{next_seq},1,p.plan_id,'member' \
         {plan} JOIN users u ON u.id=$1 {USER_WIRE_JOIN} WHERE {SKIP_EPISODE} \
         AND {due} ORDER BY p.plan_id LIMIT 1"
    )
}

/// The `seq` counter catch-up for the user `$1`, after a plan-event insert.
fn counter_catch_up(user_id: i64) -> Statement {
    (
        super::watch_signal::COUNTER_CATCH_UP_FOR_PARAM.to_owned(),
        vec![user_id.into()],
    )
}

/// A start made this long ago that no plan named is dropped (on a
/// supported read only), like an unbound invitation (Fable D2).
pub const START_INTENT_TTL_SECS: i64 = 7 * 86_400;

/// For an episode row `i`: its show's item id (episode, season, show; or an
/// episode straight under its show), as the watch-signal triggers find it.
const SHOW_OF_EPISODE: &str = "COALESCE(\
     (SELECT a.id FROM items a WHERE a.id=i.parent_id AND a.kind='show'),\
     (SELECT b.id FROM items a JOIN items b ON b.id=a.parent_id WHERE a.id=i.parent_id AND b.kind='show'),\
     (SELECT c.id FROM items a JOIN items b ON b.id=a.parent_id JOIN items c ON c.id=b.parent_id \
     WHERE a.id=i.parent_id AND c.kind='show'))";

/// For an open plan `p`: its show item `s` (matched by TMDB or IMDb id, as
/// the watch triggers match a show to a plan) and each regular episode `i`
/// under it (straight under the show, or one or two levels down: the
/// episodes [`SHOW_OF_EPISODE`] walks up from). Spelled to follow `FROM` or
/// `JOIN`. Each id is its own index search (`idx_items_tmdb`,
/// `idx_items_imdb`, `idx_items_parent`): `sql_source.rs` found the planner
/// does not drive an `OR` of two indexes.
///
/// `CROSS JOIN` keeps the show first, then its episodes. A caller joins a
/// person's rows to `i` with `CROSS JOIN` too, so each episode is one lookup
/// by `(user_id, item_id)`. Left to choose, the planner reads the person's
/// whole watch history and searches the show again for every row of it, once
/// for each plan. `INDEXED BY` keeps the episode step on the parent index: with
/// the statistics of a small library the planner scans every item instead.
const PLAN_EPISODES: &str =
    "items s CROSS JOIN items i INDEXED BY idx_items_parent ON s.kind='show' AND s.id IN (\
     SELECT t.id FROM items t WHERE t.tmdb_id=p.tmdb UNION ALL \
     SELECT t.id FROM items t WHERE t.imdb_id=p.imdb COLLATE NOCASE AND t.imdb_id=p.imdb) \
     AND i.kind='episode' AND i.season_number>0 AND i.episode_number IS NOT NULL \
     AND i.parent_id IN (SELECT s.id UNION ALL SELECT a.id FROM items a WHERE a.parent_id=s.id \
     UNION ALL SELECT b.id FROM items a JOIN items b ON b.parent_id=a.id WHERE a.parent_id=s.id)";

/// For a member row `m`: their live wire id `j`.
const MEMBER_WIRE_JOIN: &str = "JOIN jellyfin_entity_ids j ON j.entity_kind='user' \
     AND j.native_id=m.user_id AND j.retired=0";

/// For a member row `m`: their highest `seq` over every show. Cinema's seq
/// rises per user, so it is at least anything Curator applied for this show
/// and below any event issued later, and it survives a show whose item id
/// changed.
const MEMBER_SEQ: &str =
    "COALESCE((SELECT MAX(q.seq) FROM watched_seq q WHERE q.user_id=m.user_id),0)";

/// The `binge_sync` rules at `now`. Snapshot rows of plans that left the
/// mirror, and rows [`SYNC_MIN_AGE_SECS`] old, go, whatever their status;
/// then each open plan with an active member and no snapshot row gets one.
/// The body names only active members with a wire id, in wire-id order,
/// each with their highest `seq`, their `from`, the regular episodes they
/// watched, the ones they skipped in this membership and have not watched,
/// and the ones they are watching through (`signal_phase` 1), each list
/// sorted and without repeats. Every aggregate is ordered, so every voter
/// writes the same text. The row's lane is no one's (`user_ref`,
/// `anon_user` and `show_ref` are `NULL`); `plan_show` keeps a transport
/// error or 5xx from failing it (the next build replaces it), and `member`
/// consent fails it closed on a drain older than `binge_v2`.
fn sync_statements(now: i64) -> Vec<Statement> {
    let pairs = |filter: &str| {
        format!(
            "json((SELECT json_group_array(json_array(e.sn,e.en) ORDER BY e.sn,e.en) FROM \
             (SELECT DISTINCT i.season_number AS sn,i.episode_number AS en FROM {PLAN_EPISODES} \
             {filter}) e))"
        )
    };
    let watched =
        pairs("CROSS JOIN watch_state w ON w.user_id=m.user_id AND w.item_id=i.id AND w.watched=1");
    let skipped = pairs(
        "CROSS JOIN binge_skip k ON k.user_id=m.user_id AND k.item_id=i.id AND k.at>=m.joined_at \
         AND NOT EXISTS(SELECT 1 FROM watch_state w WHERE w.user_id=m.user_id AND w.item_id=i.id \
         AND w.watched=1)",
    );
    let in_progress = pairs(
        "CROSS JOIN watch_state w ON w.user_id=m.user_id AND w.item_id=i.id AND w.signal_phase=1",
    );
    vec![
        (
            "DELETE FROM watched_outbox WHERE user_ref IS NULL AND event='binge_sync' \
             AND (plan_ref NOT IN (SELECT plan_id FROM binge_plan_show) OR created_at<=$1)"
                .into(),
            vec![(now - SYNC_MIN_AGE_SECS).into()],
        ),
        (
            format!(
                "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
                 updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) \
                 SELECT json_object('event','binge_sync','plan_id',p.plan_id,'at',$1,\
                 'issuer',(SELECT value FROM settings WHERE key='instance.id'),\
                 'members',json((SELECT json_group_array(json(x.entry) ORDER BY x.wire_id) FROM (\
                 SELECT j.wire_id AS wire_id,json_object('user_id',j.wire_id,'seq',{MEMBER_SEQ},\
                 'from',json_object('season',m.from_season,'episode',m.from_episode),\
                 'watched',{watched},'skipped',{skipped},'in_progress',{in_progress}) AS entry \
                 FROM binge_member m {MEMBER_WIRE_JOIN} WHERE m.plan_id=p.plan_id AND m.state='active') x))),\
                 0,'','pending',$1,$1,$1,0,'binge_sync',NULL,NULL,NULL,1,p.plan_id,'member' \
                 FROM binge_plan_show p WHERE EXISTS(SELECT 1 FROM binge_member m {MEMBER_WIRE_JOIN} \
                 WHERE m.plan_id=p.plan_id AND m.state='active') \
                 AND EXISTS(SELECT 1 FROM settings WHERE key='instance.id') \
                 AND NOT EXISTS(SELECT 1 FROM watched_outbox o WHERE o.user_ref IS NULL \
                 AND o.event='binge_sync' AND o.plan_ref=p.plan_id) ORDER BY p.plan_id"
            ),
            vec![now.into()],
        ),
    ]
}

/// Whether the snapshot row `$1` is still true (see
/// [`BingeStore::binge_sync_current`]).
fn sync_current_sql() -> String {
    format!(
        "SELECT json_quote(EXISTS(SELECT 1 FROM binge_plan_show p WHERE p.plan_id=o.plan_ref) \
         AND NOT EXISTS(SELECT 1 FROM json_each(o.payload,'$.members') e WHERE NOT EXISTS(\
         SELECT 1 FROM binge_member m {MEMBER_WIRE_JOIN} WHERE m.plan_id=o.plan_ref \
         AND m.state='active' AND j.wire_id=json_extract(e.value,'$.user_id') \
         AND {MEMBER_SEQ}<=json_extract(e.value,'$.seq')))) AS payload \
         FROM watched_outbox o WHERE o.id=$1 AND o.event='binge_sync'"
    )
}

/// The rows the holder reconcile acts on, with the refresh cutoff and the
/// hold cutoff as the parameters named: a person's ref `r` for the lowest
/// open plan on the show of an episode `i` they are watching through (`w`,
/// progress after the hold cutoff), when they are not an active member of
/// any plan on that show (the trigger's `plan_rows!`), and no `holder` was
/// queued for it yet, or the last one is at or before the refresh cutoff and
/// the progress moved since. Only a regular episode is refreshed, by the
/// trigger's own rule (`watch_signal::HOLDER_EPISODE_SQL`): Curator refuses
/// a holder for a special or an unnumbered episode. `CROSS JOIN` keeps the
/// refs first, so each person's recent rows are read by `idx_watch_updated`,
/// never every row of `watch_state`.
fn reconcile_rows(refresh: &str, hold: &str) -> String {
    let regular = super::watch_signal::HOLDER_EPISODE_SQL;
    format!(
        "FROM binge_holder_ref r \
         CROSS JOIN watch_state w ON w.user_id=r.user_id AND w.updated_at>{hold} AND w.signal_phase=1 \
         JOIN items i ON i.id=w.item_id AND i.kind='episode' AND {regular} \
         JOIN items s ON s.id={SHOW_OF_EPISODE} AND s.kind='show' \
         LEFT JOIN binge_holder_sent h ON h.plan_id=r.plan_id AND h.user_id=r.user_id AND h.item_id=w.item_id \
         WHERE r.plan_id=(SELECT MIN(x.plan_id) FROM binge_plan_show x WHERE x.tmdb=s.tmdb_id OR x.imdb=s.imdb_id) \
         AND NOT EXISTS(SELECT 1 FROM binge_plan_show x JOIN binge_member y ON y.plan_id=x.plan_id \
         AND y.user_id=r.user_id AND y.state='active' WHERE x.tmdb=s.tmdb_id OR x.imdb=s.imdb_id) \
         AND (h.at IS NULL OR (h.at<={refresh} AND w.updated_at>h.at))"
    )
}

/// The holder reconcile at `now` (see
/// [`BingeStore::binge_holder_reconcile`]). The same body and columns as the
/// trigger's `holder!`: no `user`, `user_id` or `seq`, `user_ref` NULL and
/// the person in `anon_user`, so it is ordered in their lane. The second
/// statement records what the first queued; after it no row is due, so a
/// repeat (or a second lease owner) queues nothing.
fn reconcile_statements(now: i64) -> Vec<Statement> {
    let refresh = now - HOLDER_REFRESH_SECS;
    let hold = now - HOLD_SECS;
    vec![
        (
            holder_insert(&reconcile_rows("$2", "$3")),
            vec![now.into(), refresh.into(), hold.into()],
        ),
        (
            holder_sent_insert(&reconcile_rows("$1", "$2")),
            vec![refresh.into(), hold.into()],
        ),
    ]
}

/// Queue at `$1` an unfinished `holder` for each of `rows` (a ref `r`, their
/// watch `w` of the episode `i` of the show `s`).
fn holder_insert(rows: &str) -> String {
    format!(
        "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
         updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent,anon_user) \
         SELECT json_patch('{{}}',json_object('event','holder','kind',i.kind,\
         'tmdb',s.tmdb_id,'imdb',s.imdb_id,'season',i.season_number,'episode',i.episode_number,\
         'at',w.updated_at,'holder_ref',r.ref,'finished',json('false'),\
         'issuer',(SELECT value FROM settings WHERE key='instance.id'))),\
         0,'','pending',$1,$1,$1,0,'holder',NULL,s.id,NULL,1,r.plan_id,'anonymous',w.user_id \
         {rows} ORDER BY r.plan_id,r.user_id,w.item_id"
    )
}

/// Record when each of `rows` was last queued as a `holder`.
fn holder_sent_insert(rows: &str) -> String {
    format!(
        "INSERT INTO binge_holder_sent(plan_id,user_id,item_id,at) \
         SELECT r.plan_id,w.user_id,w.item_id,w.updated_at {rows} \
         ORDER BY r.plan_id,r.user_id,w.item_id \
         ON CONFLICT(plan_id,user_id,item_id) DO UPDATE SET at=excluded.at"
    )
}

/// Ahead of a member's leave at `now`: a `holder` for each episode of the
/// show item they are part-way through, in the leave's transaction and lane,
/// so Curator holds it before it stops counting them. Without it the episode
/// was free to go until the next [`reconcile_statements`] pass. Every user
/// has a ref for every open plan; one still missing is caught up by that
/// pass.
fn leave_holder_statements(user_id: i64, show_item: i64, now: i64) -> Vec<Statement> {
    let regular = super::watch_signal::HOLDER_EPISODE_SQL;
    let rows = |user: &str, show: &str, hold: &str| {
        format!(
            "FROM binge_holder_ref r \
             CROSS JOIN watch_state w ON w.user_id=r.user_id AND w.updated_at>{hold} AND w.signal_phase=1 \
             JOIN items i ON i.id=w.item_id AND i.kind='episode' AND {regular} \
             JOIN items s ON s.id={SHOW_OF_EPISODE} AND s.kind='show' \
             JOIN items v ON v.id={show} AND v.kind='show' \
             AND (v.id=s.id OR v.tmdb_id=s.tmdb_id OR v.imdb_id=s.imdb_id) \
             WHERE r.user_id={user} \
             AND r.plan_id=(SELECT MIN(x.plan_id) FROM binge_plan_show x WHERE x.tmdb=s.tmdb_id OR x.imdb=s.imdb_id) \
             AND EXISTS(SELECT 1 FROM binge_plan_show x JOIN binge_member y ON y.plan_id=x.plan_id \
             AND y.user_id=r.user_id AND y.state='active' WHERE x.tmdb=s.tmdb_id OR x.imdb=s.imdb_id)"
        )
    };
    let hold = now - HOLD_SECS;
    vec![
        (
            holder_insert(&rows("$4", "$3", "$2")),
            vec![now.into(), hold.into(), show_item.into(), user_id.into()],
        ),
        (
            holder_sent_insert(&rows("$3", "$2", "$1")),
            vec![hold.into(), show_item.into(), user_id.into()],
        ),
    ]
}

/// One kind of history event the activation queues: `$1` the user, `$2`
/// the time, `$3` the plan. `event` is the wire name, `filter` picks the
/// member's `watch_state` rows `w`, `at` is each event's time and `extra`
/// adds fields. One event per regular episode (a show present as several
/// items counts once), from the member's `from` on, in episode order, each
/// with the next `seq`.
fn history_insert(event: &str, filter: &str, at: &str, extra: &str) -> String {
    let seq = format!(
        "{}+ROW_NUMBER() OVER (ORDER BY g.sn,g.en)-1",
        super::watch_signal::NEXT_SEQ_FOR_PARAMS
    );
    format!(
        "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
         updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) \
         SELECT json_patch('{{}}',json_object('event','{event}','kind','episode','tmdb',g.tmdb,\
         'imdb',g.imdb,'season',g.sn,'episode',g.en,{extra}'at',g.at,'seq',{seq},\
         'user',u.username,'user_id',j.wire_id,\
         'issuer',(SELECT value FROM settings WHERE key='instance.id'))),\
         0,'','pending',$2,$2,$2,0,'{event}',u.id,g.show_id,{seq},1,$3,'member' \
         FROM (SELECT i.season_number AS sn,i.episode_number AS en,MIN(s.id) AS show_id,\
         MIN(s.tmdb_id) AS tmdb,MIN(s.imdb_id) AS imdb,{at} AS at \
         FROM binge_member m JOIN binge_plan_show p ON p.plan_id=m.plan_id JOIN {PLAN_EPISODES} \
         CROSS JOIN watch_state w ON w.user_id=m.user_id AND w.item_id=i.id AND {filter} \
         WHERE m.plan_id=$3 AND m.user_id=$1 AND m.state='requested' \
         AND EXISTS(SELECT 1 FROM binge_join_queued q WHERE q.plan_id=$3 AND q.user_id=$1) \
         AND (i.season_number>m.from_season OR (i.season_number=m.from_season \
         AND i.episode_number>=m.from_episode)) GROUP BY i.season_number,i.episode_number) g \
         JOIN users u ON u.id=$1 {USER_WIRE_JOIN} WHERE true ORDER BY g.sn,g.en"
    )
}

/// The activation of `user_id` in `plan_id` at `at` (see
/// [`BingeStore::binge_member_confirm_active`]); the activation's own count
/// is the fifth. The history comes first, while the member is still
/// `requested`, so it is queued once, by the activation itself. A watch
/// being repeated is sent as watched a second before its last progress,
/// then started at it, so Curator holds that episode as in progress.
fn activation_statements(plan_id: i64, user_id: i64, at: i64) -> Vec<Statement> {
    let params = || vec![user_id.into(), at.into(), plan_id.into()];
    vec![
        (
            history_insert(
                "watched",
                "w.watched=1",
                "MAX(w.updated_at-(w.signal_phase=1))",
                "'watched_at',g.at,'source','mark',",
            ),
            params(),
        ),
        counter_catch_up(user_id),
        (
            history_insert(
                "started",
                "w.watched=1 AND w.signal_phase=1",
                "MAX(w.updated_at)",
                "",
            ),
            params(),
        ),
        counter_catch_up(user_id),
        (
            "UPDATE binge_member SET state='active' WHERE plan_id=$1 AND user_id=$2 \
             AND state='requested' AND EXISTS(SELECT 1 FROM binge_join_queued q \
             WHERE q.plan_id=$1 AND q.user_id=$2)"
                .into(),
            vec![plan_id.into(), user_id.into()],
        ),
    ]
}

/// The open plans on the show item `$2`.
const PLANS_ON_SHOW_2: &str = "SELECT p.plan_id FROM binge_plan_show p JOIN items s ON s.id=$2 \
     AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id)";

/// A pending `binge_start` by user `$1` on show item `$2` that the drain has
/// claimed or tried, for a row of `binge_start_intent`: Curator may have it.
const START_IN_FLIGHT: &str = "EXISTS(SELECT 1 FROM watched_outbox o WHERE o.user_ref=$1 \
     AND o.event='binge_start' AND o.show_ref=$2 AND o.status='pending' \
     AND o.created_at>=binge_start_intent.at AND (o.claim_until<>0 OR o.attempts>0))";

/// No start that user `u` withdrew on show `s` still waits to send its
/// leave: a join before it is sent would be undone by it.
const NOT_LEAVING: &str = "NOT EXISTS(SELECT 1 FROM binge_start_intent x WHERE x.user_id=u.id \
     AND x.show_item=s.id AND x.left_plan=1)";

/// An intent `x` that the plan `$1` is for, started by the wire id `$2`.
const INTENT_FOR_PLAN: &str = "FROM binge_start_intent x JOIN binge_plan_show p ON p.plan_id=$1 \
     AND (p.tmdb=x.show_tmdb OR p.imdb=x.show_imdb) WHERE x.wire_id=$2";

/// A settled intent `x` whose user still has the wire id `$2`.
const SETTLED_LIVE: &str = "x.settled=1 AND x.left_plan=0 AND x.user_id IS NOT NULL \
     AND x.user_id IN (SELECT native_id FROM jellyfin_entity_ids WHERE entity_kind='user' \
     AND wire_id=$2 AND retired=0)";

const INTENT_JSON: &str = "json_object('start_id',start_id,'show_item',show_item,\
     'from',json_object('season',from_season,'episode',from_episode),'at',at,\
     'settled',json(CASE settled WHEN 1 THEN 'true' ELSE 'false' END),\
     'left',json(CASE left_plan WHEN 1 THEN 'true' ELSE 'false' END))";

/// The settings the binge store reads and writes (`store::keys`).
const WATCH_SYNC_KEY: &str = super::keys::MONARR_WATCHED_SYNC;
const WATCH_SYNC_EPOCH_KEY: &str = super::keys::BINGE_WATCH_SYNC_EPOCH;

/// The stored watch-sync setting epoch (absent is 0) equals `param`.
fn epoch_is(param: &str) -> String {
    format!(
        "COALESCE((SELECT CAST(value AS INTEGER) FROM settings \
         WHERE key='{WATCH_SYNC_EPOCH_KEY}'),0)={param}"
    )
}

/// Holder refs from the JSON array `$1`, for open plans and existing users;
/// the caller appends any further condition, the order and the conflict rule.
const HOLDER_REF_INSERT: &str = "INSERT INTO binge_holder_ref(plan_id,user_id,ref) \
     SELECT json_extract(value,'$.plan_id'),json_extract(value,'$.user_id'),\
     json_extract(value,'$.ref') FROM json_each($1) \
     WHERE json_extract(value,'$.plan_id') IN (SELECT plan_id FROM binge_plan_show) \
     AND json_extract(value,'$.user_id') IN (SELECT id FROM users) \
     AND EXISTS(SELECT 1 FROM jellyfin_entity_ids j WHERE j.entity_kind='user' \
     AND j.native_id=json_extract(value,'$.user_id') AND j.wire_id=json_extract(value,'$.wire_id') \
     AND j.retired=0)";

/// What every plan-end statement leaves alone: the plans now open.
const GONE: &str = "plan_id NOT IN (SELECT plan_id FROM binge_plan_show)";

/// Keep the first row of each plan with an id Curator could match by.
fn first_rows(shows: &[BingePlanShow]) -> Vec<&BingePlanShow> {
    let mut seen = std::collections::BTreeSet::new();
    shows
        .iter()
        .filter(|show| show.tmdb.is_some() || show.imdb.is_some())
        .filter(|show| seen.insert(show.plan_id))
        .collect()
}

async fn answer<T: Backend + ?Sized>(
    store: &T,
    id: &str,
    invitee: i64,
    changed: bool,
) -> Result<InvitationAnswer, StoreError> {
    let row = store
        .sharing_read(
            &format!("SELECT {INVITATION_JSON} AS payload FROM binge_invitation WHERE id=$1 AND invitee=$2"),
            vec![id.to_owned().into(), invitee.into()],
        )
        .await?;
    let Some(row) = row.first() else {
        return Ok(InvitationAnswer::NotFound);
    };
    let invitation: BingeInvitation = decode(row)?;
    Ok(match (changed, invitation.state) {
        (true, _) => InvitationAnswer::Done {
            plan_id: invitation.plan_id,
        },
        (false, BingeInvitationState::Pending) => InvitationAnswer::NoOpenPlan,
        (false, _) => InvitationAnswer::NotPending,
    })
}

#[async_trait]
impl<T: Backend> BingeStore for T {
    async fn binge_plan_shows(&self) -> Result<Vec<BingePlanShow>, StoreError> {
        self.sharing_read(
            "SELECT json_object('plan_id',plan_id,'tmdb',tmdb,'imdb',imdb,\
             'requested_by',requested_by) AS payload FROM binge_plan_show ORDER BY plan_id",
            vec![],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn replace_plan_shows(
        &self,
        shows: &[BingePlanShow],
        refreshed_at: i64,
    ) -> Result<(), StoreError> {
        let shows = json(&first_rows(shows))?;
        let mut statements = vec![
            (
                "DELETE FROM binge_plan_show WHERE plan_id NOT IN \
                 (SELECT json_extract(value,'$.plan_id') FROM json_each($1))"
                    .into(),
                vec![shows.clone().into()],
            ),
            // A plan that stays keeps the requester a `binge_status` read
            // named, which `plan_shows` does not carry.
            (
                "INSERT INTO binge_plan_show(plan_id,tmdb,imdb,requested_by,refreshed_at) \
                 SELECT json_extract(value,'$.plan_id'),json_extract(value,'$.tmdb'),\
                 json_extract(value,'$.imdb'),json_extract(value,'$.requested_by'),$2 \
                 FROM json_each($1) WHERE true ORDER BY key \
                 ON CONFLICT(plan_id) DO UPDATE SET tmdb=excluded.tmdb,imdb=excluded.imdb,\
                 requested_by=COALESCE(excluded.requested_by,binge_plan_show.requested_by),\
                 refreshed_at=excluded.refreshed_at"
                    .into(),
                vec![shows.into(), refreshed_at.into()],
            ),
            (format!("DELETE FROM binge_holder_ref WHERE {GONE}"), vec![]),
            (
                format!("DELETE FROM binge_holder_sent WHERE {GONE}"),
                vec![],
            ),
            // A member or invitation recorded in or after the read's first
            // second may belong to a plan the read could not have seen yet;
            // the next refresh decides it.
            (
                format!("DELETE FROM binge_member WHERE {GONE} AND joined_at<$1"),
                vec![refreshed_at.into()],
            ),
            (
                format!(
                    "DELETE FROM binge_join_queued WHERE {GONE} AND NOT EXISTS (SELECT 1 FROM binge_member m \
                     WHERE m.plan_id=binge_join_queued.plan_id AND m.user_id=binge_join_queued.user_id)"
                ),
                vec![],
            ),
            (
                format!(
                    "UPDATE binge_invitation SET state='expired' \
                     WHERE state='pending' AND plan_id IS NOT NULL AND {GONE} AND created_at<$1"
                ),
                vec![refreshed_at.into()],
            ),
        ];
        statements.extend(bind_and_absorb(refreshed_at));
        self.sharing_txn(statements).await?;
        Ok(())
    }

    async fn binge_plan_set_requester(
        &self,
        plan_id: i64,
        requested_by: &str,
        refreshed_at: i64,
    ) -> Result<bool, StoreError> {
        if requested_by.is_empty() || requested_by.len() > 64 {
            return Err(invalid());
        }
        let mut statements = vec![(
            "UPDATE binge_plan_show SET requested_by=$2 WHERE plan_id=$1".into(),
            vec![plan_id.into(), requested_by.to_owned().into()],
        )];
        statements.extend(bind_and_absorb(refreshed_at));
        let counts = self.sharing_txn(statements).await?;
        Ok(counts.first() == Some(&1))
    }

    async fn binge_members(&self, plan_id: i64) -> Result<Vec<BingeMember>, StoreError> {
        self.sharing_read(
            &format!(
                "SELECT {MEMBER_JSON} AS payload FROM binge_member WHERE plan_id=$1 ORDER BY user_id"
            ),
            vec![plan_id.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_member_request(
        &self,
        plan_id: i64,
        user_id: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "INSERT INTO binge_member(plan_id,user_id,from_season,from_episode,joined_at,state) \
                 SELECT $1,id,$3,$4,$5,'requested' FROM users WHERE id=$2 \
                 ON CONFLICT(plan_id,user_id) DO UPDATE SET \
                 from_season=excluded.from_season,from_episode=excluded.from_episode"
                    .into(),
                vec![
                    plan_id.into(),
                    user_id.into(),
                    from.season.into(),
                    from.episode.into(),
                    at.into(),
                ],
            )])
            .await?;
        Ok(counts.first() == Some(&1))
    }

    async fn binge_member_activate(
        &self,
        plan_id: i64,
        user_id: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "INSERT INTO binge_member(plan_id,user_id,from_season,from_episode,joined_at,state) \
                 SELECT $1,id,$3,$4,$5,'active' FROM users WHERE id=$2 \
                 ON CONFLICT(plan_id,user_id) DO UPDATE SET state='active' \
                 WHERE binge_member.state<>'active'"
                    .into(),
                vec![
                    plan_id.into(),
                    user_id.into(),
                    from.season.into(),
                    from.episode.into(),
                    at.into(),
                ],
            )])
            .await?;
        Ok(counts.first() == Some(&1))
    }

    async fn binge_member_leave(&self, plan_id: i64, user_id: i64) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![
                (
                    "DELETE FROM binge_member WHERE plan_id=$1 AND user_id=$2".into(),
                    vec![plan_id.into(), user_id.into()],
                ),
                (
                    "DELETE FROM binge_join_queued WHERE plan_id=$1 AND user_id=$2".into(),
                    vec![plan_id.into(), user_id.into()],
                ),
            ])
            .await?;
        Ok(counts.first() == Some(&1))
    }

    async fn binge_invitation_create(
        &self,
        invitation: &NewBingeInvitation<'_>,
    ) -> Result<bool, StoreError> {
        if invitation.id.is_empty() || invitation.id.len() > 128 {
            return Err(invalid());
        }
        let counts = self
            .sharing_txn(vec![(
                "INSERT INTO binge_invitation\
                 (id,show_tmdb,show_imdb,show_item,inviter,invitee,plan_id,created_at,state) \
                 SELECT json_extract($1,'$.id'),s.tmdb_id,s.imdb_id,s.id,\
                 json_extract($1,'$.inviter'),json_extract($1,'$.invitee'),\
                 json_extract($1,'$.plan_id'),json_extract($1,'$.created_at'),'pending' \
                 FROM items s WHERE s.id=json_extract($1,'$.show_item') AND s.kind='show' \
                 AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL) \
                 AND json_extract($1,'$.inviter')<>json_extract($1,'$.invitee') \
                 AND (SELECT count(*) FROM users WHERE id IN \
                      (json_extract($1,'$.inviter'),json_extract($1,'$.invitee')))=2 \
                 AND (json_extract($1,'$.plan_id') IS NULL OR EXISTS (SELECT 1 FROM binge_plan_show p \
                      JOIN jellyfin_entity_ids j ON j.wire_id=p.requested_by AND j.entity_kind='user' \
                      AND j.native_id=json_extract($1,'$.inviter') AND j.retired=0 \
                      WHERE p.plan_id=json_extract($1,'$.plan_id') \
                      AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id))) \
                 ON CONFLICT(id) DO NOTHING"
                    .into(),
                vec![json(invitation)?.into()],
            )])
            .await?;
        Ok(counts.first() == Some(&1))
    }

    async fn binge_invitation_list_for(
        &self,
        invitee: i64,
    ) -> Result<Vec<BingeInvitation>, StoreError> {
        self.sharing_read(
            &format!(
                "SELECT {INVITATION_JSON} AS payload FROM binge_invitation \
                 WHERE invitee=$1 AND state='pending' ORDER BY created_at DESC, id"
            ),
            vec![invitee.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_invitation_accept(
        &self,
        id: &str,
        invitee: i64,
        from: BingeEpisode,
        at: i64,
        queue_join: bool,
    ) -> Result<InvitationAnswer, StoreError> {
        // Every statement tests the invitation while it is still pending and
        // bound to an open plan, so the member, the join event and the
        // accept take effect together or not at all.
        let accepting = format!(
            "binge_invitation.id=$1 AND binge_invitation.invitee=$2 \
             AND binge_invitation.state='pending' \
             AND binge_invitation.plan_id IN (SELECT plan_id FROM binge_plan_show) AND {SHOW_ITEM}"
        );
        let mut statements = vec![(
            format!(
                "INSERT INTO binge_member(plan_id,user_id,from_season,from_episode,joined_at,state) \
                 SELECT plan_id,invitee,$3,$4,$5,'requested' FROM binge_invitation WHERE {accepting} \
                 ON CONFLICT(plan_id,user_id) DO NOTHING"
            ),
            vec![
                id.to_owned().into(),
                invitee.into(),
                from.season.into(),
                from.episode.into(),
                at.into(),
            ],
        )];
        if queue_join {
            let body = serde_json::json!({"from": from, "invitation": id}).to_string();
            // `$1`/`$2` are the user and time the `seq` formula reads; the
            // invitation's own `$1`/`$2` become `$5`/`$1` here.
            let accepting = accepting.replace("$1", "$5").replace("$2", "$1");
            statements.push((
                plan_event_insert(
                    "json_patch(json($3),json_object('plan_id',binge_invitation.plan_id))",
                    "binge_invitation.plan_id",
                    &format!(
                        "FROM binge_invitation JOIN items s ON s.id=binge_invitation.show_item \
                         JOIN users u ON u.id=binge_invitation.invitee {USER_WIRE_JOIN} WHERE {accepting}"
                    ),
                ),
                vec![
                    invitee.into(),
                    at.into(),
                    body.into(),
                    "binge_join".to_owned().into(),
                    id.to_owned().into(),
                ],
            ));
            statements.push(counter_catch_up(invitee));
        }
        statements.push((
            format!("UPDATE binge_invitation SET state='accepted' WHERE {accepting}"),
            vec![id.to_owned().into(), invitee.into()],
        ));
        let counts = self.sharing_txn(statements).await?;
        answer(self, id, invitee, counts.last() == Some(&1)).await
    }

    async fn binge_invitation_decline(
        &self,
        id: &str,
        invitee: i64,
    ) -> Result<InvitationAnswer, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "UPDATE binge_invitation SET state='declined' \
                 WHERE id=$1 AND invitee=$2 AND state='pending'"
                    .into(),
                vec![id.to_owned().into(), invitee.into()],
            )])
            .await?;
        answer(self, id, invitee, counts.first() == Some(&1)).await
    }

    async fn binge_invitation_expire(&self, now: i64) -> Result<usize, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "UPDATE binge_invitation SET state='expired' \
                 WHERE state='pending' AND plan_id IS NULL AND created_at<=$1"
                    .into(),
                vec![(now - INVITATION_UNPLANNED_TTL_SECS).into()],
            )])
            .await?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    async fn binge_skip_set(&self, user_id: i64, item_id: i64, at: i64) -> Result<(), StoreError> {
        self.sharing_txn(vec![(
            "INSERT INTO binge_skip(user_id,item_id,at) SELECT id,$2,$3 FROM users WHERE id=$1 \
             ON CONFLICT(user_id,item_id) DO UPDATE SET at=excluded.at"
                .into(),
            vec![user_id.into(), item_id.into(), at.into()],
        )])
        .await?;
        Ok(())
    }

    async fn binge_skip_clear(
        &self,
        user_id: i64,
        item_id: i64,
        at: i64,
    ) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![
                // The event first, while the skip is still there: a repeat
                // finds no skip and sends nothing.
                (
                    skip_event_insert(
                        "unwatched",
                        "EXISTS(SELECT 1 FROM binge_skip k WHERE k.user_id=$1 AND k.item_id=i.id) \
                         AND NOT EXISTS(SELECT 1 FROM watch_state w WHERE w.user_id=$1 \
                         AND w.item_id=i.id AND w.watched=1)",
                    ),
                    vec![user_id.into(), at.into(), item_id.into()],
                ),
                (
                    "DELETE FROM binge_skip WHERE user_id=$1 AND item_id=$2".into(),
                    vec![user_id.into(), item_id.into()],
                ),
                counter_catch_up(user_id),
            ])
            .await?;
        Ok(counts.get(1) == Some(&1))
    }

    async fn binge_skips(&self, user_id: i64) -> Result<Vec<(i64, i64)>, StoreError> {
        self.sharing_read(
            "SELECT json_array(item_id,at) AS payload FROM binge_skip WHERE user_id=$1 ORDER BY item_id",
            vec![user_id.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn merge_holder_refs(
        &self,
        refs: &[WiredHolderRef],
        epoch: i64,
    ) -> Result<bool, StoreError> {
        // The insert checks the epoch the refs were computed under, so a
        // moved epoch writes nothing.
        self.sharing_txn(vec![(
            format!(
                "{HOLDER_REF_INSERT} AND {} ORDER BY key ON CONFLICT(plan_id,user_id) \
                 DO UPDATE SET ref=excluded.ref WHERE binge_holder_ref.ref<>excluded.ref",
                epoch_is("$2")
            ),
            vec![json(refs)?.into(), epoch.into()],
        )])
        .await?;
        // The epoch only rises, so it still being `epoch` now means it was
        // when the refs were written.
        let held = self
            .sharing_read(
                &format!("SELECT json_quote({}) AS payload", epoch_is("$1")),
                vec![epoch.into()],
            )
            .await?;
        Ok(held.first().map(|row| decode::<i64>(row)).transpose()? == Some(1))
    }

    async fn binge_holder_refs(&self) -> Result<Vec<BingeHolderRef>, StoreError> {
        self.sharing_read(
            "SELECT json_object('plan_id',plan_id,'user_id',user_id,'ref',ref) AS payload \
             FROM binge_holder_ref ORDER BY plan_id,user_id",
            vec![],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn put_watch_sync_setting(&self, on: bool, at: i64) -> Result<bool, StoreError> {
        let value = if on { "1" } else { "0" };
        let changes = format!(
            "(CASE WHEN (SELECT value FROM settings WHERE key='{WATCH_SYNC_KEY}')='1' \
             THEN '1' ELSE '0' END)<>$1"
        );
        let counts = self
            .sharing_txn(vec![
                (
                    format!("DELETE FROM binge_holder_ref WHERE {changes}"),
                    vec![value.to_owned().into()],
                ),
                (
                    format!(
                        "INSERT INTO settings(key,value,updated_at) \
                         SELECT '{WATCH_SYNC_EPOCH_KEY}','1',$2 WHERE {changes} \
                         ON CONFLICT(key) DO UPDATE SET \
                         value=CAST(COALESCE(CAST(settings.value AS INTEGER),0)+1 AS TEXT),\
                         updated_at=excluded.updated_at"
                    ),
                    vec![value.to_owned().into(), at.into()],
                ),
                (
                    format!(
                        "INSERT INTO settings(key,value,updated_at) VALUES('{WATCH_SYNC_KEY}',$1,$2) \
                         ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at"
                    ),
                    vec![value.to_owned().into(), at.into()],
                ),
            ])
            .await?;
        Ok(counts.get(1) == Some(&1))
    }

    async fn binge_member_confirm_active(
        &self,
        plan_id: i64,
        user_id: i64,
        at: i64,
    ) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(activation_statements(plan_id, user_id, at))
            .await?;
        Ok(counts.get(4) == Some(&1))
    }

    async fn binge_members_awaiting_activation(
        &self,
        plan_id: i64,
    ) -> Result<Vec<BingeMember>, StoreError> {
        self.sharing_read(
            &format!(
                "SELECT {MEMBER_JSON} AS payload FROM binge_member WHERE plan_id=$1 AND state='requested' \
                 AND EXISTS(SELECT 1 FROM binge_join_queued q WHERE q.plan_id=binge_member.plan_id \
                 AND q.user_id=binge_member.user_id) ORDER BY user_id"
            ),
            vec![plan_id.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_member_consent_holds(&self, outbox_id: i64) -> Result<bool, StoreError> {
        let rows = self
            .sharing_read(
                "SELECT json_quote(EXISTS(SELECT 1 FROM watched_outbox o JOIN binge_member m \
                 ON m.plan_id=o.plan_ref AND m.user_id=o.user_ref AND m.state='active' \
                 WHERE o.id=$1)) AS payload",
                vec![outbox_id.into()],
            )
            .await?;
        Ok(decode::<i64>(rows.first().ok_or_else(invalid)?)? == 1)
    }

    async fn binge_cluster_ready(&self) -> Result<bool, StoreError> {
        let flag = |sql: &'static str| async move {
            let rows = self
                .sharing_read(sql, vec![BINGE_CAPABILITY.to_owned().into()])
                .await?;
            match rows.first() {
                Some(row) => Ok::<_, StoreError>(decode::<i64>(row)? == 1),
                None => Err(invalid()),
            }
        };
        // A standalone server has no roster tables.
        if !flag(
            "SELECT json_quote((SELECT count(*) FROM sqlite_master WHERE type='table' \
             AND name IN ('cluster_nodes','cluster_node_capabilities'))=2 AND $1<>'') AS payload",
        )
        .await?
        {
            return Ok(true);
        }
        flag(
            "SELECT json_quote(NOT EXISTS(SELECT 1 FROM cluster_nodes n WHERE n.removed_at IS NULL \
             AND NOT EXISTS(SELECT 1 FROM cluster_node_capabilities c WHERE c.node_id=n.node_id \
             AND c.capability=$1 AND c.last_seen_at=n.last_seen_at))) AS payload",
        )
        .await
    }

    async fn binge_holder_ref(
        &self,
        plan_id: i64,
        user_id: i64,
    ) -> Result<Option<String>, StoreError> {
        let rows = self
            .sharing_read(
                "SELECT json_quote(ref) AS payload FROM binge_holder_ref WHERE plan_id=$1 AND user_id=$2",
                vec![plan_id.into(), user_id.into()],
            )
            .await?;
        rows.first().map(|row| decode(row)).transpose()
    }

    async fn binge_start(
        &self,
        start: &BingeStartRequest<'_>,
    ) -> Result<BingeStartOutcome, StoreError> {
        let bad_id = |id: &str| id.is_empty() || id.len() > 128;
        if bad_id(start.start_id) || start.invitations.iter().any(|(id, _)| bad_id(id)) {
            return Err(invalid());
        }
        let invitations = json(
            &start
                .invitations
                .iter()
                .map(|(id, invitee)| serde_json::json!({"id": id, "invitee": invitee}))
                .collect::<Vec<_>>(),
        )?;
        let ids = json(
            &start
                .invitations
                .iter()
                .map(|(id, _)| id.as_str())
                .collect::<Vec<_>>(),
        )?;
        let user = start.user_id;
        let statements = vec![
            (
                "INSERT INTO binge_start_intent(start_id,user_id,wire_id,show_item,show_tmdb,show_imdb,\
                 from_season,from_episode,at,settled,left_plan) \
                 SELECT $3,u.id,j.wire_id,s.id,s.tmdb_id,s.imdb_id,$5,$6,$2,0,0 FROM items s \
                 JOIN users u ON u.id=$1 JOIN jellyfin_entity_ids j ON j.entity_kind='user' \
                 AND j.native_id=u.id AND j.retired=0 \
                 WHERE s.id=$4 AND s.kind='show' AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL) \
                 AND NOT EXISTS(SELECT 1 FROM binge_plan_show p WHERE p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id) \
                 AND NOT EXISTS(SELECT 1 FROM binge_start_intent x WHERE x.user_id=u.id AND x.show_item=s.id) \
                 ON CONFLICT DO NOTHING"
                    .into(),
                vec![
                    user.into(),
                    start.at.into(),
                    start.start_id.to_owned().into(),
                    start.show_item.into(),
                    start.from.season.into(),
                    start.from.episode.into(),
                ],
            ),
            (
                "INSERT INTO binge_invitation(id,show_tmdb,show_imdb,show_item,inviter,invitee,plan_id,\
                 created_at,state) SELECT json_extract(v.value,'$.id'),x.show_tmdb,x.show_imdb,x.show_item,\
                 x.user_id,json_extract(v.value,'$.invitee'),NULL,$2,'pending' \
                 FROM binge_start_intent x JOIN json_each($4) v WHERE x.start_id=$3 AND x.user_id=$1 \
                 AND json_extract(v.value,'$.invitee')<>$1 \
                 AND json_extract(v.value,'$.invitee') IN (SELECT id FROM users) \
                 ORDER BY v.key ON CONFLICT(id) DO NOTHING"
                    .into(),
                vec![
                    user.into(),
                    start.at.into(),
                    start.start_id.to_owned().into(),
                    invitations.into(),
                ],
            ),
            (
                plan_event_insert(
                    "json_patch(json($3),json_object('invitations',(SELECT count(*) FROM binge_invitation c \
                     WHERE c.inviter=$1 AND c.id IN (SELECT value FROM json_each($6)))))",
                    "NULL",
                    &format!(
                        "FROM binge_start_intent x JOIN items s ON s.id=x.show_item \
                         JOIN users u ON u.id=x.user_id {USER_WIRE_JOIN} \
                         WHERE x.start_id=$5 AND x.user_id=$1 AND x.at=$2"
                    ),
                ),
                vec![
                    user.into(),
                    start.at.into(),
                    serde_json::json!({"from": start.from}).to_string().into(),
                    "binge_start".to_owned().into(),
                    start.start_id.to_owned().into(),
                    ids.clone().into(),
                ],
            ),
            counter_catch_up(user),
        ];
        self.sharing_txn(statements).await?;
        let rows = self
            .sharing_read(
                "SELECT json_array(\
                 EXISTS(SELECT 1 FROM binge_start_intent WHERE start_id=$1),\
                 (SELECT count(*) FROM binge_invitation WHERE inviter=$2 \
                  AND id IN (SELECT value FROM json_each($3))),\
                 EXISTS(SELECT 1 FROM binge_plan_show p JOIN items s ON s.id=$4 \
                  AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id)),\
                 EXISTS(SELECT 1 FROM binge_start_intent WHERE user_id=$2 AND show_item=$4)) AS payload",
                vec![
                    start.start_id.to_owned().into(),
                    user.into(),
                    ids.into(),
                    start.show_item.into(),
                ],
            )
            .await?;
        let (started, invitations, plan, starting): (i64, i64, i64, i64) =
            decode(rows.first().ok_or_else(invalid)?)?;
        Ok(if started == 1 {
            BingeStartOutcome::Started { invitations }
        } else if plan == 1 {
            BingeStartOutcome::PlanExists
        } else if starting == 1 {
            BingeStartOutcome::AlreadyStarting
        } else {
            BingeStartOutcome::NotStartable
        })
    }

    async fn binge_join(
        &self,
        user_id: i64,
        show_item: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<BingeJoinOutcome, StoreError> {
        let statements = vec![
            (
                format!(
                    "INSERT INTO binge_member(plan_id,user_id,from_season,from_episode,joined_at,state) \
                 SELECT p.plan_id,u.id,$4,$5,$2,'requested' FROM binge_plan_show p \
                 JOIN items s ON s.id=$3 AND s.kind='show' AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id) \
                 JOIN users u ON u.id=$1 JOIN jellyfin_entity_ids j ON j.entity_kind='user' \
                 AND j.native_id=u.id AND j.retired=0 WHERE {NOT_LEAVING} ORDER BY p.plan_id LIMIT 1 \
                 ON CONFLICT(plan_id,user_id) DO UPDATE SET from_season=excluded.from_season,\
                 from_episode=excluded.from_episode"
                ),
                vec![
                    user_id.into(),
                    at.into(),
                    show_item.into(),
                    from.season.into(),
                    from.episode.into(),
                ],
            ),
            (
                plan_event_insert(
                    "json_patch(json($3),json_object('plan_id',p.plan_id))",
                    "p.plan_id",
                    &format!(
                        "FROM binge_plan_show p JOIN items s ON s.id=$5 AND s.kind='show' \
                         AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id) JOIN users u ON u.id=$1 {USER_WIRE_JOIN} \
                         WHERE j.wire_id IS NOT NULL AND {NOT_LEAVING} ORDER BY p.plan_id LIMIT 1"
                    ),
                ),
                vec![
                    user_id.into(),
                    at.into(),
                    serde_json::json!({"from": from}).to_string().into(),
                    "binge_join".to_owned().into(),
                    show_item.into(),
                ],
            ),
            counter_catch_up(user_id),
        ];
        let counts = self.sharing_txn(statements).await?;
        let joined = counts.get(1) == Some(&1);
        let rows = self
            .sharing_read(
                "SELECT json_array((SELECT p.plan_id FROM binge_plan_show p JOIN items s ON s.id=$1 \
                 AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id) ORDER BY p.plan_id LIMIT 1),\
                 EXISTS(SELECT 1 FROM binge_start_intent x WHERE x.user_id=$2 AND x.show_item=$1 \
                 AND x.left_plan=1)) AS payload",
                vec![show_item.into(), user_id.into()],
            )
            .await?;
        let (plan, leaving): (Option<i64>, i64) = decode(rows.first().ok_or_else(invalid)?)?;
        Ok(match plan {
            Some(plan_id) if joined => BingeJoinOutcome::Asked { plan_id },
            _ if leaving == 1 => BingeJoinOutcome::Leaving,
            _ => BingeJoinOutcome::NoOpenPlan,
        })
    }

    async fn binge_leave(
        &self,
        user_id: i64,
        show_item: i64,
        at: i64,
    ) -> Result<BingeLeaveOutcome, StoreError> {
        let pair = || vec![user_id.into(), show_item.into()];
        // What they are part-way through is held before they leave.
        let mut statements = leave_holder_statements(user_id, show_item, at);
        let holders = statements.len();
        statements.extend([
            // Curator may have seen the person in the plan: tell it.
            (
                plan_event_insert(
                    "json_patch(json($3),json_object('plan_id',m.plan_id))",
                    "m.plan_id",
                    &format!(
                        "FROM binge_member m JOIN binge_plan_show p ON p.plan_id=m.plan_id \
                         JOIN items s ON s.id=$5 AND s.kind='show' AND (p.tmdb=s.tmdb_id OR p.imdb=s.imdb_id) \
                         JOIN users u ON u.id=m.user_id {USER_WIRE_JOIN} \
                         WHERE m.user_id=$1 AND (m.state='active' OR EXISTS(SELECT 1 FROM binge_join_queued q \
                         WHERE q.plan_id=m.plan_id AND q.user_id=m.user_id) OR EXISTS(SELECT 1 FROM watched_outbox o \
                         WHERE o.user_ref=$1 AND o.event='binge_join' AND o.plan_ref=m.plan_id \
                         AND o.created_at>=m.joined_at AND o.status='pending' \
                         AND (o.claim_until<>0 OR o.attempts>0))) ORDER BY m.plan_id"
                    ),
                ),
                vec![
                    user_id.into(),
                    at.into(),
                    "{}".to_owned().into(),
                    "binge_leave".to_owned().into(),
                    show_item.into(),
                ],
            ),
            // A join never claimed is dropped instead: Curator never saw it.
            (
                format!(
                    "DELETE FROM watched_outbox WHERE user_ref=$1 AND event='binge_join' AND status='pending' \
                     AND claim_until=0 AND attempts=0 AND plan_ref IN ({PLANS_ON_SHOW_2})"
                ),
                pair(),
            ),
            (
                format!("DELETE FROM binge_join_queued WHERE user_id=$1 AND plan_id IN ({PLANS_ON_SHOW_2})"),
                pair(),
            ),
            (
                format!("DELETE FROM binge_member WHERE user_id=$1 AND plan_id IN ({PLANS_ON_SHOW_2})"),
                pair(),
            ),
            // A start Curator may have seen is kept, marked left, for the
            // poller to leave once the plan id is known.
            (
                format!(
                    "UPDATE binge_start_intent SET left_plan=1 WHERE user_id=$1 AND show_item=$2 \
                     AND left_plan=0 AND (settled=1 OR {START_IN_FLIGHT})"
                ),
                pair(),
            ),
            // The rest never reached Curator: the start, its invitations and
            // the intent go.
            (
                "DELETE FROM watched_outbox WHERE user_ref=$1 AND event='binge_start' AND show_ref=$2 \
                 AND status='pending' AND claim_until=0 AND attempts=0 AND EXISTS(SELECT 1 \
                 FROM binge_start_intent x WHERE x.user_id=$1 AND x.show_item=$2 AND x.left_plan=0)"
                    .into(),
                pair(),
            ),
            (
                "UPDATE binge_invitation SET state='expired' WHERE inviter=$1 AND show_item=$2 \
                 AND plan_id IS NULL AND state='pending' AND EXISTS(SELECT 1 FROM binge_start_intent x \
                 WHERE x.user_id=$1 AND x.show_item=$2 AND x.left_plan=0)"
                    .into(),
                pair(),
            ),
            (
                "DELETE FROM binge_start_intent WHERE user_id=$1 AND show_item=$2 AND left_plan=0".into(),
                pair(),
            ),
            counter_catch_up(user_id),
        ]);
        let counts = self.sharing_txn(statements).await?;
        let count = |i: usize| counts.get(holders + i).copied().unwrap_or(0);
        Ok(if count(3) > 0 {
            BingeLeaveOutcome::Left { plans: count(3) }
        } else if count(4) > 0 {
            BingeLeaveOutcome::StartLeft
        } else if count(7) > 0 {
            BingeLeaveOutcome::StartCancelled
        } else {
            BingeLeaveOutcome::NotMember
        })
    }

    async fn binge_skip(
        &self,
        user_id: i64,
        episode_item: i64,
        at: i64,
    ) -> Result<bool, StoreError> {
        let (plan, episode) = (skip_plan(), SKIP_EPISODE);
        let params = || vec![user_id.into(), at.into(), episode_item.into()];
        let statements = vec![
            // A skip kept from an earlier membership (a plan left or gone)
            // says nothing about this one: it goes, so this skip is new.
            (
                format!(
                    "DELETE FROM binge_skip WHERE user_id=$1 AND item_id=$3 AND at<=$2 \
                     AND EXISTS(SELECT 1 {plan} WHERE {episode} AND m.joined_at>binge_skip.at)"
                ),
                params(),
            ),
            // The event first, while the skip is still new: a repeat (even
            // in the same second) finds the skip row and sends nothing.
            (
                skip_event_insert(
                    "skipped",
                    "NOT EXISTS(SELECT 1 FROM binge_skip k WHERE k.user_id=$1 AND k.item_id=i.id)",
                ),
                params(),
            ),
            (
                format!(
                    "INSERT INTO binge_skip(user_id,item_id,at) SELECT m.user_id,i.id,$2 {plan} \
                     WHERE {episode} ORDER BY p.plan_id LIMIT 1 ON CONFLICT(user_id,item_id) DO NOTHING"
                ),
                params(),
            ),
            counter_catch_up(user_id),
        ];
        let counts = self.sharing_txn(statements).await?;
        Ok(counts.get(2) == Some(&1))
    }

    async fn binge_invitation_withdraw(&self, id: &str, inviter: i64) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "DELETE FROM binge_invitation WHERE id=$1 AND inviter=$2 AND state='pending'"
                    .into(),
                vec![id.to_owned().into(), inviter.into()],
            )])
            .await?;
        Ok(counts.first() == Some(&1))
    }

    async fn binge_invitations_sent(
        &self,
        inviter: i64,
    ) -> Result<Vec<BingeInvitation>, StoreError> {
        self.sharing_read(
            &format!(
                "SELECT {INVITATION_JSON} AS payload FROM binge_invitation \
                 WHERE inviter=$1 AND state='pending' ORDER BY created_at DESC, id"
            ),
            vec![inviter.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_start_intents(&self, user_id: i64) -> Result<Vec<BingeStartIntent>, StoreError> {
        self.sharing_read(
            &format!(
                "SELECT {INTENT_JSON} AS payload FROM binge_start_intent WHERE user_id=$1 \
                 ORDER BY at, start_id"
            ),
            vec![user_id.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_start_intents_resolve(
        &self,
        plan_id: i64,
        requested_by: &str,
        refreshed_at: i64,
    ) -> Result<usize, StoreError> {
        if requested_by.is_empty() || requested_by.len() > 64 {
            return Err(invalid());
        }
        let pair = || vec![plan_id.into(), requested_by.to_owned().into()];
        let triple = || {
            vec![
                plan_id.into(),
                requested_by.to_owned().into(),
                refreshed_at.into(),
            ]
        };
        let statements = vec![
            // A withdrawn start: Curator made its sender a member, so leave,
            // by wire id. A starter still here is sequenced with their own
            // events (and their counter caught up below); a deleted one's
            // leave is detached, as the user-delete trigger leaves it.
            (
                format!(
                    "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
                     updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) \
                     SELECT json_patch('{{}}',json_object('event','binge_leave','plan_id',p.plan_id,\
                     'kind','show','tmdb',p.tmdb,'imdb',p.imdb,'at',$3,'seq',{seq},\
                     'user',(SELECT u.username FROM users u WHERE u.id=x.user_id),'user_id',x.wire_id,\
                     'issuer',(SELECT value FROM settings WHERE key='instance.id'))),\
                     0,'','pending',$3,$3,$3,0,'binge_leave',x.user_id,\
                     CASE WHEN x.user_id IS NULL THEN NULL ELSE x.show_item END,{seq},1,p.plan_id,'action' \
                     {INTENT_FOR_PLAN} AND x.left_plan=1 ORDER BY x.start_id",
                    seq = "MAX((SELECT COALESCE(MAX(q.seq),0)+1 FROM watched_seq q WHERE q.user_id=x.user_id),$3*1000)",
                ),
                triple(),
            ),
            (
                "INSERT INTO watched_seq(user_id,show_id,seq) SELECT o.user_ref,o.show_ref,MAX(o.seq) \
                 FROM watched_outbox o WHERE o.event='binge_leave' AND o.plan_ref=$1 AND o.status='pending' \
                 AND o.user_ref IS NOT NULL AND o.created_at=$2 \
                 AND o.seq>(SELECT COALESCE(MAX(q.seq),0) FROM watched_seq q WHERE q.user_id=o.user_ref) \
                 GROUP BY o.user_ref,o.show_ref ON CONFLICT(user_id,show_id) DO UPDATE SET seq=excluded.seq"
                    .into(),
                vec![plan_id.into(), refreshed_at.into()],
            ),
            (
                format!(
                    "INSERT INTO binge_member(plan_id,user_id,from_season,from_episode,joined_at,state) \
                     SELECT $1,x.user_id,x.from_season,x.from_episode,x.at,'requested' {INTENT_FOR_PLAN} \
                     AND {SETTLED_LIVE} ORDER BY x.start_id ON CONFLICT(plan_id,user_id) DO NOTHING"
                ),
                pair(),
            ),
            (
                format!(
                    "INSERT INTO binge_join_queued(plan_id,user_id) SELECT $1,x.user_id {INTENT_FOR_PLAN} \
                     AND {SETTLED_LIVE} ORDER BY x.start_id ON CONFLICT(plan_id,user_id) DO NOTHING"
                ),
                pair(),
            ),
            (
                "DELETE FROM binge_start_intent WHERE wire_id=$2 AND (settled=1 OR left_plan=1) \
                 AND EXISTS(SELECT 1 FROM binge_plan_show p WHERE p.plan_id=$1 \
                 AND (p.tmdb=binge_start_intent.show_tmdb OR p.imdb=binge_start_intent.show_imdb))"
                    .into(),
                pair(),
            ),
            // Someone else's plan on the show: a start made before the read
            // was absorbed into it, once that start is no longer waiting to
            // be sent (Curator may still answer it with a plan of its own).
            (
                "DELETE FROM binge_start_intent WHERE wire_id<>$2 AND at<$3 \
                 AND EXISTS(SELECT 1 FROM binge_plan_show p WHERE p.plan_id=$1 \
                 AND (p.tmdb=binge_start_intent.show_tmdb OR p.imdb=binge_start_intent.show_imdb)) \
                 AND (settled=1 OR NOT EXISTS(SELECT 1 FROM watched_outbox o \
                 WHERE o.user_ref=binge_start_intent.user_id AND o.event='binge_start' \
                 AND o.show_ref=binge_start_intent.show_item AND o.status='pending' \
                 AND o.created_at>=binge_start_intent.at))"
                    .into(),
                triple(),
            ),
        ];
        let counts = self.sharing_txn(statements).await?;
        Ok(counts.get(2).copied().unwrap_or(0))
    }

    async fn binge_leaving(&self, user_id: i64) -> Result<Vec<i64>, StoreError> {
        self.sharing_read(
            "SELECT json_quote(plan_ref) AS payload FROM watched_outbox WHERE user_ref=$1 \
             AND event='binge_leave' AND status='pending' AND plan_ref IS NOT NULL \
             GROUP BY plan_ref ORDER BY plan_ref",
            vec![user_id.into()],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_starts_unplanned(&self) -> Result<Vec<BingeUnplannedStart>, StoreError> {
        self.sharing_read(
            "SELECT json_object('start_id',x.start_id,'tmdb',x.show_tmdb,'imdb',x.show_imdb) AS payload \
             FROM binge_start_intent x WHERE x.settled=1 AND NOT EXISTS(SELECT 1 FROM binge_plan_show p \
             WHERE p.tmdb=x.show_tmdb OR p.imdb=x.show_imdb) ORDER BY x.at, x.start_id",
            vec![],
        )
        .await?
        .iter()
        .map(|row| decode(row))
        .collect()
    }

    async fn binge_start_over(&self, start_id: &str) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![
                (
                    "UPDATE binge_invitation SET state='expired' WHERE plan_id IS NULL AND state='pending' \
                     AND EXISTS(SELECT 1 FROM binge_start_intent x WHERE x.start_id=$1 \
                     AND x.user_id=binge_invitation.inviter AND x.show_item=binge_invitation.show_item)"
                        .into(),
                    vec![start_id.to_owned().into()],
                ),
                (
                    "DELETE FROM binge_start_intent WHERE start_id=$1".into(),
                    vec![start_id.to_owned().into()],
                ),
            ])
            .await?;
        Ok(counts.get(1).copied().unwrap_or(0) > 0)
    }

    async fn binge_start_answered(
        &self,
        user_id: i64,
        tmdb: Option<i64>,
        imdb: Option<&str>,
    ) -> Result<bool, StoreError> {
        // The payload names who sent it: user ids are reused, and a deleted
        // user's delivered rows stay.
        Ok(!self
            .sharing_read(
                "SELECT 'true' AS payload FROM watched_outbox o JOIN jellyfin_entity_ids j \
                 ON j.entity_kind='user' AND j.native_id=$1 AND j.retired=0 \
                 WHERE o.user_ref=$1 AND o.event='binge_start' AND o.status='ok' \
                 AND json_extract(o.payload,'$.user_id')=j.wire_id \
                 AND (json_extract(o.payload,'$.tmdb')=$2 OR json_extract(o.payload,'$.imdb')=$3) \
                 AND NOT EXISTS(SELECT 1 FROM watched_outbox l WHERE l.user_ref=$1 \
                 AND l.event='binge_leave' AND l.show_ref=o.show_ref AND l.id>o.id) \
                 AND NOT EXISTS(SELECT 1 FROM binge_plan_show p WHERE p.tmdb=$2 OR p.imdb=$3) LIMIT 1",
                // A missing id matches nothing.
                vec![
                    user_id.into(),
                    tmdb.unwrap_or(-1).into(),
                    imdb.unwrap_or("-").to_owned().into(),
                ],
            )
            .await?
            .is_empty())
    }

    async fn binge_plan_opened(
        &self,
        plan_id: i64,
        refreshed_at: i64,
    ) -> Result<usize, StoreError> {
        let pair = || vec![plan_id.into(), refreshed_at.into()];
        let statements = vec![
            // The same guards as another person's plan absorbing a start in
            // `binge_start_intents_resolve`: made before the read, and
            // Curator has it (or it was never sent and never will be).
            (
                "DELETE FROM binge_start_intent WHERE at<$2 \
                 AND EXISTS(SELECT 1 FROM binge_plan_show p WHERE p.plan_id=$1 \
                 AND (p.tmdb=binge_start_intent.show_tmdb OR p.imdb=binge_start_intent.show_imdb)) \
                 AND (settled=1 OR NOT EXISTS(SELECT 1 FROM watched_outbox o \
                 WHERE o.user_ref=binge_start_intent.user_id AND o.event='binge_start' \
                 AND o.show_ref=binge_start_intent.show_item AND o.status='pending' \
                 AND o.created_at>=binge_start_intent.at))"
                    .into(),
                pair(),
            ),
            (
                format!(
                    "UPDATE binge_invitation SET state='expired' \
                     WHERE state='pending' AND plan_id IS NULL AND created_at<$2 \
                     AND EXISTS (SELECT 1 FROM binge_plan_show p WHERE p.plan_id=$1 AND {SAME_SHOW})"
                ),
                pair(),
            ),
        ];
        let counts = self.sharing_txn(statements).await?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    async fn binge_start_intent_expire(&self, now: i64) -> Result<usize, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "DELETE FROM binge_start_intent WHERE at<=$1".into(),
                vec![(now - START_INTENT_TTL_SECS).into()],
            )])
            .await?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    async fn binge_sync_enqueue(&self, now: i64) -> Result<usize, StoreError> {
        let counts = self.sharing_txn(sync_statements(now)).await?;
        Ok(counts.get(1).copied().unwrap_or(0))
    }

    async fn binge_sync_current(&self, outbox_id: i64) -> Result<bool, StoreError> {
        let rows = self
            .sharing_read(&sync_current_sql(), vec![outbox_id.into()])
            .await?;
        Ok(rows.first().map(|row| decode::<i64>(row)).transpose()? == Some(1))
    }

    async fn binge_sync_drop(&self, outbox_id: i64) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "DELETE FROM watched_outbox WHERE id=$1 AND user_ref IS NULL \
                 AND event='binge_sync' AND status='pending'"
                    .into(),
                vec![outbox_id.into()],
            )])
            .await?;
        Ok(counts.first().copied().unwrap_or(0) == 1)
    }

    async fn binge_sync_clear(&self) -> Result<usize, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "DELETE FROM watched_outbox WHERE user_ref IS NULL AND event='binge_sync' \
                 AND status='pending'"
                    .into(),
                vec![],
            )])
            .await?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    async fn binge_holder_reconcile(&self, now: i64) -> Result<usize, StoreError> {
        let counts = self.sharing_txn(reconcile_statements(now)).await?;
        Ok(counts.first().copied().unwrap_or(0))
    }

    async fn enqueue_plan_event(
        &self,
        user_id: i64,
        show_id: i64,
        event: &BingePlanEvent<'_>,
        at: i64,
    ) -> Result<bool, StoreError> {
        let statements = vec![
            (
                plan_event_insert(
                    "json($3)",
                    "json_extract($3,'$.plan_id')",
                    &format!(
                        "FROM items s JOIN users u ON u.id=$1 {USER_WIRE_JOIN} \
                         WHERE s.id=$5 AND s.kind='show' AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL)"
                    ),
                ),
                vec![
                    user_id.into(),
                    at.into(),
                    event.body().to_string().into(),
                    event.wire_name().to_owned().into(),
                    show_id.into(),
                ],
            ),
            counter_catch_up(user_id),
        ];
        let counts = self.sharing_txn(statements).await?;
        Ok(counts.first() == Some(&1))
    }
}

#[cfg(test)]
mod tests {
    /// A holder ref is stable per key, plan, person and epoch, and differs
    /// when any one of them does; the encoding keeps a plan id and a wire id
    /// from running into each other.
    #[test]
    fn holder_refs_are_stable_per_person_plan_and_epoch_and_differ_otherwise() {
        let key = [7u8; 32];
        let r = |key: &[u8], plan, wire: &str, epoch| {
            super::holder_ref(key, plan, wire, epoch).expect("any key length")
        };
        let base = r(&key, 41, "9c1e", 0);
        assert_eq!(base, r(&key, 41, "9c1e", 0));
        assert!(base.starts_with("h_") && base.len() == 2 + 64, "{base}");
        for other in [
            r(&key, 42, "9c1e", 0),
            r(&key, 41, "77b2", 0),
            r(&key, 41, "9c1e", 1),
            r(&[8u8; 32], 41, "9c1e", 0),
            r(&key, 4, "19c1e", 0),
        ] {
            assert_ne!(base, other);
        }
    }

    #[test]
    fn binge_sql_has_no_leader_only_values_and_no_bound_parameters() {
        for sql in super::OBJECTS
            .iter()
            .map(|(_, _, sql)| *sql)
            .chain(super::INSTALL_GUARD)
            .chain([
                super::SQLITE_MIGRATION,
                super::SQLITE_V2_MIGRATION,
                super::SQLITE_V3_MIGRATION,
            ])
        {
            crate::store::replicated::ReplicatedSql::new(sql).expect("replayable on every voter");
            assert!(!sql.contains('$') && !sql.contains('?'), "{sql}");
        }
    }

    /// The runtime statements built here replay on every voter too.
    #[test]
    fn built_binge_statements_have_no_leader_only_values() {
        for (sql, _) in super::bind_and_absorb(1) {
            crate::store::replicated::ReplicatedSql::new(&sql).expect("bind and absorb");
        }
        let insert = super::plan_event_insert(
            "json($3)",
            "json_extract($3,'$.plan_id')",
            "FROM items s JOIN users u ON u.id=$1 LEFT JOIN jellyfin_entity_ids j ON 0 WHERE s.id=$5",
        );
        crate::store::replicated::ReplicatedSql::new(&insert).expect("plan event insert");
        let holder_refs = format!(
            "{} AND {} ORDER BY key ON CONFLICT(plan_id,user_id) DO NOTHING",
            super::HOLDER_REF_INSERT,
            super::epoch_is("$2")
        );
        crate::store::replicated::ReplicatedSql::new(&holder_refs).expect("holder refs for epoch");
        for (sql, _) in super::sync_statements(1_000)
            .into_iter()
            .chain(super::reconcile_statements(1_000))
            .chain(super::activation_statements(41, 7, 1_000))
        {
            crate::store::replicated::ReplicatedSql::new(&sql).expect("sync, holder, history");
            crate::store::sharing::ordered(&sql, sql_values(&sql)).expect("numbered parameters");
        }
        crate::store::replicated::ReplicatedSql::new(&super::sync_current_sql())
            .expect("snapshot check");
    }

    /// One placeholder value per distinct `$N` in `sql`.
    fn sql_values(sql: &str) -> Vec<crate::store::sharing::Value> {
        let mut seen = std::collections::BTreeSet::new();
        let bytes = sql.as_bytes();
        for (index, byte) in bytes.iter().enumerate() {
            if *byte == b'$' {
                let digits = bytes[index + 1..]
                    .iter()
                    .take_while(|b| b.is_ascii_digit())
                    .count();
                if digits > 0 {
                    seen.insert(sql[index + 1..index + 1 + digits].to_owned());
                }
            }
        }
        seen.into_iter().map(|_| 0_i64.into()).collect()
    }

    /// `EXPLAIN QUERY PLAN` of `sql` on the migrated SQLite schema, with
    /// every parameter bound to 0, one detail line per step.
    fn query_plan(sql: &str) -> Vec<String> {
        query_plan_with(sql, "")
    }

    /// [`query_plan`] after `statistics`, for the planner's choices on a
    /// library of a given size.
    fn query_plan_with(sql: &str, statistics: &str) -> Vec<String> {
        let conn = rusqlite::Connection::open_in_memory().expect("catalogue");
        crate::store::sqlite::SqliteStore::migrate(&conn).expect("current schema");
        conn.execute_batch(statistics).expect("statistics");
        let (sql, values) =
            crate::store::sharing::ordered(sql, sql_values(sql)).expect("numbered parameters");
        let mut statement = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("plan");
        for index in 1..=values.len() {
            statement.raw_bind_parameter(index, 0_i64).expect("bind");
        }
        let mut rows = statement.raw_query();
        let mut details = Vec::new();
        while let Some(row) = rows.next().expect("plan row") {
            details.push(row.get::<_, String>(3).expect("detail"));
        }
        details
    }

    /// The snapshot walks down from the plan's show by its ids and the
    /// parent index, and the holder reconcile reads each person's recent
    /// rows by `idx_watch_updated`: neither reads every item or watch row.
    #[test]
    fn the_snapshot_and_the_holder_reconcile_use_their_indexes() {
        let full_scan = |plan: &[String]| {
            plan.iter()
                .filter(|step| {
                    step.starts_with("SCAN ")
                        && [" s", " i", " t", " a", " b", " w", " items", " watch_state"]
                            .iter()
                            .any(|name| {
                                step[4..].starts_with(name)
                                    && step[4 + name.len()..]
                                        .chars()
                                        .next()
                                        .is_none_or(|c| c == ' ')
                            })
                })
                .cloned()
                .collect::<Vec<_>>()
        };
        let snapshot = query_plan(&super::sync_statements(1_000)[1].0);
        assert_eq!(full_scan(&snapshot), Vec::<String>::new(), "{snapshot:#?}");
        for index in ["idx_items_tmdb", "idx_items_imdb", "idx_items_parent"] {
            assert!(
                snapshot.iter().any(|step| step.contains(index)),
                "{index}: {snapshot:#?}"
            );
        }
        let history = query_plan(&super::activation_statements(41, 7, 1_000)[0].0);
        assert_eq!(full_scan(&history), Vec::<String>::new(), "{history:#?}");
        for (sql, _) in super::reconcile_statements(1_000)
            .into_iter()
            .chain(super::leave_holder_statements(7, 1, 1_000))
        {
            let plan = query_plan(&sql);
            assert_eq!(full_scan(&plan), Vec::<String>::new(), "{plan:#?}");
            assert!(
                plan.iter()
                    .any(|step| step.starts_with("SEARCH w USING INDEX idx_watch_updated")),
                "{plan:#?}"
            );
        }
    }

    /// The snapshot and the join's history read a person's rows by the
    /// episodes of the plan's show. Starting from the person instead costs
    /// their whole watch history, times the show search, for every plan. The
    /// second round has the statistics of a library of about 1,000 items.
    #[test]
    fn plan_episodes_are_read_before_a_persons_rows() {
        const SMALL_LIBRARY: &str = "ANALYZE; DELETE FROM sqlite_stat1; \
             INSERT INTO sqlite_stat1(tbl,idx,stat) VALUES \
             ('items','idx_items_parent','1022 24'),('items','idx_items_tmdb','1022 2'),\
             ('items','idx_items_imdb','1022 2'); ANALYZE sqlite_schema;";
        let activation = super::activation_statements(41, 7, 1_000);
        let snapshot = &super::sync_statements(1_000)[1].0;
        for (sql, lists, statistics) in [
            (snapshot, 3, ""),
            (&activation[0].0, 1, ""),
            (&activation[2].0, 1, ""),
            (snapshot, 3, SMALL_LIBRARY),
            (&activation[0].0, 1, SMALL_LIBRARY),
            (&activation[2].0, 1, SMALL_LIBRARY),
        ] {
            let plan = query_plan_with(sql, statistics);
            let count = |wanted: &str| plan.iter().filter(|step| step.contains(wanted)).count();
            assert_eq!(
                count("SEARCH i USING INDEX idx_items_parent (parent_id=?)"),
                lists,
                "{plan:#?}"
            );
            for step in &plan {
                if step.starts_with("SEARCH w ") || step.starts_with("SEARCH k ") {
                    assert!(step.contains("(user_id=? AND item_id=?)"), "{plan:#?}");
                }
            }
        }
    }

    #[test]
    /// v170 carries the columns and every object version 3 kept; v172 and
    /// v173 the ones each added or changed.
    fn the_sqlite_migration_carries_every_column_and_object() {
        for (_, _, column) in super::COLUMNS {
            assert!(super::SQLITE_MIGRATION.contains(column), "{column}");
        }
        for (name, _, object) in super::OBJECTS {
            let migration = match name {
                "binge_user_delete"
                | "binge_start_intent"
                | "binge_start_intent_user"
                | "binge_start_settled"
                | "binge_start_failed"
                | "binge_user_start_leave" => super::SQLITE_V3_MIGRATION,
                "binge_join_queued" | "binge_join_delivered" => super::SQLITE_V2_MIGRATION,
                _ => super::SQLITE_MIGRATION,
            };
            assert!(migration.contains(object), "{object}");
            assert!(super::SHAPE_SQL.contains(&format!("'{name}'")), "{name}");
        }
        assert!(super::SQLITE_MIGRATION.contains(user_delete_trigger_v1!()));
        assert!(super::SQLITE_MIGRATION.contains(marker_set!("1")));
        assert!(super::SQLITE_V2_MIGRATION.contains(user_delete_trigger_v2!()));
        assert!(super::SQLITE_V2_MIGRATION.contains(marker_set!("2")));
        assert!(super::SQLITE_V3_MIGRATION.contains(marker_set!()));
    }

    #[test]
    fn the_object_set_version_literal_matches_the_constant() {
        assert_eq!(
            object_set_version!().parse::<i64>().expect("literal"),
            super::OBJECT_SET_VERSION
        );
    }

    /// The plan event's `seq` is the trigger's own formula and catch-up,
    /// spelled for parameters.
    #[test]
    fn plan_events_use_the_watch_signal_seq_formula() {
        let trigger = super::super::watch_signal::OBJECTS[4].2;
        assert!(trigger.contains(
            &super::super::watch_signal::NEXT_SEQ_FOR_PARAMS
                .replace("$1", "w.user_id")
                .replace("$2", "w.updated_at")
        ));
        assert!(trigger.contains(
            &super::super::watch_signal::COUNTER_CATCH_UP_FOR_PARAM.replace("$1", "NEW.user_id")
        ));
    }

    /// A plan event names its plan in `plan_ref` and is sent as the
    /// person's own action; a row written without them keeps the defaults
    /// every earlier watch event had.
    #[tokio::test]
    async fn a_plan_event_row_names_its_plan_and_its_consent() {
        use crate::domain::{ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary};
        use crate::store::{BingeStore, LibraryStore, MediaStore, UserStore};
        let directory = tempfile::tempdir().expect("directory");
        let path = directory.path().join("plurx.db");
        let store = crate::store::sqlite::SqliteStore::open(&path).expect("open");
        let user = store
            .create_user("viewer", "hash", false)
            .await
            .expect("user")
            .id;
        let library = store
            .create_library(&NewLibrary {
                name: "Shows".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let show = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "Harbor Lights".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        store
            .apply_metadata(
                show,
                &MetadataPatch {
                    tmdb_id: Some(95_396),
                    ..Default::default()
                },
            )
            .await
            .expect("show ids");
        let start = super::BingePlanEvent::Start {
            from: super::BingeEpisode {
                season: 1,
                episode: 1,
            },
            invitations: 0,
        };
        assert!(store
            .enqueue_plan_event(
                user,
                show,
                &super::BingePlanEvent::End {
                    plan_id: 41,
                    admin: false,
                },
                5,
            )
            .await
            .expect("end"));
        assert!(store
            .enqueue_plan_event(user, show, &start, 6)
            .await
            .expect("start"));

        let conn = rusqlite::Connection::open(&path).expect("raw handle");
        conn.execute("INSERT INTO watched_outbox(payload) VALUES ('{}')", [])
            .expect("a row written the old way");
        let rows = conn
            .prepare("SELECT plan_ref, consent, plan_show, event FROM watched_outbox ORDER BY id")
            .expect("rows")
            .query_map([], |row| {
                Ok((
                    row.get::<_, Option<i64>>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })
            .expect("rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("rows");
        assert_eq!(
            rows,
            vec![
                (Some(41), "action".into(), 1, "binge_end".into()),
                (None, "action".into(), 1, "binge_start".into()),
                (None, "setting".into(), 0, "watched".into()),
            ]
        );
    }

    fn installed(conn: &rusqlite::Connection) -> Vec<(String, String)> {
        conn.prepare(super::SHAPE_SQL)
            .expect("shape read")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("shape rows")
            .collect::<Result<_, _>>()
            .expect("shape")
    }

    fn version(conn: &rusqlite::Connection) -> i64 {
        conn.query_row(super::VERSION_SQL, [], |row| row.get(0))
            .expect("object-set version")
    }

    /// The migration's own objects are the current set; an older set has a
    /// changed trigger replaced and its marker raised; a newer one is left
    /// alone; a table of another shape is refused.
    #[test]
    fn only_an_older_binge_object_set_is_replaced() {
        let conn = rusqlite::Connection::open_in_memory().expect("catalogue");
        crate::store::sqlite::SqliteStore::migrate(&conn).expect("current schema");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);
        assert_eq!(
            super::SET
                .plan(&installed(&conn), version(&conn))
                .expect("plan"),
            Some(vec![])
        );

        conn.execute_batch(
            "DROP TRIGGER binge_user_delete;
             CREATE TRIGGER binge_user_delete AFTER DELETE ON users BEGIN SELECT 1; END;
             UPDATE binge_schema SET version = 0;",
        )
        .expect("older set");
        let plan = super::SET
            .plan(&installed(&conn), version(&conn))
            .expect("upgrade plan")
            .expect("older sets are replaced");
        assert_eq!(
            plan,
            vec![
                "DROP TRIGGER binge_user_delete".to_owned(),
                super::OBJECTS[7].2.to_owned(),
                marker_set!().to_owned(),
            ]
        );
        let mut batch = String::from("BEGIN;\n");
        for statement in super::INSTALL_GUARD
            .iter()
            .copied()
            .chain(plan.iter().map(String::as_str))
        {
            batch.push_str(statement);
            batch.push_str(";\n");
        }
        batch.push_str("COMMIT;");
        conn.execute_batch(&batch).expect("apply upgrade");
        assert_eq!(version(&conn), super::OBJECT_SET_VERSION);

        conn.execute_batch(&format!(
            "UPDATE binge_schema SET version = {}",
            super::OBJECT_SET_VERSION + 1
        ))
        .expect("newer set");
        assert_eq!(
            super::SET
                .plan(&installed(&conn), version(&conn))
                .expect("newer"),
            None
        );

        conn.execute_batch("DROP TABLE binge_skip; CREATE TABLE binge_skip (x INTEGER);")
            .expect("foreign table");
        assert!(super::SET.plan(&installed(&conn), 0).is_err());
    }
}
