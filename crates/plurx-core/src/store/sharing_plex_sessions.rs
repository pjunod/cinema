//! Plex playback session store (Plex plan §3.3, playback design §3).
//!
//! Plex sessions reuse Cinema's `SCOPE` text and login policy predicate, but
//! carry their own switch (`plex_source_enabled`), a kind pin (the import has
//! a `sharing_plex_imports` row) and, on a cluster, the `plex_source_v1`
//! member floor. Cinema's authority, writers and SQL are untouched.
//!
//! The route's incarnation id is the recipe's `plex_session`, so a
//! `sharing_plex_sessions` row is self-identifying. Refusals abort their
//! transaction through a fixed malformed-JSON assertion, as Cinema's do.
use super::{
    sharing::{Backend, Statement, Value},
    sharing_receiver_progress::{save_progress, ProgressBeat, ProgressWrite},
    sharing_receiver_sessions::{policy_json_sql, SCOPE},
    SharingCatalogueStore,
};
use crate::{
    domain::{MediaSessionActivation, MEDIA_SESSION_PUBLICATION_BLOCKED},
    error::StoreError,
    playback_principal::PlaybackPrincipal,
    plex_source::PlexSourceMembers,
    sharing::{invalid, is_hash},
    sharing_plex_sessions::{
        PlexDelivery, PlexEndSettled, PlexProgress, PlexSessionIntent, PlexSessionOwner,
        PlexSessionPrune, PlexSessionRenewal, PlexSessionRow, PlexSessionState, PlexSessionWrite,
        PlexSessionWriteAuthority, UnsettledPlexSession, PLEX_ENDED_RETENTION_MS, PLEX_PRUNE_BATCH,
    },
    sharing_receiver_progress::ReceiverProgressOutcome,
};
use async_trait::async_trait;
use serde::Deserialize;
use uuid::Uuid;

/// Plex's own switch, normalized exactly as Cinema's `SWITCH`.
const PLEX_SWITCH: &str = "EXISTS(SELECT 1 FROM settings WHERE key='plex_source_enabled' AND CASE WHEN typeof(value)='text' AND length(CAST(value AS BLOB))<=64 THEN lower(trim(value)) IN('1','true','yes','on') ELSE 0 END)";
/// A Cinema import cannot mint or keep a Plex authority.
const PLEX_KIND: &str =
    "EXISTS(SELECT 1 FROM sharing_plex_imports pi WHERE pi.import_id=json_extract($3,'$.import_id'))";
/// Unsettled Plex transcodes per import, counted across the cluster.
const PLEX_SESSION_BUDGET: i64 = 2;
/// Unsettled Plex direct-play proxies per import, counted apart from the
/// transcodes: a direct read costs the server no transcode (playback §5.1,
/// T3b-3a).
const PLEX_DIRECT_BUDGET: i64 = 4;
/// The import's ceiling while a make-before-break successor prepares its
/// replacement beside the predecessor it names (playback §5.1, A-17288344).
const PLEX_SUCCESSOR_CEILING: i64 = 3;
/// Fixed assertion: its malformed JSON is evaluated only when the predicate
/// refuses, aborting the whole transaction.
const REFUSED: &str = "INSERT INTO sharing_plex_sessions(incarnation_id,import_id,plex_session,playing_account,connection,rating_key,part_key,delivery,state,created_at_ms,updated_at_ms) SELECT json_extract('plex_session_authority_refused','$'),'','','','','','','transcode','starting',0,0 WHERE NOT ";

fn assert_statement(predicate: &str, values: Vec<Value>) -> Statement {
    (format!("{REFUSED}({predicate})"), values)
}

pub(crate) fn plex_write_refused(error: &StoreError) -> bool {
    error.to_string().contains("malformed JSON")
}

/// Login, policy, `SCOPE`, Plex switch and kind pin. Parameters: $1 login
/// hash, $2 user, $3 scope JSON, $4 policy JSON, $5 login last-seen.
pub(super) fn plex_authority_predicate() -> String {
    format!("EXISTS(SELECT 1 FROM tokens t JOIN users u ON u.id=t.user_id WHERE t.token_hash=$1 AND u.id=$2 AND t.last_seen_at>=$5 AND {SCOPE} AND {PLEX_SWITCH} AND {PLEX_KIND} AND NOT EXISTS(SELECT key,value FROM json_each({}) EXCEPT SELECT key,value FROM json_each($4)) AND NOT EXISTS(SELECT key,value FROM json_each($4) EXCEPT SELECT key,value FROM json_each({})))", policy_json_sql(), policy_json_sql())
}

/// Exact `starting` row for the row JSON parameter `r`.
fn exact_row(r: &str) -> String {
    format!("p.import_id=json_extract({r},'$.import_id') AND p.plex_session=json_extract({r},'$.plex_session') AND p.playing_account=json_extract({r},'$.playing_account') AND p.playing_user_id IS json_extract({r},'$.playing_user_id') AND p.playing_account_uuid IS json_extract({r},'$.playing_account_uuid') AND (p.playing_user_id IS NULL OR p.playing_account_uuid IS NOT NULL) AND p.connection=json_extract({r},'$.connection') AND p.rating_key=json_extract({r},'$.rating_key') AND p.part_key=json_extract({r},'$.part_key') AND p.delivery=json_extract({r},'$.delivery') AND p.viewer_address IS json_extract({r},'$.viewer_address') AND p.player_key=json_extract({r},'$.player_key') AND p.predecessor IS json_extract({r},'$.predecessor') AND p.state='starting' AND p.end_settled IS NULL")
}

/// The import's budget (playback §5.1). Parameters: $2 user, $3 scope,
/// $6 incarnation, $9 row JSON.
///
/// Transcodes and direct-play proxies are counted apart, each against its
/// own kind's unsettled rows (a row's delivery never changes: publication
/// requires the delivery it was proposed with). A direct Start is admitted
/// while fewer than 4 other direct rows of the import are unsettled, and is
/// never a successor (successors are HLS only, §5.2). An ordinary transcode
/// Start is admitted while fewer than 2 other transcode rows are unsettled.
/// A successor names its predecessor P: P must be the same import's,
/// user's and player's live session playing as the same account (T4b: a
/// successor keeps its predecessor's), and no other unsettled row may name
/// P. It is admitted while fewer than 2 transcode rows other than P are
/// unsettled and the import's transcodes stay at or below 3 with it, so two
/// players switching at once can never reach 4.
fn plex_budget() -> String {
    let unsettled = "SELECT count(*) FROM sharing_plex_sessions p WHERE p.import_id=json_extract($3,'$.import_id') AND p.state<>'ended' AND p.incarnation_id<>$6 AND p.delivery=json_extract($9,'$.delivery')";
    format!("CASE WHEN json_extract($9,'$.delivery')='direct' THEN json_extract($9,'$.predecessor') IS NULL AND ({unsettled})<{PLEX_DIRECT_BUDGET} WHEN json_extract($9,'$.delivery')<>'transcode' THEN 0 WHEN json_extract($9,'$.predecessor') IS NULL THEN ({unsettled})<{PLEX_SESSION_BUDGET} ELSE json_extract($9,'$.predecessor')<>$6 AND EXISTS(SELECT 1 FROM sharing_plex_sessions q JOIN media_sessions s ON s.incarnation_id=q.incarnation_id WHERE q.incarnation_id=json_extract($9,'$.predecessor') AND q.import_id=json_extract($3,'$.import_id') AND q.player_key=json_extract($9,'$.player_key') AND q.playing_account=json_extract($9,'$.playing_account') AND q.playing_account_uuid IS json_extract($9,'$.playing_account_uuid') AND q.state='active' AND s.user_id=$2 AND s.state='active') AND NOT EXISTS(SELECT 1 FROM sharing_plex_sessions q WHERE q.predecessor=json_extract($9,'$.predecessor') AND q.state<>'ended' AND q.incarnation_id<>$6) AND ({unsettled} AND p.incarnation_id<>json_extract($9,'$.predecessor'))<{PLEX_SESSION_BUDGET} AND ({unsettled})<{PLEX_SUCCESSOR_CEILING} END")
}

/// Activation guard. Parameters: $1-$5 authority, $6 incarnation, $7 recipe,
/// $8 session, $9 row JSON; `floor` may use $10-$12.
/// The Plex-row half of the id-reuse check covers only rows the day-old prune
/// has not removed; ids are server-minted UUIDv4s, and a pruned row's route is
/// already gone, so a reused id cannot meet a live predecessor.
pub(super) fn plex_activation_predicate(floor: &str) -> String {
    let exact = exact_row("$9");
    format!("{} AND {} AND NOT EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$6 AND NOT (s.user_id=$2 AND s.recipe_json=$7 AND s.session_id=$8 AND s.state='active' AND s.publication_ready_at_ms=9223372036854775807 AND EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE p.incarnation_id=s.incarnation_id AND {exact}))) AND NOT EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE (p.incarnation_id=$6 OR p.plex_session=$6) AND NOT (p.incarnation_id=$6 AND {exact} AND EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$6))) AND ({}) AND ({floor})", plex_authority_predicate(), playing_link("json_extract($9,'$.playing_user_id')", "json_extract($9,'$.playing_account_uuid')"), plex_budget())
}

/// A session that plays under a user's own link (T4b) needs that link to
/// still be the account it chose: an unlink, a user delete or a re-link to
/// another Plex account refuses activation and every renewal, on any node
/// (PF-23). `admin:` rows play under the import's link and pass.
fn playing_link(user: &str, uuid: &str) -> String {
    format!("({user} IS NULL OR EXISTS(SELECT 1 FROM plex_accounts a WHERE a.user_id={user} AND a.account_uuid={uuid}))")
}

/// The live blocked route and its pointer. Parameters: $1 incarnation,
/// $3 user, $4 recipe, $5 session.
const ROUTE: &str = "EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$1 AND s.user_id=$3 AND s.recipe_json=$4 AND s.session_id=$5 AND s.state='active' AND s.publication_ready_at_ms=9223372036854775807 AND EXISTS(SELECT 1 FROM media_playback_pointers p WHERE p.user_id=$3 AND p.current_incarnation_id=s.incarnation_id))";

/// Route, request and Plex row before the Start answer is published. The
/// answer publishes the delivery the row was proposed with ($10), so a row
/// never moves between the transcode and the direct budgets.
const PLEX_UNPUBLISHED: &str = "s.publication_ready_at_ms=9223372036854775807 AND s.response_json='{}' AND r.state='starting' AND r.response_json IS NULL AND p.state='starting' AND p.delivery=$10";
/// The same three after publication of response $13 with delivery $10.
const PLEX_PUBLISHED: &str = "s.publication_ready_at_ms=0 AND s.response_json=$13 AND r.state='resolved' AND r.response_json=$13 AND p.state='active' AND p.delivery=$10";

/// Exact live owner with its request and Plex row in `state`. Parameters:
/// $2 user, $3 scope, $6 incarnation, $7 node, $8 epoch, $9 now,
/// $10 delivery, $11 recipe, $12 fingerprint, $13 response.
pub(super) fn plex_publication(state: &str) -> String {
    format!("EXISTS(SELECT 1 FROM media_sessions s JOIN media_session_requests r ON r.incarnation_id=s.incarnation_id AND r.user_id=s.user_id JOIN sharing_plex_sessions p ON p.incarnation_id=s.incarnation_id WHERE s.incarnation_id=$6 AND s.user_id=$2 AND s.recipe_json=$11 AND s.request_fingerprint=$12 AND s.owner_node_id=$7 AND s.owner_epoch=$8 AND s.state='active' AND s.lease_expires_at_ms>$9 AND r.owner_node_id=$7 AND r.request_fingerprint=$12 AND r.playback_id=s.playback_id AND p.import_id=json_extract($3,'$.import_id') AND ({state}))")
}

