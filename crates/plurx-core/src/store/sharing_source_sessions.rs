//! Candidate Source reservation ledger. No worker admission or schema installer.
use super::{
    sharing::{Backend, Statement, Value},
    sharing_catalogue_details::{file_revision_guarded_projection_sql, SourceDetailsRead},
    SharingSourceDetailsStore,
};
use crate::{
    error::StoreError,
    playback_principal::PlaybackPrincipal,
    secrets::CredentialKey,
    sharing::{invalid, is_hash, SharingIdentity, SourceId},
    sharing_catalogue_details::{CatalogueRevisionKey, FileRevision},
    sharing_source_sessions::*,
};
use async_trait::async_trait;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const CANDIDATE_SCHEMA: &str = include_str!("sharing_source_session_bindings_schema.sql");
pub(crate) const NATIVE_AUTHORITY_SCHEMA: &str = "CREATE TABLE sharing_source_local_authority (
    singleton INTEGER NOT NULL PRIMARY KEY CHECK(singleton=1),
    node_id TEXT NOT NULL CHECK(length(node_id) BETWEEN 1 AND 256),
    boot_id TEXT NOT NULL CHECK(length(boot_id)=36),
    master_fingerprint TEXT NOT NULL CHECK(length(master_fingerprint)=64),
    generation TEXT NOT NULL CHECK(length(generation)=36)
) STRICT";
pub(crate) const NATIVE_DISPATCH_GUARD_SCHEMA: &str = "CREATE TABLE sharing_source_dispatch_guard (singleton INTEGER NOT NULL PRIMARY KEY CHECK(singleton=1),passed INTEGER NOT NULL CONSTRAINT plurx_source_layout_guard_v1 CHECK(passed=1)) STRICT";

/// Starts one grant may resolve inside `GRANT_START_WINDOW_MS`.
///
/// A released binding is never deleted: it is the only durable proof that its
/// request can never start again, and no age makes a late Start impossible (a
/// receiver's retry clock stops while its machine sleeps). A bound on
/// all retained rows would therefore refuse every new Start for good once it
/// filled, so growth is bounded by rate, and by grant: one grant's use never
/// refuses another. Request rows need no bound of their own, since each has a
/// binding and maintenance deletes it within a day of its release.
const MAX_GRANT_WINDOW_STARTS: i64 = 4096;
const GRANT_START_WINDOW_MS: i64 = 24 * 60 * 60 * 1000;
/// Released bindings of grant `{grant}` whose Start resolved inside the
/// window, as an exact range on `sharing_source_binding_reservations`.
fn window_starts(grant: &str, now: &str) -> String {
    format!("(SELECT count(*) FROM sharing_source_session_bindings recent WHERE recent.reservation_state='released' AND recent.share_grant_id={grant} AND recent.start_resolved_at_ms>={now}-{GRANT_START_WINDOW_MS})")
}
/// Session maintenance must keep the request and route of a held Source
/// binding whatever their age: the guarded release reads both, so deleting
/// either would leave the reservation held, and its slot spent, forever.
/// `installed` is the principal layout, which creates the binding table.
pub(crate) fn unheld_filter(alias: &str, installed: bool) -> String {
    if !installed {
        return "1".into();
    }
    format!("NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings held WHERE held.incarnation_id={alias}.incarnation_id AND held.reservation_state='held')")
}
const MAX_RESPONSE_BYTES: usize = 128 * 1024;

/// Candidate fixture/activation statements only. This never installs itself.
pub fn candidate_statements() -> Vec<String> {
    CANDIDATE_SCHEMA
        .split("-- next statement")
        .map(|part| {
            let part = &part[part.find("CREATE ").expect("candidate CREATE statement")..];
            part.trim().trim_end_matches(';').to_owned()
        })
        .collect()
}

// The native and replicated mutations share a positional contract. Native
// ownership binds a node and boot where Raft binds an id and a removal key.
fn owner_inputs(members: &SourceAuthority, _node: &str) -> Result<(Value, Value), StoreError> {
    match members {
        SourceAuthority::Local(local) => Ok((local.node_id.clone().into(), local.boot_id.into())),
        #[cfg(feature = "hiqlite-store")]
        SourceAuthority::Replicated(members) => Ok((
            i64::try_from(members.actual_local_raft_id())
                .map_err(|_| invalid())?
                .into(),
            crate::cluster::coordination::removed_job_owner_key(_node).into(),
        )),
    }
}

fn owner_guard(members: &SourceAuthority) -> &'static str {
    match members {
        SourceAuthority::Local(_) => "$21=$22 AND EXISTS(SELECT 1 FROM sharing_source_local_authority WHERE singleton=1 AND node_id=$22 AND boot_id=$24)",
        #[cfg(feature = "hiqlite-store")]
        SourceAuthority::Replicated(_) => "EXISTS(SELECT 1 FROM cluster_nodes WHERE raft_id=$21 AND node_id=$22 AND removed_at IS NULL) AND NOT EXISTS(SELECT 1 FROM settings WHERE key=$24)",
    }
}

fn owner_selector(members: &SourceAuthority) -> Result<(&'static str, Value), StoreError> {
    match members {
        SourceAuthority::Local(local) => Ok((
            "JOIN sharing_source_local_authority n ON n.singleton=1 AND n.node_id=$1",
            local.node_id.clone().into(),
        )),
        #[cfg(feature = "hiqlite-store")]
        SourceAuthority::Replicated(members) => Ok((
            "JOIN cluster_nodes n ON n.raft_id=$1 AND n.removed_at IS NULL",
            i64::try_from(members.actual_local_raft_id())
                .map_err(|_| invalid())?
                .into(),
        )),
    }
}

fn now_ms() -> Result<i64, StoreError> {
    super::sharing::wall_clock_ms()
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Every Source write checks the candidate shape again. Missing tables are
/// observed before preparing application SQL, not repaired on a read path.
pub(crate) fn schema_guard() -> String {
    schema_guard_for(false)
}

fn schema_guard_for(local: bool) -> String {
    layout_schema_guard(local, true)
}

/// The adaptive ledger binds the native session layout before Source's
/// purpose-key factory is allowed to create its catalogue key table.
pub(crate) fn native_adaptive_layout_guard() -> String {
    layout_schema_guard(true, false)
}

fn layout_schema_guard(local: bool, require_catalogue_key: bool) -> String {
    // `(type, name, sql)` of every object that must match exactly, compared
    // with the catalog in one pass at the end.
    let object = |statement: &str| {
        let words = statement.split_whitespace().collect::<Vec<_>>();
        (
            words[1].to_ascii_lowercase(),
            words[2].to_owned(),
            statement.to_owned(),
        )
    };
    let mut objects = candidate_statements()
        .iter()
        .map(|statement| object(statement))
        .collect::<Vec<_>>();
    let mut guards = Vec::new();
    for statement in super::sharing_catalogue_source::candidate_statements()
        .into_iter()
        .chain(super::sharing_catalogue_source::candidate_item_identity_statements())
        .chain(
            require_catalogue_key
                .then(|| super::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA.to_owned()),
        )
    {
        let Some(start) = statement.find("CREATE ") else {
            continue;
        };
        objects.push(object(statement[start..].trim().trim_end_matches(';')));
    }
    for table in [
        "media_session_requests",
        "media_sessions",
        "media_playback_pointers",
        "media_session_preparations",
        "media_playback_desired",
        "media_session_producer_recovery",
        "library_channel_session_recipes",
    ] {
        guards.push(format!("(SELECT count(*) FROM pragma_table_info('{table}') WHERE name IN('owner_key','principal_kind','user_id','share_grant_id','share_viewer_key'))=5"));
        guards.push(format!(
            "NOT EXISTS(SELECT 1 FROM pragma_foreign_key_list('{table}'))"
        ));
        let marker = format!("CREATE TABLE {table}_principal_new (");
        let original = super::MEDIA_SESSION_PRINCIPAL_REBUILD_SCHEMA
            .split("-- next statement\n")
            .find_map(|part| {
                part.find(&marker)
                    .map(|start| part[start..].trim().trim_end_matches(';').to_owned())
            })
            .expect("frozen candidate table");
        let renamed = original.replacen(&marker, &format!("CREATE TABLE \"{table}\" ("), 1);
        objects.push(("table".into(), table.into(), renamed));
    }
    let mut required = vec![
        "settings",
        "sharing_identity",
        "sharing_exports",
        "sharing_export_libraries",
        "item_identity_watermark",
        "libraries",
        "items",
        "files",
        "job_leases",
        "cache_consumer_pins",
    ];
    if require_catalogue_key {
        required.push("sharing_catalogue_keys");
    }
    if local {
        for (name, ddl) in [
            ("sharing_source_local_authority", NATIVE_AUTHORITY_SCHEMA),
            (
                "sharing_source_dispatch_guard",
                NATIVE_DISPATCH_GUARD_SCHEMA,
            ),
        ] {
            objects.push(("table".into(), name.into(), ddl.into()));
        }
    } else {
        required.extend([
            "cluster_nodes",
            "cluster_node_capabilities",
            "cluster_join_tokens",
            "cluster_node_join_staging",
            "cluster_node_removals",
            "cluster_node_removal_attempts",
            "cluster_sharing_membership_intents",
            "cluster_sharing_join_intents",
            "cluster_sharing_join_declarations",
            "cluster_sharing_membership_generation",
        ]);
    }
    guards.push(format!(
        "(SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN({}))={}",
        required
            .iter()
            .map(|name| quote(name))
            .collect::<Vec<_>>()
            .join(","),
        required.len()
    ));
    for (table, second) in [
        ("media_session_requests", "request_id"),
        ("media_playback_pointers", "playback_id"),
        ("media_session_preparations", "playback_id"),
        ("media_playback_desired", "playback_id"),
        ("media_session_producer_recovery", "playback_id"),
        ("library_channel_session_recipes", "request_id"),
    ] {
        guards.push(format!("EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name='owner_key' AND type='TEXT' AND \"notnull\"=1 AND pk=1) AND EXISTS(SELECT 1 FROM pragma_table_info('{table}') WHERE name='{second}' AND pk=2)"));
    }
    guards.push(super::catalog_guard::typed_objects(&objects));
    guards.join(" AND ")
}

pub(crate) fn local_scope(local: &LocalSourceAuthority) -> String {
    format!(
        "({}) AND ({})",
        schema_guard_for(true),
        local.literal_predicate()
    )
}

fn store_scope<T: Backend>(backend: &T) -> String {
    backend
        .local_source_authority()
        .map_or_else(schema_guard, local_scope)
}

fn assignment_scope(assignment: &SourceDispatchAssignment) -> String {
    assignment
        .members
        .local()
        .map_or_else(schema_guard, local_scope)
}

fn authority_matches<T: Backend>(backend: &T, members: &SourceAuthority) -> bool {
    backend.local_source_authority() == members.local()
}

pub(crate) async fn native_layout_ready<T: Backend>(backend: &T) -> Result<bool, StoreError> {
    if backend.local_source_authority().is_none() {
        return Ok(false);
    }
    present(backend).await
}

async fn present<T: Backend>(backend: &T) -> Result<bool, StoreError> {
    let rows = backend
        .sharing_read(
            &format!(
                "SELECT json_quote(CASE WHEN {} THEN 1 ELSE 0 END) AS payload",
                store_scope(backend)
            ),
            vec![],
        )
        .await?;
    Ok(rows.first().map(String::as_str) == Some("1"))
}

const BINDING_JSON: &str = "json_object('incarnation',b.incarnation_id,'owner_key',b.owner_key,'grant',b.share_grant_id,'viewer',b.share_viewer_key,'request',b.request_id,'fingerprint',b.request_fingerprint,'playback',b.playback_id,'source',b.source_server_id,'epoch',b.catalogue_epoch,'library',b.library_id,'item',b.item_id,'file',b.file_id,'revision',b.file_revision,'reservation',b.reservation_state,'start_resolved',b.start_resolved_at_ms,'dispatch',b.dispatch_generation,'request_state',r.state,'request_owner',r.owner_node_id,'response',CASE WHEN length(CAST(r.response_json AS BLOB))<=131072 THEN r.response_json ELSE NULL END)";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BindingRow {
    incarnation: String,
    owner_key: String,
    grant: String,
    viewer: String,
    request: String,
    fingerprint: String,
    playback: String,
    source: String,
    epoch: String,
    library: SourceId,
    item: SourceId,
    file: SourceId,
    revision: FileRevision,
    reservation: String,
    start_resolved: Option<i64>,
    dispatch: i64,
    request_state: Option<String>,
    request_owner: Option<String>,
    response: Option<String>,
}
fn canonical_uuid(value: &str) -> Result<Uuid, StoreError> {
    let uuid = Uuid::parse_str(value).map_err(|_| invalid())?;
    if uuid.to_string() != value {
        return Err(invalid());
    }
    Ok(uuid)
}
impl BindingRow {
    fn handle(&self) -> Result<SourceBindingHandle, StoreError> {
        if !is_hash(&self.fingerprint)
            || !(1..=128).contains(&self.request.len())
            || !(1..=128).contains(&self.playback.len())
            || self.dispatch < 0
            || self.start_resolved.is_some_and(|value| value <= 0)
            || !matches!(self.reservation.as_str(), "held" | "released")
        {
            return Err(invalid());
        }
        let principal = PlaybackPrincipal::from_projection(
            "sharing",
            None,
            Some(&self.grant),
            Some(&self.viewer),
            &self.owner_key,
        )
        .map_err(|_| invalid())?;
        Ok(SourceBindingHandle {
            incarnation_id: canonical_uuid(&self.incarnation)?,
            principal,
            request_id: self.request.clone(),
            request_fingerprint: self.fingerprint.clone(),
            playback_id: self.playback.clone(),
            source_server_id: canonical_uuid(&self.source)?,
            catalogue_epoch: canonical_uuid(&self.epoch)?,
            library_id: self.library.clone(),
            item_id: self.item.clone(),
            file_id: self.file.clone(),
            file_revision: self.revision.clone(),
            released: self.reservation == "released",
        })
    }
}
fn agrees(binding: &SourceBindingHandle, intent: &SourceSessionIntent) -> bool {
    binding.principal == intent.request.principal
        && binding.request_id == intent.request.request_id
        && binding.request_fingerprint == intent.request.request_fingerprint
        && binding.playback_id == intent.request.playback_id
        && binding.source_server_id == intent.witness.server
        && binding.catalogue_epoch == intent.witness.epoch
        && binding.library_id == intent.witness.library
        && binding.item_id == intent.witness.item
        && binding.file_id == intent.witness.file
        && binding.file_revision == intent.request.file_revision
}

async fn binding_row<T: Backend>(
    backend: &T,
    owner: &str,
    request: &str,
) -> Result<Option<BindingRow>, StoreError> {
    let rows = backend
        .sharing_read(
            &format!(
                "SELECT {BINDING_JSON} AS payload FROM sharing_source_session_bindings b
         LEFT JOIN media_session_requests r ON r.owner_key=b.owner_key
           AND r.request_id=b.request_id AND r.incarnation_id=b.incarnation_id
           AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id
         WHERE b.owner_key=$1 AND b.request_id=$2"
            ),
            vec![owner.to_owned().into(), request.to_owned().into()],
        )
        .await?;
    if rows.len() > 1 {
        return Err(invalid());
    }
    rows.first()
        .map(|row| serde_json::from_str(row).map_err(|_| invalid()))
        .transpose()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SupersededRow {
    binding: BindingRow,
    routing_boot: String,
    initial_credential_hash: String,
    grant_token_hash: Option<String>,
    owner_identity: String,
    route_response: Option<String>,
}
/// The session and control epoch the dead process published for this
/// incarnation, read from its durable Start response.
pub(super) fn published_lineage(response: Option<&str>) -> Option<(Uuid, i64)> {
    let value: serde_json::Value = serde_json::from_str(response?).ok()?;
    let session = Uuid::parse_str(value.get("session_id")?.as_str()?).ok()?;
    let epoch = match value.get("control") {
        Some(control) => control.get("control_epoch"),
        None => value.get("control_epoch"),
    }?
    .as_i64()?;
    (epoch > 0).then_some((session, epoch))
}
/// Whether `owner` may settle what its superseded boots left: this process is
/// the current boot of that node, over an installed Source layout.
async fn superseding_owner<T: Backend>(
    backend: &T,
    owner: &str,
    current_boot: Uuid,
    members: &SourceAuthority,
) -> Result<bool, StoreError> {
    Ok(!owner.is_empty()
        && owner.len() <= 256
        && !current_boot.is_nil()
        && current_boot.get_version_num() == 4
        && authority_matches(backend, members)
        && members
            .local()
            .is_none_or(|local| local.node_id == owner && local.boot_id == current_boot)
        && present(backend).await?)
}
/// The process that claimed `b` is gone: its ledger `c` routes to node `$1`
/// under a registry boot other than `$2`, and `$2` is the boot that node
/// publishes now. One data directory admits one process, so the routed boot
/// can write nothing more.
fn superseded_boot_guard(members: &SourceAuthority) -> String {
    let current = if let Some(local) = members.local() {
        // A restored image retains its historical custody, which cannot be
        // settled by the fresh sharing identity provisioned at the next boot.
        format!("({}) AND EXISTS(SELECT 1 FROM sharing_identity s WHERE s.singleton=1 AND s.server_id=b.source_server_id AND s.catalogue_epoch=b.catalogue_epoch)", local.literal_predicate())
    } else {
        "EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities k ON k.node_id=n.node_id AND k.last_seen_at=n.last_seen_at WHERE n.node_id=$1 AND n.removed_at IS NULL AND k.capability='sharing_ingress_boot_v1:'||$2)
         AND NOT EXISTS(SELECT 1 FROM cluster_node_capabilities k WHERE k.node_id=$1
           AND k.capability='sharing_ingress_boot_v1:'||json_extract(c.custody_json,'$.source_routing.registry_boot_id'))".to_owned()
    };
    format!("json_extract(c.custody_json,'$.source_routing.owner_node_id')=$1 AND json_extract(c.custody_json,'$.source_routing.registry_boot_id')<>$2 AND ({current})")
}
/// Held claims whose process died before it assigned them an owner. Nothing
/// was dispatched, so nothing physical can remain; only the reservation does.
/// The request row is not needed: an older build's maintenance deleted it.
///
/// A member that was removed never comes back to settle its own, and the
/// assignment refuses a removed owner in its own write, so any member may
/// release those. Held claims are at most the Source's slots, so no paging.
async fn superseded_unassigned_claims<T: Backend>(
    backend: &T,
    owner: &str,
    current_boot: Uuid,
    members: &SourceAuthority,
) -> Result<Vec<SourceBindingHandle>, StoreError> {
    if !superseding_owner(backend, owner, current_boot, members).await? {
        return Ok(Vec::new());
    }
    let removed = if members.local().is_some() {
        "0"
    } else {
        "EXISTS(SELECT 1 FROM cluster_nodes n WHERE n.node_id=json_extract(c.custody_json,'$.source_routing.owner_node_id') AND n.removed_at IS NOT NULL)"
    };
    let rows = backend
        .sharing_read(
            &format!(
                "SELECT {BINDING_JSON} AS payload FROM sharing_source_session_bindings b
         JOIN sharing_ingress_custody c ON c.principal_kind='source' AND c.incarnation_id=b.incarnation_id
         LEFT JOIN media_session_requests r ON r.owner_key=b.owner_key
           AND r.request_id=b.request_id AND r.incarnation_id=b.incarnation_id
         WHERE b.reservation_state='held' AND b.dispatch_generation=0
           AND (({}) OR ({removed}))
         ORDER BY b.incarnation_id",
                superseded_boot_guard(members)
            ),
            vec![owner.to_owned().into(), current_boot.to_string().into()],
        )
        .await?;
    rows.iter()
        .map(|row| {
            serde_json::from_str::<BindingRow>(row)
                .map_err(|_| invalid())?
                .handle()
        })
        .collect()
}
/// Put back the request row that an older build's maintenance deleted under a
/// held, dispatched binding of a superseded boot. Every guarded settlement
/// write reads that row, so without it the binding could never be released.
/// The binding and its ledger carry the whole identity; what the Start
/// answered is lost, so the row comes back failed and grants nothing.
async fn restore_superseded_requests<T: Backend>(
    backend: &T,
    owner: &str,
    current_boot: Uuid,
    members: &SourceAuthority,
) -> Result<(), StoreError> {
    if !superseding_owner(backend, owner, current_boot, members).await? {
        return Ok(());
    }
    let restore = format!("INSERT INTO media_session_requests(owner_key,principal_kind,user_id,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,state,claim_expires_at_ms,incarnation_id,owner_node_id,response_json,updated_at_ms)
 SELECT b.owner_key,'sharing',NULL,b.share_grant_id,b.share_viewer_key,b.request_id,b.request_fingerprint,b.playback_id,'failed',b.created_at_ms,b.incarnation_id,$1,NULL,$3
 FROM sharing_source_session_bindings b
 JOIN sharing_ingress_custody c ON c.principal_kind='source' AND c.incarnation_id=b.incarnation_id
 WHERE b.reservation_state='held' AND b.dispatch_generation=1 AND ({}) AND ({})
 AND NOT EXISTS(SELECT 1 FROM media_session_requests r WHERE r.incarnation_id=b.incarnation_id OR (r.owner_key=b.owner_key AND r.request_id=b.request_id))",
        superseded_boot_guard(members),
        store_scope(backend));
    backend
        .sharing_txn(vec![(
            restore,
            vec![
                owner.to_owned().into(),
                current_boot.to_string().into(),
                now_ms()?.into(),
            ],
        )])
        .await?;
    Ok(())
}
/// Dispatched Source incarnations whose custody routes to `owner` under a
/// registry boot other than `current_boot`, read only while the native
/// directory owner or live membership publishes it. Held and released bindings are both
/// returned: a released one answers an exact End or ACK replay. Without
/// `incarnation`, held ones after `after` in incarnation order, so a caller
/// pages past incarnations that cannot settle yet.
async fn superseded_incarnations<T: Backend>(
    backend: &T,
    owner: &str,
    current_boot: Uuid,
    incarnation: Option<Uuid>,
    after: Option<Uuid>,
    members: &SourceAuthority,
    limit: usize,
) -> Result<Vec<SupersededSourceIncarnation>, StoreError> {
    if !(1..=64).contains(&limit)
        || !superseding_owner(backend, owner, current_boot, members).await?
    {
        return Ok(Vec::new());
    }
    let only = match incarnation {
        Some(incarnation) => format!("b.incarnation_id='{incarnation}'"),
        None => match after {
            Some(after) => format!("b.reservation_state='held' AND b.incarnation_id>'{after}'"),
            None => "b.reservation_state='held'".to_owned(),
        },
    };
    let boot_guard = superseded_boot_guard(members);
    let rows = backend
        .sharing_read(
            &format!(
                "SELECT json_object('binding',json({BINDING_JSON}),'routing_boot',json_extract(c.custody_json,'$.source_routing.registry_boot_id'),'initial_credential_hash',json_extract(c.custody_json,'$.source_routing.initial_credential_hash'),'grant_token_hash',(SELECT e.token_hash FROM sharing_exports e WHERE e.id=b.share_grant_id),'owner_identity',c.owner_identity,'route_response',(SELECT s.response_json FROM media_sessions s WHERE s.incarnation_id=b.incarnation_id AND b.start_resolved_at_ms IS NOT NULL AND length(CAST(s.response_json AS BLOB))<=131072)) AS payload
         FROM sharing_source_session_bindings b
         JOIN media_session_requests r ON r.owner_key=b.owner_key
           AND r.request_id=b.request_id AND r.incarnation_id=b.incarnation_id
           AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id
           AND r.principal_kind='sharing' AND r.user_id IS NULL
           AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key
         JOIN sharing_ingress_custody c ON c.principal_kind='source' AND c.incarnation_id=b.incarnation_id
         WHERE {only} AND b.dispatch_generation=1 AND r.owner_node_id=$1
           AND ({boot_guard})
         ORDER BY b.incarnation_id LIMIT {limit}"
            ),
            vec![owner.to_owned().into(), current_boot.to_string().into()],
        )
        .await?;
    let mut found = Vec::with_capacity(rows.len());
    for row in rows {
        let row: SupersededRow = serde_json::from_str(&row).map_err(|_| invalid())?;
        let dead_boot = canonical_uuid(&row.routing_boot)?;
        if dead_boot == current_boot || !is_hash(&row.initial_credential_hash) {
            return Err(invalid());
        }
        let assignment = SourceDispatchAssignment {
            binding: row.binding.handle()?,
            owner_node_id: owner.to_owned(),
            dispatch_generation: 1,
            members: members.clone(),
        };
        // The ledger row is keyed by the exact custody identity this
        // assignment derives; any other row is not this dispatch's ledger.
        if assignment.custody_identity() != row.owner_identity {
            continue;
        }
        // The route keeps the same answer when the request row was lost.
        let lineage = published_lineage(row.binding.response.as_deref())
            .or_else(|| published_lineage(row.route_response.as_deref()));
        let lineage_lost = row.binding.start_resolved.is_some() && lineage.is_none();
        found.push(SupersededSourceIncarnation {
            assignment,
            dead_boot,
            initial_credential_hash: row.initial_credential_hash,
            grant_token_hash: row.grant_token_hash.filter(|hash| is_hash(hash)),
            published: lineage,
            lineage_lost,
        });
    }
    Ok(found)
}

// Both the atomic INSERT and its refusal diagnostic use this expression.
// A share override inherits only an absent field. The existing four-slot
// bound is an independent guard, even for a malformed stored policy.
const GRANT_STREAM_LIMIT: &str = "min(4, coalesce(
 (SELECT json_extract(limits_json,'$.max_streams') FROM sharing_export_limits WHERE grant_id=$5),
 (SELECT json_extract(value,'$.max_streams') FROM settings WHERE key='sharing.limits.source_default'),4))";

