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
//!   invitations expire.
//! - **`binge_member`** is Cinema's own record of consent. A row is
//!   `requested` from the moment a person asks to join (or accepts an
//!   invitation) until a per-user read shows them active in the plan, and
//!   only an `active` row is consent: a pending request may never be
//!   approved, so until then that person is "anyone else" (Fable D3).
//! - **`binge_invitation`** keeps who was invited; Curator only learns a
//!   count. An accept takes the plan from the invitation, or else from the
//!   mirror by the show's ids, and records a `requested` member.
//! - **`binge_skip`** is a member's *Skip this episode*.
//! - **`binge_holder_ref`** holds each person's precomputed `holder_ref` per
//!   open plan (an HMAC computed outside SQL), and **`binge_holder_sent`**
//!   when a `holder` event was last queued for an episode. Both are derived
//!   from state the poller recomputes, so an import does not copy them.
//!
//! Deleting a user deletes every row that names them: `users.id` can be
//! reused. Times and ids are always parameters; nothing here calls a clock or
//! a random generator in SQL, so every voter writes the same rows.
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

use super::sharing::Backend;
use crate::error::StoreError;
use async_trait::async_trait;
use serde::{Deserialize, Serialize};

/// The SQLite migration that introduces the binge tables.
pub(crate) const SQLITE_INTRODUCED_SCHEMA: i64 = 162;

/// A pending invitation with no plan to join expires this long after it was
/// made (Fable D2).
pub const INVITATION_UNPLANNED_TTL_SECS: i64 = 7 * 86_400;