/// A progress beat's live session (playback §6 "T4a"): the full Plex
/// authority, the exact published owner (`plex_publication` with the
/// `active` row and Plex's delivery), the bearer session, the job lease
/// fence, the playback pointer, the played item, no removed owner, and the
/// `plex_source_v1` floor. Parameters: $1-$5 authority, $6 incarnation,
/// $7 node, $8 epoch, $9 actual clock, $10 delivery, $11 recipe,
/// $12 fingerprint, $13 response, $14 session, $15 removed-owner key,
/// $16 rating key, $17-$19 floor. The shared writer adds the beat as $20.
pub(super) fn plex_progress_current(floor: &str) -> String {
    format!("{} AND {} AND NOT EXISTS(SELECT 1 FROM settings WHERE key=$15) AND EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id JOIN sharing_plex_sessions p ON p.incarnation_id=s.incarnation_id WHERE s.incarnation_id=$6 AND s.session_id=$14 AND j.owner_node_id=$7 AND j.fence=$8 AND j.expires_at_ms=s.lease_expires_at_ms AND p.rating_key=$16 AND EXISTS(SELECT 1 FROM media_playback_pointers q WHERE q.user_id=s.user_id AND q.playback_id=s.playback_id AND q.current_incarnation_id=s.incarnation_id)) AND ({floor})", plex_authority_predicate(), plex_publication(PLEX_PUBLISHED))
}

/// The single-node stand-in for the floor's three parameters, so the
/// writer's `$1..$19` layout is the same on both backends.
const NO_FLOOR: &str = "$17=0 AND $18=0 AND $19=0";

/// The 19 values for [`plex_progress_current`] at the actual clock, and the
/// floor guard they bind. `None` when the owner or authority observation is
/// stale, or the cluster witness is unusable.
fn plex_progress_values(
    authority: &PlexSessionWriteAuthority,
    progress: &PlexProgress,
    members: Option<&PlexSourceMembers>,
) -> Result<Option<(Vec<Value>, String)>, StoreError> {
    let owner = &progress.owner;
    let actual = super::sharing::wall_clock_ms()?;
    if !owner_fresh(owner, actual) || !authority_fresh(authority, owner, actual) {
        return Ok(None);
    }
    let recipe = &authority.intent.recipe;
    let mut values = authority_values(authority)?;
    values.extend([
        owner.incarnation_id.into(),
        owner.owner_node_id.clone().into(),
        owner.owner_epoch.into(),
        actual.into(),
        progress.delivery.as_str().to_owned().into(),
        serde_json::to_string(recipe).map_err(|_| invalid())?.into(),
        recipe.request_fingerprint()?.into(),
        progress.response_json.clone().into(),
        progress.session_id.into(),
        crate::cluster::coordination::removed_job_owner_key(&owner.owner_node_id).into(),
        progress.rating_key.clone().into(),
    ]);
    let floor = if members.is_some() {
        let Some(floor) = floor(members, actual, 17, &mut values) else {
            return Ok(None);
        };
        floor
    } else {
        values.extend([Value::Integer(0), Value::Integer(0), Value::Integer(0)]);
        NO_FLOOR.to_owned()
    };
    Ok(Some((values, floor)))
}

/// Plex adjunct statements for one activation transaction: the guard runs
/// first, the binding after the route and pointer are written.
#[derive(Clone)]
pub(crate) struct PlexActivationStatements {
    pub(crate) guard: Statement,
    pub(crate) binding: Vec<Statement>,
}

/// `Ok(None)` refuses before any write. `now` is the caller's single clock
/// read for this activation.
pub(crate) fn plex_activation_statements(
    replicated: bool,
    authority: &PlexSessionWriteAuthority,
    activation: &MediaSessionActivation,
    row: &PlexSessionRow,
    members: Option<&PlexSourceMembers>,
    now: i64,
) -> Result<Option<PlexActivationStatements>, StoreError> {
    if !row.valid() {
        return Err(invalid());
    }
    if replicated != members.is_some() {
        return Ok(None);
    }
    let intent = &authority.intent;
    let recipe = &intent.recipe;
    let recipe_json = serde_json::to_string(recipe).map_err(|_| invalid())?;
    if activation.principal
        != (PlaybackPrincipal::LocalUser {
            user_id: intent.user_id,
        })
        || activation.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED
        || activation.recipe_json != recipe_json
        || activation.now_ms > now
        || now.saturating_sub(activation.now_ms) > 5000
        || now.saturating_sub(authority.observed_at_ms) > 5000
        || authority
            .login_expires_at_s
            .is_some_and(|deadline| now / 1000 >= deadline)
        || activation.media_origin_ms != 0
        || activation.incarnation_id != recipe.plex_session.to_string()
        || activation.request_fingerprint != recipe.request_fingerprint()?
        || activation.request_id.is_none()
        || !activation.fence_predecessor
    {
        return Ok(None);
    }
    let row_json = serde_json::json!({
        "import_id": recipe.reference.import_id,
        "plex_session": recipe.plex_session,
        "playing_account": row.playing_account,
        "playing_user_id": row.playing_user_id,
        "playing_account_uuid": row.playing_account_uuid,
        "connection": row.connection,
        "rating_key": row.rating_key,
        "part_key": row.part_key,
        "delivery": row.proposal.as_str(),
        "viewer_address": row.viewer_address,
        "player_key": row.player_key,
        "predecessor": row.predecessor,
    })
    .to_string();
    let mut values = authority_values(authority)?;
    values.extend([
        activation.incarnation_id.clone().into(),
        recipe_json.clone().into(),
        activation.session_id.clone().into(),
        row_json.clone().into(),
    ]);
    let Some(floor) = floor(members, now, 10, &mut values) else {
        return Ok(None);
    };
    let guard = assert_statement(&plex_activation_predicate(&floor), values);
    let binding_values: Vec<Value> = vec![
        activation.incarnation_id.clone().into(),
        row_json.into(),
        intent.user_id.into(),
        recipe_json.into(),
        activation.session_id.clone().into(),
    ];
    let mut insert_values = binding_values.clone();
    insert_values.push(activation.now_ms.into());
    Ok(Some(PlexActivationStatements {
        guard,
        binding: vec![
            (format!("INSERT INTO sharing_plex_sessions(incarnation_id,import_id,plex_session,playing_account,playing_user_id,playing_account_uuid,connection,rating_key,part_key,delivery,viewer_address,player_key,predecessor,state,end_settled,created_at_ms,updated_at_ms) SELECT $1,json_extract($2,'$.import_id'),json_extract($2,'$.plex_session'),json_extract($2,'$.playing_account'),json_extract($2,'$.playing_user_id'),json_extract($2,'$.playing_account_uuid'),json_extract($2,'$.connection'),json_extract($2,'$.rating_key'),json_extract($2,'$.part_key'),json_extract($2,'$.delivery'),json_extract($2,'$.viewer_address'),json_extract($2,'$.player_key'),json_extract($2,'$.predecessor'),'starting',NULL,$6,$6 WHERE {ROUTE} ON CONFLICT DO NOTHING"), insert_values),
            assert_statement(
                &format!("EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE p.incarnation_id=$1 AND {}) AND {ROUTE}", exact_row("$2")),
                binding_values,
            ),
        ],
    }))
}

/// The `plex_source_v1` floor guard at `first..first+2`, or `1` on a
/// single-node store. `None` when the witness is stale or unusable.
fn floor(
    members: Option<&PlexSourceMembers>,
    now: i64,
    first: usize,
    values: &mut Vec<Value>,
) -> Option<String> {
    let Some(members) = members else {
        return Some("1".into());
    };
    let (guard, roster, cutoff, observed) =
        members.write_guard(now, first, first + 1, first + 2).ok()?;
    values.extend([roster.into(), cutoff.into(), observed.into()]);
    Some(guard)
}