fn occupancy(local: bool) -> String {
    // Restore retains the old identity's bindings and custody. They remain
    // retained but cannot consume this identity's live slots. The complete binding still witnesses each obligation.
    let active_identity = |row: &str| {
        if local {
            format!("EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN sharing_identity s ON s.singleton=1 AND s.server_id=b.source_server_id AND s.catalogue_epoch=b.catalogue_epoch WHERE b.incarnation_id={row}.incarnation_id)")
        } else {
            "1".to_owned()
        }
    };
    // The receiver gives a successor its own private playback ID. Bound
    // overlap to two incarnations of the same viewer and file. Other titles
    // always consume separate slots, even on the same account.
    let active_obligation = active_identity("obligations");
    let active_binding = active_identity("sharing_source_session_bindings");
    format!("WITH obligations(incarnation_id,grant_id) AS (
 SELECT incarnation_id,share_grant_id FROM sharing_source_session_bindings WHERE reservation_state='held'
 UNION SELECT incarnation_id,share_grant_id FROM media_session_requests WHERE principal_kind='sharing' AND state='starting'
 UNION SELECT incarnation_id,share_grant_id FROM media_sessions WHERE principal_kind='sharing' AND state IN('starting','active')
 UNION SELECT staged_incarnation_id,share_grant_id FROM media_session_preparations WHERE principal_kind='sharing'),
 viewers AS(SELECT obligations.grant_id, binding.share_viewer_key, binding.file_id, count(*) AS owners
 FROM obligations JOIN sharing_source_session_bindings binding ON binding.incarnation_id=obligations.incarnation_id
 WHERE {active_obligation} GROUP BY obligations.grant_id, binding.share_viewer_key, binding.file_id),
 counts AS(SELECT count(*) AS source_slots,coalesce(sum(grant_id=$5),0) AS grant_slots,{GRANT_STREAM_LIMIT} AS stream_limit,
 (SELECT count(*) FROM viewers WHERE grant_id=$5 AND share_viewer_key=$6 AND file_id=$15 AND owners>=2) AS pair_full
 FROM viewers WHERE NOT (grant_id=$5 AND share_viewer_key=$6 AND file_id=$15)),
 pending AS(SELECT count(*) AS grant_starts FROM sharing_source_session_bindings WHERE share_grant_id=$5 AND reservation_state='held' AND start_resolved_at_ms IS NULL AND {active_binding})")
}

/// Every sharing row that is or can become an obligation has its binding.
/// A settled request is neither, so its history is not read here.
fn coherent_bindings() -> &'static str {
    "NOT EXISTS(SELECT 1 FROM media_session_requests r LEFT JOIN sharing_source_session_bindings b ON b.incarnation_id=r.incarnation_id WHERE r.principal_kind='sharing' AND r.state='starting' AND (b.incarnation_id IS NULL OR b.owner_key<>r.owner_key OR b.share_grant_id<>r.share_grant_id OR b.share_viewer_key<>r.share_viewer_key OR b.request_id<>r.request_id OR b.request_fingerprint<>r.request_fingerprint OR b.playback_id<>r.playback_id))
 AND NOT EXISTS(SELECT 1 FROM media_sessions s LEFT JOIN sharing_source_session_bindings b ON b.incarnation_id=s.incarnation_id WHERE s.principal_kind='sharing' AND (b.incarnation_id IS NULL OR b.owner_key<>s.owner_key OR b.share_grant_id<>s.share_grant_id OR b.share_viewer_key<>s.share_viewer_key OR b.request_fingerprint<>s.request_fingerprint OR b.playback_id<>s.playback_id))
 AND NOT EXISTS(SELECT 1 FROM media_session_preparations p LEFT JOIN sharing_source_session_bindings b ON b.incarnation_id=p.staged_incarnation_id WHERE p.principal_kind='sharing' AND (b.incarnation_id IS NULL OR b.owner_key<>p.owner_key OR b.share_grant_id<>p.share_grant_id OR b.share_viewer_key<>p.share_viewer_key OR b.playback_id<>p.playback_id))"
}

fn authority_guard(members: &SourceAuthority, member_guard: &str) -> String {
    // The integer equalities seek candidates. The text comparisons remain
    // the identity witness, including their treatment of noncanonical values.
    format!("({member_guard}) AND ({}) AND ({})
 AND EXISTS(SELECT 1 FROM settings WHERE key='sharing_enabled' AND CASE WHEN typeof(value)='text' AND length(CAST(value AS BLOB))<=64 THEN lower(trim(value)) IN('1','true','yes','on') ELSE 0 END)
 AND $4='share:'||$5||':'||$6 AND length($7) BETWEEN 1 AND 128
 AND length($8)=64 AND length($9) BETWEEN 1 AND 128 AND length($10)=36
 AND length($16)=64 AND $19>0
 AND EXISTS(SELECT 1 FROM sharing_exports e JOIN sharing_identity s ON s.singleton=1
 JOIN sharing_export_libraries x ON x.grant_id=e.id JOIN libraries l ON l.id=x.library_id
 JOIN items i ON i.library_id=l.id JOIN files f ON f.item_id=i.id
 JOIN sharing_catalogue_keys k ON k.singleton=1 AND k.server_id=s.server_id AND k.catalogue_epoch=s.catalogue_epoch
 WHERE e.id=$5 AND e.token_hash=$17 AND e.state='active' AND s.server_id=$11 AND s.catalogue_epoch=$12
 AND CAST(i.library_id AS TEXT)=$13 AND CAST(i.id AS TEXT)=$14 AND CAST(f.id AS TEXT)=$15
 AND i.library_id=CAST($13 AS INTEGER) AND i.id=CAST($14 AS INTEGER) AND f.id=CAST($15 AS INTEGER)
 AND i.kind IN('movie','episode') AND l.kind IN('movies','shows')
 AND EXISTS(SELECT 1 FROM item_identity_watermark WHERE singleton=1 AND importing=0)
 AND ({})=$18 AND k.revision_envelope=$20)",schema_guard_for(members.local().is_some()),coherent_bindings(),file_revision_guarded_projection_sql())
}

fn claim_values(
    intent: &SourceSessionIntent,
    members: String,
    cutoff: i64,
    now: i64,
) -> Vec<Value> {
    let PlaybackPrincipal::Sharing {
        grant_id,
        viewer_key,
    } = &intent.request.principal
    else {
        unreachable!("sealed Sharing intent")
    };
    vec![
        members.into(),
        cutoff.into(),
        now.into(),
        intent.request.principal.owner_key().into(),
        (*grant_id).into(),
        viewer_key.as_str().to_owned().into(),
        intent.request.request_id.clone().into(),
        intent.request.request_fingerprint.clone().into(),
        intent.request.playback_id.clone().into(),
        intent.request.incarnation_id.into(),
        intent.witness.server.into(),
        intent.witness.epoch.into(),
        intent.witness.library.as_str().to_owned().into(),
        intent.witness.item.as_str().to_owned().into(),
        intent.witness.file.as_str().to_owned().into(),
        intent.request.file_revision.as_str().to_owned().into(),
        intent.request.credential_hash.clone().into(),
        intent.witness.canonical_projection().to_owned().into(),
        intent.request.claim_expires_at_ms.into(),
        intent.revision_key_envelope.as_stored().to_owned().into(),
    ]
}

async fn authorized<T: Backend>(
    backend: &T,
    guard: &str,
    values: Vec<Value>,
) -> Result<bool, StoreError> {
    let rows = backend
        .sharing_read(
            &format!("SELECT json_quote(CASE WHEN {guard} THEN 1 ELSE 0 END) AS payload"),
            values,
        )
        .await?;
    Ok(rows.first().map(String::as_str) == Some("1"))
}

/// This deliberately narrow predicate requires proved global file quiescence.
/// Offline nodes and expired leases never establish physical stop. Locate and
/// the first-claim CAS use the identical predicate.
///
/// File work blocks only once started: claiming a job or beginning an analysis
/// phase is what takes Source custody. Work still waiting to be claimed (a
/// queued job, or a request queued or submitted to one) holds no reader and can
/// wait for days, so it must not keep a file on a node that has left.
///
/// Released bindings are retained for good, so no clause may walk a file's
/// history. A held peer is found by reservation; every other obligation is
/// found from its own table, which holds only recent work, and joined to its
/// binding by key. A released peer needs no custody check: each release
/// requires a sealed ledger with every slot closed, and neither reopens.
/// Its settled request row is deleted after a day, so the anchor may have
/// none; one in any other state still refuses.
fn designation_retirable(d: &str) -> String {
    let same = format!("peer.source_server_id={d}.server_id AND peer.catalogue_epoch={d}.catalogue_epoch AND peer.file_id={d}.file_id AND peer.file_revision={d}.file_revision");
    format!("{d}.designation_epoch<9223372036854775807 AND EXISTS(SELECT 1 FROM sharing_source_session_bindings old WHERE old.owner_key={d}.anchor_owner_key AND old.request_id={d}.anchor_request_id AND old.incarnation_id={d}.anchor_incarnation_id AND old.source_server_id={d}.server_id AND old.catalogue_epoch={d}.catalogue_epoch AND old.file_id={d}.file_id AND old.file_revision={d}.file_revision AND old.reservation_state='released' AND old.start_resolved_at_ms IS NOT NULL AND old.released_at_ms IS NOT NULL AND length(old.release_fingerprint)=64
  AND NOT EXISTS(SELECT 1 FROM media_session_requests request WHERE request.owner_key=old.owner_key AND request.request_id=old.request_id AND NOT(request.incarnation_id=old.incarnation_id AND request.request_fingerprint=old.request_fingerprint AND request.playback_id=old.playback_id AND request.state IN('failed','resolved'))))
 AND NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings peer WHERE peer.reservation_state='held' AND {same})
 AND NOT EXISTS(SELECT 1 FROM media_sessions route CROSS JOIN sharing_source_session_bindings peer ON peer.incarnation_id=route.incarnation_id WHERE route.principal_kind='sharing' AND route.state<>'ended' AND {same})
 AND NOT EXISTS(SELECT 1 FROM job_leases lease CROSS JOIN sharing_source_session_bindings peer ON peer.incarnation_id=substr(lease.resource,9) WHERE lease.resource>='session:' AND lease.resource<'session;' AND {same})
 AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins pin CROSS JOIN sharing_source_session_bindings peer ON peer.incarnation_id=pin.consumer_id WHERE pin.consumer_kind='media_session' AND {same})
 AND NOT EXISTS(SELECT 1 FROM media_session_preparations preparation CROSS JOIN sharing_source_session_bindings peer ON peer.incarnation_id=preparation.staged_incarnation_id WHERE {same})
 AND NOT EXISTS(SELECT 1 FROM media_playback_pointers pointer CROSS JOIN sharing_source_session_bindings peer ON peer.incarnation_id=pointer.current_incarnation_id WHERE {same})
 AND NOT EXISTS(SELECT 1 FROM library_channel_session_recipes recipe CROSS JOIN sharing_source_session_bindings peer ON peer.incarnation_id=recipe.incarnation_id WHERE {same})
 AND NOT EXISTS(SELECT 1 FROM analysis_requests analysis WHERE analysis.file_id=CAST({d}.file_id AS INTEGER) AND analysis.state='running')
 AND NOT EXISTS(SELECT 1 FROM analysis_coordination_roles role WHERE role.file_id=CAST({d}.file_id AS INTEGER) AND role.active_custody_id IS NOT NULL)
 AND NOT EXISTS(SELECT 1 FROM background_jobs job WHERE job.kind='fragment_index_build' AND json_extract(job.payload_json,'$.file_id')=+CAST({d}.file_id AS INTEGER) AND job.state IN('running','cancelling'))
 AND NOT EXISTS(SELECT 1 FROM source_leases custody JOIN analysis_requests analysis ON custody.owner_kind='analysis' AND custody.work_id=analysis.request_id WHERE analysis.file_id=CAST({d}.file_id AS INTEGER))
 AND NOT EXISTS(SELECT 1 FROM source_leases custody JOIN background_jobs job ON custody.owner_kind='job' AND custody.work_id=job.id WHERE job.kind='fragment_index_build' AND json_extract(job.payload_json,'$.file_id')=CAST({d}.file_id AS INTEGER))")
}
fn designation_fence_guard(binding: &str) -> String {
    format!("(NOT EXISTS(SELECT 1 FROM copy_source_designation_bindings epoch WHERE epoch.incarnation_id={binding}.incarnation_id) OR EXISTS(SELECT 1 FROM copy_source_designation_bindings epoch JOIN copy_source_owner_designations current ON current.server_id=epoch.server_id AND current.catalogue_epoch=epoch.catalogue_epoch AND current.file_id=epoch.file_id AND current.file_revision=epoch.file_revision AND current.owner_node_id=epoch.owner_node_id AND current.designation_epoch=epoch.designation_epoch WHERE epoch.incarnation_id={binding}.incarnation_id AND epoch.server_id={binding}.source_server_id AND epoch.catalogue_epoch={binding}.catalogue_epoch AND epoch.file_id={binding}.file_id AND epoch.file_revision={binding}.file_revision))")
}

