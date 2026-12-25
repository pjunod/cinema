//! Binge plans: the screens' reads and the writes behind Start, Join,
//! Leave, End, Skip and the invitations
//! (`docs/features/PIPELINE-CONTRACT-BINGE.md`).
//!
//! Curator keeps the plans; cinema keeps who asked, who was invited and who
//! skipped what, and queues the plan events on the watched outbox. A read
//! here is this node's cached `binge_status` ([`plurxd_app::binge::BingeClient`])
//! with the person's own local state laid over it, so a write shows at once
//! though Curator learns of it only when the drain sends it.
//!
//! **Support.** While the cluster is mid-upgrade, Curator is not paired, or
//! Curator has no binge plans, a read answers `200 {"supported": false,
//! "reason"}` (`upgrading`, `no_curator`, `unsupported`) and a write `409`
//! with that reason as its code; the screens then show no binge controls.
//!
//! **Privacy.** Curator's answers carry wire ids. They never leave here:
//! every `user_id` and `waiting_for` entry becomes the local user id (or
//! `null` for someone this server does not know), `issuer` is dropped, and
//! `requested_by` is shown only to the plan's members and to admins. An
//! invitation's invitee is shown to its inviter only, and an invite to a
//! user who does not exist answers the same 404 as any other.
//!
//! **Who may be invited.** This server has no per-user visibility: every
//! signed-in person sees every show and may invite every other user. The
//! start route checks only that an invitee exists, and `GET /binge/people`
//! lists that same set (id and username, never a wire id).

use std::collections::{HashMap, HashSet};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use plurx_core::domain::{Item, ItemKind, User};
use plurx_core::store::binge::{
    BingeEpisode, BingeInvitation, BingeJoinOutcome, BingeLeaveOutcome, BingeMemberState,
    BingePlanEvent, BingePlanShow, BingeStartOutcome, BingeStartRequest, InvitationAnswer,
};
use plurx_core::store::{keys, JellyfinEntityKind};
use plurxd_app::binge::{BingeStatus, ShowIds};
use serde::Deserialize;
use serde_json::{json, Value};

use super::error::ApiError;
use super::extract::AuthUser;
use crate::state::AppState;

/// The most people one start may invite.
pub const MAX_INVITES: usize = 20;

/// Why binge plans are off right now.
async fn off_reason(state: &AppState) -> Result<Option<&'static str>, ApiError> {
    if !state.store.binge_cluster_ready().await? {
        return Ok(Some("upgrading"));
    }
    let (url, key) = state
        .store
        .get_setting_pair(keys::MONARR_URL, keys::MONARR_API_KEY)
        .await?;
    let paired = url.is_some_and(|url| !url.is_empty()) && key.is_some_and(|key| !key.is_empty());
    Ok((!paired).then_some("no_curator"))
}

fn unreachable(error: &str) -> ApiError {
    tracing::warn!(target: "plurxd::integrate", %error, "binge_status");
    ApiError::typed(
        StatusCode::BAD_GATEWAY,
        "curator_unreachable",
        "Curator could not be reached for binge plans",
    )
}

fn off(reason: &'static str) -> ApiError {
    let message = match reason {
        "upgrading" => "binge plans wait until every server in the cluster is upgraded",
        "no_curator" => "binge plans need Curator to be connected",
        _ => "this Curator does not support binge plans",
    };
    ApiError::typed(StatusCode::CONFLICT, reason, message)
}

/// The gate a consent withdrawal passes: only the cluster upgrade. Leaving,
/// declining, withdrawing an invitation and taking a skip back are local
/// writes that must work while Curator is unpaired, unreachable or without
/// binge plans; whatever Curator must learn waits in the outbox.
async fn withdrawable(state: &AppState) -> Result<(), ApiError> {
    if state.store.binge_cluster_ready().await? {
        Ok(())
    } else {
        Err(off("upgrading"))
    }
}

