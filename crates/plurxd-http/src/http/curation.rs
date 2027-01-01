//! Custom tags, saved rows and the Home layout over HTTP
//! (docs/features/CUSTOM-TAGS-PLAN.md §3–§4).
//!
//! The store enforces *visibility* (household plus the caller's own); this
//! module decides *who may change what*: a private tag or row is its
//! owner's, a household one needs the `manage_tags` grant, and admins hold
//! every grant. Nothing here is copied into the Jellyfin, Plex or
//! shared-library DTOs — those build their own and never read curation.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use futures_util::future::try_join_all;
use plurx_core::curation::{
    clean_color, clean_row_title, clean_suggest_terms, clean_tag_name, parse_row_key, tag_key,
    Grant, HomeEntry, HomeLayout, HomeScope, LibraryRef, NewTag, Place, RowRewrite, RowSort,
    RowSpec, RuleQuery, SavedRow, Scope, Tag, TagEdit, TagSource, Term, BUILTIN_HOME, DESTINATIONS,
    LEGACY_LIBRARIES, MAX_BULK_ITEMS, SHORTCUTS, TAG_COLORS,
};
use plurx_core::domain::{Item, ItemKind, ItemPresence, Library, User, WatchState};
use plurx_core::sharing::SourceId;
use plurx_core::store::keys;
use plurxd_catalog_http::curation::{
    split_tag_query, ForceQuery, GridTagFilter, ItemIdsResponse, ItemTagsBody, MembersBody,
    MergeBody, PageQuery, ReviewBody, TagPatch,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::dto::ItemDto;
use super::error::ApiError;
use super::extract::{AdminUser, AuthUser, ReadAfter};
use super::shared_library;
use crate::state::AppState;

const PAGE_MAX: i64 = 200;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn today() -> i64 {
    now_ms() / 86_400_000
}

/// Admins hold every grant; everyone else holds what was granted.
pub(crate) async fn can_curate(state: &AppState, user: &User) -> Result<bool, ApiError> {
    if user.is_admin {
        return Ok(true);
    }
    Ok(state
        .store
        .user_grants(user.id)
        .await?
        .contains(&Grant::ManageTags))
}

fn may_edit(owner: Option<i64>, user: &User, curate: bool) -> bool {
    match owner {
        Some(owner) => owner == user.id,
        None => curate,
    }
}

async fn visible_tag(state: &AppState, user: &User, id: i64) -> Result<Tag, ApiError> {
    state
        .store
        .curation_tag(id)
        .await?
        .filter(|tag| tag.visible_to(user.id))
        .ok_or(ApiError::NotFound("tag"))
}

async fn editable_tag(state: &AppState, user: &User, id: i64) -> Result<Tag, ApiError> {
    let tag = visible_tag(state, user, id).await?;
    if !may_edit(tag.owner_user_id, user, can_curate(state, user).await?) {
        return Err(ApiError::Forbidden);
    }
    Ok(tag)
}

fn bad(message: String) -> ApiError {
    ApiError::BadRequest(message)
}

// ---------------------------------------------------------------------------
// Items: hydrate ids into the same cards a library grid returns.
// ---------------------------------------------------------------------------

/// Item ids → grid cards, in the given order, with the caller's watch state,
/// container rollups and resolution badges. Ids that vanished are dropped.
pub(crate) async fn item_cards(
    state: &AppState,
    user_id: i64,
    ids: &[i64],
    read_after: ReadAfter,
) -> Result<Vec<ItemDto>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let items: Vec<Item> = try_join_all(ids.iter().map(|id| state.catalogue.get_item(*id)))
        .await?
        .into_iter()
        .flatten()
        .collect();
    let item_ids: Vec<i64> = items.iter().map(|i| i.id).collect();
    let container_ids: Vec<i64> = items
        .iter()
        .filter(|i| super::browse::is_rollup_container(i.kind))
        .map(|i| i.id)
        .collect();
    let badged: Vec<i64> = items
        .iter()
        .filter(|i| i.kind.carries_resolution())
        .map(|i| i.id)
        .collect();
    let (summary, heights) = tokio::try_join!(
        async {
            state
                .catalogue
                .watch_summary(user_id, &item_ids, &container_ids, read_after.0)
                .await
                .map_err(ApiError::from)
        },
        async {
            state
                .catalogue
                .item_max_heights(&badged)
                .await
                .map_err(ApiError::from)
        },
    )?;
    let watch: HashMap<i64, WatchState> = summary.watch.into_iter().collect();
    let rollups = summary.rollups;
    Ok(items
        .into_iter()
        .map(|item| {
            let id = item.id;
            ItemDto::from(item)
                .with_watch(watch.get(&id).copied())
                .with_rollup(rollups.get(&id).copied())
                .with_resolution(heights.get(&id).copied())
        })
        .collect())
}

#[derive(Serialize)]
pub struct ItemPage {
    pub items: Vec<ItemDto>,
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
}

async fn rule_page(
    state: &AppState,
    user: &User,
    spec: &RowSpec,
    page: (i64, i64),
    presence: ItemPresence,
    top_level_only: bool,
    read_after: ReadAfter,
) -> Result<ItemPage, ApiError> {
    let (offset, limit) = page;
    let query = RuleQuery {
        viewer: user.id,
        spec,
        only_items: None,
        top_level_only,
        day: today(),
        presence,
    };
    let ids = state.store.rule_items(&query, offset, limit).await?;
    Ok(ItemPage {
        items: item_cards(state, user.id, &ids.item_ids, read_after).await?,
        total: ids.total,
        offset,
        limit,
    })
}

// ---------------------------------------------------------------------------
// Tags
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct TagDto {
    pub id: i64,
    pub name: String,
    pub scope: Scope,
    pub color: String,
    pub suggest_terms: Vec<String>,
    pub archived: bool,
    pub item_count: i64,
    /// Whether the caller may rename it, apply it, or review its suggestions.
    pub editable: bool,
}

fn tag_dto(tag: Tag, user: &User, curate: bool) -> TagDto {
    TagDto {
        editable: may_edit(tag.owner_user_id, user, curate),
        scope: tag.scope(),
        archived: tag.archived_at_ms.is_some(),
        id: tag.id,
        name: tag.name,
        color: tag.color,
        suggest_terms: tag.suggest_terms,
        item_count: tag.item_count,
    }
}

#[derive(Serialize)]
pub struct TagsResponse {
    pub tags: Vec<TagDto>,
    pub can_manage_household: bool,
    pub colors: &'static [&'static str],
}