fn fresh_statements(
    guard: &str,
    values: Vec<Value>,
    routing_identity: &str,
    routing_json: &str,
    designated_node: &str,
    local: bool,
) -> Vec<Statement> {
    let occupancy = occupancy(local);
    let window = window_starts("$5", "$3");
    let node = quote(designated_node);
    let designation=format!("EXISTS(SELECT 1 FROM copy_source_owner_designations d WHERE d.server_id=$11 AND d.catalogue_epoch=$12 AND d.file_id=$15 AND d.file_revision=$16 AND d.owner_node_id={node})");
    let guarded = format!("({guard}) AND ({designation})");
    let claim_guard = guard;
    let guard = guarded.as_str();
    let routing_identity = quote(routing_identity);
    let routing_json = quote(routing_json);
    let exact="b.incarnation_id=$10 AND b.owner_key=$4 AND b.share_grant_id=$5 AND b.share_viewer_key=$6 AND b.request_id=$7 AND b.request_fingerprint=$8 AND b.playback_id=$9 AND b.source_server_id=$11 AND b.catalogue_epoch=$12 AND b.library_id=$13 AND b.item_id=$14 AND b.file_id=$15 AND b.file_revision=$16 AND b.reservation_state='held' AND b.dispatch_generation=0 AND b.start_resolved_at_ms IS NULL";
    vec![
      (format!("INSERT INTO copy_source_owner_designations(server_id,catalogue_epoch,file_id,file_revision,owner_node_id,anchor_owner_key,anchor_request_id,anchor_incarnation_id,designation_epoch) SELECT $11,$12,$15,$16,{node},$4,$7,$10,1 WHERE ({claim_guard}) AND $19>$3 ON CONFLICT(server_id,catalogue_epoch,file_id,file_revision) DO UPDATE SET owner_node_id=excluded.owner_node_id,anchor_owner_key=excluded.anchor_owner_key,anchor_request_id=excluded.anchor_request_id,anchor_incarnation_id=excluded.anchor_incarnation_id,designation_epoch=copy_source_owner_designations.designation_epoch+1 WHERE (copy_source_owner_designations.anchor_owner_key<>$4 OR copy_source_owner_designations.anchor_request_id<>$7) AND ({})",designation_retirable("copy_source_owner_designations")),values.clone()),
      (format!("{occupancy} INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms)
 SELECT $10,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3 FROM counts,pending
 WHERE {guard} AND $19>$3 AND source_slots<8 AND grant_slots<stream_limit AND grant_starts<2 AND pair_full=0
 AND {window}<{MAX_GRANT_WINDOW_STARTS}
 AND NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE incarnation_id=$10 OR(owner_key=$4 AND request_id=$7))
 AND NOT EXISTS(SELECT 1 FROM media_session_requests WHERE owner_key=$4 AND request_id=$7)
 AND NOT EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id=$10)
 AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$10)
 AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$10)
 AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$10)
 AND NOT EXISTS(SELECT 1 FROM library_channel_session_recipes WHERE incarnation_id=$10)
 AND NOT EXISTS(SELECT 1 FROM media_playback_pointers WHERE current_incarnation_id=$10)"),values.clone()),
      (format!("INSERT INTO copy_source_designation_bindings(incarnation_id,server_id,catalogue_epoch,file_id,file_revision,owner_node_id,designation_epoch) SELECT b.incarnation_id,d.server_id,d.catalogue_epoch,d.file_id,d.file_revision,d.owner_node_id,d.designation_epoch FROM sharing_source_session_bindings b JOIN copy_source_owner_designations d ON d.server_id=b.source_server_id AND d.catalogue_epoch=b.catalogue_epoch AND d.file_id=b.file_id AND d.file_revision=b.file_revision WHERE {exact} AND {guard} AND d.owner_node_id={node}"),values.clone()),
      (format!("INSERT INTO media_session_requests(owner_key,principal_kind,user_id,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,state,claim_expires_at_ms,incarnation_id,owner_node_id,response_json,updated_at_ms)
 SELECT b.owner_key,'sharing',NULL,b.share_grant_id,b.share_viewer_key,b.request_id,b.request_fingerprint,b.playback_id,'starting',$19,b.incarnation_id,NULL,NULL,$3 FROM sharing_source_session_bindings b
 WHERE {exact} AND {guard} AND $19>$3 ON CONFLICT(owner_key,request_id) DO NOTHING"),values.clone()),
      (format!("INSERT INTO sharing_ingress_custody(principal_kind,incarnation_id,owner_identity,custody_json,revision) SELECT 'source',$10,{routing_identity},{routing_json},1 FROM sharing_source_session_bindings b WHERE {exact} AND {guard} AND EXISTS(SELECT 1 FROM media_session_requests r WHERE r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.owner_node_id IS NULL AND r.state='starting')"),values.clone()),
      // Only this named NOT NULL failure is recognized as a lost guarded
      // proposal. Every other database failure remains an error.
      (format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms)
 SELECT NULL,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3
 WHERE NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN media_session_requests r ON r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.incarnation_id=b.incarnation_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key AND r.state='starting' AND r.owner_node_id IS NULL AND r.claim_expires_at_ms=$19 WHERE {exact} AND {guard} AND EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id=b.incarnation_id AND c.owner_identity={routing_identity} AND c.custody_json={routing_json} AND c.revision=1) AND EXISTS(SELECT 1 FROM copy_source_designation_bindings epoch JOIN copy_source_owner_designations current ON current.server_id=epoch.server_id AND current.catalogue_epoch=epoch.catalogue_epoch AND current.file_id=epoch.file_id AND current.file_revision=epoch.file_revision AND current.owner_node_id=epoch.owner_node_id AND current.designation_epoch=epoch.designation_epoch WHERE epoch.incarnation_id=b.incarnation_id AND epoch.server_id=b.source_server_id AND epoch.catalogue_epoch=b.catalogue_epoch AND epoch.file_id=b.file_id AND epoch.file_revision=b.file_revision))"),values),
    ]
}

fn lost_proposal(error: &StoreError) -> bool {
    error
        .to_string()
        .contains("NOT NULL constraint failed: sharing_source_session_bindings.incarnation_id")
}

/// Current SQL permission for the assigned worker's admitted preparation.
/// This asserts no media route exists yet; it never proves physical settlement.
fn source_index_preparation_condition(
    authority: &SourceSessionWriteAuthority,
) -> Result<Option<Statement>, StoreError> {
    let members = &authority.assignment.members;
    let Ok((floor, roster, cutoff, observed)) = members.write_guard(now_ms()?, 1, 2, 3) else {
        return Ok(None);
    };
    let (owner_input, owner_fence) = owner_inputs(members, &authority.assignment.owner_node_id)?;
    let mut values = claim_values(&authority.intent, roster, cutoff, observed);
    values.extend([
        owner_input,
        authority.assignment.owner_node_id.clone().into(),
        authority.assignment.dispatch_generation.into(),
        owner_fence,
    ]);
    let guard = format!(
        "({}) AND ({})",
        authority_guard(members, &floor),
        designation_fence_guard("b")
    );
    let exact = "b.incarnation_id=$10 AND b.owner_key=$4 AND b.share_grant_id=$5 AND b.share_viewer_key=$6 AND b.request_id=$7 AND b.request_fingerprint=$8 AND b.playback_id=$9 AND b.source_server_id=$11 AND b.catalogue_epoch=$12 AND b.library_id=$13 AND b.item_id=$14 AND b.file_id=$15 AND b.file_revision=$16 AND b.reservation_state='held' AND b.dispatch_generation=$23 AND $23=1 AND b.start_resolved_at_ms IS NULL";
    let request = "r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key AND r.state='starting' AND r.claim_expires_at_ms=$19 AND r.claim_expires_at_ms>$3 AND r.owner_node_id=$22";
    let owner = owner_guard(members);
    let condition = format!("EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN media_session_requests r ON {request} WHERE {exact} AND {guard} AND {owner}) AND NOT EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id=$10) AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$10) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$10) AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$10)");
    Ok(Some((condition, values)))
}

enum SourcePreparationPermissionRead {
    Ready,
    Unavailable,
    AssertionRefused,
}

async fn source_preparation_permission<B: Backend>(
    backend: &B,
    authority: &SourceSessionWriteAuthority,
) -> Result<bool, StoreError> {
    Ok(matches!(
        source_preparation_permission_read(backend, authority).await?,
        SourcePreparationPermissionRead::Ready
    ))
}