/// The gate every other write passes: the cluster is upgraded, Curator is
/// paired, and Curator answers binge reads.
async fn writable(state: &AppState) -> Result<(), ApiError> {
    if let Some(reason) = off_reason(state).await? {
        return Err(off(reason));
    }
    match state.binge.status(None, None).await {
        Ok(BingeStatus::Answer(_)) => Ok(()),
        Ok(BingeStatus::Unsupported) => Err(off("unsupported")),
        Err(error) => Err(unreachable(&error)),
    }
}

fn unsupported(reason: &'static str) -> Json<Value> {
    Json(json!({"supported": false, "reason": reason}))
}

fn now() -> i64 {
    super::users::unix_now()
}

/// The show item `id`, with the ids Curator matches it by.
async fn show(state: &AppState, id: i64) -> Result<(Item, ShowIds), ApiError> {
    let item = state
        .store
        .get_item(id)
        .await?
        .filter(|item| item.kind == ItemKind::Show)
        .ok_or(ApiError::NotFound("show"))?;
    if item.tmdb_id.is_none() && item.imdb_id.is_none() {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "no_external_ids",
            "this show has no TMDB or IMDb id, so Curator cannot match it",
        ));
    }
    let ids = ShowIds {
        tmdb: item.tmdb_id,
        imdb: item.imdb_id.clone(),
    };
    Ok((item, ids))
}

/// The show item an episode, season or show belongs to.
async fn show_of(state: &AppState, item: &Item) -> Result<Option<Item>, ApiError> {
    let mut current = item.clone();
    for _ in 0..4 {
        if current.kind == ItemKind::Show {
            return Ok(Some(current));
        }
        let Some(parent) = current.parent_id else {
            return Ok(None);
        };
        match state.store.get_item(parent).await? {
            Some(parent) => current = parent,
            None => return Ok(None),
        }
    }
    Ok(None)
}

/// The open plans on the show, lowest id first, as last mirrored.
async fn plans_on(state: &AppState, show: &ShowIds) -> Result<Vec<BingePlanShow>, ApiError> {
    let mut plans = state
        .store
        .binge_plan_shows()
        .await?
        .into_iter()
        .filter(|plan| show.matches(plan))
        .collect::<Vec<_>>();
    plans.sort_by_key(|plan| plan.plan_id);
    Ok(plans)
}

/// The open plans `user` has a local member row in, with its state.
async fn memberships(
    state: &AppState,
    user: i64,
) -> Result<HashMap<i64, BingeMemberState>, ApiError> {
    let mut out = HashMap::new();
    for plan in state.store.binge_plan_shows().await? {
        if let Some(member) = state
            .store
            .binge_members(plan.plan_id)
            .await?
            .into_iter()
            .find(|member| member.user_id == user)
        {
            out.insert(plan.plan_id, member.state);
        }
    }
    Ok(out)
}

/// After a write: this node's cached reads of the show are stale, and the
/// poller should look at the plans soon.
fn changed(state: &AppState, show: &ShowIds) {
    state.binge.forget(show);
    state.watched.binge_wake();
}

fn episode_from(from: Option<BingeEpisode>) -> Result<BingeEpisode, ApiError> {
    let from = from.unwrap_or(BingeEpisode {
        season: 1,
        episode: 1,
    });
    if from.season < 0 || from.episode < 1 {
        return Err(ApiError::BadRequest(
            "from needs a season of 0 or more and an episode of 1 or more".into(),
        ));
    }
    Ok(from)
}

// ---------------------------------------------------------------------------
// Wire ids out
// ---------------------------------------------------------------------------

/// Keys whose values are wire ids of people.
fn wire_key(key: &str) -> bool {
    matches!(key, "user_id" | "waiting_for")
}

