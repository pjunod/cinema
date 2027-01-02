//! Bounded source-fenced observations. Reads never create worker demand.
use super::ai_subtitles::FINISH_OWNER_AUTHORIZED;
use super::background_jobs::{decode, encode, QueueSql};
use crate::error::StoreError;
use serde_json::{json, Value};

// Recompute the same slots after every policy or role change. A durable
// finish outside the set waits for capacity and retains its accepted cores.
// Creation time and the operation ID give every reader and replica the same
// order. Explicit requests precede unattended service requests.
//
// The slots drive from live operations through the covering partial index
// `live_subtitle_translation_operations` (v163) and seek each demand and user
// by primary key, whatever `sqlite_stat1` says. Demands are kept after
// completion (settlement, the completed-track read and `finish_requested` read
// them), so driving from the demands was linear in demand history. Unpinned,
// standalone SQLite (no statistics) also scanned every operation for this
// join, and statistics taken while the tables were small (the retained
// production copy: three operations, one user, eight ranges) made the
// contention scan below loop over every operation and probe the slots, scan
// the users, and scan every range. So the operation joins are `CROSS JOIN`,
// the admin flag is a primary-key subquery (the user is unique, so it equals
// the former LEFT JOIN), and the contention scan names the range and job keys
// with `INDEXED BY`. The operation filter below is the live index's `WHERE`
// verbatim. No index is named here: a replica without v163 plans the same rows
// by scanning operations. `finish_slot_plans_do_not_depend_on_statistics` pins
// the plans.
macro_rules! finish_slots {
    () => {
        concat!(
            r#"SELECT operation_id,requested_by FROM (
 SELECT finish.operation_id,finish.requested_by,slot_op.created_at_ms,
        (SELECT slot_user.is_admin FROM users slot_user WHERE slot_user.id=finish.requested_by) AS is_admin,
        row_number() OVER (PARTITION BY finish.requested_by ORDER BY slot_op.created_at_ms,finish.operation_id) AS owner_rank
 FROM subtitle_translation_operations slot_op
 CROSS JOIN subtitle_translation_finish_demands finish ON finish.operation_id=slot_op.id
 WHERE slot_op.stopped=0 AND slot_op.state NOT IN ('failed','complete') AND "#,
            $crate::store::ai_subtitles::finish_owner_authorized!(),
            r#")
 WHERE (requested_by=0 AND owner_rank<=12)
    OR (requested_by>0 AND (is_admin=1 OR owner_rank<=2))
 ORDER BY requested_by=0,created_at_ms,operation_id LIMIT 16"#
        )
    };
}
pub(super) use finish_slots;

macro_rules! finish_has_slot {
    () => {
        concat!(
            "finish.operation_id IN (SELECT operation_id FROM (",
            $crate::store::subtitle_translation_read::finish_slots!(),
            "))"
        )
    };
    // Publication marks an operation complete before settling its last job
    // in the same transaction. That finished operation already freed its slot.
    (settlement) => {
        concat!(
            "(", $crate::store::subtitle_translation_read::finish_has_slot!(),
            " OR (EXISTS(SELECT 1 FROM subtitle_translation_operations done WHERE done.id=finish.operation_id AND done.state='complete') AND ",
            $crate::store::ai_subtitles::finish_owner_authorized!(), "))"
        )
    };
}
pub(super) use finish_has_slot;
const FINISH_HAS_SLOT: &str = finish_has_slot!();
const FINISH_MAY_SETTLE: &str = finish_has_slot!(settlement);

#[derive(Debug, Clone)]
pub enum TranslationQuery {
    RequestReceipt {
        request_id: String,
        request_digest: String,
    },
    RecipeOperation {
        recipe_key: String,
    },
    Operation {
        operation_id: String,
    },
    Assets {
        file_id: i64,
        after: Option<String>,
    },
    Asset {
        asset_id: String,
    },
    SourceBinding {
        asset_id: String,
        node_id: String,
    },
    Segments {
        asset_id: String,
        lease_id: String,
        after_core: i64,
        through_core: i64,
    },
    Coverage {
        asset_id: String,
        lease_id: String,
        after_start_ms: i64,
        window_start_ms: i64,
        window_end_ms: i64,
    },
    Segment {
        asset_id: String,
        lease_id: String,
        segment_id: String,
    },
    Lease {
        asset_id: String,
        lease_id: String,
    },
    FailedRanges {
        operation_id: String,
        lease_id: String,
        after_core: i64,
        expected_operation_epoch: i64,
        expected_view_revision: i64,
    },
    /// Worker-only lifetime check for an already-owned range attempt.
    RangeInterest {
        job_id: String,
    },
    LiveDemands {
        operation_id: String,
        operation_epoch: i64,
    },
    CompletedVtt {
        asset_id: String,
        source: super::subtitle_translation::SourceRevision,
    },
    CoreState {
        operation_id: String,
        operation_epoch: i64,
        core_index: i64,
    },
    /// Durable finishes on peers, including operations with no live viewer.
    /// Requested finishes that other nodes hold. `waiting_since_ms` is when
    /// the finish last gained a caption segment or a new producer, or null
    /// while a viewer watches it. Job restarts do not count: a finish that
    /// keeps yielding its turn gains nothing. `untransferable` marks captions
    /// proved only by their producer's own boot: a new producer discards them.
    PeerFinishes {
        local_node_id: String,
    },
    WorkerOperations {
        node_id: String,
        after: Option<String>,
    },
    /// Worker-only: the unpromoted provisional assets this node and boot
    /// still hold a current-epoch binding for, which it may promote, and its
    /// unconfirmed bindings of digest-holding assets, which it re-proves.
    /// Viewer-demanded assets come first.
    Promotable {
        node_id: String,
        boot_id: String,
    },
}
#[derive(Debug, Clone)]
pub struct TranslationRead {
    /// Zero is permitted only for the service's operation/source-binding worker
    /// observations. HTTP routes always pass the authenticated positive user ID.
    pub user_id: i64,
    pub now_ms: i64,
    pub query: TranslationQuery,
}
#[derive(Debug, Clone)]
pub struct AcquireTranslationLease {
    pub user_id: i64,
    pub asset_id: String,
    pub now_ms: i64,
}
// Scheduling admits only the current useful window. A running attempt may
// additionally finish under the exact traversal grants captured by its claim.
pub(super) fn range_interest(payload: &str, job: &str, fence: &str, now: &str) -> String {
    format!(
        r#"(EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish
 WHERE finish.operation_id=json_extract({payload},'$.recipe.operation_id') AND {FINISH_MAY_SETTLE})
 OR EXISTS(SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
 WHERE d.operation_id=json_extract({payload},'$.recipe.operation_id')
 AND d.operation_epoch=json_extract({payload},'$.recipe.operation_epoch')
 AND d.released=0 AND d.expires_at_ms>{now} AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))
 AND (json_extract({payload},'$.recipe.core_index') BETWEEN CAST(d.position_ms/json_extract({payload},'$.recipe.profile.core_ms') AS INTEGER)
  AND CAST(d.position_ms/json_extract({payload},'$.recipe.profile.core_ms') AS INTEGER)+min(2,CAST(d.playback_rate AS INTEGER)+1)
 OR EXISTS(SELECT 1 FROM subtitle_translation_range_continuities c
  WHERE c.job_id={job} AND c.fence={fence} AND c.demand_id=d.id AND c.continuity_id=d.continuity_id))))"#
    )
}
pub(super) const READABLE_OPERATION: &str = r#"EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.operation_id=op.id AND a.retired_at_ms IS NULL AND a.source_json=op.source_json AND a.profile_json=op.profile_json AND a.audio_index=op.audio_index AND a.spoken_language=op.spoken_language AND a.duration_ms=op.duration_ms AND a.core_count=(a.duration_ms+json_extract(a.profile_json,'$.core_ms')-1)/json_extract(a.profile_json,'$.core_ms') AND a.core_count=(SELECT count(*) FROM subtitle_translation_segments s WHERE s.asset_id=a.id AND s.core_index>=0 AND s.core_index<a.core_count AND s.start_ms=s.core_index*json_extract(a.profile_json,'$.core_ms') AND s.end_ms=min((s.core_index+1)*json_extract(a.profile_json,'$.core_ms'),a.duration_ms) AND s.accepted_revision>0 AND s.accepted_revision<=a.manifest_revision))"#;
// The complete content digest: the key itself for a full-digest proof, or the
// promoted digest of a provisional one (NULL until promotion).
macro_rules! content_sha256 {
    ($asset:literal) => {
        concat!(
            "CASE ",
            $asset,
            ".source_proof_kind WHEN 'sha256' THEN ",
            $asset,
            ".source_sha256 ELSE ",
            $asset,
            ".promoted_sha256 END"
        )
    };
}
const CONTENT_SHA256: &str = content_sha256!("proof");
const LIVE_ASSET: &str = r#"a.id=json_extract($1,'$.asset_id') AND a.retired_at_ms IS NULL
 AND EXISTS(SELECT 1 FROM files f WHERE f.id=a.file_id AND f.size=json_extract(a.source_json,'$.source_size') AND f.mtime=json_extract(a.source_json,'$.source_mtime') AND f.probe_json IS NOT NULL)"#;