fn authority_values(authority: &PlexSessionWriteAuthority) -> Result<Vec<Value>, StoreError> {
    let intent = &authority.intent;
    Ok(vec![
        intent.login_hash.clone().into(),
        intent.user_id.into(),
        serde_json::to_string(&intent.scope)
            .map_err(|_| invalid())?
            .into(),
        authority.policy_json.clone().into(),
        authority.last_seen.into(),
    ])
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// The owner's clock read is recent and not ahead of the actual clock.
fn owner_fresh(owner: &PlexSessionOwner, actual: i64) -> bool {
    bounded(&owner.owner_node_id, 256)
        && owner.owner_epoch > 0
        && owner.now_ms > 0
        && owner.now_ms <= actual
        && actual.saturating_sub(owner.now_ms) <= 5000
}

/// The authority is a fresh observation for this owner's session.
fn authority_fresh(
    authority: &PlexSessionWriteAuthority,
    owner: &PlexSessionOwner,
    actual: i64,
) -> bool {
    owner.incarnation_id == authority.intent.recipe.plex_session
        && authority.observed_at_ms <= actual
        && actual.saturating_sub(authority.observed_at_ms) <= 5000
        && !authority
            .login_expires_at_s
            .is_some_and(|deadline| actual / 1000 >= deadline)
}

async fn guarded<T: Backend>(
    store: &T,
    statements: Vec<Statement>,
    accept: impl Fn(&[usize]) -> bool,
) -> Result<PlexSessionWrite, StoreError> {
    match store.sharing_txn(statements).await {
        Ok(counts) if accept(&counts) => Ok(PlexSessionWrite::Written),
        Ok(_) => Err(invalid()),
        Err(error) if plex_write_refused(&error) => Ok(PlexSessionWrite::Refused),
        Err(error) => Err(error),
    }
}

#[async_trait]
pub trait PlexSessionStore: Send + Sync {
    /// Same validation and login/policy/scope read as Cinema's, under the
    /// Plex switch and kind pin. `None` when not currently authorized.
    async fn prepare_plex_session_authority(
        &self,
        intent: PlexSessionIntent,
    ) -> Result<Option<PlexSessionWriteAuthority>, StoreError>;
    /// `starting → active` with the delivery Plex chose, and the Start
    /// answer published (route ready, request resolved), in one transaction
    /// under the full authority and the exact live owner. Exact replay is
    /// `Written` and read-only; another delivery or response refuses.
    async fn activate_plex_session(
        &self,
        authority: &PlexSessionWriteAuthority,
        owner: &PlexSessionOwner,
        delivery: PlexDelivery,
        response_json: &str,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError>;
    /// Extend an `active` session's lease and job lease under the full
    /// authority and exact owner/epoch. A refusal ends the session.
    async fn renew_plex_session(
        &self,
        authority: &PlexSessionWriteAuthority,
        renewal: &PlexSessionRenewal,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError>;
    /// Cleanup: end the exact owner's route (request, lease, pointer, pins,
    /// grants) and move the Plex row to `ending`, which still owes a Plex
    /// stop. Needs no login authority. Idempotent.
    async fn retire_plex_session(
        &self,
        owner: &PlexSessionOwner,
        terminal_reason: &str,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError>;
    /// `ending → ended`, or `starting|active → ended` once no live route
    /// remains. Replaying the same settlement is `Written`.
    async fn settle_plex_session(
        &self,
        incarnation_id: Uuid,
        settled: PlexEndSettled,
        now_ms: i64,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError>;
    /// One progress beat into Cinema's per-viewer `sharing_watch`, ordered
    /// exactly as Cinema's receiver progress (the same writer), under the
    /// full Plex authority, the exact published owner and the floor.
    /// `Refused` once the session ended, its owner changed or the authority
    /// is gone.
    async fn save_plex_progress(
        &self,
        authority: &PlexSessionWriteAuthority,
        progress: &PlexProgress,
        members: Option<&PlexSourceMembers>,
    ) -> Result<ReceiverProgressOutcome, StoreError>;
    /// Plex rows not yet `ended`, oldest first, with their route owner.
    async fn unsettled_plex_sessions(
        &self,
        limit: usize,
    ) -> Result<Vec<UnsettledPlexSession>, StoreError>;
    /// Whether this node's own replica holds any Plex row not yet `ended`,
    /// read without consensus. A hint that tells the End sweep whether its
    /// consistent [`Self::unsettled_plex_sessions`] read is owed at all; it
    /// never decides what is swept. Independent of the Plex switch: rows
    /// left when the switch turns off still owe their End.
    async fn local_unsettled_plex_hint(&self) -> Result<bool, StoreError>;
    /// The unsettled Plex rows of one viewer's player (`user_id`'s routes
    /// whose row carries `player_key`), oldest first: what a fresh Start
    /// from that player supersedes.
    async fn player_plex_sessions(
        &self,
        user_id: i64,
        player_key: &str,
    ) -> Result<Vec<UnsettledPlexSession>, StoreError>;
    /// Delete up to [`PLEX_PRUNE_BATCH`] settled rows, oldest first, whose
    /// last write is more than [`PLEX_ENDED_RETENTION_MS`] before `now_ms`
    /// and whose route row is gone. The cutoff is bound here, from the
    /// proposer's clock, so every replica deletes the same rows. Guarded
    /// like a settlement: the clock read is fresh, and a cluster holds the
    /// `plex_source_v1` floor (before it the table may not exist).
    async fn prune_ended_plex_sessions(
        &self,
        now_ms: i64,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionPrune, StoreError>;
    /// Whether this node's own replica holds a row
    /// [`Self::prune_ended_plex_sessions`] would delete for `cutoff_ms`
    /// (`now_ms - PLEX_ENDED_RETENTION_MS`), read without consensus, so an
    /// idle cluster proposes nothing. A hint only; the prune decides.
    async fn local_prunable_plex_hint(&self, cutoff_ms: i64) -> Result<bool, StoreError>;
}

#[async_trait]
impl<T: Backend> PlexSessionStore for T {
    async fn prepare_plex_session_authority(
        &self,
        intent: PlexSessionIntent,
    ) -> Result<Option<PlexSessionWriteAuthority>, StoreError> {
        let now = super::sharing::wall_clock_ms()?;
        let reference = &intent.recipe.reference;
        if intent.user_id <= 0
            || !is_hash(&intent.login_hash)
            || intent.recipe.parent_login_hash != intent.login_hash
            || intent.recipe.version != 1
            || intent.recipe.plex_session.get_version_num() != 4
            || intent.scope.import_id != reference.import_id
            || intent.scope.source_server_id != reference.server_id
            || intent.scope.catalogue_epoch != reference.catalogue_epoch
            || intent.scope.lifecycle_generation != intent.recipe.lifecycle_generation
            || intent.scope.libraries.as_slice() != [reference.library_id.clone()]
            || !(2..=24 * 1024).contains(&intent.recipe.request_json.len())
        {
            return Err(invalid());
        }
        let request: serde_json::Value =
            serde_json::from_str(&intent.recipe.request_json).map_err(|_| invalid())?;
        if !request.is_object()
            || serde_json::to_string(&request).map_err(|_| invalid())? != intent.recipe.request_json
        {
            return Err(invalid());
        }
        if !self
            .receiver_catalogue_authorized(
                &intent.login_hash,
                intent.user_id,
                std::slice::from_ref(&intent.scope),
                now / 1000,
            )
            .await?
        {
            return Ok(None);
        }
        let scope = serde_json::to_string(&intent.scope).map_err(|_| invalid())?;
        let sql = format!("SELECT json_object('last_seen',t.last_seen_at,'policy',{}) AS payload FROM tokens t JOIN users u ON u.id=t.user_id WHERE t.token_hash=$1 AND u.id=$2 AND {SCOPE} AND {PLEX_SWITCH} AND {PLEX_KIND} AND NOT EXISTS(SELECT 1 FROM settings WHERE key IN ('{}','{}','{}') AND (typeof(value)!='text' OR length(CAST(value AS BLOB))>64))", policy_json_sql(), super::keys::AUTH_TOKEN_EXPIRY_ENABLED, super::keys::AUTH_TOKEN_IDLE_DAYS, super::keys::AUTH_TOKEN_EXPIRY_SINCE);
        let rows = self
            .sharing_read(
                &sql,
                vec![
                    intent.login_hash.clone().into(),
                    intent.user_id.into(),
                    scope.into(),
                ],
            )
            .await?;
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Policy {
            enabled: Option<String>,
            days: Option<String>,
            since: Option<String>,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Row {
            last_seen: i64,
            policy: Policy,
        }
        let [row] = rows.as_slice() else {
            return if rows.is_empty() {
                Ok(None)
            } else {
                Err(invalid())
            };
        };
        let value: serde_json::Value = serde_json::from_str(row).map_err(|_| invalid())?;
        let policy_json = serde_json::to_string(value.get("policy").ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let row: Row = serde_json::from_value(value).map_err(|_| invalid())?;
        let login_expires_at_s = crate::auth::TokenIdlePolicy::from_settings(
            row.policy.enabled.as_deref(),
            row.policy.days.as_deref(),
            row.policy.since.as_deref(),
        )
        .map(|p| p.expires_at(row.last_seen));
        if login_expires_at_s.is_some_and(|deadline| now / 1000 >= deadline) {
            return Ok(None);
        }
        Ok(Some(PlexSessionWriteAuthority {
            intent,
            policy_json,
            last_seen: row.last_seen,
            login_expires_at_s,
            observed_at_ms: now,
        }))
    }

    async fn activate_plex_session(
        &self,
        authority: &PlexSessionWriteAuthority,
        owner: &PlexSessionOwner,
        delivery: PlexDelivery,
        response_json: &str,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError> {
        if !(2..=64 * 1024).contains(&response_json.len()) {
            return Err(invalid());
        }
        let response: serde_json::Value =
            serde_json::from_str(response_json).map_err(|_| invalid())?;
        if !response.is_object()
            || serde_json::to_string(&response).map_err(|_| invalid())? != response_json
        {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexSessionWrite::Unsupported);
        }
        let actual = super::sharing::wall_clock_ms()?;
        if !owner_fresh(owner, actual) || !authority_fresh(authority, owner, actual) {
            return Ok(PlexSessionWrite::Refused);
        }
        let recipe = serde_json::to_string(&authority.intent.recipe).map_err(|_| invalid())?;
        let mut values = authority_values(authority)?;
        values.extend([
            owner.incarnation_id.into(),
            owner.owner_node_id.clone().into(),
            owner.owner_epoch.into(),
            owner.now_ms.into(),
            delivery.as_str().to_owned().into(),
            recipe.into(),
            authority.intent.recipe.request_fingerprint()?.into(),
            response_json.to_owned().into(),
        ]);
        let Some(floor) = floor(members, actual, 14, &mut values) else {
            return Ok(PlexSessionWrite::Unsupported);
        };
        let pre = format!(
            "{} AND {} AND ({floor})",
            plex_authority_predicate(),
            plex_publication(&format!("({PLEX_UNPUBLISHED}) OR ({PLEX_PUBLISHED})"))
        );
        let post = plex_publication(PLEX_PUBLISHED);
        let delivery = delivery.as_str().to_owned();
        let response = || -> Value { response_json.to_owned().into() };
        let statements = vec![
            assert_statement(&pre, values.clone()),
            ("UPDATE media_sessions SET publication_ready_at_ms=0,response_json=$1,updated_at_ms=$2 WHERE incarnation_id=$3 AND owner_node_id=$4 AND owner_epoch=$5 AND state='active' AND publication_ready_at_ms=9223372036854775807".into(), vec![response(), owner.now_ms.into(), owner.incarnation_id.into(), owner.owner_node_id.clone().into(), owner.owner_epoch.into()]),
            ("UPDATE media_session_requests SET state='resolved',response_json=$1,updated_at_ms=$2 WHERE incarnation_id=$3 AND user_id=$4 AND owner_node_id=$5 AND state='starting'".into(), vec![response(), owner.now_ms.into(), owner.incarnation_id.into(), authority.intent.user_id.into(), owner.owner_node_id.clone().into()]),
            ("UPDATE sharing_plex_sessions SET state='active',delivery=$1,updated_at_ms=$2 WHERE incarnation_id=$3 AND state='starting'".into(), vec![delivery.into(), owner.now_ms.into(), owner.incarnation_id.into()]),
            assert_statement(&format!("{} AND {post}", plex_authority_predicate()), values[..13].to_vec()),
        ];
        guarded(self, statements, |counts| {
            matches!(counts, [0, 1, 1, 1, 0] | [0, 0, 0, 0, 0])
        })
        .await
    }

    async fn renew_plex_session(
        &self,
        authority: &PlexSessionWriteAuthority,
        renewal: &PlexSessionRenewal,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError> {
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexSessionWrite::Unsupported);
        }
        let owner = &renewal.owner;
        let actual = super::sharing::wall_clock_ms()?;
        if !owner_fresh(owner, actual)
            || !authority_fresh(authority, owner, actual)
            || renewal.lease_expires_at_ms <= actual
            || renewal.lease_expires_at_ms > actual.saturating_add(30_000)
        {
            return Ok(PlexSessionWrite::Refused);
        }
        let recipe = serde_json::to_string(&authority.intent.recipe).map_err(|_| invalid())?;
        let mut values = authority_values(authority)?;
        values.extend([
            owner.incarnation_id.into(),
            owner.owner_node_id.clone().into(),
            owner.owner_epoch.into(),
            owner.now_ms.into(),
            renewal.lease_expires_at_ms.into(),
            recipe.into(),
            crate::cluster::coordination::removed_job_owner_key(&owner.owner_node_id).into(),
        ]);
        let Some(floor) = floor(members, actual, 13, &mut values) else {
            return Ok(PlexSessionWrite::Unsupported);
        };
        // The lease never moves backwards; the job lease is the exact fence.
        let pre = format!("{} AND EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id WHERE s.incarnation_id=$6 AND s.user_id=$2 AND s.recipe_json=$11 AND s.owner_node_id=$7 AND s.owner_epoch=$8 AND s.state='active' AND s.lease_expires_at_ms>$9 AND s.lease_expires_at_ms<=$10 AND j.owner_node_id=$7 AND j.fence=$8 AND j.expires_at_ms=s.lease_expires_at_ms AND j.revision<9223372036854775807) AND EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE p.incarnation_id=$6 AND p.import_id=json_extract($3,'$.import_id') AND p.state='active' AND {}) AND NOT EXISTS(SELECT 1 FROM settings WHERE key=$12) AND $10>$9 AND ({floor})", plex_authority_predicate(), playing_link("p.playing_user_id", "p.playing_account_uuid"));
        let lease = renewal.lease_expires_at_ms;
        let exact = || -> Vec<Value> {
            vec![
                lease.into(),
                owner.now_ms.into(),
                owner.incarnation_id.into(),
                owner.owner_node_id.clone().into(),
                owner.owner_epoch.into(),
            ]
        };
        let statements = vec![
            assert_statement(&pre, values),
            ("UPDATE media_session_requests SET claim_expires_at_ms=$1,updated_at_ms=$2 WHERE incarnation_id=$3 AND owner_node_id=$4 AND state='starting' AND claim_expires_at_ms<$1".into(), vec![lease.into(), owner.now_ms.into(), owner.incarnation_id.into(), owner.owner_node_id.clone().into()]),
            ("UPDATE job_leases SET expires_at_ms=$1,revision=revision+1,updated_at_ms=$2 WHERE resource='session:'||$3 AND owner_node_id=$4 AND fence=$5".into(), exact()),
            ("UPDATE media_sessions SET lease_expires_at_ms=$1,updated_at_ms=$2 WHERE incarnation_id=$3 AND owner_node_id=$4 AND owner_epoch=$5 AND state='active'".into(), exact()),
            assert_statement("EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id WHERE s.incarnation_id=$1 AND s.owner_node_id=$2 AND s.owner_epoch=$3 AND s.lease_expires_at_ms=$4 AND j.owner_node_id=$2 AND j.fence=$3 AND j.expires_at_ms=$4)", vec![owner.incarnation_id.into(), owner.owner_node_id.clone().into(), owner.owner_epoch.into(), lease.into()]),
        ];
        guarded(self, statements, |counts| {
            matches!(counts, [0, 0 | 1, 1, 1, 0])
        })
        .await
    }

    async fn retire_plex_session(
        &self,
        owner: &PlexSessionOwner,
        terminal_reason: &str,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError> {
        if !crate::domain::valid_media_session_terminal_reason(terminal_reason) {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexSessionWrite::Unsupported);
        }
        let actual = super::sharing::wall_clock_ms()?;
        if !owner_fresh(owner, actual) {
            return Ok(PlexSessionWrite::Refused);
        }
        let identity = || -> Vec<Value> {
            vec![
                owner.incarnation_id.into(),
                owner.owner_node_id.clone().into(),
                owner.owner_epoch.into(),
            ]
        };
        let mut values = identity();
        let Some(floor) = floor(members, actual, 4, &mut values) else {
            return Ok(PlexSessionWrite::Unsupported);
        };
        let now = owner.now_ms;
        let inc = || -> Value { owner.incarnation_id.into() };
        let pre = format!("EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$1 AND s.owner_node_id=$2 AND s.owner_epoch=$3 AND json_valid(s.recipe_json) AND json_extract(s.recipe_json,'$.kind')='plex_source' AND json_extract(s.recipe_json,'$.plex_session')=$1) AND EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE p.incarnation_id=$1) AND ({floor})");
        let statements = vec![
            assert_statement(&pre, values),
            ("UPDATE media_sessions SET state='ended',terminal_reason=$1,lease_expires_at_ms=CASE WHEN lease_expires_at_ms<$2 THEN lease_expires_at_ms ELSE $2 END,publication_ready_at_ms=9223372036854775807,updated_at_ms=$2 WHERE incarnation_id=$3 AND owner_node_id=$4 AND owner_epoch=$5 AND state<>'ended'".into(), vec![terminal_reason.to_owned().into(), now.into(), inc(), owner.owner_node_id.clone().into(), owner.owner_epoch.into()]),
            ("UPDATE media_session_requests SET state='failed',claim_expires_at_ms=CASE WHEN claim_expires_at_ms<$1 THEN claim_expires_at_ms ELSE $1 END,updated_at_ms=$1 WHERE incarnation_id=$2 AND owner_node_id=$3 AND state='starting'".into(), vec![now.into(), inc(), owner.owner_node_id.clone().into()]),
            ("DELETE FROM job_leases WHERE resource='session:'||$1 AND owner_node_id=$2 AND fence=$3".into(), identity()),
            ("DELETE FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$1 AND consumer_epoch=$2".into(), vec![inc(), owner.owner_epoch.into()]),
            ("DELETE FROM media_playback_pointers WHERE current_incarnation_id=$1".into(), vec![inc()]),
            ("UPDATE sharing_delivery_grants SET state='revoked' WHERE incarnation_id=$1 AND state='active'".into(), vec![inc()]),
            ("UPDATE sharing_plex_sessions SET state='ending',updated_at_ms=$1 WHERE incarnation_id=$2 AND state IN('starting','active')".into(), vec![now.into(), inc()]),
            assert_statement("EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$1 AND s.owner_node_id=$2 AND s.owner_epoch=$3 AND s.state='ended') AND EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE p.incarnation_id=$1 AND p.state IN('ending','ended')) AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$1 AND owner_node_id=$2 AND fence=$3) AND NOT EXISTS(SELECT 1 FROM media_playback_pointers WHERE current_incarnation_id=$1)", identity()),
        ];
        guarded(self, statements, |counts| {
            counts.len() == 9 && counts[0] == 0 && counts[8] == 0
        })
        .await
    }

    async fn settle_plex_session(
        &self,
        incarnation_id: Uuid,
        settled: PlexEndSettled,
        now_ms: i64,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionWrite, StoreError> {
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexSessionWrite::Unsupported);
        }
        let actual = super::sharing::wall_clock_ms()?;
        if now_ms <= 0 || now_ms > actual || actual.saturating_sub(now_ms) > 5000 {
            return Ok(PlexSessionWrite::Refused);
        }
        let settled = settled.as_str().to_owned();
        let mut values: Vec<Value> =
            vec![incarnation_id.into(), settled.clone().into(), now_ms.into()];
        let Some(floor) = floor(members, actual, 4, &mut values) else {
            return Ok(PlexSessionWrite::Unsupported);
        };
        // A row still `starting` or `active` settles only once its route is
        // no longer live: ended, expired or gone.
        let settleable = |alias: &str, now: &str| {
            format!("{alias}.state='ending' OR ({alias}.state IN('starting','active') AND NOT EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id={alias}.incarnation_id AND s.state='active' AND s.lease_expires_at_ms>{now}))")
        };
        let pre = format!(
            "EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE p.incarnation_id=$1 AND (({}) OR (p.state='ended' AND p.end_settled=$2))) AND ({floor})",
            settleable("p", "$3")
        );
        let statements = vec![
            assert_statement(&pre, values),
            (
                format!(
                    "UPDATE sharing_plex_sessions SET state='ended',end_settled=$1,updated_at_ms=$2 WHERE incarnation_id=$3 AND ({})",
                    settleable("sharing_plex_sessions", "$2")
                ),
                vec![settled.clone().into(), now_ms.into(), incarnation_id.into()],
            ),
            assert_statement(
                "EXISTS(SELECT 1 FROM sharing_plex_sessions WHERE incarnation_id=$1 AND state='ended' AND end_settled=$2)",
                vec![incarnation_id.into(), settled.into()],
            ),
        ];
        guarded(self, statements, |counts| matches!(counts, [0, 0 | 1, 0])).await
    }

    async fn save_plex_progress(
        &self,
        authority: &PlexSessionWriteAuthority,
        progress: &PlexProgress,
        members: Option<&PlexSourceMembers>,
    ) -> Result<ReceiverProgressOutcome, StoreError> {
        if progress.session_id.is_nil()
            || !(2..=64 * 1024).contains(&progress.response_json.len())
            || progress.rating_key.is_empty()
            || progress.rating_key.len() > 32
            || !progress.rating_key.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(ReceiverProgressOutcome::Refused);
        }
        let Some((_, floor)) = plex_progress_values(authority, progress, members)? else {
            return Ok(ReceiverProgressOutcome::Refused);
        };
        save_progress(
            self,
            &ProgressWrite {
                beat: ProgressBeat {
                    sequence: progress.sequence,
                    position_ms: progress.position_ms,
                    duration_ms: progress.duration_ms,
                    watched: progress.watched,
                },
                library_id: &authority.intent.recipe.reference.library_id,
                current: plex_progress_current(&floor),
                assert: |predicate| assert_statement(&predicate, vec![]).0,
                refused: plex_write_refused,
            },
            // A re-captured witness must bind the same guard text.
            || {
                Ok(plex_progress_values(authority, progress, members)?
                    .filter(|(_, again)| *again == floor)
                    .map(|(values, _)| values))
            },
        )
        .await
    }

    async fn unsettled_plex_sessions(
        &self,
        limit: usize,
    ) -> Result<Vec<UnsettledPlexSession>, StoreError> {
        if !(1..=256).contains(&limit) {
            return Err(invalid());
        }
        let rows = self
            .sharing_read(
                &format!("{UNSETTLED_ROWS} WHERE p.state<>'ended' ORDER BY p.created_at_ms,p.incarnation_id LIMIT $1"),
                vec![i64::try_from(limit).map_err(|_| invalid())?.into()],
            )
            .await?;
        unsettled_rows(&rows)
    }

    async fn local_unsettled_plex_hint(&self) -> Result<bool, StoreError> {
        let rows = self
            .sharing_local_read(
                "SELECT json_quote(EXISTS(SELECT 1 FROM sharing_plex_sessions WHERE state<>'ended')) AS payload",
                vec![],
            )
            .await?;
        match rows.first().map(String::as_str) {
            Some("0") => Ok(false),
            Some("1") => Ok(true),
            _ => Err(invalid()),
        }
    }

    async fn player_plex_sessions(
        &self,
        user_id: i64,
        player_key: &str,
    ) -> Result<Vec<UnsettledPlexSession>, StoreError> {
        if user_id <= 0
            || player_key.len() != 64
            || !player_key
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(invalid());
        }
        // One player holds at most the import budget's few rows; the bound
        // only keeps a corrupt store from answering without limit.
        let rows = self
            .sharing_read(
                &format!("{UNSETTLED_ROWS} WHERE p.state<>'ended' AND p.player_key=$1 AND s.user_id=$2 ORDER BY p.created_at_ms,p.incarnation_id LIMIT 16"),
                vec![player_key.to_owned().into(), user_id.into()],
            )
            .await?;
        unsettled_rows(&rows)
    }
    async fn prune_ended_plex_sessions(
        &self,
        now_ms: i64,
        members: Option<&PlexSourceMembers>,
    ) -> Result<PlexSessionPrune, StoreError> {
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexSessionPrune::Unsupported);
        }
        let actual = super::sharing::wall_clock_ms()?;
        if now_ms <= 0 || now_ms > actual || actual.saturating_sub(now_ms) > 5000 {
            return Ok(PlexSessionPrune::Refused);
        }
        let mut values = Vec::new();
        let Some(floor) = floor(members, actual, 1, &mut values) else {
            return Ok(PlexSessionPrune::Unsupported);
        };
        let statements = vec![
            assert_statement(&floor, values),
            (
                prune_sql(),
                vec![
                    now_ms.saturating_sub(PLEX_ENDED_RETENTION_MS).into(),
                    i64::try_from(PLEX_PRUNE_BATCH)
                        .map_err(|_| invalid())?
                        .into(),
                ],
            ),
        ];
        match self.sharing_txn(statements).await {
            Ok(counts) => match counts[..] {
                [0, pruned] if pruned <= PLEX_PRUNE_BATCH => Ok(PlexSessionPrune::Pruned(pruned)),
                _ => Err(invalid()),
            },
            Err(error) if plex_write_refused(&error) => Ok(PlexSessionPrune::Refused),
            Err(error) => Err(error),
        }
    }

    async fn local_prunable_plex_hint(&self, cutoff_ms: i64) -> Result<bool, StoreError> {
        let rows = self
            .sharing_local_read(&prunable_hint_sql(), vec![cutoff_ms.into()])
            .await?;
        match rows.first().map(String::as_str) {
            Some("0") => Ok(false),
            Some("1") => Ok(true),
            _ => Err(invalid()),
        }
    }
}

/// A settled row past the cutoff `$1` whose route row is gone: nothing
/// reads it any more. The route keeps it while `media_sessions` does.
const PRUNABLE: &str = "p.state='ended' AND p.updated_at_ms<$1 AND NOT EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=p.incarnation_id)";

/// `$1` the cutoff, `$2` the batch bound.
fn prune_sql() -> String {
    format!("DELETE FROM sharing_plex_sessions WHERE incarnation_id IN (SELECT p.incarnation_id FROM sharing_plex_sessions p WHERE {PRUNABLE} ORDER BY p.updated_at_ms,p.incarnation_id LIMIT $2)")
}

/// `$1` the cutoff.
fn prunable_hint_sql() -> String {
    format!("SELECT json_quote(EXISTS(SELECT 1 FROM sharing_plex_sessions p WHERE {PRUNABLE})) AS payload")
}

/// Unsettled rows with their route owner; callers add the filter.
const UNSETTLED_ROWS: &str = "SELECT json_object('incarnation_id',p.incarnation_id,'import_id',p.import_id,'plex_session',p.plex_session,'playing_account',p.playing_account,'playing_user_id',p.playing_user_id,'playing_account_uuid',p.playing_account_uuid,'connection',p.connection,'rating_key',p.rating_key,'part_key',p.part_key,'delivery',p.delivery,'viewer_address',p.viewer_address,'player_key',p.player_key,'predecessor',p.predecessor,'state',p.state,'created_at_ms',p.created_at_ms,'updated_at_ms',p.updated_at_ms,'owner_node_id',s.owner_node_id,'owner_epoch',s.owner_epoch,'lease_expires_at_ms',s.lease_expires_at_ms) AS payload FROM sharing_plex_sessions p LEFT JOIN media_sessions s ON s.incarnation_id=p.incarnation_id";

fn unsettled_rows(rows: &[String]) -> Result<Vec<UnsettledPlexSession>, StoreError> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Row {
        incarnation_id: Uuid,
        import_id: Uuid,
        plex_session: Uuid,
        playing_account: String,
        playing_user_id: Option<i64>,
        playing_account_uuid: Option<String>,
        connection: String,
        rating_key: String,
        part_key: String,
        delivery: String,
        viewer_address: Option<String>,
        player_key: Option<String>,
        predecessor: Option<Uuid>,
        state: String,
        created_at_ms: i64,
        updated_at_ms: i64,
        owner_node_id: Option<String>,
        owner_epoch: Option<i64>,
        lease_expires_at_ms: Option<i64>,
    }
    rows.iter()
        .map(|row| {
            let row: Row = serde_json::from_str(row).map_err(|_| invalid())?;
            Ok(UnsettledPlexSession {
                incarnation_id: row.incarnation_id,
                import_id: row.import_id,
                plex_session: row.plex_session,
                playing_account: row.playing_account,
                playing_user_id: row.playing_user_id,
                playing_account_uuid: row.playing_account_uuid,
                connection: row.connection,
                rating_key: row.rating_key,
                part_key: row.part_key,
                delivery: PlexDelivery::parse(&row.delivery).ok_or_else(invalid)?,
                viewer_address: row.viewer_address,
                player_key: row.player_key,
                predecessor: row.predecessor,
                state: PlexSessionState::parse(&row.state).ok_or_else(invalid)?,
                created_at_ms: row.created_at_ms,
                updated_at_ms: row.updated_at_ms,
                owner_node_id: row.owner_node_id,
                owner_epoch: row.owner_epoch,
                lease_expires_at_ms: row.lease_expires_at_ms,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::MediaSessionRequestClaim,
        sharing::SourceId,
        sharing_catalogue::SharedReference,
        sharing_catalogue_details::FileRevision,
        sharing_plex_sessions::{PlexProducerKind, PlexSourceRecipe},
        store::{
            sharing_catalogue::ReceiverCatalogueScope, MediaSessionStore, SqliteStore, UserStore,
        },
    };

    struct Fixture {
        store: SqliteStore,
        user_id: i64,
        hash: String,
        scope: ReceiverCatalogueScope,
    }

    async fn fixture() -> Fixture {
        let store = SqliteStore::open_in_memory().expect("memory");
        let user = store
            .create_user("plex-viewer", "fixture-hash", false)
            .await
            .expect("user");
        let hash = "c".repeat(64);
        store
            .create_token(&hash, user.id, None)
            .await
            .expect("login");
        let scope = ReceiverCatalogueScope {
            import_id: Uuid::new_v4(),
            source_server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            lifecycle_generation: 1,
            assignment_generation: 1,
            endpoint_generation: 1,
            claim_id: Uuid::new_v4(),
            remote_grant_id: Uuid::new_v4(),
            libraries: vec![SourceId::parse("1").expect("library")],
        };
        store.sharing_txn(vec![
            ("INSERT INTO settings(key,value) VALUES('plex_source_enabled','true')".into(), vec![]),
            ("INSERT INTO sharing_viewers(user_id,viewer_id) VALUES($1,$2)".into(), vec![user.id.into(), Uuid::new_v4().into()]),
            ("INSERT INTO sharing_imports(id,source_server_id,catalogue_epoch,source_name,claim_id,remote_grant_id,credential_envelope,endpoints_json,assignment_generation,lifecycle_generation,endpoint_generation,state,created_at_ms,updated_at_ms) VALUES($1,$2,$3,'Plex',$4,$5,'fixture never opened','[]',1,1,1,'active',1000,1000)".into(), vec![scope.import_id.into(), scope.source_server_id.into(), scope.catalogue_epoch.into(), scope.claim_id.into(), scope.remote_grant_id.into()]),
            ("INSERT INTO sharing_plex_imports(import_id,client_identifier,library_identity,owner_kind,connections_json,token_envelope,linked_user_id,updated_at_ms) VALUES($1,'client','1','owned','[]','fixture never opened',$2,1000)".into(), vec![scope.import_id.into(), user.id.into()]),
            ("INSERT INTO sharing_assignments VALUES($1,'1',$2,1)".into(), vec![scope.import_id.into(), user.id.into()]),
        ]).await.expect("Plex import fixture");
        Fixture {
            store,
            user_id: user.id,
            hash,
            scope,
        }
    }

    fn intent(f: &Fixture) -> PlexSessionIntent {
        PlexSessionIntent {
            scope: f.scope.clone(),
            user_id: f.user_id,
            login_hash: f.hash.clone(),
            recipe: PlexSourceRecipe {
                kind: PlexProducerKind::PlexSource,
                version: 1,
                reference: SharedReference {
                    import_id: f.scope.import_id,
                    server_id: f.scope.source_server_id,
                    catalogue_epoch: f.scope.catalogue_epoch,
                    library_id: f.scope.libraries[0].clone(),
                    item_id: SourceId::parse("42").expect("item"),
                },
                lifecycle_generation: 1,
                file_id: SourceId::parse("7").expect("file"),
                file_revision: FileRevision::parse(&"a".repeat(64)).expect("revision"),
                plex_session: Uuid::new_v4(),
                parent_login_hash: f.hash.clone(),
                request_json: "{\"caps_v2\":{}}".into(),
            },
        }
    }

    fn row() -> PlexSessionRow {
        PlexSessionRow {
            playing_account: "admin:1".into(),
            playing_user_id: None,
            playing_account_uuid: None,
            connection: "https://10-0-0-2.example.plex.direct:32400".into(),
            rating_key: "42".into(),
            part_key: "/library/parts/7/1/file.mkv".into(),
            proposal: PlexDelivery::Transcode,
            viewer_address: Some("203.0.113.9".into()),
            player_key: "b".repeat(64),
            predecessor: None,
        }
    }

    /// A claimed, owned request and the activation for it.
    async fn activation(
        f: &Fixture,
        authority: &PlexSessionWriteAuthority,
        playback: &str,
    ) -> MediaSessionActivation {
        let recipe = &authority.intent.recipe;
        let now = super::super::sharing::wall_clock_ms().expect("clock");
        let activation = MediaSessionActivation {
            incarnation_id: recipe.plex_session.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: PlaybackPrincipal::LocalUser { user_id: f.user_id },
            playback_id: playback.into(),
            recovery_epoch: Uuid::new_v4().to_string(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(format!("request-{playback}")),
            request_fingerprint: recipe.request_fingerprint().expect("fingerprint"),
            owner_node_id: "node-a".into(),
            recipe_json: serde_json::to_string(recipe).expect("recipe"),
            response_json: "{}".into(),
            publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 30_000,
            expected_desired_revision: None,
        };
        let request = activation.request_id.clone().expect("request");
        assert!(matches!(
            f.store
                .claim_media_session_request(
                    &activation.principal,
                    &request,
                    &activation.request_fingerprint,
                    &activation.playback_id,
                    &activation.incarnation_id,
                    now,
                    now + 30_000
                )
                .await
                .expect("claim"),
            MediaSessionRequestClaim::Acquired { .. }
        ));
        assert!(f
            .store
            .assign_media_session_request_owner(
                &activation.principal,
                &request,
                &activation.incarnation_id,
                "node-a",
                now
            )
            .await
            .expect("owner"));
        activation
    }

    async fn census(store: &SqliteStore) -> String {
        store.sharing_read("SELECT json_array((SELECT count(*) FROM media_sessions),(SELECT count(*) FROM media_playback_pointers),(SELECT count(*) FROM job_leases),(SELECT count(*) FROM sharing_plex_sessions)) AS payload", vec![]).await.expect("census").remove(0)
    }

    fn owner(authority: &PlexSessionWriteAuthority, epoch: i64) -> PlexSessionOwner {
        PlexSessionOwner {
            incarnation_id: authority.intent.recipe.plex_session,
            owner_node_id: "node-a".into(),
            owner_epoch: epoch,
            now_ms: super::super::sharing::wall_clock_ms().expect("clock"),
        }
    }

    #[tokio::test]
    async fn plex_session_activation_binds_the_row_under_plex_authority_only() {
        let _clock = super::super::sharing::LogicalClock::install();
        for refuse in [
            "none",
            "switch",
            "cinema_kind",
            "assignment",
            "epoch",
            "login",
        ] {
            let f = fixture().await;
            let authority = f
                .store
                .prepare_plex_session_authority(intent(&f))
                .await
                .expect("prepare")
                .expect("authorized");
            let activation = activation(&f, &authority, "playback").await;
            // Ordinary Local activation cannot bypass the Plex guard.
            assert!(f.store.activate_media_session(&activation).await.is_err());
            let mutation = match refuse {
                "switch" => {
                    Some("UPDATE settings SET value='false' WHERE key='plex_source_enabled'")
                }
                "cinema_kind" => Some("DELETE FROM sharing_plex_imports"),
                "assignment" => Some("DELETE FROM sharing_assignments"),
                "epoch" => Some("UPDATE sharing_imports SET catalogue_epoch='different-epoch'"),
                "login" => Some("DELETE FROM tokens"),
                _ => None,
            };
            if let Some(sql) = mutation {
                f.store
                    .sharing_txn(vec![(sql.into(), vec![])])
                    .await
                    .expect("race");
                assert!(
                    f.store
                        .prepare_plex_session_authority(intent(&f))
                        .await
                        .expect("prepare after race")
                        .is_none(),
                    "{refuse}"
                );
            }
            // A cluster without the Plex member witness refuses before writing.
            assert!(plex_activation_statements(
                true,
                &authority,
                &activation,
                &row(),
                None,
                super::super::sharing::wall_clock_ms().expect("clock"),
            )
            .expect("statements")
            .is_none());
            let outcome = f
                .store
                .activate_plex_media_session(&authority, &activation, &row(), None)
                .await
                .expect("guarded activation");
            let succeeded = refuse == "none";
            assert_eq!(outcome.is_some(), succeeded, "{refuse}");
            assert_eq!(
                census(&f.store).await,
                if succeeded { "[1,1,1,1]" } else { "[0,0,0,0]" },
                "{refuse}"
            );
            if !succeeded {
                continue;
            }
            let before = f.store.unsettled_plex_sessions(8).await.expect("unsettled");
            assert_eq!(before.len(), 1);
            let session = &before[0];
            assert_eq!(
                (
                    session.incarnation_id,
                    session.plex_session,
                    session.import_id,
                    session.state,
                    session.delivery,
                    session.viewer_address.as_deref(),
                    session.owner_node_id.as_deref(),
                    session.owner_epoch,
                ),
                (
                    authority.intent.recipe.plex_session,
                    authority.intent.recipe.plex_session,
                    f.scope.import_id,
                    PlexSessionState::Starting,
                    PlexDelivery::Transcode,
                    Some("203.0.113.9"),
                    Some("node-a"),
                    Some(1),
                )
            );
            // The player's own rows, and no other player's or user's.
            assert_eq!(
                f.store
                    .player_plex_sessions(f.user_id, &"b".repeat(64))
                    .await
                    .expect("player"),
                before
            );
            assert!(f
                .store
                .player_plex_sessions(f.user_id, &"d".repeat(64))
                .await
                .expect("other player")
                .is_empty());
            assert!(f
                .store
                .player_plex_sessions(f.user_id + 1, &"b".repeat(64))
                .await
                .expect("other user")
                .is_empty());
            assert!(f.store.player_plex_sessions(f.user_id, "B").await.is_err());
            // Exact replay is read-only; a different row refuses.
            assert!(f
                .store
                .activate_plex_media_session(&authority, &activation, &row(), None)
                .await
                .expect("replay")
                .is_some());
            assert_eq!(
                f.store
                    .unsettled_plex_sessions(8)
                    .await
                    .expect("after replay"),
                before
            );
            let mut other = row();
            other.rating_key = "43".into();
            assert!(f
                .store
                .activate_plex_media_session(&authority, &activation, &other, None)
                .await
                .expect("mismatched replay")
                .is_none());
            assert_eq!(census(&f.store).await, "[1,1,1,1]");
        }
    }

    /// The replicated store provisions the session table from one exact
    /// text; SQLite reaches it through v164 and v166–v168. Both must agree
    /// byte for byte, or a cluster member would refuse the table.
    #[tokio::test]
    async fn the_migrated_session_table_is_the_replicated_definition() {
        let f = fixture().await;
        let sql = f
            .store
            .sharing_read(
                "SELECT sql AS payload FROM sqlite_master WHERE type='table' AND name='sharing_plex_sessions'",
                vec![],
            )
            .await
            .expect("schema");
        assert_eq!(
            sql,
            [super::super::plex_accounts::SHARING_PLEX_SESSIONS_TABLE.to_owned()]
        );
    }

    /// The successor budget (playback §5.1, A-17288344): a third transcode
    /// only as the successor of an active session of the same player, at
    /// most one per predecessor, never a fourth, and two players switching
    /// at once cannot both be admitted.
    #[tokio::test]
    async fn a_successor_may_be_the_third_transcode_and_nothing_is_the_fourth() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let player = |key: char| key.to_string().repeat(64);
        // Activate one Start; publish it (`active`) when asked to.
        let start = |playback: &'static str, key: char, predecessor: Option<Uuid>| {
            let f = &f;
            async move {
                let authority = f
                    .store
                    .prepare_plex_session_authority(intent(f))
                    .await
                    .expect("prepare")
                    .expect("authorized");
                let activation = activation(f, &authority, playback).await;
                let mut row = row();
                row.player_key = player(key);
                row.predecessor = predecessor;
                let admitted = f
                    .store
                    .activate_plex_media_session(&authority, &activation, &row, None)
                    .await
                    .expect("activation")
                    .is_some();
                (authority, admitted)
            }
        };
        let publish = |authority: &PlexSessionWriteAuthority| {
            let f = &f;
            let intent = authority.intent.clone();
            async move {
                let current = f
                    .store
                    .prepare_plex_session_authority(intent)
                    .await
                    .expect("prepare")
                    .expect("authorized");
                assert_eq!(
                    f.store
                        .activate_plex_session(
                            &current,
                            &owner(&current, 1),
                            PlexDelivery::Transcode,
                            r#"{"session":"published"}"#,
                            None
                        )
                        .await
                        .expect("publish"),
                    PlexSessionWrite::Written
                );
            }
        };
        let session = |authority: &PlexSessionWriteAuthority| authority.intent.recipe.plex_session;

        let (a1, admitted) = start("a1", 'a', None).await;
        assert!(admitted);
        // A successor of a session still starting is refused: only an
        // active predecessor admits one.
        assert!(!start("a-early", 'a', Some(session(&a1))).await.1);
        publish(&a1).await;
        let (b1, admitted) = start("b1", 'b', None).await;
        assert!(admitted);
        publish(&b1).await;
        // A fresh third Start is refused: the flat budget is 2.
        assert!(!start("c1", 'c', None).await.1);
        // A successor must be the same player's, of a live session.
        assert!(!start("a-for-b", 'a', Some(session(&b1))).await.1);
        assert!(!start("a-for-none", 'a', Some(Uuid::new_v4())).await.1);
        // Player A switches: its successor is the third transcode.
        let (a2, admitted) = start("a2", 'a', Some(session(&a1))).await;
        assert!(admitted);
        assert_eq!(census(&f.store).await, "[3,3,3,3]");
        let rows = f.store.unsettled_plex_sessions(8).await.expect("rows");
        assert_eq!(
            rows.iter()
                .find(|r| r.incarnation_id == session(&a2))
                .and_then(|r| r.predecessor),
            Some(session(&a1))
        );
        // One successor per predecessor, and never a fourth transcode.
        assert!(!start("a3", 'a', Some(session(&a1))).await.1);
        // Player B switching at the same time finds A's two besides its own.
        assert!(!start("b2", 'b', Some(session(&b1))).await.1);
        assert_eq!(census(&f.store).await, "[3,3,3,3]");

        // A commits: its predecessor ends and settles, and B's switch fits.
        assert_eq!(
            f.store
                .retire_plex_session(&owner(&a1, 1), "superseded", None)
                .await
                .expect("retire"),
            PlexSessionWrite::Written
        );
        assert_eq!(
            f.store
                .settle_plex_session(
                    session(&a1),
                    PlexEndSettled::Stopped,
                    super::super::sharing::wall_clock_ms().expect("clock"),
                    None
                )
                .await
                .expect("settle"),
            PlexSessionWrite::Written
        );
        let (_b2, admitted) = start("b2-again", 'b', Some(session(&b1))).await;
        assert!(admitted);
        // Full again at 3: nothing more, fresh or successor.
        assert!(!start("c2", 'c', None).await.1);
        publish(&a2).await;
        assert!(!start("a4", 'a', Some(session(&a2))).await.1);
    }

    /// Direct-play proxies are budgeted apart from transcodes (playback
    /// §5.1, T3b-3a): fewer than 4 other unsettled direct rows, never as a
    /// successor, and neither kind's rows count against the other.
    #[tokio::test]
    async fn direct_play_proxies_have_their_own_budget() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let start = |playback: String, delivery: PlexDelivery, predecessor: Option<Uuid>| {
            let f = &f;
            async move {
                let authority = f
                    .store
                    .prepare_plex_session_authority(intent(f))
                    .await
                    .expect("prepare")
                    .expect("authorized");
                let activation = activation(f, &authority, &playback).await;
                let mut row = row();
                row.proposal = delivery;
                row.predecessor = predecessor;
                let admitted = f
                    .store
                    .activate_plex_media_session(&authority, &activation, &row, None)
                    .await
                    .expect("activation")
                    .is_some();
                (authority, admitted)
            }
        };
        let mut transcodes = Vec::new();
        for n in 0..2 {
            let (authority, admitted) = start(format!("t{n}"), PlexDelivery::Transcode, None).await;
            assert!(admitted, "transcode {n}");
            transcodes.push(authority);
        }
        assert!(!start("t2".into(), PlexDelivery::Transcode, None).await.1);
        let mut direct = Vec::new();
        for n in 0..4 {
            let (authority, admitted) = start(format!("d{n}"), PlexDelivery::Direct, None).await;
            assert!(admitted, "direct {n} beside two transcodes");
            direct.push(authority);
        }
        assert!(!start("d4".into(), PlexDelivery::Direct, None).await.1);
        // A direct Start is never a successor.
        let session = |a: &PlexSessionWriteAuthority| a.intent.recipe.plex_session;
        assert!(
            !start(
                "d-successor".into(),
                PlexDelivery::Direct,
                Some(session(&direct[0]))
            )
            .await
            .1
        );
        // A settled direct row frees a direct slot, not a transcode one.
        assert_eq!(
            f.store
                .retire_plex_session(&owner(&direct[0], 1), "deleted", None)
                .await
                .expect("retire"),
            PlexSessionWrite::Written
        );
        assert_eq!(
            f.store
                .settle_plex_session(
                    session(&direct[0]),
                    PlexEndSettled::Absent,
                    super::super::sharing::wall_clock_ms().expect("clock"),
                    None
                )
                .await
                .expect("settle"),
            PlexSessionWrite::Written
        );
        assert!(!start("t3".into(), PlexDelivery::Transcode, None).await.1);
        assert!(start("d5".into(), PlexDelivery::Direct, None).await.1);
        // A direct row publishes as direct only.
        let current = f
            .store
            .prepare_plex_session_authority(direct[1].intent.clone())
            .await
            .expect("prepare")
            .expect("authorized");
        for (delivery, written) in [
            (PlexDelivery::Transcode, PlexSessionWrite::Refused),
            (PlexDelivery::Direct, PlexSessionWrite::Written),
        ] {
            assert_eq!(
                f.store
                    .activate_plex_session(
                        &current,
                        &owner(&current, 1),
                        delivery,
                        r#"{"session":"direct"}"#,
                        None
                    )
                    .await
                    .expect("publish"),
                written
            );
        }
    }

    /// T4b: a session that plays under a user's own link activates and
    /// renews only while that link is still the account it chose. An
    /// unlink, a re-link to another Plex account, or a legacy row that
    /// names no account (written before v168) refuses the renewal, so the
    /// session ends on whichever node owns it. A successor keeps its
    /// predecessor's account: another account is not its budget slot.
    #[tokio::test]
    async fn a_session_under_a_users_own_link_lives_only_while_that_link_does() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        f.store
            .sharing_txn(vec![(
                "INSERT INTO plex_accounts(user_id,account_uuid,username,token,linked_at_ms,last_checked_at_ms) VALUES($1,'acct','plex-viewer','sealed elsewhere',1,1)".into(),
                vec![f.user_id.into()],
            )])
            .await
            .expect("link");
        let own = |uuid: Option<&str>| PlexSessionRow {
            playing_account: format!("viewer:{}", f.user_id),
            playing_user_id: Some(f.user_id),
            playing_account_uuid: uuid.map(str::to_owned),
            ..row()
        };
        // A playing user always names its account, and only a playing user.
        assert!(!own(None).valid());
        assert!(!PlexSessionRow {
            playing_account_uuid: Some("acct".into()),
            ..row()
        }
        .valid());
        let prepare = || async {
            f.store
                .prepare_plex_session_authority(intent(&f))
                .await
                .expect("prepare")
                .expect("authorized")
        };
        let again = |authority: &PlexSessionWriteAuthority| {
            let intent = authority.intent.clone();
            let f = &f;
            async move {
                f.store
                    .prepare_plex_session_authority(intent)
                    .await
                    .expect("prepare")
                    .expect("authorized")
            }
        };
        // Another account than the link's is never activated.
        let authority = prepare().await;
        let activation_a = activation(&f, &authority, "own-other").await;
        assert!(f
            .store
            .activate_plex_media_session(&authority, &activation_a, &own(Some("other")), None)
            .await
            .expect("activation")
            .is_none());
        let authority = prepare().await;
        let activation_b = activation(&f, &authority, "own").await;
        assert!(f
            .store
            .activate_plex_media_session(&authority, &activation_b, &own(Some("acct")), None)
            .await
            .expect("activation")
            .is_some());
        let current = again(&authority).await;
        assert_eq!(
            f.store
                .activate_plex_session(
                    &current,
                    &owner(&current, 1),
                    PlexDelivery::Transcode,
                    r#"{"session":"own"}"#,
                    None
                )
                .await
                .expect("publish"),
            PlexSessionWrite::Written
        );
        let renew = |authority: &PlexSessionWriteAuthority| {
            let owner = owner(authority, 1);
            PlexSessionRenewal {
                lease_expires_at_ms: owner.now_ms + 30_000,
                owner,
            }
        };
        let renewed = |sql: &'static str| {
            let f = &f;
            let authority = authority.clone();
            async move {
                f.store
                    .sharing_txn(vec![(sql.into(), vec![])])
                    .await
                    .expect("change");
                let current = again(&authority).await;
                f.store
                    .renew_plex_session(&current, &renew(&current), None)
                    .await
                    .expect("renew")
            }
        };
        assert_eq!(
            renewed("UPDATE plex_accounts SET account_uuid=account_uuid WHERE 0").await,
            PlexSessionWrite::Written
        );
        // A legacy row that names no account fails its renewal.
        assert_eq!(
            renewed("UPDATE sharing_plex_sessions SET playing_account_uuid=NULL").await,
            PlexSessionWrite::Refused
        );
        assert_eq!(
            renewed("UPDATE sharing_plex_sessions SET playing_account_uuid='acct'").await,
            PlexSessionWrite::Written
        );
        // A re-link to another Plex account is not the account it chose.
        assert_eq!(
            renewed("UPDATE plex_accounts SET account_uuid='acct-2'").await,
            PlexSessionWrite::Refused
        );
        assert_eq!(
            renewed("UPDATE plex_accounts SET account_uuid='acct'").await,
            PlexSessionWrite::Written
        );

        // A successor names the same account as its predecessor, or none.
        let predecessor = authority.intent.recipe.plex_session;
        for (playback, row, admitted) in [
            (
                "successor-admin",
                PlexSessionRow {
                    predecessor: Some(predecessor),
                    ..row()
                },
                false,
            ),
            (
                "successor-own",
                PlexSessionRow {
                    predecessor: Some(predecessor),
                    ..own(Some("acct"))
                },
                true,
            ),
        ] {
            let authority = prepare().await;
            let activation = activation(&f, &authority, playback).await;
            assert_eq!(
                f.store
                    .activate_plex_media_session(&authority, &activation, &row, None)
                    .await
                    .expect("successor activation")
                    .is_some(),
                admitted,
                "{playback}"
            );
        }

        // Unlinked: the next renewal is refused.
        assert_eq!(
            renewed("DELETE FROM plex_accounts").await,
            PlexSessionWrite::Refused
        );
    }

    #[tokio::test]
    async fn plex_session_budget_lifecycle_and_settlement_are_exact() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let mut authorities = Vec::new();
        for playback in ["one", "two", "three"] {
            let authority = f
                .store
                .prepare_plex_session_authority(intent(&f))
                .await
                .expect("prepare")
                .expect("authorized");
            let activation = activation(&f, &authority, playback).await;
            let outcome = f
                .store
                .activate_plex_media_session(&authority, &activation, &row(), None)
                .await
                .expect("activation");
            // At most two unsettled Plex sessions per import.
            assert_eq!(outcome.is_some(), playback != "three", "{playback}");
            authorities.push(authority);
        }
        assert_eq!(census(&f.store).await, "[2,2,2,2]");
        let first = &authorities[0];

        // starting → active records Plex's delivery; replay is idempotent.
        let fresh = |authority: &PlexSessionWriteAuthority| {
            let f = &f;
            let intent = authority.intent.clone();
            async move {
                f.store
                    .prepare_plex_session_authority(intent)
                    .await
                    .expect("prepare")
                    .expect("authorized")
            }
        };
        let current = fresh(first).await;
        let answer = r#"{"session":"one"}"#;
        let request = || async {
            let now = super::super::sharing::wall_clock_ms().expect("clock");
            f.store
                .claim_media_session_request(
                    &PlaybackPrincipal::LocalUser { user_id: f.user_id },
                    "request-one",
                    &current
                        .intent
                        .recipe
                        .request_fingerprint()
                        .expect("fingerprint"),
                    "one",
                    &current.intent.recipe.plex_session.to_string(),
                    now,
                    now + 30_000,
                )
                .await
                .expect("claim")
        };
        // Before publication a Start retry joins the in-flight owner.
        assert!(matches!(
            request().await,
            MediaSessionRequestClaim::InFlight { .. }
        ));
        assert!(f
            .store
            .activate_plex_session(
                &current,
                &owner(&current, 1),
                PlexDelivery::Transcode,
                "{}x",
                None
            )
            .await
            .is_err());
        let published = || async {
            f.store
                .sharing_read("SELECT json_array(s.publication_ready_at_ms,s.response_json,r.state,r.response_json,p.state,p.delivery,p.updated_at_ms) AS payload FROM media_sessions s JOIN media_session_requests r ON r.incarnation_id=s.incarnation_id JOIN sharing_plex_sessions p ON p.incarnation_id=s.incarnation_id WHERE s.incarnation_id=$1", vec![current.intent.recipe.plex_session.into()])
                .await
                .expect("published")
        };
        let mut snapshots = Vec::new();
        for _ in 0..2 {
            assert_eq!(
                f.store
                    .activate_plex_session(
                        &current,
                        &owner(&current, 1),
                        PlexDelivery::Transcode,
                        answer,
                        None
                    )
                    .await
                    .expect("activate"),
                PlexSessionWrite::Written
            );
            snapshots.push(published().await);
        }
        // Exact replay is read-only.
        assert_eq!(snapshots[0], snapshots[1]);
        let snapshot: serde_json::Value = serde_json::from_str(&snapshots[0][0]).expect("snapshot");
        assert_eq!(
            snapshot.as_array().expect("array")[..6],
            serde_json::json!([0, answer, "resolved", answer, "active", "transcode"])
                .as_array()
                .expect("expected")[..]
        );
        // A Start retry now replays the published answer.
        match request().await {
            MediaSessionRequestClaim::Resolved(route) => {
                assert_eq!(route.response_json, answer);
                assert_eq!(route.publication_ready_at_ms, 0);
            }
            other => panic!("expected the published answer, got {other:?}"),
        }
        // Another answer, or another delivery than the row was proposed
        // with (a row never moves between budgets), refuses.
        for (delivery, response) in [
            (PlexDelivery::Direct, answer),
            (PlexDelivery::Transcode, r#"{"session":"other"}"#),
        ] {
            assert_eq!(
                f.store
                    .activate_plex_session(&current, &owner(&current, 1), delivery, response, None)
                    .await
                    .expect("other answer"),
                PlexSessionWrite::Refused
            );
        }
        assert_eq!(
            f.store
                .activate_plex_session(
                    &current,
                    &owner(&current, 2),
                    PlexDelivery::Transcode,
                    answer,
                    None
                )
                .await
                .expect("moved epoch"),
            PlexSessionWrite::Refused
        );
        assert_eq!(published().await, snapshots[0]);

        // Renew under the full authority and exact owner.
        let renew = |authority: &PlexSessionWriteAuthority, epoch: i64| {
            let owner = owner(authority, epoch);
            PlexSessionRenewal {
                lease_expires_at_ms: owner.now_ms + 30_000,
                owner,
            }
        };
        assert_eq!(
            f.store
                .renew_plex_session(&current, &renew(&current, 1), None)
                .await
                .expect("renew"),
            PlexSessionWrite::Written
        );
        assert_eq!(
            f.store
                .renew_plex_session(&current, &renew(&current, 2), None)
                .await
                .expect("moved epoch"),
            PlexSessionWrite::Refused
        );
        // The second session is still `starting`: renewal needs `active`.
        let second = fresh(&authorities[1]).await;
        assert_eq!(
            f.store
                .renew_plex_session(&second, &renew(&second, 1), None)
                .await
                .expect("starting"),
            PlexSessionWrite::Refused
        );
        f.store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='plex_source_enabled'".into(),
                vec![],
            )])
            .await
            .expect("switch off");
        assert_eq!(
            f.store
                .renew_plex_session(&current, &renew(&current, 1), None)
                .await
                .expect("switch off"),
            PlexSessionWrite::Refused
        );

        // Retire needs no login authority, only the exact owner.
        assert_eq!(
            f.store
                .retire_plex_session(&owner(&current, 2), "revoked", None)
                .await
                .expect("moved epoch"),
            PlexSessionWrite::Refused
        );
        assert!(f
            .store
            .retire_plex_session(&owner(&current, 1), "stopped", None)
            .await
            .is_err());
        for _ in 0..2 {
            assert_eq!(
                f.store
                    .retire_plex_session(&owner(&current, 1), "revoked", None)
                    .await
                    .expect("retire"),
                PlexSessionWrite::Written
            );
        }
        let route = f
            .store
            .sharing_read("SELECT json_array(s.state,s.terminal_reason,(SELECT count(*) FROM job_leases WHERE resource='session:'||s.incarnation_id),(SELECT count(*) FROM media_playback_pointers WHERE current_incarnation_id=s.incarnation_id),(SELECT state FROM media_session_requests WHERE incarnation_id=s.incarnation_id)) AS payload FROM media_sessions s WHERE s.incarnation_id=$1", vec![current.intent.recipe.plex_session.into()])
            .await
            .expect("route");
        assert_eq!(
            route,
            vec![r#"["ended","revoked",0,0,"resolved"]"#.to_owned()]
        );

        // A `starting` row retires too (a refused decision), then settles.
        assert_eq!(
            f.store
                .retire_plex_session(&owner(&second, 1), "revoked", None)
                .await
                .expect("retire starting"),
            PlexSessionWrite::Written
        );
        let unsettled = f.store.unsettled_plex_sessions(8).await.expect("unsettled");
        assert_eq!(
            unsettled
                .iter()
                .map(|s| (s.incarnation_id, s.state))
                .collect::<Vec<_>>(),
            vec![
                (current.intent.recipe.plex_session, PlexSessionState::Ending),
                (second.intent.recipe.plex_session, PlexSessionState::Ending),
            ]
        );
        let now = || super::super::sharing::wall_clock_ms().expect("clock");
        for settled in [PlexEndSettled::Stopped, PlexEndSettled::Stopped] {
            assert_eq!(
                f.store
                    .settle_plex_session(current.intent.recipe.plex_session, settled, now(), None)
                    .await
                    .expect("settle"),
                PlexSessionWrite::Written
            );
        }
        assert_eq!(
            f.store
                .settle_plex_session(
                    current.intent.recipe.plex_session,
                    PlexEndSettled::Expired,
                    now(),
                    None
                )
                .await
                .expect("other settlement"),
            PlexSessionWrite::Refused
        );
        assert_eq!(
            f.store
                .settle_plex_session(
                    second.intent.recipe.plex_session,
                    PlexEndSettled::Absent,
                    now(),
                    None
                )
                .await
                .expect("settle absent"),
            PlexSessionWrite::Written
        );
        assert!(f
            .store
            .unsettled_plex_sessions(8)
            .await
            .expect("settled")
            .is_empty());
        // The budget is free again.
        f.store
            .sharing_txn(vec![(
                "UPDATE settings SET value='on' WHERE key='plex_source_enabled'".into(),
                vec![],
            )])
            .await
            .expect("switch on");
        let third = f
            .store
            .prepare_plex_session_authority(intent(&f))
            .await
            .expect("prepare")
            .expect("authorized");
        let activation = activation(&f, &third, "four").await;
        assert!(f
            .store
            .activate_plex_media_session(&third, &activation, &row(), None)
            .await
            .expect("activation")
            .is_some());
    }

    /// Plex progress beats go through Cinema's ordered writer under the
    /// Plex session's own authority (playback §6 "T4a").
    #[tokio::test]
    async fn plex_progress_is_ordered_like_cinema_and_refused_without_the_live_session() {
        use crate::sharing_receiver_progress::ReceiverProgressOutcome as O;
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let authority = f
            .store
            .prepare_plex_session_authority(intent(&f))
            .await
            .expect("prepare")
            .expect("authorized");
        let activation = activation(&f, &authority, "progress").await;
        f.store
            .activate_plex_media_session(&authority, &activation, &row(), None)
            .await
            .expect("activation")
            .expect("activated");
        let current = || async {
            f.store
                .prepare_plex_session_authority(intent_of(&authority))
                .await
                .expect("prepare")
                .expect("authorized")
        };
        fn intent_of(authority: &PlexSessionWriteAuthority) -> PlexSessionIntent {
            authority.intent.clone()
        }
        let answer = r#"{"session":"progress"}"#;
        let session = Uuid::parse_str(&activation.session_id).expect("session");
        let beat = |sequence: i64, position_ms: i64| PlexProgress {
            owner: owner(&authority, 1),
            session_id: session,
            delivery: PlexDelivery::Transcode,
            response_json: answer.into(),
            rating_key: "42".into(),
            sequence,
            position_ms,
            duration_ms: Some(60_000),
            watched: false,
        };
        let history = || async {
            f.store
                .sharing_read("SELECT json_group_array(json_array(remote_library_id,remote_item_id,user_id,sequence,position_ms)) AS payload FROM sharing_watch", vec![])
                .await
                .expect("history")
                .remove(0)
        };
        // Not yet published: the Start answer is part of the authority.
        assert_eq!(
            f.store
                .save_plex_progress(&current().await, &beat(1, 1000), None)
                .await
                .expect("unpublished"),
            O::Refused
        );
        assert_eq!(
            f.store
                .activate_plex_session(
                    &current().await,
                    &owner(&authority, 1),
                    PlexDelivery::Transcode,
                    answer,
                    None
                )
                .await
                .expect("publish"),
            PlexSessionWrite::Written
        );
        // Out-of-range values are invalid, as Cinema's.
        assert!(f
            .store
            .save_plex_progress(&current().await, &beat(-1, 1000), None)
            .await
            .is_err());
        let save = |progress: PlexProgress| {
            let (f, current) = (&f, &current);
            async move {
                f.store
                    .save_plex_progress(&current().await, &progress, None)
                    .await
                    .expect("save")
            }
        };
        assert_eq!(save(beat(5, 1000)).await, O::Applied);
        let applied = history().await;
        assert_eq!(applied, format!(r#"[["1","42",{},5,1000]]"#, f.user_id));
        assert_eq!(save(beat(5, 1000)).await, O::Replay);
        assert_eq!(save(beat(4, 900)).await, O::Stale);
        assert_eq!(save(beat(5, 1100)).await, O::Conflict);
        assert_eq!(history().await, applied);
        assert_eq!(save(beat(6, 2000)).await, O::Applied);
        let applied = history().await;
        // Anything but the exact published, owned session refuses, and
        // writes nothing.
        let mut other = beat(7, 3000);
        other.owner.owner_epoch = 2;
        assert_eq!(save(other).await, O::Refused);
        let mut other = beat(7, 3000);
        other.owner.owner_node_id = "node-b".into();
        assert_eq!(save(other).await, O::Refused);
        let mut other = beat(7, 3000);
        other.session_id = Uuid::new_v4();
        assert_eq!(save(other).await, O::Refused);
        let mut other = beat(7, 3000);
        other.response_json = r#"{"session":"other"}"#.into();
        assert_eq!(save(other).await, O::Refused);
        let mut other = beat(7, 3000);
        other.delivery = PlexDelivery::Direct;
        assert_eq!(save(other).await, O::Refused);
        let mut other = beat(7, 3000);
        other.rating_key = "43".into();
        assert_eq!(save(other).await, O::Refused);
        let mut stale = beat(7, 3000);
        stale.owner.now_ms -= 5001;
        assert_eq!(save(stale).await, O::Refused);
        assert_eq!(history().await, applied);
        // A history row under another library is a conflict, never a move.
        f.store
            .sharing_txn(vec![(
                "UPDATE sharing_watch SET remote_library_id='9'".into(),
                vec![],
            )])
            .await
            .expect("moved library fixture");
        assert_eq!(save(beat(7, 3000)).await, O::Conflict);
        f.store
            .sharing_txn(vec![(
                "UPDATE sharing_watch SET remote_library_id='1'".into(),
                vec![],
            )])
            .await
            .expect("restore library");
        // The switch is part of the Plex authority.
        f.store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='plex_source_enabled'".into(),
                vec![],
            )])
            .await
            .expect("switch off");
        assert!(f
            .store
            .prepare_plex_session_authority(intent_of(&authority))
            .await
            .expect("prepare")
            .is_none());
        assert_eq!(
            f.store
                .save_plex_progress(&authority, &beat(7, 3000), None)
                .await
                .expect("switch off"),
            O::Refused
        );
        f.store
            .sharing_txn(vec![(
                "UPDATE settings SET value='true' WHERE key='plex_source_enabled'".into(),
                vec![],
            )])
            .await
            .expect("switch on");
        assert_eq!(save(beat(7, 3000)).await, O::Applied);
        let applied = history().await;
        // Once the session has ended nothing more is written.
        assert_eq!(
            f.store
                .retire_plex_session(&owner(&authority, 1), "deleted", None)
                .await
                .expect("retire"),
            PlexSessionWrite::Written
        );
        assert_eq!(save(beat(8, 4000)).await, O::Refused);
        assert_eq!(history().await, applied);
    }

    #[tokio::test]
    async fn plex_session_settles_a_starting_row_only_once_its_route_is_gone() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let authority = f
            .store
            .prepare_plex_session_authority(intent(&f))
            .await
            .expect("prepare")
            .expect("authorized");
        let activation = activation(&f, &authority, "playback").await;
        assert!(f
            .store
            .activate_plex_media_session(&authority, &activation, &row(), None)
            .await
            .expect("activation")
            .is_some());
        let incarnation = authority.intent.recipe.plex_session;
        let now = || super::super::sharing::wall_clock_ms().expect("clock");
        assert_eq!(
            f.store
                .settle_plex_session(incarnation, PlexEndSettled::Absent, now(), None)
                .await
                .expect("live route"),
            PlexSessionWrite::Refused
        );
        f.store
            .sharing_txn(vec![(
                "UPDATE media_sessions SET lease_expires_at_ms=1".into(),
                vec![],
            )])
            .await
            .expect("expire route");
        assert_eq!(
            f.store
                .settle_plex_session(incarnation, PlexEndSettled::Expired, now(), None)
                .await
                .expect("expired route"),
            PlexSessionWrite::Written
        );
        assert!(f
            .store
            .unsettled_plex_sessions(1)
            .await
            .expect("list")
            .is_empty());
        assert!(f.store.unsettled_plex_sessions(0).await.is_err());
    }
    /// A raw Plex row: `ended` rows are settled `stopped`.
    fn plant(incarnation: &str, state: &str, updated_at_ms: i64) -> Statement {
        (
            "INSERT INTO sharing_plex_sessions(incarnation_id,import_id,plex_session,playing_account,connection,rating_key,part_key,delivery,state,end_settled,created_at_ms,updated_at_ms) VALUES($1,$2,$1,'admin:1','https://plex.example','42','/library/parts/7','transcode',$3,CASE WHEN $3='ended' THEN 'stopped' END,1,$4)".into(),
            vec![
                incarnation.to_owned().into(),
                Uuid::new_v4().into(),
                state.to_owned().into(),
                updated_at_ms.into(),
            ],
        )
    }

    async fn plex_incarnations(store: &SqliteStore) -> Vec<String> {
        let mut rows = store
            .sharing_read(
                "SELECT json_quote(incarnation_id) AS payload FROM sharing_plex_sessions ORDER BY incarnation_id",
                vec![],
            )
            .await
            .expect("rows");
        for row in &mut rows {
            *row = serde_json::from_str(row).expect("id");
        }
        rows
    }

    #[tokio::test]
    async fn plex_session_prune_deletes_only_day_old_settled_rows_without_a_route() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let now = || super::super::sharing::wall_clock_ms().expect("clock");
        let cutoff = || now() - PLEX_ENDED_RETENTION_MS;
        // A settled row whose route row is still held.
        let authority = f
            .store
            .prepare_plex_session_authority(intent(&f))
            .await
            .expect("prepare")
            .expect("authorized");
        let activation = activation(&f, &authority, "playback").await;
        assert!(f
            .store
            .activate_plex_media_session(&authority, &activation, &row(), None)
            .await
            .expect("activation")
            .is_some());
        let routed = authority.intent.recipe.plex_session.to_string();
        let old = Uuid::new_v4().to_string();
        let young = Uuid::new_v4().to_string();
        let unsettled = Uuid::new_v4().to_string();
        let young_at = now() - PLEX_ENDED_RETENTION_MS + 60_000;
        f.store
            .sharing_txn(vec![
                (
                    "UPDATE sharing_plex_sessions SET state='ended',end_settled='stopped',updated_at_ms=1 WHERE incarnation_id=$1".into(),
                    vec![routed.clone().into()],
                ),
                plant(&old, "ended", 1),
                plant(&young, "ended", young_at),
                plant(&unsettled, "ending", 1),
            ])
            .await
            .expect("rows");
        assert!(f
            .store
            .local_prunable_plex_hint(cutoff())
            .await
            .expect("hint"));
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now() - 10_000, None)
                .await
                .expect("stale clock"),
            PlexSessionPrune::Refused
        );
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now(), None)
                .await
                .expect("prune"),
            PlexSessionPrune::Pruned(1)
        );
        let mut kept = vec![routed.clone(), young.clone(), unsettled.clone()];
        kept.sort();
        assert_eq!(
            plex_incarnations(&f.store).await,
            kept,
            "only the old routeless settled row goes"
        );
        assert!(
            !f.store
                .local_prunable_plex_hint(cutoff())
                .await
                .expect("hint"),
            "a held route, a young row and an unsettled row are not prunable"
        );
        // The route row goes: the settled row is prunable now.
        f.store
            .sharing_txn(vec![
                ("DELETE FROM media_playback_pointers".into(), vec![]),
                ("DELETE FROM media_session_requests".into(), vec![]),
                ("DELETE FROM media_sessions".into(), vec![]),
            ])
            .await
            .expect("route gone");
        assert!(f
            .store
            .local_prunable_plex_hint(cutoff())
            .await
            .expect("hint"));
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now(), None)
                .await
                .expect("prune"),
            PlexSessionPrune::Pruned(1)
        );
        // The young row ages past the day.
        super::super::sharing::LogicalClock::advance(60_001);
        assert!(f
            .store
            .local_prunable_plex_hint(cutoff())
            .await
            .expect("hint"));
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now(), None)
                .await
                .expect("prune"),
            PlexSessionPrune::Pruned(1)
        );
        assert_eq!(plex_incarnations(&f.store).await, vec![unsettled]);
        assert!(!f
            .store
            .local_prunable_plex_hint(cutoff())
            .await
            .expect("hint"));
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now(), None)
                .await
                .expect("idle prune"),
            PlexSessionPrune::Pruned(0)
        );
    }

    #[tokio::test]
    async fn plex_session_prune_deletes_one_bounded_batch_oldest_first() {
        let _clock = super::super::sharing::LogicalClock::install();
        let f = fixture().await;
        let now = || super::super::sharing::wall_clock_ms().expect("clock");
        let total = PLEX_PRUNE_BATCH + 44;
        f.store
            .sharing_txn(
                (0..total)
                    .map(|i| {
                        plant(
                            &format!("00000000-0000-0000-0000-{i:012}"),
                            "ended",
                            1 + i64::try_from(i).expect("index"),
                        )
                    })
                    .collect(),
            )
            .await
            .expect("backlog");
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now(), None)
                .await
                .expect("first batch"),
            PlexSessionPrune::Pruned(PLEX_PRUNE_BATCH)
        );
        let left = plex_incarnations(&f.store).await;
        assert_eq!(left.len(), 44);
        assert_eq!(
            left[0],
            format!("00000000-0000-0000-0000-{PLEX_PRUNE_BATCH:012}"),
            "the oldest rows went first"
        );
        assert!(f
            .store
            .local_prunable_plex_hint(now() - PLEX_ENDED_RETENTION_MS)
            .await
            .expect("hint"));
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now(), None)
                .await
                .expect("second batch"),
            PlexSessionPrune::Pruned(44)
        );
        assert!(!f
            .store
            .local_prunable_plex_hint(now() - PLEX_ENDED_RETENTION_MS)
            .await
            .expect("hint"));
    }

    /// A standalone store handed a cluster witness refuses as `Unsupported`
    /// before any SQL, as every Plex writer does.
    #[cfg(feature = "hiqlite-store")]
    #[tokio::test]
    async fn plex_session_prune_with_a_mismatched_witness_is_unsupported() {
        let f = fixture().await;
        let now = super::super::sharing::wall_clock_ms().expect("clock");
        let members = crate::cluster::membership::PlexSourceMembers::for_unit_test(
            crate::cluster::membership::source_admission_members_for_unit_test(
                1,
                &std::collections::BTreeSet::from([1]),
                now,
            )
            .expect("observation"),
        );
        f.store
            .sharing_txn(vec![plant(&Uuid::new_v4().to_string(), "ended", 1)])
            .await
            .expect("row");
        assert_eq!(
            f.store
                .prune_ended_plex_sessions(now, Some(&members))
                .await
                .expect("mismatch"),
            PlexSessionPrune::Unsupported
        );
        assert_eq!(plex_incarnations(&f.store).await.len(), 1);
    }

    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn plex_session_prune_sql_is_valid_for_replicated_execution() {
        for sql in [
            prune_sql(),
            prunable_hint_sql(),
            assert_statement("1", vec![]).0,
        ] {
            super::super::hiqlite::validate_sql(&sql).expect("replicated SQL");
        }
    }
}