/// GET /api/v1/tags — household tags and the caller's own, by name.
pub async fn list_tags(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<TagsResponse>, ApiError> {
    let curate = can_curate(&state, &user).await?;
    let tags = state.store.visible_tags(user.id).await?;
    Ok(Json(TagsResponse {
        tags: tags
            .into_iter()
            .map(|t| tag_dto(t, &user, curate))
            .collect(),
        can_manage_household: curate,
        colors: &TAG_COLORS,
    }))
}

#[derive(Deserialize)]
pub struct NewTagBody {
    pub name: String,
    pub color: Option<String>,
    pub scope: Option<Scope>,
}

/// POST /api/v1/tags — create. A household tag needs `manage_tags`.
pub async fn create_tag(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Json(body): Json<NewTagBody>,
) -> Result<(StatusCode, Json<TagDto>), ApiError> {
    let curate = can_curate(&state, &user).await?;
    let scope = body.scope.unwrap_or(Scope::Private);
    if scope == Scope::Household && !curate {
        return Err(ApiError::Forbidden);
    }
    let name = clean_tag_name(&body.name).map_err(bad)?;
    let color = clean_color(body.color.as_deref()).map_err(bad)?;
    let owner = (scope == Scope::Private).then_some(user.id);
    let created = state
        .store
        .create_tag(
            &NewTag {
                name,
                owner_user_id: owner,
                color,
                created_by: user.id,
            },
            now_ms(),
        )
        .await?
        .ok_or_else(|| ApiError::Conflict("A tag with that name already exists.".into()))?;
    Ok((StatusCode::CREATED, Json(tag_dto(created, &user, curate))))
}

/// PATCH /api/v1/tags/{id} — rename, recolour, archive, set suggestion terms.
pub async fn update_tag(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(patch): Json<TagPatch>,
) -> Result<Json<TagDto>, ApiError> {
    let tag = editable_tag(&state, &user, id).await?;
    let mut edit = TagEdit::default();
    if let Some(name) = patch.name {
        let name = clean_tag_name(&name).map_err(bad)?;
        let key = tag_key(&name);
        let clash = state
            .store
            .visible_tags(user.id)
            .await?
            .into_iter()
            .any(|t| t.id != id && t.owner_user_id == tag.owner_user_id && tag_key(&t.name) == key);
        if clash {
            return Err(ApiError::Conflict(
                "A tag with that name already exists.".into(),
            ));
        }
        edit.name = Some(name);
    }
    if let Some(color) = patch.color {
        edit.color = Some(clean_color(Some(&color)).map_err(bad)?);
    }
    if let Some(terms) = patch.suggest_terms {
        edit.suggest_terms = Some(clean_suggest_terms(&terms).map_err(bad)?);
    }
    if let Some(archived) = patch.archived {
        edit.archived_at_ms = Some(archived.then(now_ms));
    }
    let updated = state
        .store
        .update_tag(id, &edit)
        .await?
        .ok_or(ApiError::NotFound("tag"))?;
    Ok(Json(tag_dto(
        updated,
        &user,
        can_curate(&state, &user).await?,
    )))
}

/// Swap one tag for another in a rule (a merge). `None` when what is left
/// would not validate — the row should go rather than change meaning.
fn rewrite_rule(spec: &RowSpec, from: i64, into: Option<i64>) -> Option<RowSpec> {
    let map = |terms: &[Term]| -> Vec<Term> {
        let mut out = Vec::new();
        for term in terms {
            let next = match term {
                Term::Tag(id) if *id == from => into.map(Term::Tag),
                other => Some(other.clone()),
            };
            if let Some(next) = next {
                if !out.contains(&next) {
                    out.push(next);
                }
            }
        }
        out
    };
    let mut spec = RowSpec {
        all_of: map(&spec.all_of),
        any_of: map(&spec.any_of),
        none_of: map(&spec.none_of),
        ..spec.clone()
    };
    spec.validate().ok().map(|()| spec)
}

/// DELETE /api/v1/tags/{id} — refused while rows use it unless `?force=1`.
/// Rows are left as they are: a condition on a deleted tag matches nothing
/// (an `all_of` row empties and leaves Home, `any_of`/`none_of` lose one
/// term), so a delete can never widen a row, and nobody else's private row
/// is rewritten or named. Archiving is the gentler answer and the UI offers it.
pub async fn delete_tag(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<ForceQuery>,
) -> Result<StatusCode, ApiError> {
    editable_tag(&state, &user, id).await?;
    let rows = state.store.rows_naming_tag(id).await?;
    if !rows.is_empty() && !q.is_forced() {
        let titles: Vec<&str> = rows
            .iter()
            .filter(|r| r.visible_to(user.id))
            .map(|r| r.title.as_str())
            .collect();
        let others = rows.len() - titles.len();
        let mut named = titles.join(", ");
        if others > 0 {
            if !named.is_empty() {
                named.push_str(", and ");
            }
            named.push_str(&format!(
                "{others} other person's row{}",
                if others == 1 { "" } else { "s" }
            ));
        }
        return Err(ApiError::Typed {
            status: StatusCode::CONFLICT,
            code: "tag_in_use",
            message: format!(
                "Used by {} Home row{}: {named}. Archive it instead, or delete anyway.",
                rows.len(),
                if rows.len() == 1 { "" } else { "s" },
            ),
        });
    }
    state.store.delete_tag(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// POST /api/v1/tags/{id}/merge — move everything onto `into` and delete
/// this tag. Both must be editable and in the same scope, so a merge can
/// never publish a private tag's titles to the household.
pub async fn merge_tag(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<MergeBody>,
) -> Result<Json<TagDto>, ApiError> {
    if body.into == id {
        return Err(bad("A tag cannot be merged into itself.".into()));
    }
    let from = editable_tag(&state, &user, id).await?;
    let into = editable_tag(&state, &user, body.into).await?;
    if from.owner_user_id != into.owner_user_id {
        return Err(bad("Only tags in the same scope can be merged.".into()));
    }
    let rows: Vec<RowRewrite> = state
        .store
        .rows_naming_tag(id)
        .await?
        .into_iter()
        .map(|row| RowRewrite {
            id: row.id,
            title: row.title,
            spec: rewrite_rule(&row.spec, id, Some(body.into)),
        })
        .collect();
    state
        .store
        .merge_tags(id, body.into, &rows, now_ms())
        .await?;
    let merged = visible_tag(&state, &user, body.into).await?;
    Ok(Json(tag_dto(
        merged,
        &user,
        can_curate(&state, &user).await?,
    )))
}

#[derive(Serialize)]
pub struct ItemTagsResponse {
    pub tags: Vec<TagDto>,
}

async fn item_tags_for(
    state: &AppState,
    user: &User,
    item_id: i64,
) -> Result<Vec<TagDto>, ApiError> {
    let curate = can_curate(state, user).await?;
    let on: BTreeSet<i64> = state
        .store
        .item_tag_ids(user.id, item_id)
        .await?
        .into_iter()
        .collect();
    Ok(state
        .store
        .visible_tags(user.id)
        .await?
        .into_iter()
        .filter(|t| on.contains(&t.id))
        .map(|t| tag_dto(t, user, curate))
        .collect())
}

/// GET /api/v1/items/{id}/tags — the caller-visible tags on one title.
pub async fn item_tags(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ItemTagsResponse>, ApiError> {
    Ok(Json(ItemTagsResponse {
        tags: item_tags_for(&state, &user, id).await?,
    }))
}

/// Which titles a tag can be put on: the store's `taggable_titles!`, asked
/// before the write so a title it would skip is refused instead of ignored.
fn check_taggable(kind: ItemKind, parent_id: Option<i64>) -> Result<(), ApiError> {
    match kind {
        ItemKind::Movie
        | ItemKind::Show
        | ItemKind::Book
        | ItemKind::Audiobook
        | ItemKind::Video => Ok(()),
        ItemKind::Season | ItemKind::Episode => Err(bad(
            "Tag the show; its seasons and episodes follow it.".into(),
        )),
        ItemKind::Folder | ItemKind::Photo if parent_id.is_none() => Ok(()),
        ItemKind::Folder | ItemKind::Photo => {
            Err(bad("Tag the top folder this belongs to.".into()))
        }
    }
}

/// PUT /api/v1/items/{id}/tags — make the caller-*editable* tags on the
/// title exactly `tag_ids`. Tags the caller can see but not edit are left
/// as they are, so a viewer's checklist can never strip a household tag.
pub async fn put_item_tags(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<ItemTagsBody>,
) -> Result<Json<ItemTagsResponse>, ApiError> {
    let item = state
        .catalogue
        .get_item(id)
        .await?
        .ok_or(ApiError::NotFound("item"))?;
    check_taggable(item.kind, item.parent_id)?;
    let curate = can_curate(&state, &user).await?;
    let wanted: BTreeSet<i64> = body.tag_ids.into_iter().collect();
    let on: BTreeSet<i64> = state
        .store
        .item_tag_ids(user.id, id)
        .await?
        .into_iter()
        .collect();
    let tags = state.store.visible_tags(user.id).await?;
    let known: BTreeSet<i64> = tags.iter().map(|t| t.id).collect();
    if let Some(unknown) = wanted.iter().find(|t| !known.contains(t)) {
        return Err(bad(format!("Unknown tag {unknown}.")));
    }
    // Adding a tag the caller may see but not edit is refused before
    // anything is written.
    if wanted.iter().any(|t| {
        !on.contains(t)
            && tags
                .iter()
                .any(|tag| tag.id == *t && !may_edit(tag.owner_user_id, &user, curate))
    }) {
        return Err(ApiError::Forbidden);
    }
    let editable: BTreeSet<i64> = tags
        .iter()
        .filter(|t| may_edit(t.owner_user_id, &user, curate))
        .map(|t| t.id)
        .collect();
    let changed = |to: &BTreeSet<i64>, from: &BTreeSet<i64>| -> Vec<i64> {
        to.difference(from)
            .filter(|t| editable.contains(t))
            .copied()
            .collect()
    };
    let (add, remove) = (changed(&wanted, &on), changed(&on, &wanted));
    if !add.is_empty() || !remove.is_empty() {
        state
            .store
            .set_item_tags(id, &add, &remove, user.id, TagSource::Manual, now_ms())
            .await?;
    }
    Ok(Json(ItemTagsResponse {
        tags: item_tags_for(&state, &user, id).await?,
    }))
}

/// POST /api/v1/tags/{id}/items — bulk add/remove (a grid selection, or
/// "select all N matching").
pub async fn tag_members(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<MembersBody>,
) -> Result<Json<TagDto>, ApiError> {
    editable_tag(&state, &user, id).await?;
    if body.add.len() + body.remove.len() > MAX_BULK_ITEMS {
        return Err(bad(format!("At most {MAX_BULK_ITEMS} titles per request.")));
    }
    state
        .store
        .set_tag_members(
            id,
            &body.add,
            &body.remove,
            user.id,
            TagSource::Manual,
            now_ms(),
        )
        .await?;
    let tag = visible_tag(&state, &user, id).await?;
    Ok(Json(tag_dto(tag, &user, can_curate(&state, &user).await?)))
}

/// A grid sort name as a rule sort. Sorts a rule cannot express (resolution,
/// recorded) and absent or unknown names take `fallback`.
fn row_sort(sort: Option<&str>, fallback: RowSort) -> RowSort {
    match sort.unwrap_or("") {
        "added" => RowSort::Added,
        "year" | "released" => RowSort::Released,
        "title" => RowSort::Title,
        "shuffle_daily" => RowSort::ShuffleDaily,
        "recently_tagged" => RowSort::RecentlyTagged,
        _ => fallback,
    }
}

/// GET /api/v1/tags/{id}/items — the titles carrying one tag (the tag page).
pub async fn tag_items(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    read_after: ReadAfter,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Json<ItemPage>, ApiError> {
    visible_tag(&state, &user, id).await?;
    let (offset, limit) = q.window();
    let spec = RowSpec {
        all_of: vec![Term::Tag(id)],
        sort: row_sort(q.sort.as_deref(), RowSort::RecentlyTagged),
        ..Default::default()
    };
    Ok(Json(
        rule_page(
            &state,
            &user,
            &spec,
            (offset, limit),
            ItemPresence::Everything,
            false,
            read_after,
        )
        .await?,
    ))
}

/// GET /api/v1/tags/{id}/item-ids — every title carrying one tag, ids only:
/// what a client that already holds the library needs to filter it.
pub async fn tag_item_ids(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<ItemIdsResponse>, ApiError> {
    visible_tag(&state, &user, id).await?;
    let spec = RowSpec {
        all_of: vec![Term::Tag(id)],
        sort: RowSort::Title,
        ..Default::default()
    };
    let query = RuleQuery {
        viewer: user.id,
        spec: &spec,
        only_items: None,
        top_level_only: false,
        day: 0,
        presence: ItemPresence::Everything,
    };
    // Every id, a page at a time: a client filtering a library it already
    // holds is wrong if this list is silently cut short.
    let step = i64::try_from(MAX_BULK_ITEMS * 4).unwrap_or(i64::MAX);
    let mut item_ids = Vec::new();
    loop {
        let offset = i64::try_from(item_ids.len()).unwrap_or(i64::MAX);
        let page = state.store.rule_items(&query, offset, step).await?;
        let got = page.item_ids.len();
        item_ids.extend(page.item_ids);
        if i64::try_from(got).unwrap_or(0) < step {
            break;
        }
    }
    Ok(Json(ItemIdsResponse::new(item_ids)))
}

#[derive(Serialize)]
pub struct SuggestionDto {
    pub item: ItemDto,
    /// The classifier terms that matched, so a broad keyword can be judged.
    pub matched: Vec<String>,
}

#[derive(Serialize)]
pub struct SuggestionsResponse {
    pub suggestions: Vec<SuggestionDto>,
    pub total: i64,
    pub offset: i64,
    pub limit: i64,
}

/// GET /api/v1/tags/{id}/suggestions — the review queue. Nothing in it is
/// tagged until someone accepts it.
pub async fn tag_suggestions(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    read_after: ReadAfter,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Json<SuggestionsResponse>, ApiError> {
    editable_tag(&state, &user, id).await?;
    let (offset, limit) = q.window();
    let found = state.store.tag_suggestions(id, offset, limit).await?;
    let ids: Vec<i64> = found.suggestions.iter().map(|s| s.item_id).collect();
    let mut cards: HashMap<i64, ItemDto> = item_cards(&state, user.id, &ids, read_after)
        .await?
        .into_iter()
        .map(|c| (c.id, c))
        .collect();
    Ok(Json(SuggestionsResponse {
        suggestions: found
            .suggestions
            .into_iter()
            .filter_map(|s| {
                cards.remove(&s.item_id).map(|item| SuggestionDto {
                    item,
                    matched: s.matched,
                })
            })
            .collect(),
        total: found.total,
        offset,
        limit,
    }))
}

/// POST /api/v1/tags/{id}/suggestions — accept, reject or restore.
pub async fn review_suggestions(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<ReviewBody>,
) -> Result<Json<TagDto>, ApiError> {
    editable_tag(&state, &user, id).await?;
    let mut accept = body.accept;
    if body.accept_all {
        let limit = i64::try_from(MAX_BULK_ITEMS).unwrap_or(i64::MAX);
        let all = state.store.tag_suggestions(id, 0, limit).await?;
        accept.extend(all.suggestions.into_iter().map(|s| s.item_id));
    }
    if accept.len() + body.reject.len() + body.restore.len() > MAX_BULK_ITEMS * 2 {
        return Err(bad("Too many titles in one review.".into()));
    }
    let now = now_ms();
    if !body.reject.is_empty() || !body.restore.is_empty() {
        state
            .store
            .set_suggestion_rejections(id, &body.reject, &body.restore, user.id, now)
            .await?;
    }
    if !accept.is_empty() {
        state
            .store
            .set_tag_members(id, &accept, &[], user.id, TagSource::Suggestion, now)
            .await?;
    }
    let tag = visible_tag(&state, &user, id).await?;
    Ok(Json(tag_dto(tag, &user, can_curate(&state, &user).await?)))
}

#[derive(Serialize)]
pub struct ItemsResponse {
    pub items: Vec<ItemDto>,
}

/// GET /api/v1/tags/{id}/rejected — rejected suggestions, newest first.
pub async fn rejected_items(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    read_after: ReadAfter,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Json<ItemsResponse>, ApiError> {
    editable_tag(&state, &user, id).await?;
    let (offset, limit) = q.window();
    let ids = state.store.rejected_items(id, offset, limit).await?;
    Ok(Json(ItemsResponse {
        items: item_cards(&state, user.id, &ids, read_after).await?,
    }))
}

// ---------------------------------------------------------------------------
// Grid filters and `tag:` search
// ---------------------------------------------------------------------------

/// A library grid narrowed by tags (`tags=1,2&tag_mode=any|all&not_tags=3`),
/// optionally by genre. `None` when no tag parameter was given, so the
/// grid's own path answers exactly as before.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn tag_filtered_grid(
    state: &AppState,
    user: &User,
    library_id: i64,
    tags: Option<&str>,
    tag_mode: Option<&str>,
    not_tags: Option<&str>,
    genre: Option<&str>,
    sort: Option<&str>,
    presence: ItemPresence,
    facts: bool,
    offset: i64,
    limit: i64,
    read_after: ReadAfter,
) -> Result<Option<ItemPage>, ApiError> {
    let Some(GridTagFilter {
        tags,
        not_tags,
        match_all,
    }) = GridTagFilter::parse(tags, tag_mode, not_tags, sort).map_err(bad)?
    else {
        return Ok(None);
    };
    if tags.len().max(not_tags.len()) > plurx_core::curation::MAX_TERMS_PER_GROUP {
        return Err(bad(format!(
            "At most {} tags per filter.",
            plurx_core::curation::MAX_TERMS_PER_GROUP
        )));
    }
    let terms: Vec<Term> = tags.into_iter().map(Term::Tag).collect();
    let mut spec = RowSpec {
        libraries: vec![library_id],
        none_of: not_tags.into_iter().map(Term::Tag).collect(),
        sort: row_sort(sort, RowSort::Title),
        ..Default::default()
    };
    if match_all {
        spec.all_of = terms;
    } else {
        spec.any_of = terms;
    }
    if let Some(genre) = genre {
        spec.all_of.push(Term::Genre(genre.to_owned()));
    }
    let mut page = rule_page(
        state,
        user,
        &spec,
        (offset, limit),
        presence,
        true,
        read_after,
    )
    .await?;
    if facts {
        // The same opt-in spec columns the unfiltered grid gives.
        let file_backed: Vec<i64> = page
            .items
            .iter()
            .filter(|i| {
                matches!(
                    i.kind,
                    ItemKind::Movie | ItemKind::Video | ItemKind::Book | ItemKind::Audiobook
                )
            })
            .map(|i| i.id)
            .collect();
        let mut media = state.catalogue.item_media_facts(&file_backed).await?;
        page.items = std::mem::take(&mut page.items)
            .into_iter()
            .map(|dto| {
                let facts = media.remove(&dto.id);
                dto.with_media(facts)
            })
            .collect();
    }
    Ok(Some(page))
}

/// Answer a search that names tags. `None` when it names none, so ordinary
/// search is untouched. A tag name nobody can see matches nothing.
pub(crate) async fn tag_search(
    state: &AppState,
    user: &User,
    query: &str,
    limit: i64,
    read_after: ReadAfter,
) -> Result<Option<Vec<ItemDto>>, ApiError> {
    let (text, named) = split_tag_query(query);
    if named.is_empty() {
        return Ok(None);
    }
    let visible = state.store.visible_tags(user.id).await?;
    let mut spec = RowSpec {
        sort: RowSort::Title,
        ..Default::default()
    };
    for (negate, name) in named {
        let key = tag_key(&name);
        let ids: Vec<i64> = visible
            .iter()
            .filter(|t| tag_key(&t.name) == key)
            .map(|t| t.id)
            .collect();
        if ids.is_empty() {
            if negate {
                continue;
            }
            return Ok(Some(Vec::new()));
        }
        // A name can be both a household and a private tag; the reader's
        // own wins, so each name is one condition and `tag:a tag:b` stays AND.
        let id = visible
            .iter()
            .filter(|t| ids.contains(&t.id))
            .max_by_key(|t| t.owner_user_id.is_some())
            .map_or(ids[0], |t| t.id);
        if negate {
            spec.none_of.push(Term::Tag(id));
        } else {
            spec.all_of.push(Term::Tag(id));
        }
    }
    if spec.all_of.is_empty() && spec.any_of.is_empty() {
        spec.kinds = vec!["movie".into(), "show".into()];
    }
    if text.trim().is_empty() {
        return Ok(Some(
            rule_page(
                state,
                user,
                &spec,
                (0, limit),
                ItemPresence::OnDisk,
                false,
                read_after,
            )
            .await?
            .items,
        ));
    }
    let hits = state.catalogue.search_items(&text, PAGE_MAX).await?;
    let hit_ids: Vec<i64> = hits.iter().map(|h| h.item.id).collect();
    let query = RuleQuery {
        viewer: user.id,
        spec: &spec,
        only_items: Some(&hit_ids),
        top_level_only: false,
        day: today(),
        presence: ItemPresence::Everything,
    };
    let kept: BTreeSet<i64> = state
        .store
        .rule_items(&query, 0, PAGE_MAX)
        .await?
        .item_ids
        .into_iter()
        .collect();
    let ordered: Vec<i64> = hit_ids
        .into_iter()
        .filter(|id| kept.contains(id))
        .take(usize::try_from(limit).unwrap_or(usize::MAX))
        .collect();
    Ok(Some(
        item_cards(state, user.id, &ordered, read_after).await?,
    ))
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Serialize)]
pub struct RowDto {
    pub id: i64,
    pub title: String,
    pub scope: Scope,
    pub spec: RowSpec,
    pub editable: bool,
}

fn row_dto(row: SavedRow, user: &User, curate: bool) -> RowDto {
    RowDto {
        editable: may_edit(row.owner_user_id, user, curate),
        scope: if row.owner_user_id.is_some() {
            Scope::Private
        } else {
            Scope::Household
        },
        id: row.id,
        title: row.title,
        spec: row.spec,
    }
}

#[derive(Serialize)]
pub struct RowsResponse {
    pub rows: Vec<RowDto>,
    pub can_manage_household: bool,
}

/// GET /api/v1/rows — household rows and the caller's own.
pub async fn list_rows(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<RowsResponse>, ApiError> {
    let curate = can_curate(&state, &user).await?;
    let rows = state.store.visible_rows(user.id).await?;
    Ok(Json(RowsResponse {
        rows: rows
            .into_iter()
            .map(|r| row_dto(r, &user, curate))
            .collect(),
        can_manage_household: curate,
    }))
}

/// A rule may only name tags its viewers could see: a household row naming
/// someone's private tag would show its titles to nobody but leak the id.
async fn check_rule(
    state: &AppState,
    user: &User,
    spec: &mut RowSpec,
    scope: Scope,
) -> Result<(), ApiError> {
    spec.validate().map_err(bad)?;
    let visible = state.store.visible_tags(user.id).await?;
    for id in spec.tag_ids() {
        let tag = visible
            .iter()
            .find(|t| t.id == id)
            .ok_or_else(|| bad(format!("Unknown tag {id}.")))?;
        if scope == Scope::Household && tag.owner_user_id.is_some() {
            return Err(bad(format!(
                "Household rows can only use household tags; “{}” is private.",
                tag.name
            )));
        }
    }
    let libraries = state.catalogue.list_libraries().await?;
    if let Some(missing) = spec
        .libraries
        .iter()
        .find(|id| !libraries.iter().any(|l| l.id == **id))
    {
        return Err(bad(format!("Unknown library {missing}.")));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct NewRowBody {
    pub title: String,
    pub spec: RowSpec,
    pub scope: Option<Scope>,
}

/// POST /api/v1/rows — save a row. A household row needs `manage_tags`.
pub async fn create_row(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Json(mut body): Json<NewRowBody>,
) -> Result<(StatusCode, Json<LayoutRowDto>), ApiError> {
    let curate = can_curate(&state, &user).await?;
    let scope = body.scope.unwrap_or(Scope::Private);
    if scope == Scope::Household && !curate {
        return Err(ApiError::Forbidden);
    }
    let title = clean_row_title(&body.title).map_err(bad)?;
    check_rule(&state, &user, &mut body.spec, scope).await?;
    let owner = (scope == Scope::Private).then_some(user.id);
    let row = state
        .store
        .create_row(owner, &title, &body.spec, user.id, now_ms())
        .await?;
    let tags = state.store.visible_tags(user.id).await?;
    Ok((
        StatusCode::CREATED,
        Json(layout_row(&state, &user, row, &tags, curate).await?),
    ))
}

async fn editable_row(state: &AppState, user: &User, id: i64) -> Result<SavedRow, ApiError> {
    let row = state
        .store
        .curation_row(id)
        .await?
        .filter(|r| r.visible_to(user.id))
        .ok_or(ApiError::NotFound("row"))?;
    if !may_edit(row.owner_user_id, user, can_curate(state, user).await?) {
        return Err(ApiError::Forbidden);
    }
    Ok(row)
}

#[derive(Deserialize)]
pub struct RowPatch {
    pub title: Option<String>,
    pub spec: Option<RowSpec>,
}

/// PATCH /api/v1/rows/{id}
pub async fn update_row(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(patch): Json<RowPatch>,
) -> Result<Json<LayoutRowDto>, ApiError> {
    let row = editable_row(&state, &user, id).await?;
    let scope = if row.owner_user_id.is_some() {
        Scope::Private
    } else {
        Scope::Household
    };
    let title = match patch.title {
        Some(t) => clean_row_title(&t).map_err(bad)?,
        None => row.title.clone(),
    };
    let mut spec = patch.spec.unwrap_or_else(|| row.spec.clone());
    check_rule(&state, &user, &mut spec, scope).await?;
    let now = now_ms();
    if !state.store.update_row(id, &title, &spec, now).await? {
        return Err(ApiError::NotFound("row"));
    }
    let row = SavedRow {
        title,
        spec,
        updated_at_ms: now,
        ..row
    };
    let tags = state.store.visible_tags(user.id).await?;
    let curate = can_curate(&state, &user).await?;
    Ok(Json(layout_row(&state, &user, row, &tags, curate).await?))
}

/// DELETE /api/v1/rows/{id}
pub async fn delete_row(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    editable_row(&state, &user, id).await?;
    state.store.delete_row(id).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// GET /api/v1/rows/{id}/items — a row's whole result ("See all").
pub async fn row_items(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    read_after: ReadAfter,
    Path(id): Path<i64>,
    Query(q): Query<PageQuery>,
) -> Result<Json<ItemPage>, ApiError> {
    let row = state
        .store
        .curation_row(id)
        .await?
        .filter(|r| r.visible_to(user.id))
        .ok_or(ApiError::NotFound("row"))?;
    let (offset, limit) = q.window();
    Ok(Json(
        rule_page(
            &state,
            &user,
            &row.spec,
            (offset, limit),
            ItemPresence::OnDisk,
            false,
            read_after,
        )
        .await?,
    ))
}

#[derive(Deserialize)]
pub struct PreviewBody {
    pub spec: RowSpec,
    pub limit: Option<i64>,
}

/// POST /api/v1/rows/preview — what a rule being edited would show, and how
/// many titles match, before it is saved.
pub async fn preview_row(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    read_after: ReadAfter,
    Json(mut body): Json<PreviewBody>,
) -> Result<Json<ItemPage>, ApiError> {
    check_rule(&state, &user, &mut body.spec, Scope::Private).await?;
    let limit = body.limit.unwrap_or(body.spec.limit()).clamp(1, PAGE_MAX);
    Ok(Json(
        rule_page(
            &state,
            &user,
            &body.spec,
            (0, limit),
            ItemPresence::OnDisk,
            false,
            read_after,
        )
        .await?,
    ))
}

// ---------------------------------------------------------------------------
// Home layout
// ---------------------------------------------------------------------------

#[derive(Serialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LayoutSource {
    /// The caller arranged it.
    User,
    /// An admin's household default.
    Household,
    /// Nobody arranged anything: today's Home.
    Builtin,
}

async fn household_default(state: &AppState) -> Result<Option<HomeLayout>, ApiError> {
    Ok(state
        .store
        .get_setting(keys::HOME_DEFAULT_LAYOUT)
        .await?
        .and_then(|raw| serde_json::from_str(&raw).ok()))
}

/// A library shared with the caller, as this server knows it: no name, which
/// only its Source holds.
struct SharedLibrary {
    library: LibraryRef,
    import: Uuid,
    id: SourceId,
    source_name: String,
    /// Whether the switch its import follows is on. Home neither lists nor
    /// draws one that is off, and keeps its place for when it is on again.
    on: bool,
}

/// The libraries a layout may place for one viewer.
struct HomeLibraries {
    local: Vec<Library>,
    shared: Vec<SharedLibrary>,
}

async fn shared_libraries(state: &AppState, user: &User) -> Result<Vec<SharedLibrary>, ApiError> {
    let assigned = shared_library::assigned_libraries(state, user.id).await?;
    Ok(assigned
        .into_iter()
        .flat_map(|(import, libraries, on)| {
            libraries.into_iter().map(move |id| SharedLibrary {
                library: LibraryRef::Shared {
                    import: import.id,
                    library: id.clone(),
                },
                import: import.id,
                id,
                source_name: import.source_name.clone(),
                on,
            })
        })
        .collect())
}

/// Which shared libraries a resolve needs to know about.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SharedScope {
    /// Every one the caller is assigned: an editor lists them all.
    All,
    /// Only if the stored layout names one. Home draws nothing for a share
    /// the layout never placed, so a viewer who placed none costs no read.
    Placed,
}

fn names_shared(layout: &HomeLayout) -> bool {
    let shared = |key: &str| matches!(LibraryRef::parse(key), Some(LibraryRef::Shared { .. }));
    layout.entries.iter().any(|e| shared(&e.key)) || layout.shortcuts.iter().any(|k| shared(k))
}

/// The layout in force for `user` before it is resolved, and whose it is.
async fn stored_layout(
    state: &AppState,
    user: &User,
) -> Result<(HomeLayout, LayoutSource), ApiError> {
    Ok(match state.store.home_layout(user.id).await? {
        Some(layout) => (layout, LayoutSource::User),
        None => match household_default(state).await? {
            Some(layout) => (layout, LayoutSource::Household),
            None => (HomeLayout::default(), LayoutSource::Builtin),
        },
    })
}

async fn home_libraries(
    state: &AppState,
    user: &User,
    stored: &HomeLayout,
    shared: SharedScope,
) -> Result<HomeLibraries, ApiError> {
    let local = state.catalogue.list_libraries().await?;
    let shared = if shared == SharedScope::All || names_shared(stored) {
        shared_libraries(state, user).await?
    } else {
        Vec::new()
    };
    Ok(HomeLibraries { local, shared })
}

/// The ids a [`HomeScope`] borrows: the caller's rows, local libraries and
/// shared libraries.
struct ScopeIds {
    rows: Vec<i64>,
    local: Vec<i64>,
    shared: Vec<LibraryRef>,
}

impl ScopeIds {
    fn new(rows: &[SavedRow], libraries: &HomeLibraries) -> Self {
        Self {
            rows: rows.iter().map(|r| r.id).collect(),
            local: libraries.local.iter().map(|l| l.id).collect(),
            shared: libraries.shared.iter().map(|s| s.library.clone()).collect(),
        }
    }

    fn scope(&self) -> HomeScope<'_> {
        HomeScope {
            rows: &self.rows,
            local: &self.local,
            shared: &self.shared,
        }
    }
}

async fn resolved_layout(
    state: &AppState,
    user: &User,
    rows: &[SavedRow],
    shared: SharedScope,
) -> Result<(HomeLayout, LayoutSource, HomeLibraries), ApiError> {
    let (stored, source) = stored_layout(state, user).await?;
    let mut libraries = home_libraries(state, user, &stored, shared).await?;
    libraries.shared.retain(|library| library.on);
    let resolved = stored.resolve(ScopeIds::new(rows, &libraries).scope());
    Ok((resolved, source, libraries))
}

/// A tag a row's rule needs that no title carries yet.
#[derive(Serialize)]
pub struct EmptyTag {
    pub id: i64,
    pub name: String,
    /// Whether the caller may tag titles with it (and so review its
    /// suggestions), which decides where the panel links.
    pub editable: bool,
}

/// A row as the Customize Home panel lists it: how many playable titles it
/// matches now, and — when that is none — the tags it needs that nobody has
/// applied yet. Home leaves an empty row out, so this is the one place that
/// says why a row the layout lists is not on Home.
#[derive(Serialize)]
pub struct LayoutRowDto {
    #[serde(flatten)]
    pub row: RowDto,
    pub matching: i64,
    pub empty_tags: Vec<EmptyTag>,
}

/// The tags a matching title must carry that no title carries: every empty
/// `all_of` tag, and the `any_of` tags when all of them are empty. Tagging a
/// title with these is what brings the row back.
fn empty_tags(spec: &RowSpec, tags: &[Tag], user: &User, curate: bool) -> Vec<EmptyTag> {
    let empty = |term: &Term| match term {
        Term::Tag(id) => tags
            .iter()
            .find(|t| t.id == *id)
            .filter(|t| t.item_count == 0)
            .map(|t| EmptyTag {
                id: t.id,
                name: t.name.clone(),
                editable: may_edit(t.owner_user_id, user, curate),
            }),
        Term::Genre(_) => None,
    };
    let mut out: Vec<EmptyTag> = spec.all_of.iter().filter_map(empty).collect();
    let any: Vec<EmptyTag> = spec.any_of.iter().filter_map(empty).collect();
    if !spec.any_of.is_empty() && any.len() == spec.any_of.len() {
        out.extend(any);
    }
    out
}

async fn layout_row(
    state: &AppState,
    user: &User,
    row: SavedRow,
    tags: &[Tag],
    curate: bool,
) -> Result<LayoutRowDto, ApiError> {
    let query = RuleQuery {
        viewer: user.id,
        spec: &row.spec,
        only_items: None,
        top_level_only: false,
        day: today(),
        presence: ItemPresence::OnDisk,
    };
    // The same rule and presence Home's `/home/rows` draws with, so "empty"
    // here is exactly "left off Home".
    let matching = state.store.rule_items(&query, 0, 1).await?.total;
    let empty_tags = if matching == 0 {
        empty_tags(&row.spec, tags, user, curate)
    } else {
        Vec::new()
    };
    Ok(LayoutRowDto {
        row: row_dto(row, user, curate),
        matching,
        empty_tags,
    })
}

/// A library as Customize Home lists it. A shared one has no name or kind:
/// this server does not hold them, and the client reads them from the Source
/// as it does to browse it.
#[derive(Serialize)]
#[serde(tag = "scope", rename_all = "snake_case")]
pub enum LayoutLibrary {
    Local {
        key: String,
        library_id: i64,
        name: String,
        kind: String,
        place: Place,
    },
    Shared {
        key: String,
        import_id: Uuid,
        library_id: SourceId,
        source_name: String,
        place: Place,
    },
}

fn layout_libraries(layout: &HomeLayout, libraries: HomeLibraries) -> Vec<LayoutLibrary> {
    let local = libraries.local.into_iter().map(|library| {
        let placed = LibraryRef::Local(library.id);
        LayoutLibrary::Local {
            key: placed.key(),
            library_id: library.id,
            kind: library.kind.as_str().to_owned(),
            name: library.name,
            place: layout.place(&placed),
        }
    });
    let shared = libraries
        .shared
        .into_iter()
        .map(|shared| LayoutLibrary::Shared {
            key: shared.library.key(),
            place: layout.place(&shared.library),
            import_id: shared.import,
            library_id: shared.id,
            source_name: shared.source_name,
        });
    local.chain(shared).collect()
}

#[derive(Serialize)]
pub struct LayoutResponse {
    pub entries: Vec<HomeEntry>,
    pub shortcuts: Vec<String>,
    pub libraries: Vec<LayoutLibrary>,
    pub destinations: [&'static str; 3],
    pub source: LayoutSource,
    pub rows: Vec<LayoutRowDto>,
    pub can_manage_household: bool,
    pub is_admin: bool,
}

/// GET /api/v1/home/layout — the caller's resolved order, hidden entries
/// included, with the rows and libraries it can place (for Customize Home).
pub async fn home_layout(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<Json<LayoutResponse>, ApiError> {
    let curate = can_curate(&state, &user).await?;
    let rows = state.store.visible_rows(user.id).await?;
    let (layout, source, libraries) =
        resolved_layout(&state, &user, &rows, SharedScope::All).await?;
    let tags = state.store.visible_tags(user.id).await?;
    let rows = try_join_all(
        rows.into_iter()
            .map(|r| layout_row(&state, &user, r, &tags, curate)),
    )
    .await?;
    let libraries = layout_libraries(&layout, libraries);
    Ok(Json(LayoutResponse {
        entries: layout.entries,
        shortcuts: layout.shortcuts,
        libraries,
        destinations: DESTINATIONS,
        source,
        rows,
        can_manage_household: curate,
        is_admin: user.is_admin,
    }))
}

#[derive(Deserialize)]
pub struct LayoutBody {
    pub entries: Vec<HomeEntry>,
    /// Omitted by a client that predates shortcuts, which must not erase
    /// them: the shortcuts in force are kept.
    pub shortcuts: Option<Vec<String>>,
}

/// Where `key` goes in `now` to stand as it did in `before`: after the nearest
/// key it followed that is still there, else before the nearest it preceded.
fn place_as_before(key: &str, before: &[&str], now: &[&str]) -> usize {
    let at = before.iter().position(|k| *k == key).unwrap_or(0);
    let found = |k: &&str| now.iter().position(|n| n == k);
    before[..at]
        .iter()
        .rev()
        .find_map(found)
        .map(|i| i + 1)
        .or_else(|| before[at..].iter().find_map(found))
        .unwrap_or(now.len())
}

/// Puts back into `layout` the places `stored` gives libraries whose switch is
/// off. The caller was not shown them, so leaving them out is no choice to
/// remove them; one the caller names after all is the caller's.
fn keep_switched_off(layout: &mut HomeLayout, stored: &HomeLayout, off: &[String]) {
    // Shortcuts first, while `entries` holds only what the caller named.
    let before: Vec<&str> = stored.shortcuts.iter().map(String::as_str).collect();
    for key in stored.shortcuts.iter().filter(|key| off.contains(key)) {
        if layout.shortcuts.contains(key) || layout.entries.iter().any(|e| e.key == *key) {
            continue;
        }
        let now: Vec<&str> = layout.shortcuts.iter().map(String::as_str).collect();
        let at = place_as_before(key, &before, &now);
        layout.shortcuts.insert(at, key.clone());
    }
    let before: Vec<&str> = stored.entries.iter().map(|e| e.key.as_str()).collect();
    for entry in stored.entries.iter().filter(|e| off.contains(&e.key)) {
        if layout.entries.iter().any(|e| e.key == entry.key) {
            continue;
        }
        let now: Vec<&str> = layout.entries.iter().map(|e| e.key.as_str()).collect();
        let at = place_as_before(&entry.key, &before, &now);
        let hidden = entry.hidden || layout.shortcuts.contains(&entry.key);
        let key = entry.key.clone();
        layout.entries.insert(at, HomeEntry { key, hidden });
    }
}

async fn validated(
    state: &AppState,
    user: &User,
    body: LayoutBody,
    household: bool,
) -> Result<HomeLayout, ApiError> {
    let inherited = body.shortcuts.is_none();
    let stored = if household {
        household_default(state).await?.unwrap_or_default()
    } else {
        stored_layout(state, user).await?.0
    };
    let shortcuts = body.shortcuts.unwrap_or_else(|| stored.shortcuts.clone());
    let mut layout = HomeLayout {
        entries: body.entries,
        shortcuts,
    };
    let rows = state.store.visible_rows(user.id).await?;
    let placed = if names_shared(&stored) {
        SharedScope::All
    } else {
        SharedScope::Placed
    };
    let libraries = home_libraries(state, user, &layout, placed).await?;
    let ids = ScopeIds::new(&rows, &libraries);
    let scope = ids.scope();
    if inherited {
        // Shortcuts the caller did not send are kept as they would be read
        // back, not as they were stored: one whose target is gone, or whose
        // library this save shows as a row, is no longer a shortcut.
        let shown: std::collections::BTreeSet<&str> = layout
            .entries
            .iter()
            .filter(|e| !e.hidden)
            .map(|e| e.key.as_str())
            .collect();
        let mut kept = std::collections::BTreeSet::new();
        let shortcuts: Vec<String> = layout
            .shortcuts
            .iter()
            .filter(|key| scope.has_shortcut(key) && !shown.contains(key.as_str()))
            .filter(|key| kept.insert(key.as_str()))
            .cloned()
            .collect();
        layout.shortcuts = shortcuts;
    }
    let off: Vec<String> = libraries
        .shared
        .iter()
        .filter(|library| !library.on)
        .map(|library| library.library.key())
        .collect();
    keep_switched_off(&mut layout, &stored, &off);
    layout.validate().map_err(bad)?;
    let entries = layout
        .entries
        .iter()
        .map(|e| e.key.as_str())
        .filter(|key| *key != LEGACY_LIBRARIES);
    if let Some(key) = entries
        .clone()
        .find(|key| !scope.has_entry(key))
        .or_else(|| {
            layout
                .shortcuts
                .iter()
                .map(String::as_str)
                .find(|key| !scope.has_shortcut(key))
        })
    {
        return Err(bad(format!("Unknown Home entry {key}.")));
    }
    if household {
        let private = entries
            .chain(layout.shortcuts.iter().map(String::as_str))
            .filter_map(parse_row_key)
            .any(|id| rows.iter().any(|r| r.id == id && r.owner_user_id.is_some()));
        if private {
            return Err(bad(
                "The household default can only place household rows.".into()
            ));
        }
    }
    Ok(layout)
}

/// PUT /api/v1/home/layout — save the caller's order, hidden rows, library
/// places and shortcuts.
pub async fn put_home_layout(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    Json(body): Json<LayoutBody>,
) -> Result<StatusCode, ApiError> {
    let layout = validated(&state, &user, body, false).await?;
    state
        .store
        .put_home_layout(user.id, Some(&layout), now_ms())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// DELETE /api/v1/home/layout — back to the household default.
pub async fn reset_home_layout(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    state.store.put_home_layout(user.id, None, now_ms()).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// PUT /api/v1/home/default-layout — admin: the household default for
/// everyone who has not arranged their own Home.
pub async fn put_default_layout(
    AdminUser(user): AdminUser,
    State(state): State<AppState>,
    Json(body): Json<LayoutBody>,
) -> Result<StatusCode, ApiError> {
    let layout = validated(&state, &user, body, true).await?;
    let raw = serde_json::to_string(&layout).map_err(|e| ApiError::BadRequest(e.to_string()))?;
    state
        .store
        .put_setting(keys::HOME_DEFAULT_LAYOUT, &raw)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// DELETE /api/v1/home/default-layout — admin: back to the built-in Home.
pub async fn reset_default_layout(
    AdminUser(_): AdminUser,
    State(state): State<AppState>,
) -> Result<StatusCode, ApiError> {
    state
        .store
        .put_setting(keys::HOME_DEFAULT_LAYOUT, "")
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A library's id on the wire: a number for one of this server's, the
/// Source's decimal string for a shared one.
#[derive(Serialize)]
#[serde(untagged)]
pub enum LibraryId {
    Local(i64),
    Shared(SourceId),
}

/// One thing Home places: a row in `layout`, or a tile in `shortcuts`.
#[derive(Serialize)]
pub struct HomeRowEntry {
    pub key: String,
    /// `builtin` rows are drawn by the client from the endpoints it already
    /// calls; `row` entries carry their titles in `rows`; `library` and
    /// `shared_library` are drawn from the previews and the shared catalogue;
    /// `shortcuts` is the tiles in `shortcuts`; `destination` is a tile only.
    pub kind: &'static str,
    /// Null except for a `row`, as it always was in `layout`.
    pub row_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_id: Option<LibraryId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub import_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    /// A tile's label where this server knows it: a local library's name or
    /// a row's title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub library_kind: Option<String>,
}

impl HomeRowEntry {
    fn new(key: String, kind: &'static str) -> Self {
        Self {
            key,
            kind,
            row_id: None,
            library_id: None,
            import_id: None,
            source_name: None,
            title: None,
            library_kind: None,
        }
    }

    /// The entry for a library key the viewer has, or `None`.
    fn library(key: &str, libraries: &HomeLibraries) -> Option<Self> {
        match LibraryRef::parse(key)? {
            LibraryRef::Local(id) => {
                let library = libraries.local.iter().find(|l| l.id == id)?;
                Some(Self {
                    library_id: Some(LibraryId::Local(id)),
                    title: Some(library.name.clone()),
                    library_kind: Some(library.kind.as_str().to_owned()),
                    ..Self::new(key.to_owned(), "library")
                })
            }
            shared => {
                let library = libraries.shared.iter().find(|s| s.library == shared)?;
                Some(Self {
                    library_id: Some(LibraryId::Shared(library.id.clone())),
                    import_id: Some(library.import),
                    source_name: Some(library.source_name.clone()),
                    ..Self::new(key.to_owned(), "shared_library")
                })
            }
        }
    }
}

#[derive(Serialize)]
pub struct HomeRowBody {
    pub title: String,
    pub items: Vec<ItemDto>,
    pub total: i64,
}

#[derive(Serialize)]
pub struct HomeRowsResponse {
    /// Visible entries only, in order.
    pub layout: Vec<HomeRowEntry>,
    /// The Shortcuts row's tiles, in order.
    pub shortcuts: Vec<HomeRowEntry>,
    pub rows: BTreeMap<String, HomeRowBody>,
}

/// GET /api/v1/home/rows — what Home draws: the ordered visible entries, the
/// Shortcuts row's tiles and the first page of each custom row Home draws or
/// a tile opens. Built-in and
/// library rows keep coming from `/hubs`, `/home/previews`, `/coming-soon`
/// and the shared catalogue, so their read budgets are unchanged; an empty
/// custom row is left out rather than drawn blank.
pub async fn home_rows(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    read_after: ReadAfter,
) -> Result<Json<HomeRowsResponse>, ApiError> {
    let rows = state.store.visible_rows(user.id).await?;
    let (layout, _, libraries) = resolved_layout(&state, &user, &rows, SharedScope::Placed).await?;
    // A row Home draws, or one a Shortcuts tile opens: the tile shows its
    // newest titles. A hidden Shortcuts row draws no tiles.
    let tiles = layout
        .entries
        .iter()
        .any(|e| e.key == SHORTCUTS && !e.hidden);
    let mut wanted_ids: Vec<i64> = layout
        .entries
        .iter()
        .filter(|e| !e.hidden)
        .map(|e| e.key.as_str())
        .chain(
            layout
                .shortcuts
                .iter()
                .filter(|_| tiles)
                .map(String::as_str),
        )
        .filter_map(parse_row_key)
        .collect();
    wanted_ids.sort_unstable();
    wanted_ids.dedup();
    let wanted: Vec<&SavedRow> = wanted_ids
        .iter()
        .filter_map(|id| rows.iter().find(|r| r.id == *id))
        .collect();
    let pages = try_join_all(wanted.iter().map(|row| {
        let state = &state;
        let user = &user;
        async move {
            let limit = row.spec.limit();
            let page = rule_page(
                state,
                user,
                &row.spec,
                (0, limit),
                ItemPresence::OnDisk,
                false,
                read_after,
            )
            .await?;
            Ok::<_, ApiError>((row.id, row.title.clone(), page))
        }
    }))
    .await?;
    let mut bodies = BTreeMap::new();
    for (id, title, page) in pages {
        if page.total > 0 {
            bodies.insert(
                id.to_string(),
                HomeRowBody {
                    title,
                    items: page.items,
                    total: page.total,
                },
            );
        }
    }
    let shortcuts: Vec<HomeRowEntry> = layout
        .shortcuts
        .iter()
        .filter_map(|key| {
            if DESTINATIONS.contains(&key.as_str()) {
                return Some(HomeRowEntry::new(key.clone(), "destination"));
            }
            match parse_row_key(key) {
                Some(id) => rows.iter().find(|r| r.id == id).map(|row| HomeRowEntry {
                    row_id: Some(id),
                    title: Some(row.title.clone()),
                    ..HomeRowEntry::new(key.clone(), "row")
                }),
                None => HomeRowEntry::library(key, &libraries),
            }
        })
        .collect();
    let mut entries: Vec<HomeRowEntry> = layout
        .entries
        .into_iter()
        .filter(|e| !e.hidden)
        .filter_map(|e| match parse_row_key(&e.key) {
            Some(id) if bodies.contains_key(&id.to_string()) => Some(HomeRowEntry {
                row_id: Some(id),
                ..HomeRowEntry::new(e.key, "row")
            }),
            Some(_) => None,
            None if e.key == SHORTCUTS => {
                (!shortcuts.is_empty()).then(|| HomeRowEntry::new(e.key, "shortcuts"))
            }
            None if BUILTIN_HOME.contains(&e.key.as_str()) => {
                Some(HomeRowEntry::new(e.key, "builtin"))
            }
            // A row carries no label: the client titles it from what it draws.
            None => HomeRowEntry::library(&e.key, &libraries).map(|entry| HomeRowEntry {
                title: None,
                library_kind: None,
                ..entry
            }),
        })
        .collect();
    // An app build that predates per-library rows draws every library where
    // it finds `libraries`; a current client ignores the key.
    if let Some(first) = entries.iter().position(|e| e.kind == "library") {
        entries.insert(
            first,
            HomeRowEntry::new(LEGACY_LIBRARIES.to_owned(), "builtin"),
        );
    }
    Ok(Json(HomeRowsResponse {
        layout: entries,
        shortcuts,
        rows: bodies,
    }))
}

// ---------------------------------------------------------------------------
// Grants
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
pub struct GrantsBody {
    pub grants: Vec<Grant>,
}

/// GET /api/v1/users/{id}/grants — admin.
pub async fn user_grants(
    AdminUser(_): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
) -> Result<Json<GrantsBody>, ApiError> {
    Ok(Json(GrantsBody {
        grants: state.store.user_grants(id).await?,
    }))
}

/// PUT /api/v1/users/{id}/grants — admin: exactly these grants.
pub async fn put_user_grants(
    AdminUser(admin): AdminUser,
    State(state): State<AppState>,
    Path(id): Path<i64>,
    Json(body): Json<GrantsBody>,
) -> Result<Json<GrantsBody>, ApiError> {
    if state.store.get_user(id).await?.is_none() {
        return Err(ApiError::NotFound("user"));
    }
    let now = now_ms();
    for grant in Grant::ALL {
        state
            .store
            .set_user_grant(id, grant, body.grants.contains(&grant), admin.id, now)
            .await?;
    }
    Ok(Json(GrantsBody {
        grants: state.store.user_grants(id).await?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_tag_from_a_rule_deletes_a_row_left_with_nothing() {
        let spec = RowSpec {
            all_of: vec![Term::Tag(1)],
            ..Default::default()
        };
        assert!(rewrite_rule(&spec, 1, None).is_none());
        let spec = RowSpec {
            all_of: vec![Term::Tag(1)],
            any_of: vec![Term::Tag(2)],
            ..Default::default()
        };
        assert_eq!(
            rewrite_rule(&spec, 1, None).expect("kept").any_of,
            vec![Term::Tag(2)]
        );
        let merged = rewrite_rule(&spec, 1, Some(2)).expect("kept");
        assert_eq!(
            (merged.all_of, merged.any_of),
            (vec![Term::Tag(2)], vec![Term::Tag(2)])
        );
    }

    #[test]
    fn private_and_household_edit_rights() {
        let user = User {
            id: 5,
            username: "u".into(),
            password_hash: String::new(),
            is_admin: false,
            created_at: 0,
        };
        assert!(may_edit(Some(5), &user, false), "own private tag");
        assert!(
            !may_edit(Some(6), &user, true),
            "someone else's private tag, even with the grant"
        );
        assert!(
            !may_edit(None, &user, false),
            "household tag without the grant"
        );
        assert!(may_edit(None, &user, true), "household tag with the grant");
    }

    #[test]
    fn row_sort_names() {
        assert_eq!(
            row_sort(Some("title"), RowSort::RecentlyTagged),
            RowSort::Title
        );
        assert_eq!(
            row_sort(None, RowSort::RecentlyTagged),
            RowSort::RecentlyTagged
        );
        assert_eq!(row_sort(Some("resolution"), RowSort::Title), RowSort::Title);
    }
}