fn collect_wire(value: &Value, out: &mut HashSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                if wire_key(key) {
                    match value {
                        Value::String(wire) => {
                            out.insert(wire.clone());
                        }
                        Value::Array(items) => {
                            for item in items {
                                if let Value::String(wire) = item {
                                    out.insert(wire.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    collect_wire(value, out);
                }
            }
        }
        Value::Array(items) => items.iter().for_each(|item| collect_wire(item, out)),
        _ => {}
    }
}

/// Who may see a plan's requester.
struct Viewer<'a> {
    admin: bool,
    member_of: &'a HashMap<i64, BingeMemberState>,
}

fn local_id(map: &HashMap<String, Option<i64>>, wire: &str) -> Value {
    map.get(wire)
        .copied()
        .flatten()
        .map_or(Value::Null, Value::from)
}

fn rewrite(
    value: &mut Value,
    map: &HashMap<String, Option<i64>>,
    viewer: &Viewer<'_>,
    plan: Option<i64>,
) {
    match value {
        Value::Object(object) => {
            object.remove("issuer");
            object.remove("holder");
            object.remove("holder_ref");
            let plan = object.get("plan_id").and_then(Value::as_i64).or(plan);
            let may_see =
                viewer.admin || plan.is_some_and(|plan| viewer.member_of.contains_key(&plan));
            if !may_see {
                object.remove("requested_by");
            }
            for (key, value) in object.iter_mut() {
                if wire_key(key) {
                    *value = match value {
                        Value::String(wire) => local_id(map, wire),
                        Value::Array(items) => Value::Array(
                            items
                                .iter()
                                .map(|item| match item {
                                    Value::String(wire) => local_id(map, wire),
                                    _ => Value::Null,
                                })
                                .collect(),
                        ),
                        _ => Value::Null,
                    };
                } else {
                    rewrite(value, map, viewer, plan);
                }
            }
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| rewrite(item, map, viewer, plan)),
        _ => {}
    }
}

/// Curator's answer with every wire id turned into a local user id and what
/// the viewer may not see removed.
async fn localize(
    state: &AppState,
    answer: &Value,
    viewer: &Viewer<'_>,
) -> Result<Value, ApiError> {
    let mut wires = HashSet::new();
    collect_wire(answer, &mut wires);
    let mut map = HashMap::new();
    for wire in wires {
        let local = state
            .store
            .jellyfin_resolve_entity(JellyfinEntityKind::User, &wire)
            .await?;
        map.insert(wire, local);
    }
    let mut answer = answer.clone();
    rewrite(&mut answer, &map, viewer, None);
    Ok(answer)
}

// ---------------------------------------------------------------------------
// Local state laid over the reads
// ---------------------------------------------------------------------------

fn received(invitation: &BingeInvitation) -> Value {
    json!({
        "id": invitation.id,
        "show": invitation.show_item,
        "inviter": invitation.inviter,
        "plan_id": invitation.plan_id,
        "created_at": invitation.created_at,
    })
}

fn sent(invitation: &BingeInvitation) -> Value {
    json!({
        "id": invitation.id,
        "show": invitation.show_item,
        "invitee": invitation.invitee,
        "plan_id": invitation.plan_id,
        "created_at": invitation.created_at,
    })
}

/// The person's own binge state on this server: starts Curator has not
/// answered yet, plans they asked to join or are leaving, skips and
/// invitations. With `show`, only what concerns that show.
async fn overlay(state: &AppState, user: i64, show: Option<&Item>) -> Result<Value, ApiError> {
    let store = &state.store;
    let on_show = |item: i64| show.is_none_or(|show| show.id == item);
    let starting = store
        .binge_start_intents(user)
        .await?
        .into_iter()
        .filter(|intent| on_show(intent.show_item))
        .map(|intent| {
            json!({
                "show": intent.show_item,
                "from": intent.from,
                "at": intent.at,
                "accepted": intent.settled,
                "leaving": intent.left,
            })
        })
        .collect::<Vec<_>>();
    let plans = match show {
        Some(show) => plans_on(state, &ids_of(show))
            .await?
            .into_iter()
            .map(|plan| plan.plan_id)
            .collect::<HashSet<_>>(),
        None => store
            .binge_plan_shows()
            .await?
            .into_iter()
            .map(|plan| plan.plan_id)
            .collect(),
    };
    let member_of = memberships(state, user).await?;
    let asked = member_of
        .iter()
        .filter(|(plan, state)| plans.contains(plan) && **state == BingeMemberState::Requested)
        .map(|(plan, _)| *plan)
        .collect::<Vec<_>>();
    let joined = member_of
        .iter()
        .filter(|(plan, state)| plans.contains(plan) && **state == BingeMemberState::Active)
        .map(|(plan, _)| *plan)
        .collect::<Vec<_>>();
    let leaving = store
        .binge_leaving(user)
        .await?
        .into_iter()
        .filter(|plan| show.is_none() || plans.contains(plan))
        .collect::<Vec<_>>();
    let invitations = store
        .binge_invitation_list_for(user)
        .await?
        .iter()
        .filter(|invitation| on_show(invitation.show_item))
        .map(received)
        .collect::<Vec<_>>();
    let invited = store
        .binge_invitations_sent(user)
        .await?
        .iter()
        .filter(|invitation| on_show(invitation.show_item))
        .map(sent)
        .collect::<Vec<_>>();
    let mut skips = Vec::new();
    for (item, at) in store.binge_skips(user).await? {
        let keep = match show {
            None => true,
            Some(show) => match store.get_item(item).await? {
                Some(episode) => show_of(state, &episode)
                    .await?
                    .is_some_and(|found| found.id == show.id),
                None => false,
            },
        };
        if keep {
            skips.push(json!({"episode": item, "at": at}));
        }
    }
    Ok(json!({
        "starting": starting,
        "asked": asked,
        "joined": joined,
        "leaving": leaving,
        "invitations": invitations,
        "invited": invited,
        "skips": skips,
    }))
}

fn ids_of(item: &Item) -> ShowIds {
    ShowIds {
        tmdb: item.tmdb_id,
        imdb: item.imdb_id.clone(),
    }
}

// ---------------------------------------------------------------------------
// Reads
// ---------------------------------------------------------------------------

/// A plan entry's own show ids, if it names any.
fn ids_in(entry: &Value) -> ShowIds {
    ShowIds {
        tmdb: entry.get("tmdb").and_then(Value::as_i64),
        imdb: entry
            .get("imdb")
            .and_then(Value::as_str)
            .filter(|imdb| !imdb.is_empty())
            .map(str::to_owned),
    }
}

/// Each of the answer's `plans` and `open_plans` (the plans the owner opened
/// that the caller is not in) gains `show`: the local show item its plan is
/// for, or `null` when this server has no show with its ids. The ids come
/// from the entry itself, else from its `plan_shows` entry.
async fn plan_items(state: &AppState, answer: &mut Value) -> Result<(), ApiError> {
    let by_plan = answer
        .get("plan_shows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| Some((entry.get("plan_id")?.as_i64()?, ids_in(entry))))
        .collect::<HashMap<_, _>>();
    let mut found = HashMap::<ShowIds, Option<i64>>::new();
    for key in ["plans", "open_plans"] {
        let Some(plans) = answer.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        for plan in plans.iter_mut() {
            let mut ids = ids_in(plan);
            if ids.tmdb.is_none() && ids.imdb.is_none() {
                if let Some(listed) = plan
                    .get("plan_id")
                    .and_then(Value::as_i64)
                    .and_then(|id| by_plan.get(&id))
                {
                    ids = listed.clone();
                }
            }
            let item = match found.get(&ids).copied() {
                Some(item) => item,
                None if ids.tmdb.is_none() && ids.imdb.is_none() => None,
                None => {
                    let item = state
                        .store
                        .item_by_external_id(ItemKind::Show, ids.tmdb, ids.imdb.as_deref())
                        .await?
                        .map(|item| item.id);
                    found.insert(ids, item);
                    item
                }
            };
            if let Some(object) = plan.as_object_mut() {
                object.insert("show".into(), item.map_or(Value::Null, Value::from));
            }
        }
    }
    Ok(())
}

/// GET /api/v1/binge — the caller's open plans as Curator reports them
/// (`plans` and the opened plans they may join, `open_plans`, each with its
/// local `show` item id, and `plan_shows`), with
/// `me` (the caller's user id) and their own local state under `local`.
pub async fn overview(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    if let Some(reason) = off_reason(&state).await? {
        return Ok(unsupported(reason));
    }
    let answer = match state.binge.status(Some(user.id), None).await {
        Ok(BingeStatus::Answer(answer)) => answer,
        Ok(BingeStatus::Unsupported) => return Ok(unsupported("unsupported")),
        Err(error) => return Err(unreachable(&error)),
    };
    let member_of = memberships(&state, user.id).await?;
    let viewer = Viewer {
        admin: user.is_admin,
        member_of: &member_of,
    };
    let mut answer = localize(&state, &answer, &viewer).await?;
    plan_items(&state, &mut answer).await?;
    answer["supported"] = true.into();
    answer["me"] = user.id.into();
    answer["local"] = overlay(&state, user.id, None).await?;
    Ok(Json(answer))
}

/// GET /api/v1/binge/shows/{id} — the show's plan as Curator reports it,
/// with `me` (the caller's user id, to find their own `members` row) and
/// their own local state for the show under `local`.
pub async fn show_status(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    if let Some(reason) = off_reason(&state).await? {
        return Ok(unsupported(reason));
    }
    let (item, ids) = show(&state, id).await?;
    let answer = match state.binge.status(Some(user.id), Some(&ids)).await {
        Ok(BingeStatus::Answer(answer)) => answer,
        Ok(BingeStatus::Unsupported) => return Ok(unsupported("unsupported")),
        Err(error) => return Err(unreachable(&error)),
    };
    let member_of = memberships(&state, user.id).await?;
    let viewer = Viewer {
        admin: user.is_admin,
        member_of: &member_of,
    };
    let mut answer = localize(&state, &answer, &viewer).await?;
    answer["supported"] = true.into();
    answer["show"] = item.id.into();
    answer["me"] = user.id.into();
    answer["local"] = overlay(&state, user.id, Some(&item)).await?;
    Ok(Json(answer))
}

/// GET /api/v1/binge/people — the people the caller may invite to a plan:
/// every other user of this server (the set the start route accepts), as
/// `{id, username}` by username.
pub async fn people(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    if let Some(reason) = off_reason(&state).await? {
        return Ok(unsupported(reason));
    }
    let people = state
        .store
        .list_users()
        .await?
        .into_iter()
        .filter(|other| other.id != user.id)
        .map(|other| json!({"id": other.id, "username": other.username}))
        .collect::<Vec<_>>();
    Ok(Json(json!({"supported": true, "people": people})))
}

/// GET /api/v1/binge/invitations — invitations to the caller, and the
/// pending ones the caller sent.
pub async fn invitations(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<Value>, ApiError> {
    if let Some(reason) = off_reason(&state).await? {
        return Ok(unsupported(reason));
    }
    let received = state
        .store
        .binge_invitation_list_for(user.id)
        .await?
        .iter()
        .map(received)
        .collect::<Vec<_>>();
    let sent = state
        .store
        .binge_invitations_sent(user.id)
        .await?
        .iter()
        .map(sent)
        .collect::<Vec<_>>();
    Ok(Json(
        json!({"supported": true, "received": received, "sent": sent}),
    ))
}

// ---------------------------------------------------------------------------
// Writes
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartBody {
    #[serde(default)]
    pub from: Option<BingeEpisode>,
    #[serde(default)]
    pub invite: Vec<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FromBody {
    #[serde(default)]
    pub from: Option<BingeEpisode>,
}

/// POST /api/v1/binge/shows/{id}/start — start a plan on the show, inviting
/// up to [`MAX_INVITES`] people. 409 `plan_exists` when the show already has
/// an open plan (join it), `already_starting` while the caller's earlier
/// start is still on its way.
pub async fn start(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<Json<StartBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let from = episode_from(body.from)?;
    writable(&state).await?;
    let (item, ids) = show(&state, id).await?;
    let mut invitees = Vec::new();
    for invitee in body.invite {
        if invitee != user.id && !invitees.contains(&invitee) {
            invitees.push(invitee);
        }
    }
    if invitees.len() > MAX_INVITES {
        return Err(ApiError::BadRequest(format!(
            "a plan can invite at most {MAX_INVITES} people at the start"
        )));
    }
    for invitee in &invitees {
        if state.store.get_user(*invitee).await?.is_none() {
            return Err(ApiError::NotFound("user"));
        }
    }
    let invitations = invitees
        .iter()
        .map(|invitee| (uuid::Uuid::new_v4().to_string(), *invitee))
        .collect::<Vec<_>>();
    let start_id = uuid::Uuid::new_v4().to_string();
    let outcome = state
        .store
        .binge_start(&BingeStartRequest {
            start_id: &start_id,
            user_id: user.id,
            show_item: item.id,
            from,
            invitations: &invitations,
            at: now(),
        })
        .await?;
    match outcome {
        BingeStartOutcome::Started { invitations } => {
            changed(&state, &ids);
            Ok(Json(json!({"started": true, "invitations": invitations})))
        }
        BingeStartOutcome::PlanExists => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "plan_exists",
            "this show already has a binge plan; join it instead",
        )),
        BingeStartOutcome::AlreadyStarting => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "already_starting",
            "your plan for this show is still being started",
        )),
        BingeStartOutcome::NotStartable => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "not_startable",
            "a plan cannot be started on this show",
        )),
    }
}