async fn source_preparation_permission_read<B: Backend>(
    backend: &B,
    authority: &SourceSessionWriteAuthority,
) -> Result<SourcePreparationPermissionRead, StoreError> {
    let Some((condition, values)) = source_index_preparation_condition(authority)? else {
        // A preflight refusal executed no assertion. It cannot establish the
        // concrete guarded-write rejection required for heartbeat refresh.
        return Ok(SourcePreparationPermissionRead::Unavailable);
    };
    let assertion = format!("INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT ({condition})");
    match backend.sharing_txn(vec![(assertion, values)]).await {
        Ok(counts) if counts.as_slice() == [0] => Ok(SourcePreparationPermissionRead::Ready),
        Ok(_) => Err(invalid()),
        Err(error) if lost_proposal(&error) => {
            Ok(SourcePreparationPermissionRead::AssertionRefused)
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn source_activation_guard(
    authority: &SourceSessionWriteAuthority,
    activation: &crate::domain::MediaSessionActivation,
) -> Result<Option<Statement>, StoreError> {
    let binding = &authority.assignment.binding;
    let now = now_ms()?;
    if activation.principal != binding.principal
        || activation.incarnation_id != binding.incarnation_id.to_string()
        || activation.playback_id != binding.playback_id
        || activation.request_id.as_deref() != Some(&binding.request_id)
        || activation.request_fingerprint != binding.request_fingerprint
        || activation.owner_node_id != authority.assignment.owner_node_id
        || !activation.fence_predecessor
        || activation.expected_predecessor_incarnation_id.is_some()
        || activation.lease_expires_at_ms <= now
        || activation.now_ms <= 0
        || activation.now_ms > now
        || now.saturating_sub(activation.now_ms) > 5000
    {
        return Ok(None);
    }
    let members = &authority.assignment.members;
    let Ok((floor, roster, cutoff, observed)) = members.write_guard(now, 1, 2, 3) else {
        return Ok(None);
    };
    let (owner_input, owner_fence) = owner_inputs(members, &authority.assignment.owner_node_id)?;
    let mut values = claim_values(&authority.intent, roster, cutoff, observed);
    values.extend([
        owner_input,
        authority.assignment.owner_node_id.clone().into(),
        authority.assignment.dispatch_generation.into(),
        owner_fence,
        activation.session_id.clone().into(),
    ]);
    let guard = format!(
        "({}) AND ({})",
        authority_guard(members, &floor),
        designation_fence_guard("b")
    );
    let exact = "b.incarnation_id=$10 AND b.owner_key=$4 AND b.share_grant_id=$5 AND b.share_viewer_key=$6 AND b.request_id=$7 AND b.request_fingerprint=$8 AND b.playback_id=$9 AND b.source_server_id=$11 AND b.catalogue_epoch=$12 AND b.library_id=$13 AND b.item_id=$14 AND b.file_id=$15 AND b.file_revision=$16 AND b.reservation_state='held' AND b.dispatch_generation=$23 AND $23=1 AND b.start_resolved_at_ms IS NULL";
    let request = "r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key AND r.state='starting' AND r.claim_expires_at_ms=$19 AND r.claim_expires_at_ms>$3 AND r.owner_node_id=$22";
    let local = owner_guard(members);
    let route = "s.incarnation_id=$10 AND s.owner_key=$4 AND s.principal_kind='sharing' AND s.user_id IS NULL AND s.share_grant_id=$5 AND s.share_viewer_key=$6 AND s.playback_id=$9 AND s.request_fingerprint=$8 AND s.owner_node_id=$22 AND s.owner_epoch=1 AND s.session_id=$25 AND s.state='active' AND s.lease_expires_at_ms>$3";
    let lineage = format!("NOT EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$10 AND NOT ({route})) AND NOT EXISTS(SELECT 1 FROM job_leases j WHERE j.resource='session:'||$10 AND NOT EXISTS(SELECT 1 FROM media_sessions s WHERE {route} AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms AND j.revision>0)) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins p WHERE p.consumer_kind='media_session' AND p.consumer_id=$10 AND NOT EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms WHERE {route})) AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$10)");
    Ok(Some((format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms) SELECT NULL,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3 WHERE NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN media_session_requests r ON {request} WHERE {exact} AND {guard} AND {local} AND ({lineage}))"),values)))
}

pub(crate) fn source_write_refused(error: &StoreError) -> bool {
    lost_proposal(error)
}

async fn replay<T: Backend>(
    backend: &T,
    row: BindingRow,
    intent: &SourceSessionIntent,
    guard: &str,
    values: Vec<Value>,
) -> Result<SourceClaimOutcome, StoreError> {
    let binding = row.handle()?;
    if !authorized(backend, guard, values).await? {
        return Ok(SourceClaimOutcome::Unavailable);
    }
    if !agrees(&binding, intent) {
        return Ok(SourceClaimOutcome::Conflict);
    }
    if binding.released {
        return Ok(SourceClaimOutcome::Retired(binding));
    }
    match row.request_state.as_deref() {
        Some("starting") => Ok(SourceClaimOutcome::InFlight(binding)),
        Some("resolved") => {
            let Some(response_json) = row.response else {
                return Ok(SourceClaimOutcome::Unavailable);
            };
            if response_json.len() > MAX_RESPONSE_BYTES
                || serde_json::from_str::<serde_json::Value>(&response_json).is_err()
            {
                return Err(invalid());
            }
            let rows=backend.sharing_read("SELECT json_quote(count(*)) AS payload FROM media_sessions WHERE incarnation_id=$1 AND owner_key=$2 AND principal_kind='sharing' AND share_grant_id=$3 AND share_viewer_key=$4 AND user_id IS NULL AND playback_id=$5 AND request_fingerprint=$6 AND state='active' AND owner_node_id=$7 AND lease_expires_at_ms>$8 AND publication_ready_at_ms=0",vec![binding.incarnation_id.into(),binding.principal.owner_key().into(),row.grant.clone().into(),row.viewer.clone().into(),binding.playback_id.clone().into(),binding.request_fingerprint.clone().into(),row.request_owner.clone().unwrap_or_default().into(),now_ms()?.into()]).await?;
            if rows.first().map(String::as_str) != Some("1") {
                return Ok(SourceClaimOutcome::Unavailable);
            }
            Ok(SourceClaimOutcome::Resolved {
                binding,
                response_json,
            })
        }
        Some("failed") | None => Ok(SourceClaimOutcome::Unavailable),
        _ => Err(invalid()),
    }
}

#[derive(Deserialize)]
struct OccupancyRow {
    pair_full: i64,
    source_slots: i64,
    grant_slots: i64,
    stream_limit: i64,
    grant_starts: i64,
    window_starts: i64,
}
async fn capacity<T: Backend>(
    backend: &T,
    grant: Uuid,
    viewer: &str,
    file: &str,
) -> Result<Option<SourceCapacity>, StoreError> {
    let sql = occupancy(backend.local_source_authority().is_some())
        .replace("$5", "$1")
        .replace("$6", "$2")
        .replace("$15", "$3");
    let window = window_starts("$1", &now_ms()?.to_string());
    let rows=backend.sharing_read(&format!("{sql} SELECT json_object('pair_full',pair_full,'source_slots',source_slots,'grant_slots',grant_slots,'stream_limit',stream_limit,'grant_starts',grant_starts,'window_starts',{window}) AS payload FROM counts,pending"),vec![grant.into(),viewer.to_owned().into(),file.to_owned().into()]).await?;
    let [row] = rows.as_slice() else {
        return Err(invalid());
    };
    let row: OccupancyRow = serde_json::from_str(row).map_err(|_| invalid())?;
    Ok(if row.source_slots >= 8 {
        Some(SourceCapacity::SourceSlots)
    } else if row.grant_slots >= row.stream_limit {
        Some(SourceCapacity::GrantSlots)
    } else if row.grant_starts >= 2 {
        Some(SourceCapacity::PendingStarts)
    } else if row.pair_full != 0 {
        Some(SourceCapacity::GrantSlots)
    } else if row.window_starts >= MAX_GRANT_WINDOW_STARTS {
        Some(SourceCapacity::GrantWindow)
    } else {
        None
    })
}

struct DispatchPrepared {
    assignment: SourceDispatchAssignment,
    intent: Box<SourceSessionIntent>,
}
enum DispatchPreparedRead {
    Ready(Box<DispatchPrepared>),
    NoAdmission(Box<DispatchPrepared>),
    Unavailable,
    Capacity,
}
async fn assign_dispatch_prepared<T: Backend>(
    backend: &T,
    binding: &SourceBindingHandle,
    credential: &CredentialKey,
    members: &SourceAuthority,
    assigned_only: bool,
) -> Result<DispatchPreparedRead, StoreError> {
    if binding.released
        || !authority_matches(backend, members)
        || members
            .local()
            .is_some_and(|local| !local.matches_master(credential))
        || !present(backend).await?
    {
        return Ok(DispatchPreparedRead::Unavailable);
    }
    let now = now_ms()?;
    if members.write_guard(now, 1, 2, 3).is_err() {
        return Ok(DispatchPreparedRead::Unavailable);
    }
    let (owner_join, candidate_owner) = owner_selector(members)?;
    let owner = binding.principal.owner_key();
    let Some(row) = binding_row(backend, &owner, &binding.request_id).await? else {
        return Ok(DispatchPreparedRead::Unavailable);
    };
    if row.incarnation != binding.incarnation_id.to_string()
        || row.reservation != "held"
        || row.start_resolved.is_some()
        || !matches!(row.dispatch, 0 | 1)
        || (assigned_only && row.dispatch != 1)
        || row.request_state.as_deref() != Some("starting")
    {
        return Ok(DispatchPreparedRead::Unavailable);
    }
    let PlaybackPrincipal::Sharing { grant_id, .. } = &binding.principal else {
        return Err(invalid());
    };
    #[derive(Deserialize)]
    struct CurrentRequest {
        hash: String,
        expires: i64,
        node: String,
    }
    let rows = backend.sharing_read(&format!("SELECT json_object('hash',e.token_hash,'expires',r.claim_expires_at_ms,'node',n.node_id) AS payload FROM media_session_requests r JOIN sharing_exports e ON e.id=r.share_grant_id {owner_join} WHERE r.owner_key=$2 AND r.request_id=$3 AND r.incarnation_id=$4 AND r.request_fingerprint=$5 AND r.playback_id=$6 AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=$7 AND r.share_viewer_key=$8 AND r.state='starting' AND r.claim_expires_at_ms>$9 AND e.state='active' AND length(e.token_hash)=64 AND length(n.node_id) BETWEEN 1 AND 256 AND (r.owner_node_id IS NULL OR r.owner_node_id=n.node_id)"), vec![candidate_owner,owner.clone().into(),binding.request_id.clone().into(),binding.incarnation_id.into(),binding.request_fingerprint.clone().into(),binding.playback_id.clone().into(),(*grant_id).into(),row.viewer.clone().into(),now.into()]).await?;
    let [request] = rows.as_slice() else {
        return Ok(DispatchPreparedRead::Unavailable);
    };
    let current: CurrentRequest = serde_json::from_str(request).map_err(|_| invalid())?;
    if !is_hash(&current.hash) {
        return Ok(DispatchPreparedRead::Unavailable);
    }
    if (row.dispatch == 0 && row.request_owner.is_some())
        || (row.dispatch == 1 && row.request_owner.as_deref() != Some(&current.node))
    {
        return Ok(DispatchPreparedRead::Unavailable);
    }
    let Some(routing) =
        super::sharing_source_ingress_custody::routing(backend, binding, &current.node).await?
    else {
        return Ok(DispatchPreparedRead::Unavailable);
    };
    let request = SourceSessionRequest {
        principal: binding.principal.clone(),
        request_id: binding.request_id.clone(),
        request_fingerprint: binding.request_fingerprint.clone(),
        playback_id: binding.playback_id.clone(),
        incarnation_id: binding.incarnation_id,
        ingress_registry_boot_id: routing.registry_boot_id,
        now_ms: now,
        claim_expires_at_ms: current.expires,
        credential_hash: current.hash,
        item_id: binding.item_id.clone(),
        file_id: binding.file_id.clone(),
        file_revision: binding.file_revision.clone(),
    };
    let intent = match prepare_intent(backend, request, credential, false).await? {
        SourceIntentRead::Ready(intent) => intent,
        SourceIntentRead::Unavailable => return Ok(DispatchPreparedRead::Unavailable),
        SourceIntentRead::Capacity => return Ok(DispatchPreparedRead::Capacity),
    };
    if !agrees(binding, &intent) || !agrees(&row.handle()?, &intent) {
        return Ok(DispatchPreparedRead::Unavailable);
    }
    let Ok((floor, roster, cutoff, observed)) = members.write_guard(now_ms()?, 1, 2, 3) else {
        return Ok(DispatchPreparedRead::Unavailable);
    };
    let guard = format!(
        "({}) AND ({})",
        authority_guard(members, &floor),
        designation_fence_guard("b")
    );
    let (owner_input, owner_fence) = owner_inputs(members, &current.node)?;
    let mut values = claim_values(&intent, roster, cutoff, observed);
    values.extend([
        owner_input,
        current.node.clone().into(),
        row.dispatch.into(),
        owner_fence,
    ]);
    let exact = "b.incarnation_id=$10 AND b.owner_key=$4 AND b.share_grant_id=$5 AND b.share_viewer_key=$6 AND b.request_id=$7 AND b.request_fingerprint=$8 AND b.playback_id=$9 AND b.source_server_id=$11 AND b.catalogue_epoch=$12 AND b.library_id=$13 AND b.item_id=$14 AND b.file_id=$15 AND b.file_revision=$16 AND b.reservation_state='held' AND b.start_resolved_at_ms IS NULL";
    let request_exact = "r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key AND r.state='starting' AND r.claim_expires_at_ms=$19 AND r.claim_expires_at_ms>$3";
    let owned_route = "s.incarnation_id=$10 AND s.owner_key=$4 AND s.principal_kind='sharing' AND s.user_id IS NULL AND s.share_grant_id=$5 AND s.share_viewer_key=$6 AND s.playback_id=$9 AND s.request_fingerprint=$8 AND s.owner_node_id=$22 AND s.owner_epoch=1 AND s.state='active' AND s.lease_expires_at_ms>$3";
    let owner = owner_guard(members);
    let local = format!("{owner} AND $23 IN(0,1) AND NOT EXISTS(SELECT 1 FROM media_sessions s WHERE s.incarnation_id=$10 AND ($23=0 OR NOT ({owned_route}))) AND NOT EXISTS(SELECT 1 FROM job_leases j WHERE j.resource='session:'||$10 AND ($23=0 OR NOT EXISTS(SELECT 1 FROM media_sessions s WHERE {owned_route} AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms AND j.revision>0))) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins p WHERE p.consumer_kind='media_session' AND p.consumer_id=$10 AND ($23=0 OR NOT EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms WHERE {owned_route}))) AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$10)");
    let mut statements = vec![
            (format!("UPDATE sharing_source_session_bindings AS b SET dispatch_generation=1 WHERE {exact} AND b.dispatch_generation=0 AND {guard} AND {local} AND EXISTS(SELECT 1 FROM media_session_requests r WHERE {request_exact} AND r.owner_node_id IS NULL)"),values.clone()),
            (format!("UPDATE media_session_requests AS r SET owner_node_id=$22,updated_at_ms=$3 WHERE $23=0 AND r.owner_node_id IS NULL AND EXISTS(SELECT 1 FROM sharing_source_session_bindings b WHERE {exact} AND b.dispatch_generation=1 AND {request_exact} AND {guard} AND {local})"),values.clone()),
            (format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms) SELECT NULL,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3 WHERE NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN media_session_requests r ON {request_exact} WHERE {exact} AND b.dispatch_generation=1 AND r.owner_node_id=$22 AND {guard} AND {local})"),values),
        ];
    // Refresh of an already assigned startup never executes either ownership
    // UPDATE. The exact original final assertion still checks every fence.
    if assigned_only {
        statements.drain(..2);
    }
    let prepared = Box::new(DispatchPrepared {
        intent,
        assignment: SourceDispatchAssignment {
            binding: binding.clone(),
            owner_node_id: current.node,
            dispatch_generation: 1,
            members: members.clone(),
        },
    });
    match backend.sharing_txn(statements).await {
        Ok(counts)
            if (assigned_only && counts.as_slice() == [0])
                || (!assigned_only
                    && (counts.as_slice() == [1, 1, 0] || counts.as_slice() == [0, 0, 0])) =>
        {
            Ok(DispatchPreparedRead::Ready(prepared))
        }
        Ok(_) => Err(invalid()),
        Err(error) if lost_proposal(&error) && assigned_only => {
            Ok(DispatchPreparedRead::NoAdmission(prepared))
        }
        Err(error) if lost_proposal(&error) => Ok(DispatchPreparedRead::Unavailable),
        Err(error) => Err(error),
    }
}

async fn prepare_media_authority<B: Backend>(
    backend: &B,
    refresh: &mut SourcePreparationRefresh,
    credential: &CredentialKey,
    members: &SourceAuthority,
) -> Result<SourcePreparationAuthorityRead, StoreError> {
    if !refresh.begin(members) {
        return Ok(SourcePreparationAuthorityRead::Unavailable);
    }
    let (prepared, rejected) = match assign_dispatch_prepared(
        backend,
        &refresh.scope.assignment.binding,
        credential,
        members,
        true,
    )
    .await?
    {
        DispatchPreparedRead::Ready(prepared) => (prepared, false),
        DispatchPreparedRead::NoAdmission(prepared) => (prepared, true),
        DispatchPreparedRead::Unavailable => {
            return Ok(SourcePreparationAuthorityRead::Unavailable)
        }
        DispatchPreparedRead::Capacity => return Ok(SourcePreparationAuthorityRead::Capacity),
    };
    let authority = SourceSessionWriteAuthority {
        assignment: prepared.assignment,
        intent: prepared.intent,
    };
    if !refresh.scope.matches(&authority) {
        return Ok(SourcePreparationAuthorityRead::Unavailable);
    }
    let rejected_phase = if rejected {
        Some(SourcePreparationPhase::Activation)
    } else {
        match source_preparation_permission_read(backend, &authority).await? {
            SourcePreparationPermissionRead::Ready => None,
            SourcePreparationPermissionRead::AssertionRefused => {
                Some(SourcePreparationPhase::Preparation)
            }
            SourcePreparationPermissionRead::Unavailable => {
                return Ok(SourcePreparationAuthorityRead::Unavailable)
            }
        }
    };
    if let Some(phase) = rejected_phase {
        refresh.refused(members);
        return Ok(SourcePreparationAuthorityRead::NoAdmission(phase));
    }
    Ok(SourcePreparationAuthorityRead::Ready(Box::new(authority)))
}

fn owned_route_condition(
    authority: &SourceOwnedRouteAuthority,
    now: i64,
) -> Result<Option<Statement>, StoreError> {
    route_condition(authority, SourcePublicationPhase::Published, now)
}
fn route_condition(
    authority: &SourceOwnedRouteAuthority,
    phase: SourcePublicationPhase,
    now: i64,
) -> Result<Option<Statement>, StoreError> {
    route_condition_with_floor(authority, phase, now, false)
}

fn route_condition_with_floor(
    authority: &SourceOwnedRouteAuthority,
    phase: SourcePublicationPhase,
    now: i64,
    check_heartbeat_after_read: bool,
) -> Result<Option<Statement>, StoreError> {
    let assignment = &authority.assignment;
    let members = &assignment.members;
    let floor = if check_heartbeat_after_read {
        members.route_read_guard(now)
    } else {
        members.write_guard(now, 1, 2, 3)
    };
    let Ok((floor, roster, cutoff, observed)) = floor else {
        return Ok(None);
    };
    let (owner_input, owner_fence) = owner_inputs(members, &assignment.owner_node_id)?;
    let mut values = claim_values(&authority.intent, roster, cutoff, observed);
    values.extend([
        owner_input,
        assignment.owner_node_id.clone().into(),
        assignment.dispatch_generation.into(),
        owner_fence,
        authority.session_id.clone().into(),
        authority.lease_expires_at_ms.into(),
        authority.lease_revision.into(),
    ]);
    let guard = format!(
        "({}) AND ({})",
        authority_guard(members, &floor),
        designation_fence_guard("b")
    );
    let mut exact=String::from("b.incarnation_id=$10 AND b.owner_key=$4 AND b.share_grant_id=$5 AND b.share_viewer_key=$6 AND b.request_id=$7 AND b.request_fingerprint=$8 AND b.playback_id=$9 AND b.source_server_id=$11 AND b.catalogue_epoch=$12 AND b.library_id=$13 AND b.item_id=$14 AND b.file_id=$15 AND b.file_revision=$16 AND b.reservation_state='held' AND b.dispatch_generation=$23 AND $23=1 AND b.start_resolved_at_ms IS NOT NULL");
    let mut request=String::from("r.incarnation_id=b.incarnation_id AND r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.request_fingerprint=b.request_fingerprint AND r.playback_id=b.playback_id AND r.principal_kind='sharing' AND r.user_id IS NULL AND r.share_grant_id=b.share_grant_id AND r.share_viewer_key=b.share_viewer_key AND r.state='resolved' AND r.claim_expires_at_ms=$19 AND r.owner_node_id=$22");
    let mut route=String::from("s.incarnation_id=b.incarnation_id AND s.owner_key=b.owner_key AND s.principal_kind='sharing' AND s.user_id IS NULL AND s.share_grant_id=b.share_grant_id AND s.share_viewer_key=b.share_viewer_key AND s.playback_id=b.playback_id AND s.request_fingerprint=b.request_fingerprint AND s.session_id=$25 AND s.owner_node_id=$22 AND s.owner_epoch=1 AND s.state='active' AND s.lease_expires_at_ms=$26 AND s.lease_expires_at_ms>$3 AND s.publication_ready_at_ms=0 AND s.response_json=r.response_json AND length(CAST(s.recipe_json AS BLOB))<=32768 AND length(CAST(s.response_json AS BLOB))<=65536");
    if phase == SourcePublicationPhase::Pending {
        exact = exact.replace(
            "b.start_resolved_at_ms IS NOT NULL",
            "b.start_resolved_at_ms IS NULL",
        );
        request = request.replace(
            "r.state='resolved'",
            "r.state='starting' AND r.claim_expires_at_ms>$3",
        );
        route = route
            .replace(
                "s.publication_ready_at_ms=0",
                &format!(
                    "s.publication_ready_at_ms={}",
                    crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
                ),
            )
            .replace(" AND s.response_json=r.response_json", "");
    }
    let pointer="EXISTS(SELECT 1 FROM media_playback_pointers p WHERE p.owner_key=b.owner_key AND p.principal_kind='sharing' AND p.user_id IS NULL AND p.share_grant_id=b.share_grant_id AND p.share_viewer_key=b.share_viewer_key AND p.playback_id=b.playback_id AND p.current_incarnation_id=b.incarnation_id)";
    let lease="j.resource='session:'||b.incarnation_id AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms AND j.revision=$27 AND j.revision>0 AND j.revision<9223372036854775807";
    let owner = owner_guard(members);
    Ok(Some((format!("EXISTS(SELECT 1 FROM sharing_source_session_bindings b JOIN media_session_requests r ON {request} JOIN media_sessions s ON {route} JOIN job_leases j ON {lease} WHERE {exact} AND {guard} AND {pointer} AND {owner} AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=b.incarnation_id))"),values)))
}

pub(crate) fn source_owned_renewal_guard(
    authority: &SourceOwnedRouteAuthority,
    renewal: &crate::domain::MediaSessionRenewal,
    at: i64,
    expires: i64,
) -> Result<Option<Statement>, StoreError> {
    let now = now_ms()?;
    if renewal.incarnation_id != authority.assignment.binding.incarnation_id.to_string()
        || renewal.owner_epoch != 1
        || at <= 0
        || at > now
        || now.saturating_sub(at) > 5000
        || expires <= now
        || expires <= authority.lease_expires_at_ms
    {
        return Ok(None);
    }
    let Some((condition, values)) = owned_route_condition(authority, now)? else {
        return Ok(None);
    };
    Ok(Some((format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms) SELECT NULL,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3 WHERE NOT ({condition})"),values)))
}

async fn prepare_owned_route<T: Backend>(
    backend: &T,
    assignment: &SourceDispatchAssignment,
    credential: &CredentialKey,
    members: &SourceAuthority,
) -> Result<SourceOwnedRouteAuthorityRead, StoreError> {
    Ok(
        match prepare_publication_route(backend, assignment, credential, members).await? {
            SourcePublicationAuthorityRead::Ready(authority)
                if authority.phase == SourcePublicationPhase::Published =>
            {
                SourceOwnedRouteAuthorityRead::Ready(Box::new(authority.owned))
            }
            SourcePublicationAuthorityRead::Ready(_) => {
                SourceOwnedRouteAuthorityRead::Unavailable(SourceRouteUnavailable::NotPublished)
            }
            SourcePublicationAuthorityRead::Unavailable(reason) => {
                SourceOwnedRouteAuthorityRead::Unavailable(reason)
            }
            SourcePublicationAuthorityRead::Capacity => SourceOwnedRouteAuthorityRead::Capacity,
        },
    )
}

async fn prepare_publication_route<T: Backend>(
    backend: &T,
    assignment: &SourceDispatchAssignment,
    credential: &CredentialKey,
    members: &SourceAuthority,
) -> Result<SourcePublicationAuthorityRead, StoreError> {
    let now = now_ms()?;
    let refused = SourcePublicationAuthorityRead::Unavailable(SourceRouteUnavailable::Refused);
    if assignment.binding.released
        || assignment.dispatch_generation != 1
        || !authority_matches(backend, members)
        || !assignment.members.compatible_retained_authority(members)
        || members
            .local()
            .is_some_and(|local| !local.matches_master(credential))
        || !present(backend).await?
    {
        return Ok(refused);
    }
    if members.write_guard(now, 1, 2, 3).is_err() {
        return Ok(SourcePublicationAuthorityRead::Unavailable(
            SourceRouteUnavailable::MembershipStale,
        ));
    }
    let (owner_join, candidate_owner) = owner_selector(members)?;
    let binding = &assignment.binding;
    #[derive(Deserialize)]
    struct Current {
        hash: String,
        expires: i64,
        session: String,
        lease: i64,
        revision: i64,
        epoch: i64,
        produced: i64,
        fetched: i64,
        sequence: i64,
        pending: i64,
    }
    // The observation read and the guard read below are separate. A renewal
    // by this same owner can commit between them, and the guard, which pins
    // the observed lease revision, then fails although nothing changed but
    // the lease. Re-observe in that case; any other failure is a refusal.
    #[cfg_attr(not(feature = "hiqlite-store"), allow(unused_mut, unused_variables))]
    let mut attempts = 0;
    loop {
        // No active, owned, unexpired route for this binding.
        let rows=backend.sharing_read(&format!("SELECT json_object('hash',e.token_hash,'expires',r.claim_expires_at_ms,'session',s.session_id,'lease',s.lease_expires_at_ms,'revision',j.revision,'epoch',s.owner_epoch,'produced',s.produced_playable_through_ms,'fetched',s.fetched_through_ms,'sequence',s.media_sequence,'pending',CASE WHEN r.state='starting' AND b.start_resolved_at_ms IS NULL AND s.publication_ready_at_ms=9223372036854775807 THEN 1 WHEN r.state='resolved' AND b.start_resolved_at_ms IS NOT NULL AND s.publication_ready_at_ms=0 THEN 0 ELSE -1 END) AS payload FROM sharing_source_session_bindings b JOIN media_session_requests r ON r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.incarnation_id=b.incarnation_id JOIN media_sessions s ON s.incarnation_id=b.incarnation_id JOIN job_leases j ON j.resource='session:'||s.incarnation_id AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch AND j.expires_at_ms=s.lease_expires_at_ms JOIN sharing_exports e ON e.id=b.share_grant_id {owner_join} WHERE b.incarnation_id=$2 AND b.owner_key=$3 AND s.owner_node_id=$4 AND n.node_id=s.owner_node_id AND b.reservation_state='held' AND b.dispatch_generation=1 AND s.state='active' AND s.owner_epoch=1 AND s.lease_expires_at_ms>$5 AND length(s.session_id) BETWEEN 1 AND 256 AND length(e.token_hash)=64 AND j.revision>0 AND j.revision<9223372036854775807"),vec![candidate_owner.clone(),binding.incarnation_id.into(),binding.principal.owner_key().into(),assignment.owner_node_id.clone().into(),now.into()]).await?;
        let [row] = rows.as_slice() else {
            return Ok(refused);
        };
        let current: Current = serde_json::from_str(row).map_err(|_| invalid())?;
        if !matches!(current.pending, 0 | 1) || !is_hash(&current.hash) {
            return Ok(refused);
        }
        let Some(routing) = super::sharing_source_ingress_custody::routing(
            backend,
            binding,
            assignment.owner_node_id(),
        )
        .await?
        else {
            return Ok(refused);
        };
        let request = SourceSessionRequest {
            principal: binding.principal.clone(),
            request_id: binding.request_id.clone(),
            request_fingerprint: binding.request_fingerprint.clone(),
            playback_id: binding.playback_id.clone(),
            incarnation_id: binding.incarnation_id,
            ingress_registry_boot_id: routing.registry_boot_id,
            now_ms: now,
            claim_expires_at_ms: current.expires,
            credential_hash: current.hash,
            item_id: binding.item_id.clone(),
            file_id: binding.file_id.clone(),
            file_revision: binding.file_revision.clone(),
        };
        let intent = match prepare_intent(backend, request, credential, true).await? {
            SourceIntentRead::Ready(i) => i,
            SourceIntentRead::Unavailable => return Ok(refused),
            SourceIntentRead::Capacity => return Ok(SourcePublicationAuthorityRead::Capacity),
        };
        if !agrees(binding, &intent) {
            return Ok(refused);
        }
        let authority = SourceOwnedRouteAuthority {
            assignment: SourceDispatchAssignment {
                binding: binding.clone(),
                owner_node_id: assignment.owner_node_id.clone(),
                dispatch_generation: assignment.dispatch_generation,
                members: members.clone(),
            },
            intent,
            session_id: current.session,
            lease_expires_at_ms: current.lease,
            lease_revision: current.revision,
            renewal: crate::domain::MediaSessionRenewal {
                incarnation_id: binding.incarnation_id.to_string(),
                owner_epoch: current.epoch,
                produced_playable_through_ms: current.produced,
                fetched_through_ms: current.fetched,
                media_sequence: current.sequence,
            },
        };
        let phase = if current.pending == 1 {
            SourcePublicationPhase::Pending
        } else {
            SourcePublicationPhase::Published
        };
        let Some((condition, values)) =
            route_condition_with_floor(&authority, phase, now_ms()?, true)?
        else {
            return Ok(SourcePublicationAuthorityRead::Unavailable(
                SourceRouteUnavailable::MembershipStale,
            ));
        };
        // The read's timestamp cannot precede the snapshot it verifies. A
        // healthy heartbeat can commit while this consistent query waits.
        let snapshot_sql = if members.local().is_some() {
            format!("SELECT json_object('ready',CASE WHEN {condition} THEN 1 ELSE 0 END,'oldest',NULL,'newest',NULL) AS payload")
        } else {
            format!("SELECT json_object('ready',CASE WHEN {condition} THEN 1 ELSE 0 END,'oldest',MIN(last_seen_at),'newest',MAX(last_seen_at)) AS payload FROM cluster_nodes WHERE removed_at IS NULL")
        };
        let rows = backend.sharing_read(&snapshot_sql, values).await?;
        let completed_at_ms = now_ms()?;
        #[derive(Deserialize)]
        struct RouteSnapshot {
            ready: i64,
            oldest: Option<i64>,
            newest: Option<i64>,
        }
        let [row] = rows.as_slice() else {
            return Ok(refused);
        };
        let snapshot: RouteSnapshot = serde_json::from_str(row).map_err(|_| invalid())?;
        #[cfg(feature = "hiqlite-store")]
        let heartbeat_current = members.local().is_some()
            || snapshot
                .oldest
                .zip(snapshot.newest)
                .is_some_and(|(oldest, newest)| {
                    SourceAdmissionMembers::route_read_heartbeats_current(
                        oldest,
                        newest,
                        completed_at_ms,
                    )
                });
        #[cfg(not(feature = "hiqlite-store"))]
        let heartbeat_current = {
            let _ = (snapshot.oldest, snapshot.newest);
            true
        };
        if !heartbeat_current
            || authority
                .validate_observation_freshness(completed_at_ms)
                .is_err()
        {
            return Ok(SourcePublicationAuthorityRead::Unavailable(
                SourceRouteUnavailable::MembershipStale,
            ));
        }
        // An exact route can expire while the read is in flight. If the
        // lease revision advanced too, re-observe the current owner's route
        // before treating the expiration as terminal.
        if snapshot.ready != 1 || authority.lease_expires_at_ms <= completed_at_ms {
            attempts += 1;
            let moved =
                lease_revision_moved(backend, binding.incarnation_id, authority.lease_revision)
                    .await?;
            if moved && attempts < 4 {
                continue;
            }
            // The guard failed with the lease revision still moving: every
            // attempt lost to this owner's own renewals. An unmoved revision
            // is a real refusal.
            //
            // A moved revision is read as this owner's own renewal, but the
            // revision alone cannot say whose it was. A foreign takeover that
            // committed between the guard and this read is labelled
            // RaceExhausted once; the caller's next read observes the new
            // owner's route and refuses it as Refused, so the mislabel costs
            // one retry and never keeps a lost session alive.
            return Ok(SourcePublicationAuthorityRead::Unavailable(if moved {
                SourceRouteUnavailable::RaceExhausted
            } else {
                SourceRouteUnavailable::Refused
            }));
        }
        return Ok(SourcePublicationAuthorityRead::Ready(Box::new(
            SourcePublicationAuthority {
                owned: authority,
                phase,
            },
        )));
    }
}

/// Whether the session lease revision moved past `observed`: the signature
/// of a renewal committed by the same owner between two reads.
async fn lease_revision_moved<T: Backend>(
    backend: &T,
    incarnation: uuid::Uuid,
    observed: i64,
) -> Result<bool, StoreError> {
    let rows = backend
        .sharing_read(
            "SELECT json_quote(revision) AS payload FROM job_leases WHERE resource='session:'||$1",
            vec![incarnation.into()],
        )
        .await?;
    Ok(match rows.as_slice() {
        [row] => row.parse::<i64>().is_ok_and(|revision| revision > observed),
        _ => false,
    })
}

async fn complete_publication<T: Backend + super::MediaSessionStore>(
    backend: &T,
    authority: &SourcePublicationAuthority,
) -> Result<Option<crate::domain::MediaSessionRoute>, StoreError> {
    let now = now_ms()?;
    let Some((condition, values)) = route_condition(&authority.owned, authority.phase, now)? else {
        return Ok(None);
    };
    let assertion=(format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms) SELECT NULL,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3 WHERE NOT ({condition})"),values);
    let binding = &authority.owned.assignment.binding;
    let node = &authority.owned.assignment.owner_node_id;
    let owner = binding.principal.owner_key();
    let mut statements = vec![assertion];
    if authority.phase == SourcePublicationPhase::Pending {
        let args = vec![
            binding.incarnation_id.into(),
            owner.clone().into(),
            authority.owned.session_id.clone().into(),
            node.clone().into(),
            authority.owned.lease_expires_at_ms.into(),
            now.into(),
        ];
        statements.push((format!("UPDATE media_sessions SET publication_ready_at_ms=0,updated_at_ms=$6 WHERE incarnation_id=$1 AND owner_key=$2 AND session_id=$3 AND owner_node_id=$4 AND owner_epoch=1 AND state='active' AND lease_expires_at_ms=$5 AND publication_ready_at_ms={}",crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED),args));
        statements.push(("UPDATE media_session_requests SET state='resolved',response_json=(SELECT response_json FROM media_sessions WHERE incarnation_id=$1 AND owner_key=$2 AND session_id=$3 AND owner_node_id=$4 AND owner_epoch=1 AND state='active' AND publication_ready_at_ms=0),claim_expires_at_ms=$5,updated_at_ms=$6 WHERE incarnation_id=$1 AND owner_key=$2 AND owner_node_id=$4 AND state='starting'".into(),vec![binding.incarnation_id.into(),owner.clone().into(),authority.owned.session_id.clone().into(),node.clone().into(),authority.owned.lease_expires_at_ms.into(),now.into()]));
        statements.push(("UPDATE sharing_source_session_bindings SET start_resolved_at_ms=$3 WHERE incarnation_id=$1 AND owner_key=$2 AND reservation_state='held' AND dispatch_generation=1 AND start_resolved_at_ms IS NULL".into(),vec![binding.incarnation_id.into(),owner.into(),now.into()]));
    }
    if authority.phase == SourcePublicationPhase::Pending {
        let mut published = authority.owned.clone();
        published.intent.request.claim_expires_at_ms = published.lease_expires_at_ms;
        let Some((condition, values)) =
            route_condition(&published, SourcePublicationPhase::Published, now)?
        else {
            return Ok(None);
        };
        statements.push((format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms) SELECT NULL,$4,$5,$6,$7,$8,$9,$11,$12,$13,$14,$15,$16,'held',NULL,0,$3 WHERE NOT ({condition})"), values));
    }
    let expected = if authority.phase == SourcePublicationPhase::Pending {
        vec![0, 1, 1, 1, 0]
    } else {
        vec![0]
    };
    match backend.sharing_txn(statements).await {
        Ok(counts) if counts == expected => {}
        Ok(_) => return Err(invalid()),
        Err(error) if source_write_refused(&error) => return Ok(None),
        Err(error) => return Err(error),
    }
    Ok(backend
        .media_session_route_by_incarnation(&binding.incarnation_id.to_string())
        .await?
        .filter(|route| {
            route.principal == binding.principal
                && route.session_id == authority.owned.session_id
                && route.playback_id == binding.playback_id
                && route.request_fingerprint == binding.request_fingerprint
                && route.owner_node_id == *node
                && route.owner_epoch == 1
                && route.state == "active"
                && route.publication_ready_at_ms == 0
                && route.lease_expires_at_ms == authority.owned.lease_expires_at_ms
        }))
}

/// Atomic accounting permission only. A private daemon owner must already
/// prove that this assigned worker never spawned a producer. Route absence
/// is a defensive fence, not physical evidence.
///
/// `superseded` is the other proof: the owner process is gone with everything
/// it ran, and no route remains. That covers a Start that had resolved, whose
/// ended route an older build's maintenance deleted while it was still held.
async fn settle_assigned_without_activation<T: Backend>(
    backend: &T,
    assignment: &SourceDispatchAssignment,
    superseded: bool,
) -> Result<SourceReleaseOutcome, StoreError> {
    if !present(backend).await? || assignment.dispatch_generation != 1 {
        return Ok(SourceReleaseOutcome::Refused);
    }
    let binding = &assignment.binding;
    let PlaybackPrincipal::Sharing {
        grant_id,
        viewer_key,
    } = &binding.principal
    else {
        return Err(invalid());
    };
    let receipt = format!(
        "{:x}",
        Sha256::digest(
            format!(
                "{}:{}:{}:{}:{}:{}:{}",
                if superseded {
                    "sharing-source-superseded-no-route-v1"
                } else {
                    "sharing-source-assigned-no-spawn-v1"
                },
                binding.incarnation_id,
                binding.principal.owner_key(),
                binding.request_id,
                binding.request_fingerprint,
                assignment.owner_node_id,
                assignment.dispatch_generation
            )
            .as_bytes()
        )
    );
    let updates = backend.sharing_read("SELECT CAST(updated_at_ms AS TEXT) AS payload FROM media_session_requests WHERE owner_key=$1 AND request_id=$2 AND incarnation_id=$3 AND owner_node_id=$4",vec![binding.principal.owner_key().into(),binding.request_id.clone().into(),binding.incarnation_id.into(),assignment.owner_node_id.clone().into()]).await?;
    let Some(previous_update) = updates
        .first()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 0 && *value < i64::MAX)
    else {
        return Ok(SourceReleaseOutcome::Refused);
    };
    // A strict timestamp CAS also detects an ignored write when revocation
    // already marked this request failed; state equality alone cannot do so.
    let now = now_ms()?.max(previous_update + 1);
    let values = vec![
        binding.incarnation_id.into(),
        binding.principal.owner_key().into(),
        (*grant_id).into(),
        viewer_key.as_str().to_owned().into(),
        binding.request_id.clone().into(),
        binding.request_fingerprint.clone().into(),
        binding.playback_id.clone().into(),
        binding.source_server_id.into(),
        binding.catalogue_epoch.into(),
        binding.library_id.as_str().to_owned().into(),
        binding.item_id.as_str().to_owned().into(),
        binding.file_id.as_str().to_owned().into(),
        binding.file_revision.as_str().to_owned().into(),
        assignment.owner_node_id.clone().into(),
        assignment.dispatch_generation.into(),
        now.into(),
        receipt.clone().into(),
        previous_update.into(),
    ];
    // Every backend statement carries the entire immutable settlement tuple.
    // Backend canonicalization deliberately rejects unused values.
    let input = format!(
        "WITH settlement_input AS(SELECT {}) ",
        (1..=18)
            .map(|i| format!("${i} AS v{i}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let (unresolved, open, settled) = if superseded {
        ("1", "'starting','failed','resolved'", "'failed','resolved'")
    } else {
        (
            "start_resolved_at_ms IS NULL",
            "'starting','failed'",
            "'failed'",
        )
    };
    let exact = "incarnation_id=$1 AND owner_key=$2 AND share_grant_id=$3 AND share_viewer_key=$4 AND request_id=$5 AND request_fingerprint=$6 AND playback_id=$7 AND source_server_id=$8 AND catalogue_epoch=$9 AND library_id=$10 AND item_id=$11 AND file_id=$12 AND file_revision=$13 AND dispatch_generation=$15";
    let request = "owner_key=$2 AND principal_kind='sharing' AND user_id IS NULL AND share_grant_id=$3 AND share_viewer_key=$4 AND request_id=$5 AND request_fingerprint=$6 AND playback_id=$7 AND incarnation_id=$1 AND owner_node_id=$14";
    let custody = format!("EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id=$1 AND c.owner_identity='{}' AND json_extract(c.custody_json,'$.sealed')=1 AND NOT EXISTS(SELECT 1 FROM json_each(c.custody_json,'$.slots') slot WHERE json_extract(slot.value,'$.closed_confirmation') IS NULL))", assignment.custody_identity());
    let condition = format!("({}) AND {custody} AND EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='held' AND {unresolved})
        AND EXISTS(SELECT 1 FROM media_session_requests WHERE {request} AND state IN({open}) AND updated_at_ms=$18)
        AND NOT EXISTS(SELECT 1 FROM media_session_requests WHERE (incarnation_id=$1 OR(owner_key=$2 AND request_id=$5)) AND NOT({request} AND state IN({open})))
        AND NOT EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id=$1)
        AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$1)
        AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$1)
        AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$1)
        AND NOT EXISTS(SELECT 1 FROM library_channel_session_recipes WHERE incarnation_id=$1)
        AND NOT EXISTS(SELECT 1 FROM media_playback_pointers WHERE current_incarnation_id=$1)", assignment_scope(assignment));
    let replay = format!("{input}SELECT json_quote(count(*)) AS payload FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='released' AND release_fingerprint=$17 AND $16>0 AND EXISTS(SELECT 1 FROM media_session_requests WHERE {request} AND state IN({settled}))");
    let replayed = backend.sharing_read(&replay, values.clone()).await?;
    if replayed.first().map(String::as_str) == Some("1") {
        return Ok(SourceReleaseOutcome::ExactReplay);
    }
    let assertion = format!("{input}INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT({condition})");
    let release = format!("{input}UPDATE sharing_source_session_bindings SET reservation_state='released',start_resolved_at_ms=COALESCE(start_resolved_at_ms,$16),released_at_ms=$16,release_fingerprint=$17 WHERE {exact} AND reservation_state='held' AND {unresolved}");
    let settle = format!("{input}UPDATE media_session_requests SET state=CASE WHEN state='starting' THEN 'failed' ELSE state END,updated_at_ms=$16 WHERE {request} AND state IN({open}) AND updated_at_ms=$18");
    let post = format!("{input}INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='released' AND release_fingerprint=$17 AND released_at_ms=$16 AND EXISTS(SELECT 1 FROM media_session_requests WHERE {request} AND state IN({settled}) AND updated_at_ms=$16))");
    match backend
        .sharing_txn(vec![
            (assertion, values.clone()),
            (release, values.clone()),
            (settle, values.clone()),
            (post, values),
        ])
        .await
    {
        Ok(counts) if counts.as_slice() == [0, 1, 1, 0] => Ok(SourceReleaseOutcome::Released),
        Ok(_) => Err(invalid()),
        Err(error) if lost_proposal(&error) => Ok(SourceReleaseOutcome::Refused),
        Err(error) => Err(error),
    }
}

/// SQL permission, invoked only after the private actor's exact physical
/// producer and downstream writer barriers. Ended/expired SQL rows alone
/// never prove those barriers and cannot call this method on their own.
async fn settle_terminal_worker<T: Backend>(
    backend: &T,
    assignment: &SourceDispatchAssignment,
    terminal: &crate::domain::MediaSessionRoute,
) -> Result<SourceReleaseOutcome, StoreError> {
    let binding = &assignment.binding;
    if assignment.dispatch_generation != 1
        || terminal.principal != binding.principal
        || terminal.incarnation_id != binding.incarnation_id.to_string()
        || terminal.playback_id != binding.playback_id
        || terminal.request_fingerprint != binding.request_fingerprint
        || terminal.owner_node_id != assignment.owner_node_id
        || terminal.owner_epoch != 1
        || terminal.state != "ended"
        || Uuid::parse_str(&terminal.session_id).is_err()
        || terminal.lease_expires_at_ms < 0
        || terminal.updated_at_ms <= 0
        || !terminal
            .terminal_reason
            .as_deref()
            .is_some_and(crate::domain::valid_media_session_terminal_reason)
        || !present(backend).await?
    {
        return Ok(SourceReleaseOutcome::Refused);
    }
    let Some(mut observed) = terminal_release_witness(backend, assignment, terminal).await? else {
        return Ok(SourceReleaseOutcome::Refused);
    };
    for _ in 0..4 {
        let outcome = propose_terminal_release(backend, assignment, terminal, &observed).await?;
        if outcome != SourceReleaseOutcome::Refused {
            return Ok(outcome);
        }
        // Revoking the grant expires this ended session's job lease, and can
        // commit between the witness read and the release. Propose again only
        // when a compared row moved; an unchanged witness is a real refusal,
        // and a row that is no longer this owner's yields no witness.
        let Some(current) = terminal_release_witness(backend, assignment, terminal).await? else {
            return Ok(SourceReleaseOutcome::Refused);
        };
        if current == observed {
            return Ok(SourceReleaseOutcome::Refused);
        }
        observed = current;
    }
    Err(invalid())
}

/// The mutable rows a terminal release compares in its own write.
#[derive(PartialEq, Eq)]
struct TerminalReleaseWitness {
    /// The exact job lease as an SQL predicate; `0` when there is none.
    lease_guard: String,
    previous_update: i64,
}

/// `None` when a row is not this owner's to release.
async fn terminal_release_witness<T: Backend>(
    backend: &T,
    assignment: &SourceDispatchAssignment,
    terminal: &crate::domain::MediaSessionRoute,
) -> Result<Option<TerminalReleaseWitness>, StoreError> {
    let binding = &assignment.binding;
    let resource = format!("session:{}", binding.incarnation_id);
    let leases = backend.sharing_read("SELECT json_array(owner_node_id,fence,revision,expires_at_ms) AS payload FROM job_leases WHERE resource=$1",vec![resource.into()]).await?;
    let lease_guard = match leases.as_slice() {
        [] => "0".to_owned(),
        [row] => {
            let (node, fence, revision, expires): (String, i64, i64, i64) =
                serde_json::from_str(row).map_err(|_| invalid())?;
            if node != assignment.owner_node_id
                || fence != terminal.owner_epoch
                || revision <= 0
                || expires < 0
                || expires > terminal.lease_expires_at_ms
            {
                return Ok(None);
            }
            format!("owner_node_id={} AND fence={fence} AND revision={revision} AND expires_at_ms={expires}",quote(&node))
        }
        _ => return Err(invalid()),
    };
    let updates=backend.sharing_read("SELECT CAST(updated_at_ms AS TEXT) AS payload FROM media_session_requests WHERE owner_key=$1 AND request_id=$2 AND incarnation_id=$3 AND owner_node_id=$4",vec![binding.principal.owner_key().into(),binding.request_id.clone().into(),binding.incarnation_id.into(),assignment.owner_node_id.clone().into()]).await?;
    let Some(previous_update) = updates
        .first()
        .and_then(|value| value.parse::<i64>().ok())
        .filter(|value| *value >= 0 && *value < i64::MAX)
    else {
        return Ok(None);
    };
    Ok(Some(TerminalReleaseWitness {
        lease_guard,
        previous_update,
    }))
}

async fn propose_terminal_release<T: Backend>(
    backend: &T,
    assignment: &SourceDispatchAssignment,
    terminal: &crate::domain::MediaSessionRoute,
    witness: &TerminalReleaseWitness,
) -> Result<SourceReleaseOutcome, StoreError> {
    let binding = &assignment.binding;
    let PlaybackPrincipal::Sharing {
        grant_id,
        viewer_key,
    } = &binding.principal
    else {
        return Err(invalid());
    };
    let TerminalReleaseWitness {
        lease_guard,
        previous_update,
    } = witness;
    let previous_update = *previous_update;
    let now = now_ms()?.max(previous_update + 1);
    let receipt = format!(
        "{:x}",
        Sha256::digest(
            format!(
                "sharing-source-terminal-settled-v1:{}:{}:{}:{}:{}:{}:{}:{}",
                binding.incarnation_id,
                binding.principal.owner_key(),
                binding.request_id,
                binding.request_fingerprint,
                assignment.owner_node_id,
                assignment.dispatch_generation,
                terminal.session_id,
                terminal.owner_epoch
            )
            .as_bytes()
        )
    );
    let values = vec![
        binding.incarnation_id.into(),
        binding.principal.owner_key().into(),
        (*grant_id).into(),
        viewer_key.as_str().to_owned().into(),
        binding.request_id.clone().into(),
        binding.request_fingerprint.clone().into(),
        binding.playback_id.clone().into(),
        binding.source_server_id.into(),
        binding.catalogue_epoch.into(),
        binding.library_id.as_str().to_owned().into(),
        binding.item_id.as_str().to_owned().into(),
        binding.file_id.as_str().to_owned().into(),
        binding.file_revision.as_str().to_owned().into(),
        assignment.owner_node_id.clone().into(),
        assignment.dispatch_generation.into(),
        now.into(),
        receipt.into(),
        previous_update.into(),
        terminal.session_id.clone().into(),
        terminal.owner_epoch.into(),
        terminal.lease_expires_at_ms.into(),
        terminal.updated_at_ms.into(),
        terminal
            .terminal_reason
            .clone()
            .expect("validated terminal reason")
            .into(),
    ];
    let input = format!(
        "WITH settlement_input AS(SELECT {}) ",
        (1..=values.len())
            .map(|i| format!("${i} AS v{i}"))
            .collect::<Vec<_>>()
            .join(",")
    );
    let exact="incarnation_id=$1 AND owner_key=$2 AND share_grant_id=$3 AND share_viewer_key=$4 AND request_id=$5 AND request_fingerprint=$6 AND playback_id=$7 AND source_server_id=$8 AND catalogue_epoch=$9 AND library_id=$10 AND item_id=$11 AND file_id=$12 AND file_revision=$13 AND dispatch_generation=$15";
    let request="owner_key=$2 AND principal_kind='sharing' AND user_id IS NULL AND share_grant_id=$3 AND share_viewer_key=$4 AND request_id=$5 AND request_fingerprint=$6 AND playback_id=$7 AND incarnation_id=$1 AND owner_node_id=$14";
    let route="incarnation_id=$1 AND owner_key=$2 AND principal_kind='sharing' AND user_id IS NULL AND share_grant_id=$3 AND share_viewer_key=$4 AND playback_id=$7 AND request_fingerprint=$6 AND owner_node_id=$14 AND session_id=$19 AND owner_epoch=$20 AND lease_expires_at_ms=$21 AND updated_at_ms=$22 AND terminal_reason=$23 AND state='ended'";
    let absent="NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$1) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$1) AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$1) AND NOT EXISTS(SELECT 1 FROM library_channel_session_recipes WHERE incarnation_id=$1) AND NOT EXISTS(SELECT 1 FROM media_playback_pointers WHERE current_incarnation_id=$1)";
    let shape = assignment_scope(assignment);
    let replay=format!("{input}SELECT json_quote(count(*)) AS payload FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='released' AND release_fingerprint=$17 AND {shape} AND {absent} AND EXISTS(SELECT 1 FROM media_sessions WHERE {route}) AND EXISTS(SELECT 1 FROM media_session_requests WHERE {request} AND state IN('failed','resolved'))");
    if backend
        .sharing_read(&replay, values.clone())
        .await?
        .first()
        .map(String::as_str)
        == Some("1")
    {
        return Ok(SourceReleaseOutcome::ExactReplay);
    }
    let custody = format!("EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id=$1 AND c.owner_identity='{}' AND json_extract(c.custody_json,'$.sealed')=1 AND NOT EXISTS(SELECT 1 FROM json_each(c.custody_json,'$.slots') slot WHERE json_extract(slot.value,'$.closed_confirmation') IS NULL))", assignment.custody_identity());
    let condition=format!("{shape} AND {custody} AND EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='held') AND EXISTS(SELECT 1 FROM media_sessions WHERE {route}) AND NOT EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id=$1 AND NOT({route})) AND EXISTS(SELECT 1 FROM media_session_requests WHERE {request} AND state IN('starting','failed','resolved') AND updated_at_ms=$18) AND NOT EXISTS(SELECT 1 FROM media_session_requests WHERE (incarnation_id=$1 OR(owner_key=$2 AND request_id=$5)) AND NOT({request} AND state IN('starting','failed','resolved'))) AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$1 AND NOT({lease_guard})) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$1 AND consumer_epoch<>$20) AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$1) AND NOT EXISTS(SELECT 1 FROM library_channel_session_recipes WHERE incarnation_id=$1) AND NOT EXISTS(SELECT 1 FROM media_playback_pointers WHERE current_incarnation_id=$1)");
    let statements=vec![
        (format!("{input}INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT({condition})"),values.clone()),
        (format!("{input}DELETE FROM job_leases WHERE resource='session:'||$1 AND ({lease_guard})"),values.clone()),
        (format!("{input}DELETE FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$1 AND consumer_epoch=$20"),values.clone()),
        (format!("{input}UPDATE sharing_source_session_bindings SET reservation_state='released',start_resolved_at_ms=COALESCE(start_resolved_at_ms,$16),released_at_ms=$16,release_fingerprint=$17 WHERE {exact} AND reservation_state='held'"),values.clone()),
        (format!("{input}UPDATE media_session_requests SET state=CASE WHEN state='starting' THEN 'failed' ELSE state END,updated_at_ms=$16 WHERE {request} AND state IN('starting','failed','resolved') AND updated_at_ms=$18"),values.clone()),
        (format!("{input}INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='released' AND release_fingerprint=$17 AND released_at_ms=$16 AND {absent} AND EXISTS(SELECT 1 FROM media_sessions WHERE {route}) AND EXISTS(SELECT 1 FROM media_session_requests WHERE {request} AND state IN('failed','resolved') AND updated_at_ms=$16))"),values),
    ];
    match backend.sharing_txn(statements).await {
        Ok(counts)
            if counts.len() == 6
                && counts[0] == 0
                && counts[3] == 1
                && counts[4] == 1
                && counts[5] == 0 =>
        {
            Ok(SourceReleaseOutcome::Released)
        }
        Ok(_) => Err(invalid()),
        Err(error) if lost_proposal(&error) => Ok(SourceReleaseOutcome::Refused),
        Err(error) => Err(error),
    }
}

/// This node's Source decodes the forward wire's optional
/// `receiver_start_refusal` field and names a refused Start's stage for it.
/// An ingress sends that field only to an owner whose current heartbeat
/// carries this, because the forward wire is decoded strictly.
pub const SOURCE_START_REFUSAL_STAGE_CAPABILITY: &str = "source_start_refusal_stage_v1";

#[async_trait]
pub trait SharingSourceSessionStore: Send + Sync {
    /// SQL accounting only. The private worker actor invokes this after its
    /// actual producer, readers and writers have settled, including while
    /// disabled/revoked. A terminal route alone is not physical evidence.
    async fn settle_source_terminal_worker(
        &self,
        assignment: &SourceDispatchAssignment,
        terminal: &crate::domain::MediaSessionRoute,
    ) -> Result<SourceReleaseOutcome, StoreError>;
    /// SQL permission only; called exclusively by the private daemon owner
    /// after its assigned media producer is proven unspawned and any admitted
    /// preparation children/writers have confirmed settlement. It permits
    /// cleanup while disabled or revoked and does not infer physical settlement.
    async fn settle_source_assigned_without_activation(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<SourceReleaseOutcome, StoreError>;
    async fn prepare_source_publication_authority(
        &self,
        assignment: &SourceDispatchAssignment,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourcePublicationAuthorityRead, StoreError>;
    /// SQL permission only. The actual worker owns the registered producer
    /// readiness barrier before invoking this coupled publication write.
    async fn complete_source_media_session_publication(
        &self,
        authority: &SourcePublicationAuthority,
    ) -> Result<Option<crate::domain::MediaSessionRoute>, StoreError>;
    async fn prepare_source_owned_route_authority(
        &self,
        assignment: &SourceDispatchAssignment,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourceOwnedRouteAuthorityRead, StoreError>;
    /// Same-write permission for admitted, preactivation Source index work.
    /// No route, lease, pin or staged preparation may already exist.
    /// Bounded stored evidence only; this does not authorize a child or cache.
    /// The actual spawn still checks the original proof in a guarded write.
    /// Persist an exact Source association under current preparation or route
    /// authority in the same transaction. This confers no physical permission.
    async fn join_source_analysis_coordination(
        &self,
        analysis_request_id: &str,
        source: &super::analysis_coordination::AnalysisCoordinationSource,
        authority: &super::analysis_coordination::AnalysisSourceInterestAuthority,
    ) -> Result<bool, StoreError>;
    async fn source_index_probe_evidence(
        &self,
        authority: &SourceSessionWriteAuthority,
    ) -> Result<Option<String>, StoreError>;
    /// Same-write permission for actual admitted preactivation media probes.
    /// This grants no physical settlement or route authority.
    async fn authorize_source_media_preparation(
        &self,
        authority: &SourceSessionWriteAuthority,
    ) -> Result<bool, StoreError>;
    /// Reobserve one already assigned preparation. Only an assertion-only
    /// rejection can consume a subsequent same-floor heartbeat attempt.
    async fn prepare_source_media_authority(
        &self,
        refresh: &mut SourcePreparationRefresh,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourcePreparationAuthorityRead, StoreError>;
    async fn prepare_source_activation_authority(
        &self,
        assignment: &SourceDispatchAssignment,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourceWriteAuthorityRead, StoreError>;
    /// Commit this actual local worker's ownership before queueing. This is
    /// not producer admission and does not enable remote scheduling.
    async fn assign_source_dispatch(
        &self,
        binding: &SourceBindingHandle,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<Option<SourceDispatchAssignment>, StoreError>;
    /// Existing identity/key and current grant-authorized witness only.
    async fn prepare_source_session_intent(
        &self,
        request: SourceSessionRequest,
        credential: &CredentialKey,
    ) -> Result<SourceIntentRead, StoreError>;
    /// Durable database reservation only; this does not dispatch a worker.
    async fn source_copy_designated_owner(
        &self,
        server_id: Uuid,
        catalogue_epoch: Uuid,
        file_id: &SourceId,
        revision: &FileRevision,
    ) -> Result<Option<String>, StoreError>;
    async fn source_copy_coordination_capable(&self, node_id: &str) -> Result<bool, StoreError>;
    /// Whether `node_id`'s current heartbeat advertises
    /// [`SOURCE_START_REFUSAL_STAGE_CAPABILITY`].
    async fn source_start_refusal_stage_capable(&self, node_id: &str) -> Result<bool, StoreError>;
    async fn source_copy_coordination_boot_capable(
        &self,
        node_id: &str,
        boot: Uuid,
    ) -> Result<bool, StoreError>;
    async fn claim_source_media_session(
        &self,
        intent: &SourceSessionIntent,
        members: &SourceAuthority,
    ) -> Result<SourceClaimOutcome, StoreError>;
    /// Fence only the planned incarnation retained by an actually joined local
    /// pre-factory invocation after an uncertain claim. Absence and historical
    /// replay confer no authority; only an exact g0 mutation can settle it.
    async fn release_source_uncertain_uninvoked_claim(
        &self,
        intent: &SourceSessionIntent,
    ) -> Result<SourceReleaseOutcome, StoreError>;
    /// Dispatched incarnations `owner` routed under a registry boot it has
    /// superseded (see [`SupersededSourceIncarnation`]). With `incarnation`,
    /// that one incarnation, held or released; without, held ones only.
    async fn superseded_source_incarnations(
        &self,
        owner: &str,
        current_boot: Uuid,
        incarnation: Option<Uuid>,
        after: Option<Uuid>,
        members: &SourceAuthority,
        limit: usize,
    ) -> Result<Vec<SupersededSourceIncarnation>, StoreError>;
    /// Held claims that a superseded boot of `owner`, or a removed member,
    /// never assigned an owner. `release_source_never_dispatched` settles
    /// them; an assignment that commits first wins and is then found by
    /// `superseded_source_incarnations`.
    async fn superseded_unassigned_source_claims(
        &self,
        owner: &str,
        current_boot: Uuid,
        members: &SourceAuthority,
    ) -> Result<Vec<SourceBindingHandle>, StoreError>;
    /// Restore the request rows missing under the held incarnations that
    /// `superseded_source_incarnations` looks up, which needs them.
    async fn restore_superseded_source_requests(
        &self,
        owner: &str,
        current_boot: Uuid,
        members: &SourceAuthority,
    ) -> Result<(), StoreError>;
    /// Release a superseded incarnation that has no media route left. The
    /// caller has sealed and settled its ledger.
    async fn settle_source_superseded_without_route(
        &self,
        found: &SupersededSourceIncarnation,
    ) -> Result<SourceReleaseOutcome, StoreError>;
    /// Settle an End for a request this Source never admitted, by making that
    /// permanent. Absence alone proves nothing: the Start may still be on its
    /// way to a claim. This records the request as already released in the row
    /// every claim must create, so exactly one of the two commits. `None` when
    /// the credential is unknown or still pending, when the request does have
    /// a binding (the End must reach its owner), or at the grant's fence limit.
    /// A replay returns the first call's binding.
    async fn fence_unadmitted_source_request(
        &self,
        request: &UnadmittedSourceRequest,
    ) -> Result<Option<SourceBindingHandle>, StoreError>;
    /// This callback is limited to the immutable, provably undispatched CAS.
    async fn release_source_never_dispatched(
        &self,
        binding: &SourceBindingHandle,
    ) -> Result<SourceReleaseOutcome, StoreError>;
}

#[async_trait]
impl<T: Backend + super::MediaSessionStore> SharingSourceSessionStore for T {
    async fn settle_source_terminal_worker(
        &self,
        assignment: &SourceDispatchAssignment,
        terminal: &crate::domain::MediaSessionRoute,
    ) -> Result<SourceReleaseOutcome, StoreError> {
        settle_terminal_worker(self, assignment, terminal).await
    }
    async fn superseded_source_incarnations(
        &self,
        owner: &str,
        current_boot: Uuid,
        incarnation: Option<Uuid>,
        after: Option<Uuid>,
        members: &SourceAuthority,
        limit: usize,
    ) -> Result<Vec<SupersededSourceIncarnation>, StoreError> {
        superseded_incarnations(
            self,
            owner,
            current_boot,
            incarnation,
            after,
            members,
            limit,
        )
        .await
    }
    async fn settle_source_assigned_without_activation(
        &self,
        assignment: &SourceDispatchAssignment,
    ) -> Result<SourceReleaseOutcome, StoreError> {
        settle_assigned_without_activation(self, assignment, false).await
    }
    async fn settle_source_superseded_without_route(
        &self,
        found: &SupersededSourceIncarnation,
    ) -> Result<SourceReleaseOutcome, StoreError> {
        settle_assigned_without_activation(self, found.assignment(), true).await
    }
    async fn superseded_unassigned_source_claims(
        &self,
        owner: &str,
        current_boot: Uuid,
        members: &SourceAuthority,
    ) -> Result<Vec<SourceBindingHandle>, StoreError> {
        superseded_unassigned_claims(self, owner, current_boot, members).await
    }
    async fn restore_superseded_source_requests(
        &self,
        owner: &str,
        current_boot: Uuid,
        members: &SourceAuthority,
    ) -> Result<(), StoreError> {
        restore_superseded_requests(self, owner, current_boot, members).await
    }
    async fn prepare_source_publication_authority(
        &self,
        assignment: &SourceDispatchAssignment,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourcePublicationAuthorityRead, StoreError> {
        prepare_publication_route(self, assignment, credential, members).await
    }
    async fn complete_source_media_session_publication(
        &self,
        authority: &SourcePublicationAuthority,
    ) -> Result<Option<crate::domain::MediaSessionRoute>, StoreError> {
        complete_publication(self, authority).await
    }
    async fn prepare_source_owned_route_authority(
        &self,
        assignment: &SourceDispatchAssignment,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourceOwnedRouteAuthorityRead, StoreError> {
        prepare_owned_route(self, assignment, credential, members).await
    }
    async fn assign_source_dispatch(
        &self,
        binding: &SourceBindingHandle,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<Option<SourceDispatchAssignment>, StoreError> {
        Ok(
            match assign_dispatch_prepared(self, binding, credential, members, false).await? {
                DispatchPreparedRead::Ready(prepared) => Some(prepared.assignment),
                DispatchPreparedRead::NoAdmission(_)
                | DispatchPreparedRead::Unavailable
                | DispatchPreparedRead::Capacity => None,
            },
        )
    }

    async fn join_source_analysis_coordination(
        &self,
        analysis_request_id: &str,
        source: &super::analysis_coordination::AnalysisCoordinationSource,
        authority: &super::analysis_coordination::AnalysisSourceInterestAuthority,
    ) -> Result<bool, StoreError> {
        use super::analysis_coordination::AnalysisSourceInterestAuthority;
        if !super::fragment_index_cluster::analysis_request_id_is_valid(analysis_request_id) {
            return Err(invalid());
        }
        let now = now_ms()?;
        let (assignment, guard, phase, session_id, lease_revision, expires_ms) = match authority {
            AnalysisSourceInterestAuthority::Preparing(authority) => (
                &authority.assignment,
                source_index_preparation_condition(authority)?,
                "preparing",
                None,
                None,
                authority.intent.request.claim_expires_at_ms,
            ),
            AnalysisSourceInterestAuthority::Active(authority) => (
                &authority.assignment,
                owned_route_condition(authority, now)?,
                "active",
                Some(authority.session_id.as_str()),
                Some(authority.lease_revision),
                authority.lease_expires_at_ms,
            ),
        };
        let Some((condition, values)) = guard else {
            return Ok(false);
        };
        let binding = &assignment.binding;
        if binding.file_id.as_str().parse::<i64>().ok() != Some(source.file_id)
            || source.origin_node_id != assignment.owner_node_id
            || expires_ms <= now
        {
            return Ok(false);
        }
        let PlaybackPrincipal::Sharing {
            grant_id,
            viewer_key,
        } = &binding.principal
        else {
            return Err(invalid());
        };
        let association = serde_json::json!({
            "incarnation_id":binding.incarnation_id,"owner_key":binding.principal.owner_key(),
            "grant_id":grant_id,"viewer_key":viewer_key,"request_id":binding.request_id,
            "request_fingerprint":binding.request_fingerprint,"playback_id":binding.playback_id,
            "server_id":binding.source_server_id,"catalogue_epoch":binding.catalogue_epoch,
            "library_id":binding.library_id.as_str(),"item_id":binding.item_id.as_str(),"file_id":binding.file_id.as_str(),
            "file_revision":binding.file_revision,"owner_node_id":assignment.owner_node_id,
            "dispatch_generation":assignment.dispatch_generation,
        });
        let body=serde_json::json!({"request_id":analysis_request_id,"source":source,"incarnation_id":binding.incarnation_id,"association":association,"phase":phase,"session_id":session_id,"lease_revision":lease_revision,"expires_ms":expires_ms,"now_ms":now}).to_string();
        let source_match = [
            "file_id",
            "source_size",
            "source_mtime",
            "origin_node_id",
            "object_version",
            "video_identity",
            "contract_version",
            "requested_generation",
        ]
        .into_iter()
        .map(|field| format!("role.{field}=json_extract($1,'$.source.{field}')"))
        .collect::<Vec<_>>()
        .join(" AND ");
        let insert=format!("INSERT INTO analysis_coordination_source_interests(analysis_request_id,source_incarnation_id,association_json,authority_phase,session_id,lease_revision,expires_at_ms,updated_at_ms)
          SELECT role.request_id,json_extract($1,'$.incarnation_id'),json_extract($1,'$.association'),json_extract($1,'$.phase'),json_extract($1,'$.session_id'),json_extract($1,'$.lease_revision'),json_extract($1,'$.expires_ms'),json_extract($1,'$.now_ms')
          FROM analysis_coordination_roles role JOIN analysis_requests request ON request.request_id=role.request_id
          WHERE role.request_id=json_extract($1,'$.request_id') AND {source_match} AND request.state IN ('queued','running','submitted','ready') AND request.cancel_requested=0
          ON CONFLICT(analysis_request_id,source_incarnation_id) DO UPDATE SET authority_phase=excluded.authority_phase,session_id=excluded.session_id,lease_revision=excluded.lease_revision,expires_at_ms=excluded.expires_at_ms,updated_at_ms=excluded.updated_at_ms
          WHERE analysis_coordination_source_interests.association_json=excluded.association_json AND
           ((analysis_coordination_source_interests.authority_phase='preparing') OR
            (excluded.authority_phase='active' AND excluded.session_id=analysis_coordination_source_interests.session_id AND excluded.lease_revision>=analysis_coordination_source_interests.lease_revision))");
        let assertion=format!("INSERT INTO sharing_source_session_bindings(incarnation_id) SELECT NULL WHERE NOT ({condition})");
        match self
            .sharing_txn(vec![(assertion, values), (insert, vec![body.into()])])
            .await
        {
            Ok(counts) if counts.as_slice() == [0, 1] => Ok(true),
            Ok(counts) if counts.as_slice() == [0, 0] => Ok(false),
            Ok(_) => Err(invalid()),
            Err(error) if lost_proposal(&error) => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn source_index_probe_evidence(
        &self,
        authority: &SourceSessionWriteAuthority,
    ) -> Result<Option<String>, StoreError> {
        let rows = self.sharing_read(
            "SELECT json_quote(CASE WHEN typeof(probe_json)='text' AND length(CAST(probe_json AS BLOB))<=1048576 THEN probe_json ELSE NULL END) AS payload FROM files WHERE CAST(id AS TEXT)=$1 LIMIT 2",
            vec![authority.assignment.binding.file_id.as_str().to_owned().into()],
        ).await?;
        match rows.as_slice() {
            [] => Ok(None),
            [row] => serde_json::from_str(row).map_err(|_| invalid()),
            _ => Err(invalid()),
        }
    }

    async fn authorize_source_media_preparation(
        &self,
        authority: &SourceSessionWriteAuthority,
    ) -> Result<bool, StoreError> {
        source_preparation_permission(self, authority).await
    }

    async fn prepare_source_media_authority(
        &self,
        refresh: &mut SourcePreparationRefresh,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourcePreparationAuthorityRead, StoreError> {
        prepare_media_authority(self, refresh, credential, members).await
    }

    async fn prepare_source_activation_authority(
        &self,
        assignment: &SourceDispatchAssignment,
        credential: &CredentialKey,
        members: &SourceAuthority,
    ) -> Result<SourceWriteAuthorityRead, StoreError> {
        if !assignment.members.compatible_retained_authority(members) {
            return Ok(SourceWriteAuthorityRead::Unavailable);
        }
        match assign_dispatch_prepared(self, &assignment.binding, credential, members, false)
            .await?
        {
            DispatchPreparedRead::Ready(prepared)
                if prepared.assignment.owner_node_id == assignment.owner_node_id
                    && prepared.assignment.dispatch_generation
                        == assignment.dispatch_generation =>
            {
                Ok(SourceWriteAuthorityRead::Ready(Box::new(
                    SourceSessionWriteAuthority {
                        assignment: prepared.assignment,
                        intent: prepared.intent,
                    },
                )))
            }
            DispatchPreparedRead::Ready(_)
            | DispatchPreparedRead::NoAdmission(_)
            | DispatchPreparedRead::Unavailable => Ok(SourceWriteAuthorityRead::Unavailable),
            DispatchPreparedRead::Capacity => Ok(SourceWriteAuthorityRead::Capacity),
        }
    }

    async fn prepare_source_session_intent(
        &self,
        request: SourceSessionRequest,
        credential: &CredentialKey,
    ) -> Result<SourceIntentRead, StoreError> {
        prepare_intent(self, request, credential, false).await
    }

    async fn source_copy_designated_owner(
        &self,
        server_id: Uuid,
        catalogue_epoch: Uuid,
        file_id: &SourceId,
        revision: &FileRevision,
    ) -> Result<Option<String>, StoreError> {
        let rows=self.sharing_read(&format!("SELECT json_quote(d.owner_node_id) AS payload FROM copy_source_owner_designations d WHERE d.server_id=$1 AND d.catalogue_epoch=$2 AND d.file_id=$3 AND d.file_revision=$4 AND NOT ({})",designation_retirable("d")),vec![server_id.into(),catalogue_epoch.into(),file_id.as_str().to_owned().into(),revision.as_str().to_owned().into()]).await?;
        rows.first()
            .map(|row| serde_json::from_str(row).map_err(|_| invalid()))
            .transpose()
    }
    async fn source_start_refusal_stage_capable(&self, node_id: &str) -> Result<bool, StoreError> {
        // Advisory: a lagging replica only withholds or names an optional
        // stage, so this never costs the Start a leader round trip.
        let rows = self.sharing_read_local("SELECT json_quote(EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.node_id=$1 AND n.removed_at IS NULL AND c.capability=$2)) AS payload", vec![node_id.to_owned().into(), SOURCE_START_REFUSAL_STAGE_CAPABILITY.to_owned().into()]).await?;
        Ok(rows.first().is_some_and(|row| row == "1"))
    }
    async fn source_copy_coordination_capable(&self, node_id: &str) -> Result<bool, StoreError> {
        if let Some(local) = self.local_source_authority() {
            return Ok(local.node_id == node_id && present(self).await?);
        }
        let rows=self.sharing_read("SELECT json_quote(EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.node_id=$1 AND n.removed_at IS NULL AND c.capability=$2)) AS payload",vec![node_id.to_owned().into(),super::analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY.to_owned().into()]).await?;
        Ok(rows.first().is_some_and(|row| row == "1"))
    }
    async fn source_copy_coordination_boot_capable(
        &self,
        node_id: &str,
        boot: Uuid,
    ) -> Result<bool, StoreError> {
        if let Some(local) = self.local_source_authority() {
            return Ok(local.node_id == node_id && local.boot_id == boot && present(self).await?);
        }
        let rows = self.sharing_read("SELECT json_quote(EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at JOIN cluster_node_capabilities b ON b.node_id=n.node_id AND b.last_seen_at=n.last_seen_at WHERE n.node_id=$1 AND n.removed_at IS NULL AND c.capability=$2 AND b.capability=$3)) AS payload", vec![node_id.to_owned().into(),super::analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY.to_owned().into(),format!("sharing_ingress_boot_v1:{boot}").into()]).await?;
        Ok(rows.first().is_some_and(|row| row == "1"))
    }
    async fn claim_source_media_session(
        &self,
        intent: &SourceSessionIntent,
        members: &SourceAuthority,
    ) -> Result<SourceClaimOutcome, StoreError> {
        // Every "unavailable" below is the same answer to the caller and the
        // same message to a viewer. Each names its own cause here, once.
        let refused = |stage: &'static str| -> Result<SourceClaimOutcome, StoreError> {
            tracing::warn!(target: "plurx::sharing", stage, error_class = "unavailable", operation = "start", request_id = %intent.request.request_id, "Source claim refused");
            Ok(SourceClaimOutcome::Unavailable)
        };
        if !authority_matches(self, members)
            || members
                .local()
                .is_some_and(|local| local.boot_id != intent.request.ingress_registry_boot_id)
        {
            return refused("source_claim.boot_authority");
        }
        if !present(self).await? {
            return refused("source_claim.schema");
        }
        let now = now_ms()?;
        let Ok((floor, roster, cutoff, observed)) = members.write_guard(now, 1, 2, 3) else {
            return refused("source_claim.member_observation");
        };
        let guard = authority_guard(members, &floor);
        let values = claim_values(intent, roster, cutoff, observed);
        let owner = intent.request.principal.owner_key();
        if let Some(row) = binding_row(self, &owner, &intent.request.request_id).await? {
            let outcome = replay(self, row, intent, &guard, values).await?;
            if matches!(outcome, SourceClaimOutcome::Unavailable) {
                return refused("source_claim.replay");
            }
            return Ok(outcome);
        }
        let boot = intent.request.ingress_registry_boot_id;
        let (node, ingress_floor, ingress_owner) = match members {
            SourceAuthority::Local(local) => (
                local.node_id.clone(),
                floor.clone(),
                local.literal_predicate(),
            ),
            #[cfg(feature = "hiqlite-store")]
            SourceAuthority::Replicated(members) => {
                let raft = i64::try_from(members.actual_local_raft_id()).map_err(|_| invalid())?;
                let marker = format!("sharing_ingress_boot_v1:{boot}");
                let rows=self.sharing_read("SELECT json_quote(n.node_id) AS payload FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.raft_id=$1 AND n.removed_at IS NULL AND c.capability=$2 LIMIT 2",vec![raft.into(),marker.clone().into()]).await?;
                let [node] = rows.as_slice() else {
                    return refused("source_claim.ingress_boot_marker");
                };
                let node: String = serde_json::from_str(node).map_err(|_| invalid())?;
                let ingress_floor = crate::cluster::membership::sharing_member_guard_predicate(
                    crate::cluster::membership::SharingMemberFloor::IngressCustody,
                    1,
                    2,
                    3,
                );
                let ingress_owner = format!("EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.raft_id={raft} AND n.node_id={} AND n.removed_at IS NULL AND c.capability={}) AND EXISTS(SELECT 1 FROM cluster_nodes n JOIN cluster_node_capabilities c ON c.node_id=n.node_id AND c.last_seen_at=n.last_seen_at WHERE n.node_id={} AND n.removed_at IS NULL AND c.capability={})",quote(&node),quote(&marker),quote(&node),quote(super::analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY));
                (node, ingress_floor, ingress_owner)
            }
        };
        let mut routing = crate::sharing_ingress_custody::IngressCustodyState::default();
        if routing.bind_source_routing(crate::sharing_ingress_custody::SourceIngressRouting {
            owner_node_id: node.clone(),
            registry_boot_id: boot,
            initial_credential_hash: intent.request.credential_hash.clone(),
        }) != crate::sharing_ingress_custody::CustodyMutation::Applied
        {
            return Err(invalid());
        }
        let PlaybackPrincipal::Sharing {
            grant_id,
            viewer_key,
        } = &intent.request.principal
        else {
            return Err(invalid());
        };
        let identity = crate::sharing_source_sessions::custody_identity_fields([
            owner.clone(),
            grant_id.to_string(),
            viewer_key.as_str().to_owned(),
            intent.request.request_id.clone(),
            intent.request.request_fingerprint.clone(),
            intent.request.playback_id.clone(),
            intent.request.incarnation_id.to_string(),
            node.clone(),
            "1".into(),
            intent.witness.server.to_string(),
            intent.witness.epoch.to_string(),
            intent.witness.library.as_str().to_owned(),
            intent.witness.item.as_str().to_owned(),
            intent.witness.file.as_str().to_owned(),
            intent.request.file_revision.as_str().to_owned(),
        ]);
        let guard = format!("({guard}) AND ({ingress_floor}) AND ({ingress_owner})");
        match self
            .sharing_txn(fresh_statements(
                &guard,
                values.clone(),
                &identity,
                &routing.encode()?,
                &node,
                members.local().is_some(),
            ))
            .await
        {
            Ok(counts)
                if counts.as_slice() == [1, 1, 1, 1, 1, 0]
                    || counts.as_slice() == [0, 1, 1, 1, 1, 0] =>
            {
                let row = binding_row(self, &owner, &intent.request.request_id)
                    .await?
                    .ok_or_else(invalid)?;
                let binding = row.handle()?;
                if !agrees(&binding, intent)
                    || binding.incarnation_id != intent.request.incarnation_id
                {
                    return Err(invalid());
                }
                Ok(SourceClaimOutcome::Acquired(binding))
            }
            Ok(_) => Err(invalid()),
            Err(error) if lost_proposal(&error) => {
                if let Some(row) = binding_row(self, &owner, &intent.request.request_id).await? {
                    let outcome = replay(self, row, intent, &guard, values).await?;
                    if matches!(outcome, SourceClaimOutcome::Unavailable) {
                        return refused("source_claim.lost_proposal_replay");
                    }
                    return Ok(outcome);
                }
                if !authorized(self, &guard, values.clone()).await? {
                    // The composed guard is one predicate. Read its member
                    // floors apart, on this refusal only, to say which part.
                    // Both floors read only the member parameters $1..$3.
                    let members = values[..3].to_vec();
                    let member = authorized(self, &floor, members.clone()).await;
                    let ingress = authorized(self, &ingress_floor, members).await;
                    let stage = match (member, ingress) {
                        (Ok(false), _) => "source_claim.member_floor",
                        (Ok(true), Ok(false)) => "source_claim.ingress_custody_floor",
                        (Ok(true), Ok(true)) => "source_claim.authority_guard",
                        // The diagnostic read itself failed: say only that
                        // the composed guard refused.
                        _ => "source_claim.guard",
                    };
                    return refused(stage);
                }
                let unassigned=format!("({guard}) AND EXISTS(SELECT 1 FROM copy_source_owner_designations d WHERE d.server_id=$11 AND d.catalogue_epoch=$12 AND d.file_id=$15 AND d.file_revision=$16 AND d.owner_node_id<>{}) AND NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings b WHERE b.incarnation_id=$10 OR (b.owner_key=$4 AND b.request_id=$7)) AND NOT EXISTS(SELECT 1 FROM media_session_requests r WHERE r.incarnation_id=$10 OR (r.owner_key=$4 AND r.request_id=$7)) AND NOT EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id=$10) AND NOT EXISTS(SELECT 1 FROM sharing_ingress_custody WHERE principal_kind='source' AND incarnation_id=$10) AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$10) AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$10) AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$10)",quote(&node));
                if authorized(self, &unassigned, values.clone()).await? {
                    return Ok(SourceClaimOutcome::RetargetUnassigned);
                }
                match capacity(
                    self,
                    *grant_id,
                    viewer_key.as_str(),
                    intent.witness.file.as_str(),
                )
                .await?
                {
                    Some(occupancy) => Ok(SourceClaimOutcome::Capacity(occupancy)),
                    // The guard holds and no limit is reached: the claim's
                    // own transaction refused for a reason neither names.
                    None => refused("source_claim.transaction"),
                }
            }
            Err(error) => Err(error),
        }
    }

    async fn release_source_uncertain_uninvoked_claim(
        &self,
        intent: &SourceSessionIntent,
    ) -> Result<SourceReleaseOutcome, StoreError> {
        // This is a planned identity, never a persisted/adopted factory handle.
        // The exact mutation below must find this same boot/hash-bound g0 row.
        let binding = SourceBindingHandle {
            incarnation_id: intent.request.incarnation_id,
            principal: intent.request.principal.clone(),
            request_id: intent.request.request_id.clone(),
            request_fingerprint: intent.request.request_fingerprint.clone(),
            playback_id: intent.request.playback_id.clone(),
            source_server_id: intent.witness.server,
            catalogue_epoch: intent.witness.epoch,
            library_id: intent.witness.library.clone(),
            item_id: intent.witness.item.clone(),
            file_id: intent.witness.file.clone(),
            file_revision: intent.request.file_revision.clone(),
            released: false,
        };
        release_never_dispatched(self, &binding, Some(intent)).await
    }

    async fn fence_unadmitted_source_request(
        &self,
        request: &UnadmittedSourceRequest,
    ) -> Result<Option<SourceBindingHandle>, StoreError> {
        fence_unadmitted(self, request, now_ms()?).await
    }

    async fn release_source_never_dispatched(
        &self,
        binding: &SourceBindingHandle,
    ) -> Result<SourceReleaseOutcome, StoreError> {
        release_never_dispatched(self, binding, None).await
    }
}

async fn release_never_dispatched<T: Backend>(
    store: &T,
    binding: &SourceBindingHandle,
    uncertain: Option<&SourceSessionIntent>,
) -> Result<SourceReleaseOutcome, StoreError> {
    if !present(store).await? {
        return Ok(SourceReleaseOutcome::Refused);
    }
    let PlaybackPrincipal::Sharing {
        grant_id,
        viewer_key,
    } = &binding.principal
    else {
        return Err(invalid());
    };
    let receipt = format!(
        "{:x}",
        Sha256::digest(
            format!(
                "sharing-source-never-dispatched-v1:{}:{}:{}:{}",
                binding.incarnation_id,
                binding.principal.owner_key(),
                binding.request_id,
                binding.request_fingerprint
            )
            .as_bytes()
        )
    );
    let now = now_ms()?;
    let values = vec![
        binding.incarnation_id.into(),
        binding.principal.owner_key().into(),
        (*grant_id).into(),
        viewer_key.as_str().to_owned().into(),
        binding.request_id.clone().into(),
        binding.request_fingerprint.clone().into(),
        binding.playback_id.clone().into(),
        binding.source_server_id.into(),
        binding.catalogue_epoch.into(),
        binding.library_id.as_str().to_owned().into(),
        binding.item_id.as_str().to_owned().into(),
        binding.file_id.as_str().to_owned().into(),
        binding.file_revision.as_str().to_owned().into(),
        now.into(),
        receipt.clone().into(),
    ];
    let exact="incarnation_id=$1 AND owner_key=$2 AND share_grant_id=$3 AND share_viewer_key=$4 AND request_id=$5 AND request_fingerprint=$6 AND playback_id=$7 AND source_server_id=$8 AND catalogue_epoch=$9 AND library_id=$10 AND item_id=$11 AND file_id=$12 AND file_revision=$13";
    let retained_routing = uncertain.map(|intent| format!(
            "EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id=$1 AND json_extract(c.custody_json,'$.source_routing.registry_boot_id')={} AND json_extract(c.custody_json,'$.source_routing.initial_credential_hash')={})",
            quote(&intent.request.ingress_registry_boot_id.to_string()),
            quote(&intent.request.credential_hash),
        )).unwrap_or_else(|| "1".into());
    let exact = format!("({exact}) AND ({retained_routing})");
    let custody = "EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id=$1 AND json_extract(c.custody_json,'$.source_routing') IS NOT NULL AND json_extract(c.custody_json,'$.sealed')=1 AND NOT EXISTS(SELECT 1 FROM json_each(c.custody_json,'$.slots') slot WHERE json_extract(slot.value,'$.closed_confirmation') IS NULL))";
    let scope = store_scope(store);
    let seal=format!("UPDATE sharing_ingress_custody SET custody_json=json_set(custody_json,'$.sealed',json('true')),revision=revision+1 WHERE principal_kind='source' AND incarnation_id=$1 AND json_extract(custody_json,'$.source_routing') IS NOT NULL AND json_extract(custody_json,'$.sealed')=0 AND json_array_length(custody_json,'$.slots')=0 AND EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='held' AND dispatch_generation=0 AND start_resolved_at_ms IS NULL AND $14>0 AND length($15)=64) AND ({scope})");
    let release=format!("UPDATE sharing_source_session_bindings SET reservation_state='released',start_resolved_at_ms=$14,released_at_ms=$14,release_fingerprint=$15 WHERE {exact} AND {custody} AND reservation_state='held' AND dispatch_generation=0 AND start_resolved_at_ms IS NULL AND ({})
 AND NOT EXISTS(SELECT 1 FROM media_sessions WHERE incarnation_id=$1)
 AND NOT EXISTS(SELECT 1 FROM job_leases WHERE resource='session:'||$1)
 AND NOT EXISTS(SELECT 1 FROM cache_consumer_pins WHERE consumer_kind='media_session' AND consumer_id=$1)
 AND NOT EXISTS(SELECT 1 FROM media_session_preparations WHERE staged_incarnation_id=$1)
 AND NOT EXISTS(SELECT 1 FROM library_channel_session_recipes WHERE incarnation_id=$1)
 AND NOT EXISTS(SELECT 1 FROM media_playback_pointers WHERE current_incarnation_id=$1)
 AND NOT EXISTS(SELECT 1 FROM media_session_requests WHERE (incarnation_id=$1 OR(owner_key=$2 AND request_id=$5)) AND NOT(owner_key=$2 AND principal_kind='sharing' AND user_id IS NULL AND share_grant_id=$3 AND share_viewer_key=$4 AND request_id=$5 AND request_fingerprint=$6 AND playback_id=$7 AND incarnation_id=$1 AND owner_node_id IS NULL AND state IN('starting','failed')))",scope);
    let settle=format!("UPDATE media_session_requests SET state='failed',updated_at_ms=$14 WHERE owner_key=$2 AND request_id=$5 AND incarnation_id=$1 AND state='starting' AND owner_node_id IS NULL AND EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='released' AND released_at_ms=$14 AND release_fingerprint=$15)");
    let counts = store
        .sharing_txn(vec![
            (seal, values.clone()),
            (release, values.clone()),
            (settle, values.clone()),
        ])
        .await?;
    if counts.get(1) == Some(&1) {
        return Ok(SourceReleaseOutcome::Released);
    }
    let rows=store.sharing_read(&format!("SELECT json_quote(count(*)) AS payload FROM sharing_source_session_bindings WHERE {exact} AND reservation_state='released' AND dispatch_generation=0 AND release_fingerprint=$15 AND $14>0"),values).await?;
    Ok(if rows.first().map(String::as_str) == Some("1") {
        SourceReleaseOutcome::ExactReplay
    } else {
        SourceReleaseOutcome::Refused
    })
}

/// Unadmitted-request fences one grant may write inside
/// `GRANT_START_WINDOW_MS`, so a receiver cannot spend its Starts on them. Like every
/// released binding, a fence itself is never deleted.
const MAX_GRANT_FENCES: i64 = 1024;
/// A binding only the fence below writes: a claim always writes a custody row
/// and a designation epoch in its own transaction, and is released later.
const FENCE_ROW: &str = "b.reservation_state='released' AND b.dispatch_generation=0 AND b.released_at_ms=b.created_at_ms AND b.start_resolved_at_ms=b.created_at_ms AND NOT EXISTS(SELECT 1 FROM sharing_ingress_custody c WHERE c.principal_kind='source' AND c.incarnation_id=b.incarnation_id) AND NOT EXISTS(SELECT 1 FROM copy_source_designation_bindings d WHERE d.incarnation_id=b.incarnation_id) AND NOT EXISTS(SELECT 1 FROM media_session_requests q WHERE q.owner_key=b.owner_key AND q.request_id=b.request_id)";

/// The grant an End's credential names. A receiver ends with the credential it
/// dispatched with, so the one its last rotation replaced still counts. Like
/// the credential hash a claimed row keeps, it authenticates cleanup only and
/// does not expire with the rotation's exchange window.
const FENCE_CREDENTIAL: &str = "state IN('active','disabled','revoked') AND (token_hash=$1 OR EXISTS(SELECT 1 FROM sharing_rotations r WHERE r.grant_id=sharing_exports.id AND r.old_hash=$1 AND r.new_hash=sharing_exports.token_hash))";

async fn fence_unadmitted<T: Backend>(
    store: &T,
    request: &UnadmittedSourceRequest,
    now: i64,
) -> Result<Option<SourceBindingHandle>, StoreError> {
    if !is_hash(&request.credential_hash)
        || !is_hash(&request.viewer_key)
        || !is_hash(&request.request_fingerprint)
        || !(1..=128).contains(&request.request_id.len())
        || !(1..=128).contains(&request.playback_id.len())
    {
        return Err(invalid());
    }
    if !present(store).await? {
        return Ok(None);
    }
    // Cleanup, not admission: an ended grant can never claim again but its
    // receiver still owes this End. A pending grant has never started.
    let grants = store
        .sharing_read(
            &format!(
                "SELECT json_quote(id) AS payload FROM sharing_exports WHERE {FENCE_CREDENTIAL}"
            ),
            vec![request.credential_hash.clone().into()],
        )
        .await?;
    let [grant] = grants.as_slice() else {
        return Ok(None);
    };
    let grant: Uuid = serde_json::from_str(grant).map_err(|_| invalid())?;
    let principal =
        PlaybackPrincipal::sharing(grant, &request.viewer_key).map_err(|_| invalid())?;
    let owner = principal.owner_key();
    let incarnation = Uuid::new_v4();
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(
            format!(
                "sharing-source-unadmitted-v1:{incarnation}:{owner}:{}",
                request.request_id
            )
            .as_bytes()
        )
    );
    let scope = store_scope(store);
    let authenticated = FENCE_CREDENTIAL.replace("$1", "$16");
    let fence = format!("INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms,released_at_ms,release_fingerprint)
 SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,'released',$14,0,$14,$14,$15
 WHERE ({scope})
 AND EXISTS(SELECT 1 FROM sharing_exports WHERE id=$3 AND {authenticated})
 AND NOT EXISTS(SELECT 1 FROM sharing_source_session_bindings WHERE owner_key=$2 AND request_id=$5)
 AND NOT EXISTS(SELECT 1 FROM media_session_requests WHERE owner_key=$2 AND request_id=$5)
 AND (SELECT count(*) FROM sharing_source_session_bindings b WHERE b.share_grant_id=$3 AND b.start_resolved_at_ms>=$14-{GRANT_START_WINDOW_MS} AND {FENCE_ROW})<{MAX_GRANT_FENCES}");
    store
        .sharing_txn(vec![(
            fence,
            vec![
                incarnation.into(),
                owner.clone().into(),
                grant.into(),
                request.viewer_key.clone().into(),
                request.request_id.clone().into(),
                request.request_fingerprint.clone().into(),
                request.playback_id.clone().into(),
                request.source_server_id.into(),
                request.catalogue_epoch.into(),
                request.library_id.as_str().to_owned().into(),
                request.item_id.as_str().to_owned().into(),
                request.file_id.as_str().to_owned().into(),
                request.file_revision.as_str().to_owned().into(),
                now.into(),
                fingerprint.into(),
                request.credential_hash.clone().into(),
            ],
        )])
        .await?;
    // Read back what stands: this fence, an earlier End's, or the binding of
    // a claim that committed first, which is not a fence and settles nothing.
    let rows = store
        .sharing_read(
            &format!("SELECT {BINDING_JSON} AS payload FROM sharing_source_session_bindings b LEFT JOIN media_session_requests r ON 0 WHERE b.owner_key=$1 AND b.request_id=$2 AND {FENCE_ROW}"),
            vec![owner.into(), request.request_id.clone().into()],
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let row: BindingRow = serde_json::from_str(row).map_err(|_| invalid())?;
    let binding = row.handle()?;
    Ok((binding.source_server_id == request.source_server_id
        && binding.catalogue_epoch == request.catalogue_epoch
        && binding.library_id == request.library_id
        && binding.item_id == request.item_id
        && binding.file_id == request.file_id
        && binding.file_revision == request.file_revision)
        .then_some(binding))
}

async fn prepare_intent<T: Backend>(
    backend: &T,
    request: SourceSessionRequest,
    credential: &CredentialKey,
    resolved: bool,
) -> Result<SourceIntentRead, StoreError> {
    let PlaybackPrincipal::Sharing { grant_id, .. } = &request.principal else {
        return Err(invalid());
    };
    if !present(backend).await? {
        return Ok(SourceIntentRead::Unavailable);
    }
    let witness = match backend
        .source_item_file_witness(
            &request.credential_hash,
            *grant_id,
            request.item_id.clone(),
            request.file_id.clone(),
        )
        .await?
    {
        SourceDetailsRead::Authorized(witness) => witness,
        SourceDetailsRead::Unavailable => return Ok(SourceIntentRead::Unavailable),
        SourceDetailsRead::Capacity => return Ok(SourceIntentRead::Capacity),
    };
    let Some(envelope) = backend
        .source_catalogue_revision_key(witness.server, witness.epoch)
        .await?
    else {
        return Ok(SourceIntentRead::Unavailable);
    };
    let rows = backend.sharing_read("SELECT json_object('server_id',server_id,'catalogue_epoch',catalogue_epoch,'created_at_ms',created_at_ms) AS payload FROM sharing_identity WHERE singleton=1",vec![]).await?;
    let [row] = rows.as_slice() else {
        return Ok(SourceIntentRead::Unavailable);
    };
    let identity: SharingIdentity = serde_json::from_str(row).map_err(|_| invalid())?;
    if identity.server_id != witness.server || identity.catalogue_epoch != witness.epoch {
        return Ok(SourceIntentRead::Unavailable);
    }
    let key = CatalogueRevisionKey::open(credential, identity, &envelope)?;
    if key.file_revision(&witness)? != request.file_revision {
        return Ok(SourceIntentRead::Unavailable);
    }
    Ok(SourceIntentRead::Ready(Box::new(if resolved {
        SourceSessionIntent::from_current_owned_witness(request, witness, &key, envelope)?
    } else {
        SourceSessionIntent::from_current_witness(request, witness, &key, envelope)?
    })))
}

#[cfg(all(test, feature = "hiqlite-store"))]
#[path = "sharing_source_session_tests.rs"]
mod tests;