const USER: &str = "EXISTS(SELECT 1 FROM users WHERE id=json_extract($1,'$.user_id'))";
const LEASE: &str = r#"l.id=json_extract($1,'$.lease_id') AND l.user_id=json_extract($1,'$.user_id')
 AND l.asset_id=json_extract($1,'$.asset_id') AND l.expires_at_ms>json_extract($1,'$.now_ms')"#;
const ASSET_JSON: &str = concat!(
    r#"json_object('asset_id',a.id,'file_id',CAST(a.file_id AS TEXT),'source_size',CAST(json_extract(a.source_json,'$.source_size') AS TEXT),'source_mtime',CAST(json_extract(a.source_json,'$.source_mtime') AS TEXT),'content_revision',a.source_sha256,'profile_id',a.profile_id,'audio_index',a.audio_index,'spoken_language',a.spoken_language,'output_language',CASE WHEN json_extract(a.profile_json,'$.task')='transcribe' THEN a.spoken_language ELSE 'en' END,'task',COALESCE(json_extract(a.profile_json,'$.task'),'translate'),'timeline_contract',json_extract(a.profile_json,'$.timeline_contract'),'manifest_revision',CAST(a.manifest_revision AS TEXT),'duration_ms',a.duration_ms,'core_count',a.core_count,'operation_id',a.operation_id,'source_proof_kind',a.source_proof_kind,'content_sha256',"#,
    content_sha256!("a"),
    ")"
);
fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value).is_ok()
}
fn digest(value: &str) -> bool {
    super::subtitle_translation::valid_digest(value)
}
fn bad() -> StoreError {
    StoreError::Task("invalid translation read".into())
}
/// [`TranslationQuery::Promotable`]: what this node and boot's background
/// hash lane still has to prove, demanded first.
///
/// - The unpromoted provisional assets it binds in the current epoch that a
///   promotion would accept now (the same guards as the promotion's own
///   statement); `expected_sha256` is null.
/// - Its unconfirmed bindings of the operation's digest-holding asset: the
///   current epoch's, and a 'published' one of any epoch, whose unproved
///   cores keep the asset out of every durable product. `expected_sha256` is
///   the digest the asset records, which the re-proof must reproduce.
///
/// The plan drives from this node and boot's bindings: `CROSS JOIN` keeps
/// SQLite's join order, so it scans only `subtitle_translation_source_bindings`
/// (one row per operation epoch and node, so bounded by this node's working
/// operations), then looks up each operation, asset and file by primary key
/// and each demand through `subtitle_translation_demand_expiry`. No asset
/// table scan, and no index beyond the existing schema.
#[doc(hidden)]
pub fn promotable_sql() -> String {
    let demanded = r#"EXISTS(SELECT 1 FROM subtitle_translation_demands d WHERE d.operation_id=op.id
 AND d.operation_epoch=op.operation_epoch AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms'))"#;
    let recorded = content_sha256!("a");
    format!(
        r#"SELECT json_object('asset_id',a.id,'operation_id',op.id,'operation_epoch',op.operation_epoch,'file_id',a.file_id,'source',json(a.source_json),'source_sha256',a.source_sha256,'local_identity',b.local_identity,'expected_sha256',CASE WHEN b.unconfirmed IS NULL THEN NULL ELSE {recorded} END,'demanded',json(CASE WHEN {demanded} THEN 'true' ELSE 'false' END)) AS result_json
 FROM subtitle_translation_source_bindings b
 CROSS JOIN subtitle_translation_operations op ON op.id=b.operation_id
 CROSS JOIN subtitle_translation_assets a ON a.id=op.asset_id AND a.operation_id=op.id AND a.source_sha256=b.source_sha256
 CROSS JOIN files f ON f.id=a.file_id
 WHERE b.node_id=json_extract($1,'$.node_id') AND b.boot_id=json_extract($1,'$.boot_id')
 AND ((b.unconfirmed IS NULL AND op.operation_epoch=b.operation_epoch AND b.source_proof_kind='local'
   AND a.source_proof_kind='local' AND a.promoted_sha256 IS NULL)
  OR (b.unconfirmed IS NOT NULL AND b.source_proof_kind=a.source_proof_kind AND {recorded} IS NOT NULL
   AND (op.operation_epoch=b.operation_epoch OR b.unconfirmed='published')))
 AND a.retired_at_ms IS NULL
 AND op.stopped=0 AND op.state NOT IN ('failed','stopped') AND op.view_revision<9223372036854775807
 AND f.size=json_extract(a.source_json,'$.source_size') AND f.mtime=json_extract(a.source_json,'$.source_mtime') AND f.probe_json IS NOT NULL
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||json_extract($1,'$.node_id'))
 ORDER BY {demanded} DESC,a.id,op.operation_epoch=b.operation_epoch DESC LIMIT 128"#
    )
}
pub(super) async fn read<T: QueueSql>(
    store: &T,
    input: TranslationRead,
) -> Result<Vec<Value>, StoreError> {
    if input.user_id < 0 || input.now_ms < 0 {
        return Err(bad());
    }
    let mut body = json!({"user_id":input.user_id,"now_ms":input.now_ms});
    let sql = match input.query {
        TranslationQuery::RequestReceipt {
            request_id,
            request_digest,
        } => {
            if input.user_id <= 0 || !uuid(&request_id) || !digest(&request_digest) {
                return Err(bad());
            }
            body["request_id"] = request_id.into();
            body["request_digest"] = request_digest.into();
            "SELECT CASE WHEN r.body_digest=json_extract($1,'$.request_digest') THEN r.outcome_json ELSE json_object('outcome','request_conflict') END AS result_json FROM subtitle_translation_requests r WHERE r.user_id=json_extract($1,'$.user_id') AND r.request_id=json_extract($1,'$.request_id') AND EXISTS(SELECT 1 FROM users WHERE id=r.user_id AND (is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END)))".into()
        }

        TranslationQuery::RecipeOperation { recipe_key } => {
            if !digest(&recipe_key) {
                return Err(bad());
            }
            body["recipe_key"] = recipe_key.into();
            format!("SELECT json_object('operation_id',id,'target_node_id',target_node_id,'state',state,'finish',EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=op.id)) AS result_json FROM subtitle_translation_operations op WHERE recipe_key=json_extract($1,'$.recipe_key') AND (json_extract($1,'$.user_id')=0 OR {USER})")
        }
        TranslationQuery::Operation { operation_id } => {
            if !uuid(&operation_id) {
                return Err(bad());
            }
            body["operation_id"] = operation_id.into();
            format!(
                r#"SELECT json_object('version',1,'operation_id',op.id,'operation_epoch',CAST(op.operation_epoch AS TEXT),'view_revision',CAST(op.view_revision AS TEXT),
 'finish_requested',json(CASE WHEN EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=op.id AND {FINISH_OWNER_AUTHORIZED} AND (op.stopped=1 OR op.state IN ('failed','complete') OR {FINISH_HAS_SLOT})) THEN 'true' ELSE 'false' END),
 'state',CASE WHEN op.stopped=0 AND op.state NOT IN ('failed','complete') AND NOT EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=op.id AND {FINISH_HAS_SLOT}) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))) THEN 'suspended' ELSE op.state END,
 'reason',op.reason,'retryable',json(CASE WHEN op.retryable=1 THEN 'true' ELSE 'false' END),'asset_id',op.asset_id,'manifest_revision',(SELECT CAST(manifest_revision AS TEXT) FROM subtitle_translation_assets WHERE id=op.asset_id),
 'file_id',CAST(op.file_id AS TEXT),'source_size',CAST(json_extract(op.source_json,'$.source_size') AS TEXT),'source_mtime',CAST(json_extract(op.source_json,'$.source_mtime') AS TEXT),'content_revision',(SELECT source_sha256 FROM subtitle_translation_assets WHERE id=op.asset_id),'source_proof_kind',(SELECT source_proof_kind FROM subtitle_translation_assets WHERE id=op.asset_id),'content_sha256',(SELECT {CONTENT_SHA256} FROM subtitle_translation_assets proof WHERE proof.id=op.asset_id),'audio_index',op.audio_index,'spoken_language',op.spoken_language,'output_language',CASE WHEN json_extract(op.profile_json,'$.task')='transcribe' THEN op.spoken_language ELSE 'en' END,'task',COALESCE(json_extract(op.profile_json,'$.task'),'translate'),
 'model_id',json_extract(op.profile_json,'$.model_id'),'model_sha256',json_extract(op.profile_json,'$.model_sha256'),'profile',json(op.profile_json),'timeline_contract',json_extract(op.profile_json,'$.timeline_contract'),
 'preparation_job_id',op.preparation_job_id,'target_node_id',op.target_node_id,
 'preparation_state',(SELECT state FROM background_jobs WHERE id=op.preparation_job_id),'preparation_owner_boot_id',(SELECT owner_boot_id FROM background_jobs WHERE id=op.preparation_job_id),
 'cached_complete',json(CASE WHEN {READABLE_OPERATION} THEN 'true' ELSE 'false' END),
 'duration_ms',op.duration_ms,
 'accepted_duration_ms',COALESCE((SELECT sum(s.end_ms-s.start_ms) FROM subtitle_translation_segments s WHERE s.asset_id=op.asset_id),0),
 'active_job',json((SELECT json_object('job_id',j.id,'kind',j.kind,'state',j.state,'attempt',CAST(j.fence AS TEXT),'fence',CAST(j.fence AS TEXT),'phase',json_extract(j.checkpoint_json,'$.phase'),'core_index',json_extract(j.payload_json,'$.recipe.core_index'),'owner_node_id',j.owner_node_id,'cancellable',json('true')) FROM background_jobs j WHERE j.state IN ('queued','running','cancelling') AND COALESCE(json_extract(j.payload_json,'$.operation_id'),json_extract(j.payload_json,'$.recipe.operation_id'))=op.id AND COALESCE(json_extract(j.payload_json,'$.operation_epoch'),json_extract(j.payload_json,'$.recipe.operation_epoch'))=op.operation_epoch ORDER BY CASE j.state WHEN 'running' THEN 0 WHEN 'cancelling' THEN 1 ELSE 2 END,j.created_at_ms LIMIT 1)),
 'server_now_ms',json_extract($1,'$.now_ms')) AS result_json FROM subtitle_translation_operations op WHERE op.id=json_extract($1,'$.operation_id') AND (json_extract($1,'$.user_id')=0 OR {USER})"#
            )
        }
        TranslationQuery::Assets { file_id, after } => {
            if input.user_id <= 0 || file_id <= 0 || after.as_deref().is_some_and(|v| !digest(v)) {
                return Err(bad());
            }
            body["file_id"] = file_id.into();
            body["after"] = json!(after);
            format!("SELECT {ASSET_JSON} AS result_json FROM subtitle_translation_assets a WHERE a.file_id=json_extract($1,'$.file_id') AND a.retired_at_ms IS NULL AND (json_extract($1,'$.after') IS NULL OR a.id>json_extract($1,'$.after')) AND EXISTS(SELECT 1 FROM files f WHERE f.id=a.file_id AND f.size=json_extract(a.source_json,'$.source_size') AND f.mtime=json_extract(a.source_json,'$.source_mtime')) AND {USER} ORDER BY a.id LIMIT 17")
        }
        TranslationQuery::Asset { asset_id } => {
            if !digest(&asset_id) {
                return Err(bad());
            }
            body["asset_id"] = asset_id.into();
            format!("SELECT {ASSET_JSON} AS result_json FROM subtitle_translation_assets a WHERE {LIVE_ASSET} AND (json_extract($1,'$.user_id')=0 OR {USER})")
        }
        TranslationQuery::SourceBinding { asset_id, node_id } => {
            if input.user_id != 0 || !digest(&asset_id) || node_id.is_empty() || node_id.len() > 128
            {
                return Err(bad());
            }
            body["asset_id"] = asset_id.into();
            body["node_id"] = node_id.into();
            format!(
                r#"SELECT json_object('operation_id',op.id,'operation_epoch',op.operation_epoch,'source',json(a.source_json),'source_sha256',a.source_sha256,'source_proof_kind',b.source_proof_kind,'promoted_sha256',a.promoted_sha256,'local_identity',b.local_identity,'boot_id',b.boot_id,'unconfirmed',b.unconfirmed,'verified_at_ms',b.verified_at_ms,'preparation_job_id',op.preparation_job_id,'preparation_ready',json(CASE WHEN EXISTS(SELECT 1 FROM background_jobs p JOIN background_job_attempts attempt ON attempt.job_id=p.id AND attempt.fence=p.fence WHERE p.id=op.preparation_job_id AND p.state='succeeded' AND p.result_ref=a.id AND attempt.owner_node_id=b.node_id AND attempt.owner_boot_id=b.boot_id) THEN 'true' ELSE 'false' END)) AS result_json FROM subtitle_translation_assets a JOIN subtitle_translation_operations op ON op.id=a.operation_id JOIN subtitle_translation_source_bindings b ON b.operation_id=op.id AND b.operation_epoch=op.operation_epoch AND b.source_sha256=a.source_sha256 AND b.source_proof_kind=a.source_proof_kind WHERE {LIVE_ASSET} AND b.node_id=json_extract($1,'$.node_id')"#
            )
        }
        TranslationQuery::Segments {
            asset_id,
            lease_id,
            after_core,
            through_core,
        } => {
            if input.user_id <= 0
                || !digest(&asset_id)
                || !uuid(&lease_id)
                || !(-1..2048).contains(&after_core)
                || through_core < after_core
                || through_core > 2047
                || through_core - after_core > 8
            {
                return Err(bad());
            }
            body["asset_id"] = asset_id.into();
            body["lease_id"] = lease_id.into();
            body["after"] = after_core.into();
            body["through"] = through_core.into();
            format!("SELECT json_object('segment_id',s.segment_id,'digest',s.digest,'core_index',s.core_index,'start_ms',s.start_ms,'end_ms',s.end_ms) AS result_json FROM subtitle_translation_segments s JOIN subtitle_translation_assets a ON a.id=s.asset_id JOIN subtitle_translation_read_leases l ON l.asset_id=a.id WHERE {LIVE_ASSET} AND {LEASE} AND {USER} AND s.accepted_revision<=l.manifest_revision AND s.core_index>json_extract($1,'$.after') AND s.core_index<=json_extract($1,'$.through') ORDER BY s.core_index LIMIT 65")
        }
        TranslationQuery::Coverage {
            asset_id,
            lease_id,
            after_start_ms,
            window_start_ms,
            window_end_ms,
        } => {
            if input.user_id <= 0
                || !digest(&asset_id)
                || !uuid(&lease_id)
                || !(-1..=14400000).contains(&after_start_ms)
                || window_start_ms < 0
                || window_end_ms <= window_start_ms
                || window_end_ms > 14400000
                || window_end_ms - window_start_ms > 180000
            {
                return Err(bad());
            }
            body["asset_id"] = asset_id.into();
            body["lease_id"] = lease_id.into();
            body["after"] = after_start_ms.into();
            body["window_start"] = window_start_ms.into();
            body["window_end"] = window_end_ms.into();
            format!(
                r#"WITH available AS(SELECT s.start_ms,s.end_ms,lag(s.end_ms) OVER(ORDER BY s.start_ms) previous_end FROM subtitle_translation_segments s JOIN subtitle_translation_assets a ON a.id=s.asset_id JOIN subtitle_translation_read_leases l ON l.asset_id=a.id WHERE {LIVE_ASSET} AND {LEASE} AND {USER} AND s.accepted_revision<=l.manifest_revision), marked AS(SELECT *,sum(CASE WHEN previous_end=start_ms THEN 0 ELSE 1 END) OVER(ORDER BY start_ms) island FROM available), intervals AS(SELECT min(start_ms) start_ms,max(end_ms) end_ms FROM marked GROUP BY island) SELECT json_object('start_ms',start_ms,'end_ms',end_ms) AS result_json FROM intervals WHERE start_ms>json_extract($1,'$.after') AND end_ms>json_extract($1,'$.window_start') AND start_ms<json_extract($1,'$.window_end') ORDER BY start_ms LIMIT 65"#
            )
        }
        TranslationQuery::Lease { asset_id, lease_id } => {
            if input.user_id <= 0 || !digest(&asset_id) || !uuid(&lease_id) {
                return Err(bad());
            }
            body["asset_id"] = asset_id.into();
            body["lease_id"] = lease_id.into();
            format!("SELECT json_object('lease_id',l.id,'manifest_revision',CAST(l.manifest_revision AS TEXT),'expires_at_ms',l.expires_at_ms) AS result_json FROM subtitle_translation_read_leases l JOIN subtitle_translation_assets a ON a.id=l.asset_id WHERE {LIVE_ASSET} AND {LEASE} AND {USER}")
        }
        TranslationQuery::Segment {
            asset_id,
            lease_id,
            segment_id,
        } => {
            if input.user_id <= 0 || !digest(&asset_id) || !uuid(&lease_id) || !digest(&segment_id)
            {
                return Err(bad());
            }
            body["asset_id"] = asset_id.into();
            body["lease_id"] = lease_id.into();
            body["segment_id"] = segment_id.into();
            format!("SELECT json_object('body',s.body,'digest',s.digest,'lease_expires_at_ms',l.expires_at_ms) AS result_json FROM subtitle_translation_segments s JOIN subtitle_translation_assets a ON a.id=s.asset_id JOIN subtitle_translation_read_leases l ON l.asset_id=a.id WHERE {LIVE_ASSET} AND {LEASE} AND {USER} AND s.accepted_revision<=l.manifest_revision AND s.segment_id=json_extract($1,'$.segment_id')")
        }
        TranslationQuery::FailedRanges {
            operation_id,
            lease_id,
            after_core,
            expected_operation_epoch,
            expected_view_revision,
        } => {
            if input.user_id <= 0
                || !uuid(&operation_id)
                || !uuid(&lease_id)
                || !(-1..2048).contains(&after_core)
                || expected_operation_epoch <= 0
                || expected_view_revision <= 0
            {
                return Err(bad());
            }
            body["operation_id"] = operation_id.into();
            body["lease_id"] = lease_id.into();
            body["after"] = after_core.into();
            body["epoch"] = expected_operation_epoch.into();
            body["view"] = expected_view_revision.into();
            format!(
                r#"SELECT json_object('core_index',r.core_index,'revision',CAST(r.range_revision AS TEXT),'state',r.state,'reason',r.reason,'retryable',json(CASE WHEN r.retryable=1 THEN 'true' ELSE 'false' END),'attempts',r.attempts) AS result_json FROM subtitle_translation_operations op JOIN subtitle_translation_ranges r ON r.operation_id=op.id AND r.operation_epoch=op.operation_epoch JOIN subtitle_translation_read_leases l ON l.asset_id=op.asset_id WHERE op.id=json_extract($1,'$.operation_id') AND op.operation_epoch=json_extract($1,'$.epoch') AND op.view_revision=json_extract($1,'$.view') AND l.id=json_extract($1,'$.lease_id') AND l.user_id=json_extract($1,'$.user_id') AND l.expires_at_ms>json_extract($1,'$.now_ms') AND {USER} AND r.state='failed' AND r.core_index>json_extract($1,'$.after') ORDER BY r.core_index LIMIT 17"#
            )
        }
        TranslationQuery::RangeInterest { job_id } => {
            if input.user_id != 0 || !uuid(&job_id) {
                return Err(bad());
            }
            body["job_id"] = job_id.into();
            let interest = range_interest(
                "j.payload_json",
                "j.id",
                "j.fence",
                "json_extract($1,'$.now_ms')",
            );
            format!(
                r#"SELECT json_object('interested',json(CASE WHEN {interest} THEN 'true' ELSE 'false' END)) AS result_json
 FROM background_jobs j JOIN subtitle_translation_operations op ON op.id=json_extract(j.payload_json,'$.recipe.operation_id')
 WHERE j.id=json_extract($1,'$.job_id') AND j.kind='subtitle_translation_range' AND j.state='running' AND j.lease_expires_ms>json_extract($1,'$.now_ms')
 AND op.stopped=0 AND op.state NOT IN ('stopped','failed') AND EXISTS(SELECT 1 FROM settings cfg WHERE cfg.key='subtitles.ai.v1'
 AND CASE WHEN json_valid(cfg.value) THEN json_extract(cfg.value,'$.version')=1 AND json_type(cfg.value,'$.from_audio')='true' ELSE 0 END)
 AND op.operation_epoch=json_extract(j.payload_json,'$.recipe.operation_epoch')
 AND op.preparation_job_id=json_extract(j.payload_json,'$.producer_preparation_job_id')
 AND op.target_node_id=json_extract(j.payload_json,'$.target_node_id')"#
            )
        }
        TranslationQuery::LiveDemands {
            operation_id,
            operation_epoch,
        } => {
            if input.user_id != 0 || !uuid(&operation_id) || operation_epoch <= 0 {
                return Err(bad());
            }
            body["operation_id"] = operation_id.into();
            body["epoch"] = operation_epoch.into();
            "SELECT json_object('demand_id',d.id,'playback_id',d.playback_id,'continuity_id',d.continuity_id,'generation',d.generation,'user_id',d.user_id,'position_ms',d.position_ms,'playback_rate',d.playback_rate,'paused',json(CASE WHEN d.paused=1 THEN 'true' ELSE 'false' END),'expires_at_ms',d.expires_at_ms) AS result_json FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id JOIN subtitle_translation_operations op ON op.id=d.operation_id AND op.operation_epoch=d.operation_epoch WHERE op.stopped=0 AND op.state NOT IN ('failed','complete') AND EXISTS(SELECT 1 FROM settings cfg WHERE cfg.key='subtitles.ai.v1' AND CASE WHEN json_valid(cfg.value) THEN json_extract(cfg.value,'$.version')=1 AND json_type(cfg.value,'$.from_audio')='true' ELSE 0 END) AND d.operation_id=json_extract($1,'$.operation_id') AND d.operation_epoch=json_extract($1,'$.epoch') AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END)) ORDER BY d.user_id,d.id LIMIT 16".into()
        }
        TranslationQuery::CompletedVtt { asset_id, source } => {
            if input.user_id != 0 || !digest(&asset_id) {
                return Err(bad());
            }
            source.validate()?;
            body["asset_id"] = asset_id.into();
            body["file_id"] = source.file_id.into();
            body["size"] = source.source_size.into();
            body["mtime"] = source.source_mtime.into();
            let render = super::subtitle_translation_tracks::RENDER_VTT;
            format!(
                r#"SELECT json_quote({render}) AS result_json
 FROM subtitle_translation_stored_tracks track
 JOIN subtitle_translation_assets a ON a.id=track.asset_id AND a.file_id=track.file_id
 JOIN files f ON f.id=track.file_id AND f.size=track.source_size AND f.mtime=track.source_mtime
 WHERE track.asset_id=json_extract($1,'$.asset_id') AND track.file_id=json_extract($1,'$.file_id')
 AND track.source_size=json_extract($1,'$.size') AND track.source_mtime=json_extract($1,'$.mtime')
 AND a.retired_at_ms IS NULL AND f.probe_json IS NOT NULL"#
            )
        }
        TranslationQuery::CoreState {
            operation_id,
            operation_epoch,
            core_index,
        } => {
            if input.user_id != 0
                || !uuid(&operation_id)
                || operation_epoch <= 0
                || !(0..2048).contains(&core_index)
            {
                return Err(bad());
            }
            body["operation_id"] = operation_id.into();
            body["epoch"] = operation_epoch.into();
            body["core"] = core_index.into();
            "SELECT json_object('accepted',json(CASE WHEN EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=op.asset_id AND s.core_index=json_extract($1,'$.core')) THEN 'true' ELSE 'false' END),'state',r.state,'job_id',r.job_id,'attempts',r.attempts,'range_revision',r.range_revision) AS result_json FROM subtitle_translation_operations op LEFT JOIN subtitle_translation_ranges r ON r.operation_id=op.id AND r.operation_epoch=op.operation_epoch AND r.core_index=json_extract($1,'$.core') WHERE op.id=json_extract($1,'$.operation_id') AND op.operation_epoch=json_extract($1,'$.epoch')".into()
        }
        TranslationQuery::PeerFinishes { local_node_id } => {
            if input.user_id != 0 || local_node_id.is_empty() || local_node_id.len() > 128 {
                return Err(bad());
            }
            body["node_id"] = local_node_id.into();
            format!(
                r#"SELECT json_object('operation_id',op.id,'requested_by',finish.requested_by,
 'waiting_since_ms',CASE WHEN EXISTS(SELECT 1 FROM subtitle_translation_demands d WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms')) THEN NULL
 ELSE max(op.created_at_ms,COALESCE((SELECT created_at_ms FROM background_jobs WHERE id=op.preparation_job_id),0),
 COALESCE((SELECT max(s.created_at_ms) FROM subtitle_translation_segments s WHERE s.asset_id=op.asset_id),0)) END,
 'untransferable',json(CASE WHEN EXISTS(SELECT 1 FROM subtitle_translation_assets a JOIN subtitle_translation_segments s ON s.asset_id=a.id WHERE a.id=op.asset_id AND a.source_proof_kind='local' AND a.promoted_sha256 IS NULL) THEN 'true' ELSE 'false' END)) AS result_json
 FROM subtitle_translation_finish_demands finish JOIN subtitle_translation_operations op ON op.id=finish.operation_id
 WHERE op.target_node_id!=json_extract($1,'$.node_id') AND op.stopped=0 AND op.state NOT IN ('failed','complete')
 AND {FINISH_HAS_SLOT} ORDER BY op.id LIMIT 16"#
            )
        }
        TranslationQuery::Promotable { node_id, boot_id } => {
            if input.user_id != 0
                || node_id.is_empty()
                || node_id.len() > 128
                || boot_id.is_empty()
                || boot_id.len() > 128
            {
                return Err(bad());
            }
            body["node_id"] = node_id.into();
            body["boot_id"] = boot_id.into();
            promotable_sql()
        }
        TranslationQuery::WorkerOperations { node_id, after } => {
            if input.user_id != 0
                || node_id.is_empty()
                || node_id.len() > 128
                || after.as_deref().is_some_and(|v| !uuid(v))
            {
                return Err(bad());
            }
            body["node_id"] = node_id.into();
            body["after"] = json!(after);
            format!("SELECT json_object('operation_id',id,'operation_epoch',operation_epoch,'preparation_job_id',preparation_job_id,'asset_id',asset_id,'state',state,'finish_requested_by',(SELECT requested_by FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=o.id AND {FINISH_HAS_SLOT}),'source',json(source_json),'profile',json(profile_json),'audio_index',audio_index,'spoken_language',spoken_language,'duration_ms',duration_ms) AS result_json FROM subtitle_translation_operations o WHERE o.target_node_id=json_extract($1,'$.node_id') AND o.stopped=0 AND o.state NOT IN ('failed','complete') AND EXISTS(SELECT 1 FROM settings cfg WHERE cfg.key='subtitles.ai.v1'
 AND CASE WHEN json_valid(cfg.value) THEN json_extract(cfg.value,'$.version')=1 AND json_type(cfg.value,'$.from_audio')='true' ELSE 0 END) AND (EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=o.id AND {FINISH_HAS_SLOT}) OR EXISTS(SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id WHERE d.operation_id=o.id AND d.operation_epoch=o.operation_epoch AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END)))) AND (json_extract($1,'$.after') IS NULL OR o.id>json_extract($1,'$.after')) ORDER BY o.id LIMIT 33")
        }
    };
    let rows = store.queue_sql(sql, encode(&body)?, false, true).await?;
    rows.iter().map(|row| decode(row)).collect()
}
/// Advance one missing core in a durable finish. Only a failed range needs a
/// write. Recheck its range revision and producer before changing its state.
pub(super) async fn next_finish_core<T: QueueSql>(
    store: &T,
    operation_id: &str,
    epoch: i64,
    now_ms: i64,
) -> Result<Option<(i64, i64)>, StoreError> {
    if !uuid(operation_id) || epoch <= 0 || now_ms < 0 {
        return Err(bad());
    }
    let mut body = json!({"operation_id":operation_id, "epoch":epoch, "now_ms":now_ms});
    let rows = store
        .queue_sql(
            format!(
                r#"WITH RECURSIVE current AS (
 SELECT op.id,op.operation_epoch,op.preparation_job_id,a.id AS asset_id,a.core_count
 FROM subtitle_translation_operations op
 JOIN subtitle_translation_finish_demands finish ON finish.operation_id=op.id AND {FINISH_HAS_SLOT}
 JOIN subtitle_translation_assets a ON a.id=op.asset_id AND a.retired_at_ms IS NULL
 WHERE op.id=json_extract($1,'$.operation_id') AND op.operation_epoch=json_extract($1,'$.epoch')
 AND op.stopped=0 AND op.state NOT IN ('failed','complete')
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_ranges r
   WHERE r.operation_id=op.id AND r.operation_epoch=op.operation_epoch
   AND r.state IN ('queued','running'))
), cores(core_index) AS (
 SELECT 0 FROM current WHERE core_count>0
 UNION ALL SELECT core_index+1 FROM cores,current WHERE core_index+1<current.core_count
)
SELECT json_object('core_index',cores.core_index,'range_revision',coalesce(r.range_revision,0),
 'failed',r.state IS 'failed','preparation_job_id',current.preparation_job_id) AS result_json
FROM cores CROSS JOIN current
LEFT JOIN subtitle_translation_ranges r ON r.operation_id=current.id
 AND r.operation_epoch=current.operation_epoch AND r.core_index=cores.core_index
WHERE (r.state IS NULL OR r.state IN ('cancelled','failed'))
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_segments s
   WHERE s.asset_id=current.asset_id AND s.core_index=cores.core_index)