/// POST /api/v1/binge/shows/{id}/join — ask to join the show's open plan
/// (or resume in it). 409 `no_open_plan` when it has none, and 409
/// `already_starting` while a start the caller withdrew on it is still being
/// taken back.
pub async fn join(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    body: Option<Json<FromBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let from = episode_from(body.from)?;
    writable(&state).await?;
    let (item, ids) = show(&state, id).await?;
    match state
        .store
        .binge_join(user.id, item.id, from, now())
        .await?
    {
        BingeJoinOutcome::Asked { plan_id } => {
            changed(&state, &ids);
            Ok(Json(json!({"asked": true, "plan_id": plan_id})))
        }
        BingeJoinOutcome::Leaving => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "already_starting",
            "your withdrawn plan for this show is still being taken back",
        )),
        BingeJoinOutcome::NoOpenPlan => Err(no_open_plan()),
    }
}

fn no_open_plan() -> ApiError {
    ApiError::typed(
        StatusCode::CONFLICT,
        "no_open_plan",
        "this show has no open binge plan",
    )
}

fn not_a_member() -> ApiError {
    ApiError::typed(
        StatusCode::FORBIDDEN,
        "not_a_member",
        "you are not in a binge plan for this show",
    )
}

/// POST /api/v1/binge/shows/{id}/leave — leave the show's plan, or withdraw
/// a start. 403 `not_a_member` when there is neither.
pub async fn leave(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    withdrawable(&state).await?;
    let (item, ids) = show(&state, id).await?;
    let answer = match state.store.binge_leave(user.id, item.id, now()).await? {
        BingeLeaveOutcome::Left { plans } => json!({"left": true, "plans": plans}),
        BingeLeaveOutcome::StartLeft | BingeLeaveOutcome::StartCancelled => {
            json!({"left": true, "start_withdrawn": true})
        }
        BingeLeaveOutcome::NotMember => return Err(not_a_member()),
    };
    changed(&state, &ids);
    Ok(Json(answer))
}

