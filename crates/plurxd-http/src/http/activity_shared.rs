//! Activity's rows for what this server serves over a share.
//!
//! A shared session's viewer has no account here and the receiving server
//! sends no name for them, so a row says which server the title is shared with
//! and a short code that stays the same for one viewer. The ordinary row
//! fields stay generic: an older node or a household reader that knows nothing
//! of [`SharedPlayback`] shows "Shared viewer" and "Shared playback", never a
//! title or a person it should not.
use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::internal_activity::{
    bounded_text, valid_source_stop_id, ActivityDelivery, ActivityRoute, ActivityVia,
    DeliveryViewer, MAX_TITLE_BYTES, MAX_USER_BYTES,
};
use crate::state::AppState;
use crate::transcode::source_actor::SourceSharedKind;
use crate::vodserve::{SHARED_PLAYBACK_TITLE, SHARED_VIEWER_NAME};

/// A direct play reads in bursts: a player holding a full buffer asks for
/// nothing. Inside this gap it still counts as playing.
const OPEN_WITHIN_SECONDS: u64 = 60;
/// Hex digits of the viewer code on the peer wire, and the fewest shown.
const VIEWER_CODE_WIRE: usize = 16;
const VIEWER_CODE_SHOWN: usize = 4;
const MAX_UPGRADE_BYTES: usize = 256;
const UNNAMED_SERVER: &str = "Another server";

/// What an administrator may know of one shared stream. Absent from every row
/// that is not shared, from an older peer, and from a household reader's page.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedPlayback {
    /// `source-s-<sha256>`, one-way. It travels here and not in the row's own
    /// `stop_id`, which an older node accepts only for a direct play or remux.
    pub stop_id: String,
    pub title: String,
    /// The row's own ids are 0 between nodes: an older node ignores `shared`
    /// and would hand real ones to a household reader, who could open the title.
    pub file_id: i64,
    pub item_id: i64,
    /// The receiving server, as the share names it.
    pub recipient_name: String,
    /// A one-way code for the person, the same for every stream they open.
    pub viewer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub library: Option<String>,
    /// Bytes are moving, or did a moment ago.
    pub open: bool,
    /// Why this is a processed upgrade, when it is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upgrade: Option<String>,
}

impl SharedPlayback {
    pub(super) fn bounded(&self) -> bool {
        valid_source_stop_id(&self.stop_id)
            && self.title.len() <= MAX_TITLE_BYTES
            && self.recipient_name.len() <= MAX_USER_BYTES
            && self.viewer.len() == VIEWER_CODE_WIRE
            && self.viewer.bytes().all(|byte| byte.is_ascii_hexdigit())
            && self
                .library
                .as_ref()
                .is_none_or(|name| name.len() <= MAX_USER_BYTES)
            && self
                .upgrade
                .as_ref()
                .is_none_or(|reason| reason.len() <= MAX_UPGRADE_BYTES)
    }
}

/// Every shared session this node serves, split by who already lists it.
#[derive(Default)]
pub(super) struct LocalShared {
    /// Facts for rows the VOD registry lists, by one-way session id.
    pub(super) sessions: HashMap<String, SharedPlayback>,
    /// Whole rows for the streams no other registry holds.
    pub(super) rows: Vec<(crate::delivery::Method, ActivityDelivery)>,
}

/// Domain-separated and one-way, so the code cannot be matched to the
/// receiver's viewer key or to a code derived for another share.
fn viewer_code(grant_id: uuid::Uuid, viewer_key: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(b"plurx-activity-shared-viewer\0");
    digest.update(grant_id.as_bytes());
    digest.update(viewer_key.as_bytes());
    let mut code = hex::encode_upper(digest.finalize());
    code.truncate(VIEWER_CODE_WIRE);
    code
}

/// Shorten each viewer's wire code to four digits, or to as many as tell the
/// viewers on this page apart.
pub(super) fn show_viewer_codes<'a>(rows: impl Iterator<Item = &'a mut SharedPlayback>) {
    let mut rows = rows.collect::<Vec<_>>();
    let codes = rows
        .iter()
        .map(|row| row.viewer.clone())
        .collect::<BTreeSet<_>>();
    for row in &mut rows {
        let length = (VIEWER_CODE_SHOWN..VIEWER_CODE_WIRE)
            .find(|length| {
                row.viewer.get(..*length).is_some_and(|short| {
                    codes.iter().filter(|code| code.starts_with(short)).count() == 1
                })
            })
            .unwrap_or(VIEWER_CODE_WIRE);
        row.viewer.truncate(length);
    }
}

/// A row whose names are the shared placeholders. It covers the moments a
/// shared session is listed without its facts (starting, stopping) and a peer
/// that predates them.
pub(super) fn is_shared_row(shared: Option<&SharedPlayback>, user: &str, title: &str) -> bool {
    shared.is_some() || (user == SHARED_VIEWER_NAME && title == SHARED_PLAYBACK_TITLE)
}