#[cfg(test)]
mod goldens {
    use sha2::{Digest, Sha256};

    fn digest(text: &str) -> String {
        hex::encode(Sha256::digest(text.as_bytes()))
    }

    #[test]
    fn plex_session_authority_and_activation_guard_are_pinned() {
        assert_eq!(
            digest(&super::plex_authority_predicate()),
            "c41222cbe93f4c66e009d018b3e22d00803cd71536292610cc42c1dfd4d8e33b",
            "Plex authority predicate changed; review it, then pin the new digest"
        );
        assert_eq!(
            digest(&super::plex_activation_predicate("1")),
            "0e0484d6ec630fbedbb2024761e1c76aa20f9c1e367e9867fce8fa461ca28388",
            "Plex activation guard changed; review it, then pin the new digest"
        );
        assert_eq!(
            digest(&super::plex_publication(&format!(
                "({}) OR ({})",
                super::PLEX_UNPUBLISHED,
                super::PLEX_PUBLISHED
            ))),
            "e23f54cccb926997f0d26ec818ce05fff33eae08ae44a9f92aec0e4e8bbd09f5",
            "Plex publication guard changed; review it, then pin the new digest"
        );
        assert_eq!(
            digest(&super::plex_progress_current(super::NO_FLOOR)),
            "dea2d876dc69a40282db1de6b8fc4d5770dda512cb70d7206973de6312fcbbd4",
            "Plex progress guard changed; review it, then pin the new digest"
        );
    }
}