ORDER BY cores.core_index LIMIT 1"#
            ),
            encode(&body)?,
            false,
            true,
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    #[derive(serde::Deserialize)]
    struct Candidate {
        core_index: i64,
        range_revision: i64,
        failed: i64,
        preparation_job_id: String,
    }
    let candidate: Candidate = decode(row)?;
    if candidate.failed == 0 {
        return Ok(Some((candidate.core_index, candidate.range_revision)));
    }
    body["core"] = candidate.core_index.into();
    body["revision"] = candidate.range_revision.into();
    body["producer"] = candidate.preparation_job_id.into();
    let body = encode(&body)?;
    let current = format!(
        r#"op.id=json_extract($1,'$.operation_id') AND op.operation_epoch=json_extract($1,'$.epoch')
 AND op.preparation_job_id=json_extract($1,'$.producer') AND op.stopped=0 AND op.state NOT IN ('failed','complete')
 AND EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=op.id AND {FINISH_HAS_SLOT})
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=op.asset_id AND s.core_index=json_extract($1,'$.core'))"#
    );
    let failure = r#"r.operation_id=json_extract($1,'$.operation_id') AND r.operation_epoch=json_extract($1,'$.epoch')
 AND r.core_index=json_extract($1,'$.core') AND r.range_revision=json_extract($1,'$.revision') AND r.state='failed'"#;
    // Reopening, enqueue, claim and settlement each consume a range revision.
    // Keep the attempt count across jobs and invalidate old failed-range pages.
    let retry = "r.retryable=1 AND r.attempts<3 AND r.range_revision<=9223372036854775803";
    store.queue_transaction(vec![
        (format!("UPDATE subtitle_translation_operations AS op
 SET state=CASE WHEN {retry} THEN op.state ELSE 'failed' END,
     reason=CASE WHEN {retry} THEN op.reason ELSE r.reason END,
     retryable=CASE WHEN {retry} THEN op.retryable ELSE 0 END,
     view_revision=view_revision+1,updated_at_ms=json_extract($1,'$.now_ms')
 FROM subtitle_translation_ranges AS r
 WHERE {current} AND op.view_revision<9223372036854775807 AND {failure}"), body.clone()),
        (format!("UPDATE subtitle_translation_ranges AS r
 SET state='cancelled',retryable=0,range_revision=range_revision+1,updated_at_ms=json_extract($1,'$.now_ms')
 WHERE {failure} AND {retry}
 AND EXISTS(SELECT 1 FROM subtitle_translation_operations op WHERE {current})"), body),
    ]).await?;
    Ok(None)
}

pub(super) async fn lease<T: QueueSql>(
    store: &T,
    input: AcquireTranslationLease,
) -> Result<Option<Value>, StoreError> {
    if input.user_id <= 0
        || input.now_ms < 0
        || input.now_ms.checked_add(30000).is_none()
        || !digest(&input.asset_id)
    {
        return Err(bad());
    }
    let body = encode(
        &json!({"user_id":input.user_id,"now_ms":input.now_ms,"asset_id":input.asset_id,"lease_id":uuid::Uuid::new_v4().to_string()}),
    )?;
    store.queue_transaction(vec![
 ("DELETE FROM subtitle_translation_read_leases WHERE id IN(SELECT id FROM subtitle_translation_read_leases WHERE expires_at_ms<=json_extract($1,'$.now_ms') ORDER BY expires_at_ms LIMIT 128)".into(),body.clone()),
 ("DELETE FROM subtitle_translation_snapshots WHERE (asset_id,manifest_revision) IN(SELECT s.asset_id,s.manifest_revision FROM subtitle_translation_snapshots s WHERE s.created_at_ms<json_extract($1,'$.now_ms')-120000 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_read_leases l WHERE l.asset_id=s.asset_id AND l.manifest_revision=s.manifest_revision AND l.expires_at_ms>json_extract($1,'$.now_ms')) AND NOT EXISTS(SELECT 1 FROM shared_caption_read_leases g WHERE g.asset_id=s.asset_id AND g.manifest_revision=s.manifest_revision AND g.expires_at_ms>json_extract($1,'$.now_ms')) ORDER BY s.created_at_ms LIMIT 128)".into(),body.clone()),
 (format!("INSERT INTO subtitle_translation_snapshots(asset_id,manifest_revision,created_at_ms) SELECT a.id,a.manifest_revision,json_extract($1,'$.now_ms') FROM subtitle_translation_assets a WHERE {LIVE_ASSET} AND {USER} AND (SELECT count(*) FROM subtitle_translation_snapshots WHERE asset_id=a.id)<16 ON CONFLICT DO NOTHING"),body.clone()),
 ]).await?;
    // Reuse never extends expiry. Every new lease snapshots one exact manifest;
    // clients renew explicitly before expiry even when their ETag is unchanged.
    let sql = format!(
        r#"INSERT INTO subtitle_translation_read_leases(id,user_id,asset_id,manifest_revision,expires_at_ms,created_at_ms)
 SELECT COALESCE((SELECT id FROM subtitle_translation_read_leases WHERE asset_id=a.id AND user_id=json_extract($1,'$.user_id') AND manifest_revision=a.manifest_revision AND expires_at_ms>json_extract($1,'$.now_ms')+5000 LIMIT 1),json_extract($1,'$.lease_id')),
 json_extract($1,'$.user_id'),a.id,a.manifest_revision,json_extract($1,'$.now_ms')+30000,json_extract($1,'$.now_ms') FROM subtitle_translation_assets a
 WHERE {LIVE_ASSET} AND {USER} AND EXISTS(SELECT 1 FROM subtitle_translation_snapshots WHERE asset_id=a.id AND manifest_revision=a.manifest_revision)
 AND (EXISTS(SELECT 1 FROM subtitle_translation_read_leases WHERE asset_id=a.id AND user_id=json_extract($1,'$.user_id') AND manifest_revision=a.manifest_revision AND expires_at_ms>json_extract($1,'$.now_ms')+5000) OR
 ((SELECT count(*) FROM subtitle_translation_read_leases)<256 AND (SELECT count(*) FROM subtitle_translation_read_leases WHERE user_id=json_extract($1,'$.user_id'))<16 AND (SELECT count(*) FROM subtitle_translation_read_leases WHERE user_id=json_extract($1,'$.user_id') AND created_at_ms>json_extract($1,'$.now_ms')-120000)<16))
 ON CONFLICT(id) DO UPDATE SET id=excluded.id
 RETURNING json_object('lease_id',id,'manifest_revision',CAST(manifest_revision AS TEXT),'expires_at_ms',expires_at_ms,'server_now_ms',json_extract($1,'$.now_ms')) AS result_json"#
    );
    store.queue_sql(format!("UPDATE subtitle_translation_assets AS a SET last_read_at_ms=json_extract($1,'$.now_ms') WHERE {LIVE_ASSET} AND {USER}"),body.clone(),true,false).await?;
    let rows = store.queue_sql(sql, body, true, true).await?;
    rows.first().map(|row| decode(row)).transpose()
}

/// Unlink stored tracks whose source file changed size or mtime, sixteen per
/// pass. `CROSS JOIN` keeps the (usually tiny) track table driving, with
/// each file reached by its primary key: with no statistics on tracks the
/// planner otherwise scans every file (286 ms cold on a production copy).
/// The rows are the same as with `JOIN`.
pub(super) const STALE_STORED_TRACKS_SQL: &str = "DELETE FROM subtitle_translation_stored_tracks WHERE asset_id IN (SELECT track.asset_id
          FROM subtitle_translation_stored_tracks track CROSS JOIN files file ON file.id=track.file_id
          WHERE (file.size!=track.source_size OR file.mtime!=track.source_mtime)
            AND json_extract($1,'$.now_ms')>=0 ORDER BY track.asset_id LIMIT 16)";

/// A retired asset holds no bytes. Its row stays as a tombstone, so without
/// the last condition every pass would rewrite all of them on every node.
const EMPTY_RETIRED_ASSETS_SQL: &str = "UPDATE subtitle_translation_assets SET accepted_bytes=0 WHERE retired_at_ms IS NOT NULL AND json_extract($1,'$.now_ms')>=0 AND accepted_bytes!=0";

/// Retire at most sixteen idle assets per pass. Stop/request tombstones remain.
/// Live demands and unexpired read leases protect bytes throughout their use.
pub(super) async fn maintain<T: QueueSql>(store: &T, now_ms: i64) -> Result<(), StoreError> {
    if now_ms < 0 {
        return Err(bad());
    }
    let body = encode(&json!({"now_ms":now_ms}))?;
    store.queue_transaction(vec![
        ("DELETE FROM shared_caption_read_leases WHERE id IN(SELECT id FROM shared_caption_read_leases WHERE expires_at_ms<=json_extract($1,'$.now_ms') ORDER BY expires_at_ms LIMIT 128)".into(),body.clone()),
        // Replacing the source revision hides its stored track immediately.
        // Unlink the descriptor so the old segments can follow normal lease-aware retirement.
        (STALE_STORED_TRACKS_SQL.into(),body.clone()),
        ("UPDATE subtitle_translation_assets SET retired_at_ms=json_extract($1,'$.now_ms'),manifest_revision=manifest_revision+1 WHERE manifest_revision<9223372036854775807 AND id IN(SELECT r.id FROM (SELECT a.id,a.operation_id,sum(a.accepted_bytes) OVER (ORDER BY a.last_read_at_ms DESC,a.id) AS kept FROM subtitle_translation_assets a WHERE a.retired_at_ms IS NULL AND NOT EXISTS(SELECT 1 FROM subtitle_translation_stored_tracks track WHERE track.asset_id=a.id)) r WHERE r.kept>117440512 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_read_leases l WHERE l.asset_id=r.id AND l.expires_at_ms>json_extract($1,'$.now_ms')) AND NOT EXISTS(SELECT 1 FROM shared_caption_read_leases g WHERE g.asset_id=r.id AND g.expires_at_ms>json_extract($1,'$.now_ms')) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_stored_tracks track WHERE track.asset_id=r.id) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish JOIN subtitle_translation_operations op ON op.id=finish.operation_id WHERE op.id=r.operation_id AND op.stopped=0 AND op.state NOT IN ('failed','complete')) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_demands d JOIN subtitle_translation_operations op ON op.id=d.operation_id WHERE op.id=r.operation_id AND op.operation_epoch=d.operation_epoch AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms')) LIMIT 16)".into(),body.clone()),
        ("UPDATE subtitle_translation_assets SET retired_at_ms=json_extract($1,'$.now_ms'),manifest_revision=manifest_revision+1 WHERE manifest_revision<9223372036854775807 AND id IN(SELECT a.id FROM subtitle_translation_assets a WHERE a.retired_at_ms IS NULL AND (a.last_read_at_ms<json_extract($1,'$.now_ms')-86400000 OR (a.accepted_bytes=0 AND a.created_at_ms<json_extract($1,'$.now_ms')-3600000)
          OR EXISTS(SELECT 1 FROM files f WHERE f.id=a.file_id AND (f.size!=json_extract(a.source_json,'$.source_size')
            OR f.mtime!=json_extract(a.source_json,'$.source_mtime')))) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_read_leases l WHERE l.asset_id=a.id AND l.expires_at_ms>json_extract($1,'$.now_ms')) AND NOT EXISTS(SELECT 1 FROM shared_caption_read_leases g WHERE g.asset_id=a.id AND g.expires_at_ms>json_extract($1,'$.now_ms')) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_stored_tracks track WHERE track.asset_id=a.id) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish JOIN subtitle_translation_operations op ON op.id=finish.operation_id WHERE op.id=a.operation_id AND op.stopped=0 AND op.state NOT IN ('failed','complete')) AND NOT EXISTS(SELECT 1 FROM subtitle_translation_demands d JOIN subtitle_translation_operations op ON op.id=d.operation_id WHERE op.id=a.operation_id AND op.operation_epoch=d.operation_epoch AND d.released=0 AND d.expires_at_ms>json_extract($1,'$.now_ms')) ORDER BY a.last_read_at_ms LIMIT 16)".into(),body.clone()),
        ("DELETE FROM subtitle_translation_stored_tracks WHERE json_extract($1,'$.now_ms')>=0 AND asset_id IN(SELECT id FROM subtitle_translation_assets WHERE retired_at_ms IS NOT NULL)".into(),body.clone()),
        ("DELETE FROM subtitle_translation_segments WHERE json_extract($1,'$.now_ms')>=0 AND asset_id IN(SELECT id FROM subtitle_translation_assets WHERE retired_at_ms IS NOT NULL)".into(),body.clone()),
        (EMPTY_RETIRED_ASSETS_SQL.into(),body.clone()),
        ("UPDATE subtitle_translation_operations SET asset_id=NULL,state=CASE WHEN stopped=1 THEN 'stopped' WHEN state='failed' THEN 'failed' ELSE 'suspended' END,operation_epoch=operation_epoch+1,view_revision=view_revision+1 WHERE asset_id IN(SELECT id FROM subtitle_translation_assets WHERE retired_at_ms IS NOT NULL) AND NOT (state='complete' AND EXISTS(SELECT 1 FROM files f,json_each(f.downloaded_subtitles) track WHERE f.id=subtitle_translation_operations.file_id AND f.size=json_extract(subtitle_translation_operations.source_json,'$.source_size') AND f.mtime=json_extract(subtitle_translation_operations.source_json,'$.source_mtime') AND json_extract(track.value,'$.transcription.artifact_key')=subtitle_translation_operations.asset_id AND json_extract(track.value,'$.source_size')=f.size AND json_extract(track.value,'$.source_mtime')=f.mtime)) AND view_revision<9223372036854775807 AND operation_epoch<9223372036854775806 AND json_extract($1,'$.now_ms')>=0".into(),body.clone()),
        (super::subtitle_translation_mutation::REAP_RECEIPTS.into(),body)
    ]).await?;
    Ok(())
}