/// The recipient labels of the grants being served. Only the labels leave this
/// function: the rows they come from carry pairing codes.
async fn recipient_names(
    state: &AppState,
    grants: BTreeSet<uuid::Uuid>,
) -> BTreeMap<uuid::Uuid, String> {
    let mut names = BTreeMap::new();
    let mut after = None;
    while grants.iter().any(|grant| !names.contains_key(grant)) {
        let page = match state.store.sharing_exports(after).await {
            Ok(page) => page,
            Err(error) => {
                tracing::warn!(%error, "share names unavailable for Activity");
                break;
            }
        };
        let last = page.last().map(|export| export.grant.id);
        names.extend(
            page.into_iter()
                .filter(|export| grants.contains(&export.grant.id))
                .map(|export| (export.grant.id, export.recipient_name)),
        );
        if last.is_none() {
            break;
        }
        after = last;
    }
    names
}

/// Withhold a shared row's ids from the peer wire; see [`SharedPlayback::item_id`].
pub(super) fn seal_ids(row: &mut ActivityDelivery) {
    if is_shared_row(row.shared.as_ref(), &row.user, &row.title) {
        row.file_id = 0;
        row.item_id = 0;
    }
}

/// How an upgrade still being prepared names its viewer and share.
pub(super) async fn processed_labels(
    state: &AppState,
    rows: &[crate::transcode::source_actor::SourceProcessedActivity],
) -> Vec<(String, String)> {
    let grants = rows
        .iter()
        .map(|row| uuid::Uuid::parse_str(&row.grant).unwrap_or_default())
        .collect::<Vec<_>>();
    let names = recipient_names(state, grants.iter().copied().collect()).await;
    rows.iter()
        .zip(grants)
        .map(|(row, grant)| {
            let mut code = viewer_code(grant, &row.viewer);
            code.truncate(VIEWER_CODE_SHOWN);
            let share = names.get(&grant).cloned();
            (
                format!("viewer {code}"),
                share.unwrap_or_else(|| UNNAMED_SERVER.to_owned()),
            )
        })
        .collect()
}

/// `named` is false for a household reader, whose rows lose every fact the
/// Store would be asked for.
pub(super) async fn local_shared(state: &AppState, named: bool) -> LocalShared {
    let activities = state.transcode.source_shared_activities();
    if activities.is_empty() {
        return LocalShared::default();
    }
    let ids = activities.iter().map(|row| row.item_id).collect::<Vec<_>>();
    let (titles, libraries, names) = if named {
        let (titles, libraries, names) = tokio::join!(
            state.store.item_titles(&ids),
            state.store.list_libraries(),
            recipient_names(state, activities.iter().map(|row| row.grant_id).collect()),
        );
        (
            titles.unwrap_or_default(),
            libraries.unwrap_or_default(),
            names,
        )
    } else {
        Default::default()
    };
    let ingress = state.source_http_starts.ingress_nodes();
    let mut out = LocalShared::default();
    for activity in activities {
        let shared = SharedPlayback {
            stop_id: activity.stop_id.clone(),
            file_id: activity.file_id,
            item_id: activity.item_id,
            title: bounded_text(
                titles
                    .get(&activity.item_id)
                    .cloned()
                    .unwrap_or_else(|| "Untitled stream".to_owned()),
                MAX_TITLE_BYTES,
            ),
            recipient_name: bounded_text(
                names
                    .get(&activity.grant_id)
                    .cloned()
                    .unwrap_or_else(|| UNNAMED_SERVER.to_owned()),
                MAX_USER_BYTES,
            ),
            viewer: viewer_code(activity.grant_id, &activity.viewer_key),
            library: libraries
                .iter()
                .find(|library| Some(library.id) == activity.library_id)
                .map(|library| bounded_text(library.name.clone(), MAX_USER_BYTES)),
            open: activity.kind == SourceSharedKind::Vod
                || activity.idle.as_secs() < OPEN_WITHIN_SECONDS,
            upgrade: activity
                .upgrade
                .clone()
                .map(|reason| bounded_text(reason, MAX_UPGRADE_BYTES)),
        };
        if activity.kind == SourceSharedKind::Vod {
            if let Some(session_id) = activity.session_id {
                out.sessions.insert(session_id, shared);
            }
            continue;
        }
        let row = ActivityDelivery {
            vod_observation: None,
            method: activity.method.as_str().to_owned(),
            presentation: None,
            user: SHARED_VIEWER_NAME.to_owned(),
            file_id: 0,
            item_id: 0,
            title: SHARED_PLAYBACK_TITLE.to_owned(),
            session_id: None,
            stop_id: None,
            started_unix: activity.started_unix,
            idle_seconds: activity.idle.as_secs(),
            delivered_bytes: None,
            delivered_bps: None,
            viewer: DeliveryViewer::default(),
            route: match ingress.get(&activity.incarnation_id) {
                None => ActivityRoute::default(),
                Some(node) if *node == state.node_id => ActivityRoute::local(&state.node_id),
                Some(node) => ActivityRoute {
                    ingress_node_id: Some(node.clone()),
                    worker_node_id: Some(state.node_id.clone()),
                    via: Some(ActivityVia::SourceForward),
                    ..ActivityRoute::default()
                },
            },
            shared: Some(shared),
        };
        out.rows.push((activity.method, row));
    }
    out
}

#[cfg(test)]
mod tests;