macro_rules! plan_show_table {
    () => {
        "CREATE TABLE IF NOT EXISTS binge_plan_show (\
         plan_id INTEGER PRIMARY KEY, tmdb INTEGER, imdb TEXT, refreshed_at INTEGER NOT NULL, \
         CHECK (tmdb IS NOT NULL OR imdb IS NOT NULL)) STRICT"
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
/// A deleted user's binge rows go with the user: the id can be reused, and
/// the rows name someone who is no longer there. (Phase 2's trigger set v2
/// queues `binge_leave` for a joined or requesting member before this runs.)
macro_rules! user_delete_trigger {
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

/// Outbox columns, each with the name `pragma_table_info` reports for it.
/// `plan_ref` is the Curator plan a plan event names; `consent` says why a
/// row may be sent: `setting` (the server-wide switch, re-checked at
/// delivery, the default for every watch event so far), `member` (an active
/// member's own show), `anonymous` (a `holder` row, which names no one) or
/// `action` (the person's own plan action).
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
pub(crate) const COLUMN_PRESENT_SQL: &str = "SELECT 'watched_outbox.' || name AS name \
     FROM pragma_table_info('watched_outbox') WHERE name IN ('plan_ref', 'consent')";

/// The version of the object set below. A release that changes any object
/// raises it (and, for SQLite, ships a migration that installs the new set).
pub(crate) const OBJECT_SET_VERSION: i64 = 1;
macro_rules! object_set_version {
    () => {
        "1"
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
        concat!(
            "INSERT INTO binge_schema(singleton, version) VALUES (1, ",
            object_set_version!(),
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
pub(crate) const INSTALL_GUARD: [&str; 2] = [marker_table!(), version_guard!()];

/// The installed object-set version, as `count`.
pub(crate) const VERSION_SQL: &str =
    "SELECT version AS count FROM binge_schema WHERE singleton = 1";

/// The installed text of every object in [`OBJECTS`] and of the marker.
pub(crate) const SHAPE_SQL: &str = "SELECT name, sql FROM sqlite_master WHERE name IN \
     ('binge_plan_show', 'binge_member', 'binge_invitation', 'binge_invitation_invitee', \
      'binge_skip', 'binge_holder_ref', 'binge_holder_sent', 'binge_user_delete', 'binge_schema')";

/// The marker's table name in [`SHAPE_SQL`].
pub(crate) const MARKER_NAME: &str = "binge_schema";

/// The objects, in install order, after the columns.
pub(crate) const OBJECTS: [(&str, &str, &str); 8] = [
    ("binge_plan_show", "TABLE", plan_show_table!()),
    ("binge_member", "TABLE", member_table!()),
    ("binge_invitation", "TABLE", invitation_table!()),
    ("binge_invitation_invitee", "INDEX", invitee_index!()),
    ("binge_skip", "TABLE", skip_table!()),
    ("binge_holder_ref", "TABLE", holder_ref_table!()),
    ("binge_holder_sent", "TABLE", holder_sent_table!()),
    ("binge_user_delete", "TRIGGER", user_delete_trigger!()),
];

/// The binge object set, installed by the shared versioned-set rules.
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

/// The SQLite migration step.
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
    user_delete_trigger!(),
    ";\n",
    marker_table!(),
    ";\n",
    marker_set!(),
    ";\n",
);

/// The SQL expression an import uses for an outbox column a source older
/// than [`SQLITE_INTRODUCED_SCHEMA`] does not have: no plan, and the
/// server-wide setting as the reason, which is what every row queued before
/// binge plans was sent under.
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

/// One row of Curator's `plan_shows`: an open plan and its show's ids.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BingePlanShow {
    pub plan_id: i64,
    pub tmdb: Option<i64>,
    pub imdb: Option<String>,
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

/// What an invitation write records. The id is made by the caller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NewBingeInvitation<'a> {
    pub id: &'a str,
    pub show_item: i64,
    pub show_tmdb: Option<i64>,
    pub show_imdb: Option<&'a str>,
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
    /// The show has no open plan yet: nothing changed, ask again later.
    NoOpenPlan,
    /// Already accepted, declined or expired.
    NotPending,
    /// No invitation with this id for this person.
    NotFound,
}

/// One person's precomputed `holder_ref` for one open plan.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BingeHolderRef {
    pub plan_id: i64,
    pub user_id: i64,
    #[serde(rename = "ref")]
    pub holder_ref: String,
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
    End {
        plan_id: i64,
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
            Self::Leave { plan_id } | Self::End { plan_id } => {
                serde_json::json!({"plan_id": plan_id})
            }
        }
    }
}

/// Replicated binge-plan state, on both backends through the shared
/// [`Backend`].
#[async_trait]
pub trait BingeStore: Send + Sync {
    /// The open plans' shows, as last mirrored.
    async fn binge_plan_shows(&self) -> Result<Vec<BingePlanShow>, StoreError>;
    /// Replace the mirror with `shows` (from a successful `plan_shows` read
    /// taken at `refreshed_at`), and end what belonged to plans that left:
    /// their holder refs and holder sends, their members who joined no later
    /// than the read, and their pending invitations (expired). A show
    /// without ids is skipped; a repeated plan id keeps its first row.
    async fn replace_plan_shows(
        &self,
        shows: &[BingePlanShow],
        refreshed_at: i64,
    ) -> Result<(), StoreError>;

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
    /// Remove the person from the plan. `true` when they were in it.
    async fn binge_member_leave(&self, plan_id: i64, user_id: i64) -> Result<bool, StoreError>;

    /// Record a pending invitation. `false` for a repeated id, a missing
    /// user, or someone inviting themselves.
    async fn binge_invitation_create(
        &self,
        invitation: &NewBingeInvitation<'_>,
    ) -> Result<bool, StoreError>;
    /// The person's pending invitations, newest first.
    async fn binge_invitation_list_for(
        &self,
        invitee: i64,
    ) -> Result<Vec<BingeInvitation>, StoreError>;
    /// Accept: the plan is the invitation's, or else the open plan for the
    /// show by its ids; the person becomes a `requested` member from `from`.
    async fn binge_invitation_accept(
        &self,
        id: &str,
        invitee: i64,
        from: BingeEpisode,
        at: i64,
    ) -> Result<InvitationAnswer, StoreError>;
    async fn binge_invitation_decline(
        &self,
        id: &str,
        invitee: i64,
    ) -> Result<InvitationAnswer, StoreError>;
    /// Expire pending invitations that have no plan to join a week after
    /// they were made. Returns how many expired.
    async fn binge_invitation_expire(&self, now: i64) -> Result<usize, StoreError>;

    /// A member's *Skip this episode* (membership is checked by the caller).
    async fn binge_skip_set(&self, user_id: i64, item_id: i64, at: i64) -> Result<(), StoreError>;
    /// `true` when there was a skip to clear.
    async fn binge_skip_clear(&self, user_id: i64, item_id: i64) -> Result<bool, StoreError>;
    /// The person's skips, as `(item_id, at)`.
    async fn binge_skips(&self, user_id: i64) -> Result<Vec<(i64, i64)>, StoreError>;

    /// Replace every holder ref. Refs for a plan that is not open or a user
    /// who no longer exists are dropped.
    async fn replace_holder_refs(&self, refs: &[BingeHolderRef]) -> Result<(), StoreError>;
    async fn binge_holder_ref(
        &self,
        plan_id: i64,
        user_id: i64,
    ) -> Result<Option<String>, StoreError>;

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

/// The plan an invitation's accept joins, for a row of `binge_invitation`:
/// its own plan while that is open, or, with none, the open plan for its
/// show by ids. `NULL` when there is none.
const OPEN_PLAN: &str = "(SELECT p.plan_id FROM binge_plan_show p WHERE \
     (binge_invitation.plan_id IS NOT NULL AND p.plan_id=binge_invitation.plan_id) OR \
     (binge_invitation.plan_id IS NULL AND (p.tmdb=binge_invitation.show_tmdb OR p.imdb=binge_invitation.show_imdb)) \
     ORDER BY p.plan_id LIMIT 1)";

/// What every plan-end statement leaves alone: the plans now open.
const GONE: &str = "plan_id NOT IN (SELECT plan_id FROM binge_plan_show)";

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
            "SELECT json_object('plan_id',plan_id,'tmdb',tmdb,'imdb',imdb) AS payload \
             FROM binge_plan_show ORDER BY plan_id",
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
        let shows = json(shows)?;
        self.sharing_txn(vec![
            ("DELETE FROM binge_plan_show".into(), vec![]),
            (
                "INSERT INTO binge_plan_show(plan_id,tmdb,imdb,refreshed_at) \
                 SELECT json_extract(value,'$.plan_id'),json_extract(value,'$.tmdb'),\
                 json_extract(value,'$.imdb'),$2 FROM json_each($1) \
                 WHERE json_extract(value,'$.tmdb') IS NOT NULL OR json_extract(value,'$.imdb') IS NOT NULL \
                 ORDER BY key ON CONFLICT(plan_id) DO NOTHING"
                    .into(),
                vec![shows.into(), refreshed_at.into()],
            ),
            (format!("DELETE FROM binge_holder_ref WHERE {GONE}"), vec![]),
            (format!("DELETE FROM binge_holder_sent WHERE {GONE}"), vec![]),
            // A member recorded after the read began belongs to a plan the
            // read could not have seen yet; the next refresh decides it.
            (
                format!("DELETE FROM binge_member WHERE {GONE} AND joined_at<=$1"),
                vec![refreshed_at.into()],
            ),
            (
                format!(
                    "UPDATE binge_invitation SET state='expired' \
                     WHERE state='pending' AND plan_id IS NOT NULL AND {GONE}"
                ),
                vec![],
            ),
        ])
        .await?;
        Ok(())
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
            .sharing_txn(vec![(
                "DELETE FROM binge_member WHERE plan_id=$1 AND user_id=$2".into(),
                vec![plan_id.into(), user_id.into()],
            )])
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
                 SELECT json_extract($1,'$.id'),json_extract($1,'$.show_tmdb'),\
                 json_extract($1,'$.show_imdb'),json_extract($1,'$.show_item'),\
                 json_extract($1,'$.inviter'),json_extract($1,'$.invitee'),\
                 json_extract($1,'$.plan_id'),json_extract($1,'$.created_at'),'pending' \
                 WHERE json_extract($1,'$.inviter')<>json_extract($1,'$.invitee') \
                 AND (json_extract($1,'$.show_tmdb') IS NOT NULL OR json_extract($1,'$.show_imdb') IS NOT NULL) \
                 AND (SELECT count(*) FROM users WHERE id IN \
                      (json_extract($1,'$.inviter'),json_extract($1,'$.invitee')))=2 \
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
    ) -> Result<InvitationAnswer, StoreError> {
        // Both statements test the invitation while it is still pending, so
        // the member is recorded exactly when the accept takes effect.
        let counts = self
            .sharing_txn(vec![
                (
                    format!(
                        "INSERT INTO binge_member(plan_id,user_id,from_season,from_episode,joined_at,state) \
                         SELECT {OPEN_PLAN},invitee,$3,$4,$5,'requested' FROM binge_invitation \
                         WHERE id=$1 AND invitee=$2 AND state='pending' AND {OPEN_PLAN} IS NOT NULL \
                         ON CONFLICT(plan_id,user_id) DO NOTHING"
                    ),
                    vec![
                        id.to_owned().into(),
                        invitee.into(),
                        from.season.into(),
                        from.episode.into(),
                        at.into(),
                    ],
                ),
                (
                    format!(
                        "UPDATE binge_invitation SET plan_id={OPEN_PLAN},state='accepted' \
                         WHERE id=$1 AND invitee=$2 AND state='pending' AND {OPEN_PLAN} IS NOT NULL"
                    ),
                    vec![id.to_owned().into(), invitee.into()],
                ),
            ])
            .await?;
        answer(self, id, invitee, counts.get(1) == Some(&1)).await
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
                 WHERE state='pending' AND plan_id IS NULL AND created_at<=$1 \
                 AND NOT EXISTS (SELECT 1 FROM binge_plan_show p \
                      WHERE p.tmdb=binge_invitation.show_tmdb OR p.imdb=binge_invitation.show_imdb)"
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

    async fn binge_skip_clear(&self, user_id: i64, item_id: i64) -> Result<bool, StoreError> {
        let counts = self
            .sharing_txn(vec![(
                "DELETE FROM binge_skip WHERE user_id=$1 AND item_id=$2".into(),
                vec![user_id.into(), item_id.into()],
            )])
            .await?;
        Ok(counts.first() == Some(&1))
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

    async fn replace_holder_refs(&self, refs: &[BingeHolderRef]) -> Result<(), StoreError> {
        self.sharing_txn(vec![
            ("DELETE FROM binge_holder_ref".into(), vec![]),
            (
                "INSERT INTO binge_holder_ref(plan_id,user_id,ref) \
                 SELECT json_extract(value,'$.plan_id'),json_extract(value,'$.user_id'),\
                 json_extract(value,'$.ref') FROM json_each($1) \
                 WHERE json_extract(value,'$.plan_id') IN (SELECT plan_id FROM binge_plan_show) \
                 AND json_extract(value,'$.user_id') IN (SELECT id FROM users) \
                 ORDER BY key ON CONFLICT(plan_id,user_id) DO NOTHING"
                    .into(),
                vec![json(refs)?.into()],
            ),
        ])
        .await?;
        Ok(())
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

    async fn enqueue_plan_event(
        &self,
        user_id: i64,
        show_id: i64,
        event: &BingePlanEvent<'_>,
        at: i64,
    ) -> Result<bool, StoreError> {
        let next_seq = super::watch_signal::NEXT_SEQ_FOR_PARAMS;
        let counts = self
            .sharing_txn(vec![
                (
                    format!(
                        "INSERT INTO watched_outbox(payload,attempts,last_error,status,next_at,created_at,\
                         updated_at,claim_until,event,user_ref,show_ref,seq,plan_show,plan_ref,consent) \
                         SELECT json_patch(json_patch('{{}}',json($3)),json_object('event',$4,'kind','show',\
                         'tmdb',s.tmdb_id,'imdb',s.imdb_id,'at',$2,'seq',{next_seq},'user',u.username,\
                         'user_id',j.wire_id,'issuer',(SELECT value FROM settings WHERE key='instance.id'))),\
                         0,'','pending',$2,$2,$2,0,$4,u.id,s.id,{next_seq},1,json_extract($3,'$.plan_id'),'action' \
                         FROM items s JOIN users u ON u.id=$1 \
                         LEFT JOIN jellyfin_entity_ids j ON j.entity_kind='user' AND j.native_id=u.id AND j.retired=0 \
                         WHERE s.id=$5 AND s.kind='show' AND (s.tmdb_id IS NOT NULL OR s.imdb_id IS NOT NULL)"
                    ),
                    vec![
                        user_id.into(),
                        at.into(),
                        event.body().to_string().into(),
                        event.wire_name().to_owned().into(),
                        show_id.into(),
                    ],
                ),
                (
                    super::watch_signal::COUNTER_CATCH_UP_FOR_PARAM.to_owned(),
                    vec![user_id.into()],
                ),
            ])
            .await?;
        Ok(counts.first() == Some(&1))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn binge_sql_has_no_leader_only_values_and_no_bound_parameters() {
        for sql in super::OBJECTS
            .iter()
            .map(|(_, _, sql)| *sql)
            .chain(super::INSTALL_GUARD)
            .chain([super::SQLITE_MIGRATION])
        {
            crate::store::replicated::ReplicatedSql::new(sql).expect("replayable on every voter");
            assert!(!sql.contains('$') && !sql.contains('?'), "{sql}");
        }
    }

    #[test]
    fn the_sqlite_migration_carries_every_column_and_object() {
        for (_, _, column) in super::COLUMNS {
            assert!(super::SQLITE_MIGRATION.contains(column), "{column}");
        }
        for (name, _, object) in super::OBJECTS {
            assert!(super::SQLITE_MIGRATION.contains(object), "{object}");
            assert!(super::SHAPE_SQL.contains(&format!("'{name}'")), "{name}");
        }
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
            .enqueue_plan_event(user, show, &super::BingePlanEvent::End { plan_id: 41 }, 5)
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