// Work from the bounded finish slots, then primary keys, never job history.
// Unknown sources share capacity only on the same node. A domain mapping
// without a reader limit does not make independent roots compete.
const SCAN_CONTENTION: &str = concat!(
    "WITH slots AS MATERIALIZED (",
    finish_slots!(),
    r#"),
 due AS MATERIALIZED (
 SELECT op.file_id,op.target_node_id FROM slots
 CROSS JOIN subtitle_translation_operations op ON op.id=slots.operation_id
 WHERE slots.requested_by>0 AND EXISTS (
 SELECT 1 FROM background_jobs j INDEXED BY sqlite_autoindex_background_jobs_1 WHERE j.id IN (
 SELECT op.preparation_job_id UNION ALL
 SELECT r.job_id FROM subtitle_translation_ranges r INDEXED BY sqlite_autoindex_subtitle_translation_ranges_1
 WHERE r.operation_id=op.id AND r.operation_epoch=op.operation_epoch AND r.state='queued')
 AND j.state='queued' AND j.not_before_ms<=json_extract($1,'$.now')
 AND j.failed_attempts<j.attempt_limit
 AND (j.retry_deadline_ms=0 OR j.retry_deadline_ms>json_extract($1,'$.now'))
 AND j.target_node_id=op.target_node_id)),
 busy AS MATERIALIZED (
 SELECT DISTINCT src.resource_key FROM due CROSS JOIN source_lease_file_resources src
 JOIN source_lease_limits cap ON cap.resource_key=src.resource_key
 WHERE src.file_id=due.file_id AND cap.readers IS NOT NULL
 AND (src.resource_key!='source_io' OR due.target_node_id=json_extract($1,'$.node')))
 SELECT CAST(scan.value AS TEXT) AS result_json FROM json_each($1,'$.files') scan
 WHERE EXISTS (SELECT 1 FROM busy)
 AND EXISTS (SELECT 1 FROM source_lease_file_resources candidate
 WHERE candidate.file_id=scan.value AND candidate.resource_key IN (SELECT resource_key FROM busy))"#
);