/// Whether `user` started `plan`: from the mirror's requester, or, before
/// the poller has recorded it, from an anonymous read of the show.
async fn is_requester(
    state: &AppState,
    user: &User,
    plan: &BingePlanShow,
    ids: &ShowIds,
) -> Result<bool, ApiError> {
    let Some(wire) = state
        .store
        .jellyfin_entity_ids(JellyfinEntityKind::User, &[user.id])
        .await?
        .into_iter()
        .next()
        .map(|id| id.wire_id)
    else {
        return Ok(false);
    };
    if let Some(requested_by) = &plan.requested_by {
        return Ok(*requested_by == wire);
    }
    match state.binge.status(None, Some(ids)).await {
        Ok(BingeStatus::Answer(answer)) => Ok(answer.get("plan_id").and_then(Value::as_i64)
            == Some(plan.plan_id)
            && answer
                .pointer("/requested_by/user_id")
                .and_then(Value::as_str)
                == Some(wire.as_str())),
        Ok(BingeStatus::Unsupported) => Err(off("unsupported")),
        Err(error) => Err(unreachable(&error)),
    }
}

/// POST /api/v1/binge/shows/{id}/end — end the show's plan. Its requester
/// may, and so may an admin (sent as such). 403 `not_requester` otherwise.
pub async fn end(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    writable(&state).await?;
    let (item, ids) = show(&state, id).await?;
    let plan = plans_on(&state, &ids)
        .await?
        .into_iter()
        .next()
        .ok_or_else(no_open_plan)?;
    let requester = is_requester(&state, &user, &plan, &ids).await?;
    if !requester && !user.is_admin {
        return Err(ApiError::typed(
            StatusCode::FORBIDDEN,
            "not_requester",
            "only the person who started this plan, or an admin, can end it",
        ));
    }
    let event = BingePlanEvent::End {
        plan_id: plan.plan_id,
        admin: !requester,
    };
    if !state
        .store
        .enqueue_plan_event(user.id, item.id, &event, now())
        .await?
    {
        return Err(no_open_plan());
    }
    changed(&state, &ids);
    Ok(Json(json!({"ending": true, "plan_id": plan.plan_id})))
}

/// The episode `id` and its show's ids.
async fn episode(state: &AppState, id: i64) -> Result<(Item, ShowIds), ApiError> {
    let item = state
        .store
        .get_item(id)
        .await?
        .filter(|item| item.kind == ItemKind::Episode)
        .ok_or(ApiError::NotFound("episode"))?;
    let show = show_of(state, &item)
        .await?
        .ok_or(ApiError::NotFound("episode"))?;
    Ok((item, ids_of(&show)))
}

/// POST /api/v1/binge/episodes/{id}/skip — an active member's *Skip this
/// episode*. Curator learns of it once; a repeat changes nothing.
pub async fn skip(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    writable(&state).await?;
    let (item, ids) = episode(&state, id).await?;
    if item.season_number.unwrap_or(0) <= 0 {
        return Err(ApiError::BadRequest(
            "specials are not part of a binge plan".into(),
        ));
    }
    let member_of = memberships(&state, user.id).await?;
    let active = plans_on(&state, &ids)
        .await?
        .iter()
        .any(|plan| member_of.get(&plan.plan_id) == Some(&BingeMemberState::Active));
    if !active {
        return Err(not_a_member());
    }
    let new = state.store.binge_skip(user.id, item.id, now()).await?;
    if new {
        changed(&state, &ids);
    }
    Ok(Json(json!({"skipped": true, "new": new})))
}