// Keep one maintenance window longer than the 30-second maximum idle
// poll so even an unavailable producer cannot indefinitely defer scans.
fn prefer_requested_audio(now_ms: i64) -> bool {
    now_ms.rem_euclid(120_000) >= 35_000
}

pub(super) async fn scans_behind_subtitles<T: QueueSql>(
    store: &T,
    files: &[i64],
    node: &str,
    now_ms: i64,
) -> Result<Vec<i64>, StoreError> {
    if files.is_empty() || !prefer_requested_audio(now_ms) {
        return Ok(Vec::new());
    }
    let body = encode(&json!({"files": files, "node": node, "now": now_ms}))?;
    let rows = store
        .local_replica_sql(SCAN_CONTENTION.to_owned(), body)
        .await?;
    rows.unwrap_or_default()
        .iter()
        .map(|row| decode(row))
        .collect()
}

#[cfg(test)]
mod retired_asset_tests {
    use super::EMPTY_RETIRED_ASSETS_SQL;

    #[test]
    fn a_retired_asset_is_emptied_once_and_then_left_alone() {
        let conn = rusqlite::Connection::open_in_memory().expect("database");
        conn.execute_batch(
            "CREATE TABLE subtitle_translation_assets(id TEXT, accepted_bytes INTEGER NOT NULL, retired_at_ms INTEGER);
             INSERT INTO subtitle_translation_assets VALUES('retired',7,1),('live',9,NULL);",
        )
        .expect("assets");
        let pass = || {
            conn.execute(EMPTY_RETIRED_ASSETS_SQL, [r#"{"now_ms":2}"#])
                .expect("pass")
        };
        assert_eq!((pass(), pass()), (1, 0));
        let bytes: String = conn
            .query_row(
                "SELECT group_concat(id||accepted_bytes) FROM subtitle_translation_assets",
                [],
                |row| row.get(0),
            )
            .expect("bytes");
        assert_eq!(bytes, "retired0,live9");
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    #[test]
    fn scan_turn_survives_a_full_idle_poll() {
        assert!(prefer_requested_audio(119_999));
        assert!(!prefer_requested_audio(120_000));
        assert!(!prefer_requested_audio(150_000));
        assert!(prefer_requested_audio(155_000));
    }

    /// The finish-slot plans are the same with and without `sqlite_stat1`:
    /// they read live operations from `live_subtitle_translation_operations`
    /// (v163) and reach demands, users, jobs and ranges only by key. The
    /// statistics are the retained production copy's (`dispatch-census.db`,
    /// December 12): taken while three operations existed, the shape history
    /// leaves behind as it grows. The control is the statements as they were
    /// before the pins and the indexes: without statistics their slot join
    /// scans every operation, and with these statistics it scans every
    /// demand, every user and every range, so this test fails if the fixture
    /// stops provoking the regression as well as if a pin or index goes. The
    /// contention scan's operation pin is no longer provoked here (driving
    /// from live operations changed the estimates), but the copy's statistics
    /// provoked it under the former slot order; the assertions below still
    /// refuse `SCAN op`.
    #[test]
    fn finish_slot_plans_do_not_depend_on_statistics() {
        use crate::store::sqlite::SqliteStore;
        const STALE_STATISTICS: &str = "ANALYZE;
            DELETE FROM sqlite_stat1;
            INSERT INTO sqlite_stat1(tbl, idx, stat) VALUES
                ('subtitle_translation_operations', 'sqlite_autoindex_subtitle_translation_operations_1', '3 1'),
                ('subtitle_translation_operations', 'sqlite_autoindex_subtitle_translation_operations_2', '3 1'),
                ('subtitle_translation_operations', 'subtitle_translation_operation_file', '3 1'),
                ('subtitle_translation_finish_demands', 'sqlite_autoindex_subtitle_translation_finish_demands_1', '1 1'),
                ('subtitle_translation_ranges', 'sqlite_autoindex_subtitle_translation_ranges_1', '8 8 8 1'),
                ('users', 'sqlite_autoindex_users_1', '1 1'),
                ('settings', 'sqlite_autoindex_settings_1', '182 1'),
                ('files', 'idx_files_item', '5688 1'),
                ('background_jobs', 'sqlite_autoindex_background_jobs_1', '8970 1');
            ANALYZE sqlite_master;";
        let directory = tempfile::tempdir().expect("owned plan fixture");
        let path = directory.path().join("store.db");
        drop(SqliteStore::open(&path).expect("current standalone schema"));
        let conn = rusqlite::Connection::open(&path).expect("plan connection");
        let pinned = [
            ("finish slots", finish_slots!().to_owned()),
            ("scan contention", SCAN_CONTENTION.to_owned()),
        ];
        // The statements exactly as they were before the pins.
        let unpinned = pinned.clone().map(|(name, sql)| {
            let sql = sql
                .replace(
                    "\n        (SELECT slot_user.is_admin FROM users slot_user WHERE slot_user.id=finish.requested_by) AS is_admin,",
                    "slot_user.is_admin,",
                )
                .replace(
                    " FROM subtitle_translation_operations slot_op\n CROSS JOIN subtitle_translation_finish_demands finish ON finish.operation_id=slot_op.id\n",
                    " FROM subtitle_translation_finish_demands finish\n JOIN subtitle_translation_operations slot_op ON slot_op.id=finish.operation_id\n LEFT JOIN users slot_user ON slot_user.id=finish.requested_by\n",
                )
                .replace(
                    "CROSS JOIN subtitle_translation_operations op",
                    "JOIN subtitle_translation_operations op",
                )
                .replace(" INDEXED BY sqlite_autoindex_background_jobs_1", "")
                .replace(" INDEXED BY sqlite_autoindex_subtitle_translation_ranges_1", "");
            assert!(
                !sql.contains("CROSS JOIN subtitle_translation_")
                    && !sql.contains("INDEXED BY")
                    && sql.contains("LEFT JOIN users slot_user"),
                "{name}: the control no longer reconstructs the unpinned statement"
            );
            (name, sql)
        });
        let plans = |statements: &[(&'static str, String)]| -> Vec<(&'static str, Vec<String>)> {
            statements
                .iter()
                .map(|(name, sql)| {
                    let mut stmt = conn
                        .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                        .expect("plan");
                    let arity = stmt.parameter_count();
                    let details = stmt
                        .query_map(
                            rusqlite::params_from_iter((0..arity).map(|_| "{}")),
                            |row| row.get::<_, String>(3),
                        )
                        .expect("plan rows")
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .expect("plan details");
                    (*name, details)
                })
                .collect()
        };
        let scans = |plans: &[(&'static str, Vec<String>)], table: &str| {
            plans
                .iter()
                .all(|(_, lines)| lines.iter().any(|line| line == table))
        };
        let scans_growing_tables = |plans: &[(&'static str, Vec<String>)]| {
            plans.iter().any(|(_, lines)| {
                lines.iter().any(|line| {
                    ["SCAN op", "SCAN slot_op", "SCAN r"].contains(&line.as_str())
                        || line.starts_with("SCAN slot_user")
                        || line.starts_with("SCAN finish")
                })
            })
        };
        // The control is main before the pins and before the v163 and v164
        // indexes, so plan it with both indexes dropped and restored after.
        let control_plans = || {
            conn.execute_batch(
                "SAVEPOINT control;
                 DROP INDEX live_subtitle_translation_operations;
                 DROP INDEX background_jobs_subtitle_operation;",
            )
            .expect("plan the control without the v163 and v164 indexes");
            let control = plans(&unpinned);
            conn.execute_batch("ROLLBACK TO control; RELEASE control;")
                .expect("restore the indexes");
            control
        };

        let without = plans(&pinned);
        let control_without = control_plans();
        conn.execute_batch(STALE_STATISTICS)
            .expect("load the copy's statistics");
        let with = plans(&pinned);
        let control_with = control_plans();

        assert!(
            scans(&control_without, "SCAN slot_op"),
            "without statistics the control no longer scans every operation, so \
             this test proves nothing about the pins: {control_without:?}"
        );
        // Each pin and the live index need their own provocation, or they
        // could lose their guard silently.
        let control_contention = &control_with[1].1;
        assert!(
            scans(&control_with, "SCAN finish")
                && control_contention.iter().any(|line| line == "SCAN r")
                && control_contention
                    .iter()
                    .any(|line| line.starts_with("SCAN slot_user")),
            "with statistics the control no longer scans demand history, users \
             and ranges: {control_with:?}"
        );
        assert_eq!(without, with, "a finish-slot plan changed with statistics");
        assert!(
            !scans_growing_tables(&with),
            "a scan of a growing table returned: {with:?}"
        );
        for (name, lines) in &with {
            for seek in [
                "SCAN slot_op USING COVERING INDEX live_subtitle_translation_operations",
                "SEARCH finish USING INDEX sqlite_autoindex_subtitle_translation_finish_demands_1 (operation_id=?)",
                "SEARCH slot_user USING INTEGER PRIMARY KEY (rowid=?)",
            ] {
                assert!(
                    lines.iter().any(|line| line == seek),
                    "{name} no longer plans `{seek}`: {lines:?}"
                );
            }
        }
        for seek in [
            "SEARCH op USING INDEX sqlite_autoindex_subtitle_translation_operations_1 (id=?)",
            "SEARCH j EXISTS USING INDEX sqlite_autoindex_background_jobs_1 (id=?)",
            "SEARCH r USING INDEX sqlite_autoindex_subtitle_translation_ranges_1 (operation_id=? AND operation_epoch=?)",
        ] {
            assert!(
                with[1].1.iter().any(|line| line == seek),
                "the contention scan no longer plans `{seek}`: {with:?}"
            );
        }
    }

    /// Every committed stop, retry and retarget trigger cancels an operation's
    /// active subtitle jobs through `background_jobs_subtitle_operation`
    /// (v164), with and without the retained production copy's statistics.
    /// The statements come from the trigger SQL itself, so a later trigger
    /// version is covered too. Without v164 they walked every subtitle job by
    /// kind; the control plans them with the index dropped and must still show
    /// that, or the test proves nothing.
    #[test]
    fn subtitle_job_cancellation_seeks_the_operation_index() {
        use crate::store::sqlite::SqliteStore;
        const COPY_STATISTICS: &str = "ANALYZE;
            DELETE FROM sqlite_stat1;
            INSERT INTO sqlite_stat1(tbl, idx, stat) VALUES
                ('background_jobs', 'background_jobs_file_source', '8970 1001 1001 1001 1001 1'),
                ('background_jobs', 'background_verification_locator', '8970 1001 401 19 1'),
                ('background_jobs', 'background_jobs_probe_coordinator', '0 0 0'),
                ('background_jobs', 'background_jobs_embedding_identity', '35 3 1 1 1 1 1'),
                ('background_jobs', 'background_jobs_owner', '8970 2001 2001 501'),
                ('background_jobs', 'background_jobs_due', '8970 501 1 1 1 1'),
                ('background_jobs', 'background_jobs_active_key', '12 1'),
                ('background_jobs', 'sqlite_autoindex_background_jobs_1', '8970 1');
            ANALYZE sqlite_master;";
        const CANCEL: &str = "UPDATE background_jobs SET state=CASE state WHEN 'queued' THEN 'cancelled' ELSE 'cancelling' END";
        let mut statements = Vec::new();
        for source in [
            include_str!("subtitle_translation.sql"),
            include_str!("subtitle_translation_continuity.sql"),
            include_str!("subtitle_translation_finish.sql"),
            include_str!("subtitle_translation_retarget.sql"),
        ] {
            let mut rest = source;
            while let Some(start) = rest.find(CANCEL) {
                let tail = &rest[start..];
                let end = tail.find(';').expect("cancellation statement ends");
                statements.push(
                    tail[..end]
                        .replace("json_extract(NEW.result_json,'$.operation_id')", "?1")
                        .replace("json_extract(NEW.request_json,'$.now_ms')", "?2")
                        .replace("json_extract(NEW.request_json,'$.action.action')", "?3"),
                );
                rest = &tail[end..];
            }
        }
        assert_eq!(
            statements.len(),
            7,
            "the committed cancellation statements changed"
        );
        assert!(
            statements.iter().all(|sql| !sql.contains("NEW.")),
            "a cancellation statement reads a trigger column this test does not bind: {statements:?}"
        );
        let directory = tempfile::tempdir().expect("owned plan fixture");
        let path = directory.path().join("store.db");
        drop(SqliteStore::open(&path).expect("current standalone schema"));
        let conn = rusqlite::Connection::open(&path).expect("plan connection");
        let plans = || -> Vec<Vec<String>> {
            statements
                .iter()
                .map(|sql| {
                    conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                        .expect("plan")
                        .query_map(rusqlite::params!["op", 1, "stop"], |row| {
                            row.get::<_, String>(3)
                        })
                        .expect("plan rows")
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .expect("plan details")
                })
                .collect()
        };
        let control = || {
            conn.execute_batch("SAVEPOINT control; DROP INDEX background_jobs_subtitle_operation;")
                .expect("plan the control without v164");
            let control = plans();
            conn.execute_batch("ROLLBACK TO control; RELEASE control;")
                .expect("restore v164");
            control
        };
        const SEEK: &str =
            "SEARCH background_jobs USING INDEX background_jobs_subtitle_operation (<expr>=? AND state=?)";
        let without = plans();
        let control_without = control();
        conn.execute_batch(COPY_STATISTICS)
            .expect("load the copy's statistics");
        let with = plans();
        let control_with = control();
        for control in [&control_without, &control_with] {
            assert!(
                control
                    .iter()
                    .all(|lines| lines.iter().all(|line| !line.contains("<expr>"))),
                "without v164 a cancellation already seeks by operation, so this test \
                 proves nothing about the index: {control:?}"
            );
        }
        assert_eq!(without, with, "a cancellation plan changed with statistics");
        for lines in &with {
            assert_eq!(
                lines,
                &[SEEK],
                "a cancellation no longer seeks by operation"
            );
        }
    }

    #[test]
    fn only_due_requested_audio_defers_competing_automatic_scans() -> rusqlite::Result<()> {
        let db = rusqlite::Connection::open_in_memory()?;
        db.execute_batch(r#"
            CREATE TABLE users(id INTEGER PRIMARY KEY,is_admin INTEGER);
            INSERT INTO users VALUES(42,1);
            CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT);
            INSERT INTO settings VALUES('subtitles.ai.v1','{"version":1,"from_audio":true,"ahead_of_time":true}');
            CREATE TABLE subtitle_translation_finish_demands(operation_id TEXT,requested_by INTEGER);
            INSERT INTO subtitle_translation_finish_demands VALUES('op',42);
            CREATE TABLE subtitle_translation_operations(id TEXT PRIMARY KEY, file_id INTEGER, target_node_id TEXT,
                stopped INTEGER,state TEXT,created_at_ms INTEGER,operation_epoch INTEGER,preparation_job_id TEXT);
            INSERT INTO subtitle_translation_operations VALUES('op',1,'a',0,'working',0,3,'prep');
            CREATE TABLE subtitle_translation_ranges(operation_id TEXT,operation_epoch INTEGER,state TEXT,job_id TEXT,
                PRIMARY KEY(operation_id,operation_epoch,job_id));
            INSERT INTO subtitle_translation_ranges VALUES('op',3,'queued','range');
            CREATE TABLE background_jobs(id TEXT PRIMARY KEY,state TEXT,not_before_ms INTEGER,failed_attempts INTEGER,
                attempt_limit INTEGER,retry_deadline_ms INTEGER,target_node_id TEXT);
            INSERT INTO background_jobs VALUES('range','queued',40000,0,5,0,'a');
            CREATE TABLE source_lease_file_resources(file_id INTEGER,resource_key TEXT);
            INSERT INTO source_lease_file_resources VALUES (1,'root1'),(1,'domain'),(2,'root1'),(3,'root2'),(3,'domain'),(4,'root3');
            CREATE TABLE source_lease_limits(resource_key TEXT,readers INTEGER);
            INSERT INTO source_lease_limits VALUES ('root1',2),('domain',NULL),('root2',2),('root3',2);
        "#)?;
        let blocked = |now, node: &str| -> rusqlite::Result<Vec<i64>> {
            let body = json!({"node":node,"files":[2,3,4],"now":now}).to_string();
            db.prepare(SCAN_CONTENTION)?
                .query_map([body], |row| {
                    let value: String = row.get(0)?;
                    Ok(value.parse::<i64>().expect("file id"))
                })?
                .collect()
        };
        assert!(blocked(39999, "b")?.is_empty());
        assert_eq!(blocked(40000, "b")?, [2]);
        db.execute_batch("UPDATE source_lease_limits SET readers=2 WHERE resource_key='domain'")?;
        assert_eq!(blocked(40000, "b")?, [2, 3]);
        db.execute_batch("UPDATE subtitle_translation_finish_demands SET requested_by=0")?;
        assert!(blocked(40000, "b")?.is_empty());
        db.execute_batch(
            "UPDATE subtitle_translation_finish_demands SET requested_by=42;
            UPDATE subtitle_translation_operations SET operation_epoch=4",
        )?;
        assert!(blocked(40000, "b")?.is_empty());
        db.execute_batch(
            "UPDATE background_jobs SET id='prep';
            UPDATE source_lease_file_resources SET resource_key='source_io' WHERE file_id IN (1,2);
            INSERT INTO source_lease_limits VALUES ('source_io',2)",
        )?;
        assert_eq!(blocked(40000, "a")?, [2]);
        assert!(blocked(40000, "b")?.is_empty());
        db.execute_batch("UPDATE background_jobs SET state='running'")?;
        assert!(blocked(40000, "a")?.is_empty());
        Ok(())
    }
}