/// DELETE /api/v1/binge/episodes/{id}/skip — take a skip back. Curator is
/// told with an `unwatched`, so the episode waits for this person again.
pub async fn unskip(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<Value>, ApiError> {
    withdrawable(&state).await?;
    let (item, ids) = episode(&state, id).await?;
    let cleared = state
        .store
        .binge_skip_clear(user.id, item.id, now())
        .await?;
    if cleared {
        changed(&state, &ids);
    }
    Ok(Json(json!({"cleared": cleared})))
}

/// The caller's pending invitation `id`, or the uniform 404.
async fn invitation_to(state: &AppState, user: i64, id: &str) -> Result<BingeInvitation, ApiError> {
    state
        .store
        .binge_invitation_list_for(user)
        .await?
        .into_iter()
        .find(|invitation| invitation.id == id)
        .ok_or(ApiError::NotFound("invitation"))
}

fn invitation_ids(invitation: &BingeInvitation) -> ShowIds {
    ShowIds {
        tmdb: invitation.show_tmdb,
        imdb: invitation.show_imdb.clone(),
    }
}

fn answered(answer: InvitationAnswer) -> Result<Json<Value>, ApiError> {
    match answer {
        InvitationAnswer::Done { plan_id } => Ok(Json(json!({"done": true, "plan_id": plan_id}))),
        InvitationAnswer::NoOpenPlan => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "no_open_plan",
            "the plan has not opened yet; try again shortly",
        )),
        InvitationAnswer::NotPending => Err(ApiError::typed(
            StatusCode::CONFLICT,
            "not_pending",
            "this invitation was already answered or has expired",
        )),
        InvitationAnswer::NotFound => Err(ApiError::NotFound("invitation")),
    }
}

/// POST /api/v1/binge/invitations/{id}/accept — join the plan the
/// invitation is for.
pub async fn accept(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Option<Json<FromBody>>,
) -> Result<Json<Value>, ApiError> {
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let from = episode_from(body.from)?;
    writable(&state).await?;
    let invitation = invitation_to(&state, user.id, &id).await?;
    let answer = state
        .store
        .binge_invitation_accept(&id, user.id, from, now(), true)
        .await?;
    if matches!(answer, InvitationAnswer::Done { .. }) {
        changed(&state, &invitation_ids(&invitation));
    }
    answered(answer)
}

/// POST /api/v1/binge/invitations/{id}/decline — turn an invitation down.
/// Nothing is sent to Curator.
pub async fn decline(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    withdrawable(&state).await?;
    let invitation = invitation_to(&state, user.id, &id).await?;
    let answer = state.store.binge_invitation_decline(&id, user.id).await?;
    if matches!(answer, InvitationAnswer::Done { .. }) {
        state.binge.forget(&invitation_ids(&invitation));
    }
    answered(answer)
}

/// DELETE /api/v1/binge/invitations/{id} — the inviter takes back a pending
/// invitation.
pub async fn withdraw(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    withdrawable(&state).await?;
    if !state.store.binge_invitation_withdraw(&id, user.id).await? {
        return Err(ApiError::NotFound("invitation"));
    }
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod fixture_shape_tests {
    use super::*;
    use plurx_core::store::binge::BingeInvitationState;

    fn keys(value: &Value) -> Vec<String> {
        let mut keys: Vec<String> = value
            .as_object()
            .expect("an object")
            .keys()
            .cloned()
            .collect();
        keys.sort();
        keys
    }

    fn fixture(name: &str) -> Value {
        let text = match name {
            "show-invited" => include_str!("../../../../tests/contracts/binge/show-invited.json"),
            "show-member-active" => {
                include_str!("../../../../tests/contracts/binge/show-member-active.json")
            }
            _ => unreachable!("no such fixture"),
        };
        serde_json::from_str(text).expect("fixture")
    }

    /// The `local` entries the web, Apple and Android screens decode
    /// (tests/contracts/binge) carry exactly the keys this route sends.
    #[test]
    fn local_invitation_entries_match_the_shared_fixtures() {
        let invitation = BingeInvitation {
            id: "inv-1".into(),
            show_item: 100,
            show_tmdb: Some(95_396),
            show_imdb: None,
            inviter: 3,
            invitee: 2,
            plan_id: Some(41),
            created_at: 1_765_500_000,
            state: BingeInvitationState::Pending,
        };
        assert_eq!(
            keys(&received(&invitation)),
            keys(&fixture("show-invited")["local"]["invitations"][0]),
            "a received invitation"
        );
        assert_eq!(
            keys(&sent(&invitation)),
            keys(&fixture("show-member-active")["local"]["invited"][0]),
            "a sent invitation"
        );
    }
}
