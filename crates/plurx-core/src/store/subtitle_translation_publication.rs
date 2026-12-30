//! Source binding and immutable segment publication share durable job settlement.
use super::background_jobs::{decode, encode, JobPayload, JobToken, QueueSql};
use super::subtitle_translation::{RangeRecipe, SegmentDraft, SourceProofKind};
use crate::error::StoreError;
use serde::{Deserialize, Serialize};
use serde_json::json;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindTranslationSource {
    pub token: JobToken,
    pub source: JobPayload,
    /// The complete content digest, or the revision key of a local proof.
    pub source_sha256: String,
    #[serde(default, skip_serializing_if = "SourceProofKind::is_sha256")]
    pub proof: SourceProofKind,
    /// The complete content digest of a local proof's file, hashed by this
    /// boot. It lets the preparation join the operation's asset that an
    /// earlier boot promoted to that digest; a bare local proof never can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    pub local_identity: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_language: Option<String>,
    /// This boot binds its node-local attestation to the operation's asset,
    /// which already holds a complete digest, before re-proving that digest:
    /// see [`ConfirmTranslationSource`]. `source_sha256` and `proof` name the
    /// asset's own key; `content_sha256` is absent.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unconfirmed: bool,
    pub now_ms: i64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishTranslationSegment {
    pub token: JobToken,
    pub source: JobPayload,
    pub segment: SegmentDraft,
    pub now_ms: i64,
}
/// Record the complete content digest of a provisional asset. The caller
/// holds the attested local identity and has just rechecked the file it hashed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromoteTranslationSource {
    pub asset_id: String,
    pub operation_id: String,
    pub node_id: String,
    pub boot_id: String,
    pub local_identity: String,
    pub revision_key: String,
    pub sha256: String,
    pub now_ms: i64,
}
/// Settle this node and boot's unconfirmed bindings of one digest-holding
/// asset: the background re-proof of the held object `local_identity`
/// finished with `sha256`, or (`None`) the attested object is gone.
///
/// The store compares the digest with the one the asset records. A match
/// confirms the bindings and the cores this boot published under them, after
/// which a complete finish becomes a stored track. A mismatch retires the
/// asset and suspends its operation into a new epoch. A gone object discards
/// only the cores this boot published under the binding, then drops it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfirmTranslationSource {
    pub asset_id: String,
    pub operation_id: String,
    pub node_id: String,
    pub boot_id: String,
    pub local_identity: String,
    /// The asset's key: its revision key, or its digest for a full-digest asset.
    pub revision_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    pub now_ms: i64,
}
/// Retire this node's unpromoted provisional assets that an earlier boot
/// attested, or the one named asset this node attested on any boot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DiscardProvisionalSources {
    pub node_id: String,
    pub boot_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asset_id: Option<String>,
    pub now_ms: i64,
}
// The proof a recipe was bound under; recipes omit the full-digest default.
const RECIPE_PROOF: &str = "COALESCE(json_extract($1,'$.recipe.source_proof'),'sha256')";
// The complete digest an asset `a` records: the key of a full-digest asset,
// the promoted digest of a provisional one (NULL until promotion).
const RECORDED_DIGEST: &str =
    "CASE a.source_proof_kind WHEN 'sha256' THEN a.source_sha256 ELSE a.promoted_sha256 END";
// The durability rule. Each core accepted under an unconfirmed binding names
// the node and boot that published it (`unproved_node`, `unproved_boot`)
// until that boot re-proves the recorded digest. Such a core was produced
// from bytes nobody proved, so no stored track and no Shared-caption read of
// its asset `a` may exist while it does. A boot that is superseded first
// loses exactly its own such cores; a digest mismatch retires the asset. A
// binding that published nothing never blocks: a stale one is inert.
macro_rules! no_unproved_cores {
    () => {
        "NOT EXISTS(SELECT 1 FROM subtitle_translation_segments unproved WHERE unproved.asset_id=a.id AND unproved.unproved_boot IS NOT NULL)"
    };
}
pub(super) use no_unproved_cores;
// Callers revalidate held/named source identity immediately before this
// transaction. SQL then fences authoritative revision, demand and root epoch.
const OWNS: &str = r#"job.id=json_extract($1,'$.token.job_id') AND job.state='running'
 AND job.payload_version=1 AND job.payload_json=json(json_extract($1,'$.source'))
 AND job.owner_node_id=json_extract($1,'$.token.node_id')
 AND job.owner_boot_id=json_extract($1,'$.token.boot_id')
 AND job.claim_id=json_extract($1,'$.token.claim_id')
 AND job.fence=json_extract($1,'$.token.fence') AND job.revision=json_extract($1,'$.token.revision')
 AND job.lease_expires_ms=json_extract($1,'$.token.lease_expires_ms')
 AND job.lease_expires_ms>json_extract($1,'$.now_ms') AND job.revision<9223372036854775807
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||job.owner_node_id)
 AND NOT EXISTS(SELECT 1 FROM background_job_required_resources required WHERE required.job_id=job.id
  AND NOT EXISTS(SELECT 1 FROM background_job_reservations held WHERE held.job_id=job.id
   AND held.fence=job.fence AND held.resource_key=required.resource_key AND held.expires_at_ms>=job.lease_expires_ms))
 AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=job.id AND w.state='pending'
  AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract($1,'$.now_ms')))"#;
const CURRENT: &str = concat!(
    r#"op.id=json_extract($1,'$.recipe.operation_id')
 AND op.operation_epoch=json_extract($1,'$.recipe.operation_epoch') AND op.stopped=0
 AND op.state NOT IN ('stopped','failed')
 AND EXISTS(SELECT 1 FROM settings cfg WHERE cfg.key='subtitles.ai.v1'
 AND CASE WHEN json_valid(cfg.value) THEN json_extract(cfg.value,'$.version')=1 AND json_type(cfg.value,'$.from_audio')='true' ELSE 0 END)
 AND op.target_node_id=json_extract($1,'$.token.node_id')
 AND op.target_node_id=json_extract($1,'$.source.target_node_id')
 AND (json_extract($1,'$.source.kind')='subtitle_translation_prepare'
  OR op.preparation_job_id=json_extract($1,'$.source.producer_preparation_job_id'))
 AND op.file_id=json_extract($1,'$.recipe.source.file_id')
 AND op.source_json=json(json_extract($1,'$.recipe.source'))
 AND op.profile_json=json(json_extract($1,'$.recipe.profile'))
 AND op.audio_index=json_extract($1,'$.recipe.audio_index') AND op.spoken_language=json_extract($1,'$.recipe.spoken_language')
 AND op.duration_ms=json_extract($1,'$.recipe.duration_ms')
 AND EXISTS(SELECT 1 FROM files f WHERE f.id=op.file_id AND f.size=json_extract($1,'$.recipe.source.source_size')
  AND f.mtime=json_extract($1,'$.recipe.source.source_mtime') AND f.probe_json IS NOT NULL)
 AND (EXISTS(SELECT 1 FROM subtitle_translation_finish_demands finish WHERE finish.operation_id=op.id AND "#,
    super::subtitle_translation_read::finish_has_slot!(settlement),
    r#")
 OR EXISTS(SELECT 1 FROM subtitle_translation_demands d JOIN users u ON u.id=d.user_id
  WHERE d.operation_id=op.id AND d.operation_epoch=op.operation_epoch AND d.released=0
  AND d.expires_at_ms>json_extract($1,'$.now_ms') AND (u.is_admin=1 OR EXISTS(SELECT 1 FROM settings ai_who WHERE ai_who.key='subtitles.ai.v1' AND CASE WHEN json_valid(ai_who.value) THEN json_extract(ai_who.value,'$.version')=1 AND json_extract(ai_who.value,'$.who')='everyone' ELSE 0 END))))"#
);
// Unique (asset,core) rows with valid bounds and accepted snapshot revisions
// prove every expected core is readable. A range control row or cached count
// alone does not: neither establishes immutable bytes in the visible manifest.
const READABLE_COMPLETE: &str = r#"EXISTS(SELECT 1 FROM subtitle_translation_assets a
 WHERE a.id=json_extract($1,'$.recipe.asset_id') AND a.operation_id=json_extract($1,'$.recipe.operation_id')
 AND a.file_id=json_extract($1,'$.recipe.source.file_id') AND a.profile_id=json_extract($1,'$.profile_id')
 AND a.retired_at_ms IS NULL AND a.source_json=json(json_extract($1,'$.recipe.source'))
 AND a.source_sha256=json_extract($1,'$.recipe.source_sha256') AND a.profile_json=json(json_extract($1,'$.recipe.profile'))
 AND a.audio_index=json_extract($1,'$.recipe.audio_index') AND a.spoken_language=json_extract($1,'$.recipe.spoken_language')
 AND a.duration_ms=json_extract($1,'$.recipe.duration_ms')
 AND a.core_count=(a.duration_ms+json_extract(a.profile_json,'$.core_ms')-1)/json_extract(a.profile_json,'$.core_ms')
 AND a.core_count=(SELECT count(*) FROM subtitle_translation_segments s WHERE s.asset_id=a.id
  AND s.core_index>=0 AND s.core_index<a.core_count
  AND s.start_ms=s.core_index*json_extract(a.profile_json,'$.core_ms')
  AND s.end_ms=min((s.core_index+1)*json_extract(a.profile_json,'$.core_ms'),a.duration_ms)
  AND s.accepted_revision>0 AND s.accepted_revision<=a.manifest_revision))"#;
fn operation_progress() -> String {
    format!("state=CASE WHEN {READABLE_COMPLETE} THEN 'complete' ELSE 'partial' END,reason=CASE WHEN {READABLE_COMPLETE} THEN NULL ELSE reason END,retryable=CASE WHEN {READABLE_COMPLETE} THEN 0 ELSE retryable END")
}
fn body_size(body: &str) -> Result<(), StoreError> {
    if body.len() > super::subtitle_translation::MAX_TRANSLATION_COMMAND_BYTES {
        return Err(StoreError::Task("translation command too large".into()));
    }
    Ok(())
}
async fn settled<T: QueueSql>(store: &T, body: String) -> Result<bool, StoreError> {
    let rows=store.queue_sql(r#"SELECT json(CASE WHEN EXISTS(SELECT 1 FROM background_jobs j JOIN background_job_attempts a ON a.job_id=j.id AND a.fence=j.fence
 WHERE j.id=json_extract($1,'$.token.job_id') AND j.state='succeeded' AND j.result_ref=json_extract($1,'$.result_ref')
 AND a.claim_id=json_extract($1,'$.token.claim_id') AND a.owner_node_id=json_extract($1,'$.token.node_id')
 AND a.owner_boot_id=json_extract($1,'$.token.boot_id') AND a.fence=json_extract($1,'$.token.fence')) THEN 'true' ELSE 'false' END) AS result_json"#.into(),body,false,true).await?;
    rows.first()
        .map(|r| decode(r))
        .transpose()
        .map(|r| r.unwrap_or(false))
}
fn continuation() -> String {
    let interest = super::subtitle_translation_read::range_interest(
        "json_extract($1,'$.source')",
        "json_extract($1,'$.token.job_id')",
        "json_extract($1,'$.token.fence')",
        "json_extract($1,'$.now_ms')",
    );
    format!("(json_extract($1,'$.source.kind')='subtitle_translation_prepare' OR {interest})")
}
fn success_sql() -> String {
    let continuation = continuation();
    // A local proof settles a preparation for an already promoted asset only
    // with its complete digest, or as an unconfirmed binding; ranges keep
    // publishing under the same key. A preparation settles only once this
    // boot's binding is the one recorded.
    format!(
        r#"UPDATE background_jobs AS job SET state='succeeded',result_ref=json_extract($1,'$.result_ref'),
 owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL,revision=revision+1,updated_at_ms=json_extract($1,'$.now_ms')
 WHERE {OWNS} AND {continuation} AND EXISTS(SELECT 1 FROM subtitle_translation_operations op WHERE {CURRENT} AND op.asset_id=json_extract($1,'$.recipe.asset_id'))
 AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE a.id=json_extract($1,'$.recipe.asset_id') AND a.operation_id=json_extract($1,'$.recipe.operation_id') AND a.retired_at_ms IS NULL
  AND a.source_sha256=json_extract($1,'$.recipe.source_sha256') AND a.source_proof_kind={RECIPE_PROOF}
  AND (job.kind='subtitle_translation_range' OR json_extract($1,'$.unconfirmed') OR a.promoted_sha256 IS NULL OR a.promoted_sha256=json_extract($1,'$.content_sha256')))
 AND (job.kind='subtitle_translation_range' OR EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b
  WHERE b.operation_id=json_extract($1,'$.recipe.operation_id') AND b.operation_epoch=json_extract($1,'$.recipe.operation_epoch')
  AND b.node_id=json_extract($1,'$.token.node_id') AND b.boot_id=json_extract($1,'$.token.boot_id')
  AND b.local_identity=json_extract($1,'$.local_identity') AND b.source_sha256=json_extract($1,'$.recipe.source_sha256')
  AND b.source_proof_kind={RECIPE_PROOF}))
 AND (job.kind='subtitle_translation_prepare' OR EXISTS(SELECT 1 FROM subtitle_translation_segments s
  WHERE s.asset_id=json_extract($1,'$.recipe.asset_id') AND s.core_index=json_extract($1,'$.recipe.core_index')
  ))
"#
    )
}
const SETTLE_WAITERS: &str = r#"UPDATE background_job_waiters SET state='succeeded',result_ref=json_extract($1,'$.result_ref'),updated_at_ms=json_extract($1,'$.now_ms')
 WHERE job_id=json_extract($1,'$.token.job_id') AND state='pending'
 AND EXISTS(SELECT 1 FROM background_jobs j WHERE j.id=background_job_waiters.job_id AND j.state='succeeded'
 AND j.result_ref=json_extract($1,'$.result_ref') AND j.fence=json_extract($1,'$.token.fence'))"#;

pub(super) async fn bind<T: QueueSql>(
    store: &T,
    input: BindTranslationSource,
) -> Result<bool, StoreError> {
    input.token.validate()?;
    input.source.validate()?;
    let JobPayload::SubtitleTranslationPrepare {
        file_id,
        source_size,
        source_mtime,
        operation_id,
        operation_epoch,
        profile,
        audio_index,
        spoken_language,
        duration_ms,
        ..
    } = &input.source
    else {
        return Err(StoreError::Task("not a translation preparation".into()));
    };
    if !super::subtitle_translation::valid_digest(&input.source_sha256)
        || input.content_sha256.as_deref().is_some_and(|content| {
            input.proof != SourceProofKind::Local
                || !super::subtitle_translation::valid_digest(content)
        })
        || (input.unconfirmed && input.content_sha256.is_some())
        || input.local_identity.is_empty()
        || input.local_identity.len() > 256
        || input.now_ms < 0
    {
        return Err(StoreError::Task("invalid translation source proof".into()));
    }
    let (resolved_language, resolved_profile) =
        match (spoken_language.as_str(), input.resolved_language) {
            ("auto", Some(language))
                if super::background_jobs_transcription::whisper_language(&language) =>
            {
                let mut resolved = profile.clone();
                if language == "en" {
                    resolved.task = super::subtitle_translation::SpeechTask::Transcribe;
                }
                (language, resolved)
            }
            ("auto", _) | (_, Some(_)) => {
                return Err(StoreError::Task(
                    "invalid automatic subtitle language proof".into(),
                ))
            }
            (_, None) => (spoken_language.clone(), profile.clone()),
        };
    let mut recipe = RangeRecipe {
        asset_id: String::new(),
        operation_id: operation_id.clone(),
        operation_epoch: *operation_epoch,
        source: super::subtitle_translation::SourceRevision {
            file_id: *file_id,
            source_size: *source_size,
            source_mtime: *source_mtime,
        },
        source_sha256: input.source_sha256.clone(),
        source_proof: input.proof,
        profile: resolved_profile,
        audio_index: *audio_index,
        spoken_language: resolved_language,
        duration_ms: *duration_ms,
        core_index: 0,
    };
    recipe.asset_id = recipe.expected_asset_id()?;
    recipe.validate()?;
    let body = encode(
        &json!({"token":input.token,"source":input.source,"recipe":recipe,"local_identity":input.local_identity,"content_sha256":input.content_sha256,"unconfirmed":input.unconfirmed,"profile_id":recipe.profile.id()?,"core_count":recipe.core_count(),"result_ref":recipe.asset_id,"now_ms":input.now_ms}),
    )?;
    body_size(&body)?;
    let progress = operation_progress();
    let before = CURRENT
        .replace(
            "op.profile_json=json(json_extract($1,'$.recipe.profile'))",
            "op.profile_json=json(json_extract($1,'$.source.profile'))",
        )
        .replace(
            "op.spoken_language=json_extract($1,'$.recipe.spoken_language')",
            "op.spoken_language=json_extract($1,'$.source.spoken_language')",
        );
    let owner = format!("{before} AND op.preparation_job_id=json_extract($1,'$.token.job_id') AND op.view_revision<9223372036854775807 AND op.operation_epoch<9223372036854775806 AND EXISTS(SELECT 1 FROM background_jobs job WHERE {OWNS})");
    // A provisional proof holds only on the node and boot that attested it.
    // This fenced preparation retires the operation's other unpromoted
    // provisional asset and that asset's bindings, then suspends the
    // operation into a new epoch, as for any retired asset: range rows are
    // keyed by epoch, so none of the dead asset's can reach a new one. The
    // preparation does not bind; the next request re-proves the source. A
    // promoted or full-digest asset is never replaced this way.
    let stale = r#"a.id=op.asset_id AND a.operation_id=op.id AND a.id!=json_extract($1,'$.recipe.asset_id')
 AND a.source_proof_kind='local' AND a.promoted_sha256 IS NULL
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_source_bindings held WHERE held.operation_id=op.id
  AND held.operation_epoch=op.operation_epoch AND held.node_id=json_extract($1,'$.token.node_id')
  AND held.boot_id=json_extract($1,'$.token.boot_id') AND held.source_proof_kind='local' AND held.source_sha256=a.source_sha256)"#;
    let mismatched = format!("NOT EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE b.operation_id=op.id AND b.operation_epoch=op.operation_epoch AND (b.source_sha256!=json_extract($1,'$.recipe.source_sha256') OR b.source_proof_kind!={RECIPE_PROOF}))");
    // A local proof binds into an asset that already holds a complete digest
    // only with that same digest, hashed by this boot, or unconfirmed: this
    // boot's attestation under the asset's own key, which the background
    // re-proof later confirms or retires. An unconfirmed binding never joins
    // an asset without a complete digest, and never creates or revives one.
    let proved = format!("a.source_proof_kind={RECIPE_PROOF} AND CASE WHEN json_extract($1,'$.unconfirmed') THEN {RECORDED_DIGEST} IS NOT NULL ELSE (a.promoted_sha256 IS NULL OR a.promoted_sha256=json_extract($1,'$.content_sha256')) END");
    // Cores this node published under an unconfirmed binding of the epoch are
    // proved only by the boot and held object that produced them. Another
    // boot or object cannot take that binding over until those cores are
    // confirmed or discarded (a superseded boot's below, in this transaction).
    let keeps_unproved = r#"NOT EXISTS(SELECT 1 FROM subtitle_translation_source_bindings unproved
 WHERE unproved.operation_id=json_extract($1,'$.recipe.operation_id') AND unproved.operation_epoch=json_extract($1,'$.recipe.operation_epoch')
 AND unproved.node_id=json_extract($1,'$.token.node_id') AND unproved.unconfirmed='published'
 AND (unproved.boot_id!=json_extract($1,'$.token.boot_id') OR unproved.local_identity!=json_extract($1,'$.local_identity')
  OR unproved.source_sha256!=json_extract($1,'$.recipe.source_sha256')))"#;
    let fenced=format!("EXISTS(SELECT 1 FROM background_jobs job WHERE {OWNS}) AND EXISTS(SELECT 1 FROM subtitle_translation_operations op WHERE {before} AND op.preparation_job_id=json_extract($1,'$.token.job_id') AND op.view_revision<9223372036854775807 AND (op.asset_id IS NULL OR op.asset_id=json_extract($1,'$.recipe.asset_id')) AND {mismatched})");
    let guard = format!("{fenced} AND {keeps_unproved}");
    // A preparation that binds the asset first discards the cores of a boot
    // that can no longer confirm them: this node's earlier boots (this boot
    // supersedes them) and removed nodes. Another node's boot may still be
    // live and confirm, so its cores stay until it does, its own next boot
    // sweeps them, or the node is removed.
    let superseded = discard_unproved(&format!(
        r#"s.asset_id=json_extract($1,'$.recipe.asset_id')
 AND ((s.unproved_node=json_extract($1,'$.token.node_id') AND s.unproved_boot!=json_extract($1,'$.token.boot_id'))
  OR EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||s.unproved_node)) AND {fenced}"#
    ));
    let mut statements = Vec::new();
    statements.extend(superseded.into_iter().map(|sql| (sql, body.clone())));
    statements.extend(vec![
 (format!(r#"UPDATE subtitle_translation_assets AS a SET retired_at_ms=json_extract($1,'$.now_ms'),manifest_revision=manifest_revision+1
 WHERE a.retired_at_ms IS NULL AND a.manifest_revision<9223372036854775807 AND EXISTS(SELECT 1 FROM subtitle_translation_operations op WHERE {owner} AND {stale})"#),body.clone()),
 (format!(r#"DELETE FROM subtitle_translation_source_bindings WHERE source_proof_kind='local' AND EXISTS(SELECT 1 FROM subtitle_translation_operations op JOIN subtitle_translation_assets a ON {stale}
 WHERE {owner} AND subtitle_translation_source_bindings.operation_id=op.id AND subtitle_translation_source_bindings.source_sha256=a.source_sha256)"#),body.clone()),
 (format!(r#"UPDATE subtitle_translation_operations AS op SET asset_id=NULL,state='suspended',operation_epoch=operation_epoch+1,view_revision=view_revision+1,updated_at_ms=json_extract($1,'$.now_ms')
 WHERE {owner} AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE {stale})"#),body.clone()),
 (format!(r#"INSERT INTO subtitle_translation_assets(id,operation_id,file_id,source_json,source_sha256,source_proof_kind,profile_json,profile_id,audio_index,spoken_language,duration_ms,core_count,created_at_ms,last_read_at_ms)
 SELECT json_extract($1,'$.recipe.asset_id'),json_extract($1,'$.recipe.operation_id'),json_extract($1,'$.recipe.source.file_id'),json(json_extract($1,'$.recipe.source')),json_extract($1,'$.recipe.source_sha256'),{RECIPE_PROOF},json(json_extract($1,'$.recipe.profile')),json_extract($1,'$.profile_id'),json_extract($1,'$.recipe.audio_index'),json_extract($1,'$.recipe.spoken_language'),json_extract($1,'$.recipe.duration_ms'),json_extract($1,'$.core_count'),json_extract($1,'$.now_ms'),json_extract($1,'$.now_ms') WHERE {guard} AND NOT json_extract($1,'$.unconfirmed') AND (SELECT count(*) FROM subtitle_translation_assets working
 JOIN subtitle_translation_operations operation ON operation.id=working.operation_id
 WHERE working.retired_at_ms IS NULL AND operation.state!='complete'
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_stored_tracks stored WHERE stored.asset_id=working.id))<128 ON CONFLICT(id) DO UPDATE SET retired_at_ms=NULL,last_read_at_ms=excluded.last_read_at_ms WHERE subtitle_translation_assets.retired_at_ms IS NOT NULL AND subtitle_translation_assets.operation_id=excluded.operation_id AND subtitle_translation_assets.source_json=excluded.source_json AND subtitle_translation_assets.source_sha256=excluded.source_sha256 AND subtitle_translation_assets.source_proof_kind=excluded.source_proof_kind AND (subtitle_translation_assets.promoted_sha256 IS NULL OR subtitle_translation_assets.promoted_sha256=json_extract($1,'$.content_sha256')) AND subtitle_translation_assets.profile_json=excluded.profile_json"#),body.clone()),
 (format!(r#"INSERT INTO subtitle_translation_source_bindings(operation_id,operation_epoch,node_id,boot_id,local_identity,source_sha256,source_proof_kind,verified_at_ms,unconfirmed)
 SELECT json_extract($1,'$.recipe.operation_id'),json_extract($1,'$.recipe.operation_epoch'),json_extract($1,'$.token.node_id'),json_extract($1,'$.token.boot_id'),json_extract($1,'$.local_identity'),json_extract($1,'$.recipe.source_sha256'),{RECIPE_PROOF},json_extract($1,'$.now_ms'),CASE WHEN json_extract($1,'$.unconfirmed') THEN 'bound' END WHERE {guard} AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE a.id=json_extract($1,'$.recipe.asset_id') AND a.operation_id=json_extract($1,'$.recipe.operation_id') AND a.retired_at_ms IS NULL AND a.source_sha256=json_extract($1,'$.recipe.source_sha256') AND {proved})
 ON CONFLICT(operation_id,operation_epoch,node_id) DO UPDATE SET boot_id=excluded.boot_id,local_identity=excluded.local_identity,source_sha256=excluded.source_sha256,source_proof_kind=excluded.source_proof_kind,verified_at_ms=excluded.verified_at_ms,
 unconfirmed=CASE WHEN excluded.unconfirmed IS NULL THEN NULL WHEN subtitle_translation_source_bindings.unconfirmed='published' THEN 'published'
  WHEN subtitle_translation_source_bindings.unconfirmed IS NULL AND subtitle_translation_source_bindings.boot_id=excluded.boot_id
   AND subtitle_translation_source_bindings.local_identity=excluded.local_identity AND subtitle_translation_source_bindings.source_sha256=excluded.source_sha256
   AND subtitle_translation_source_bindings.source_proof_kind=excluded.source_proof_kind THEN NULL
  ELSE excluded.unconfirmed END"#),body.clone()),
 ]);
    // A confirmed bind is this boot's own complete proof of the held object:
    // it proves every core this boot published from that object unconfirmed,
    // exactly as the background re-proof would.
    let reproved = format!(
        r#"s.asset_id=json_extract($1,'$.recipe.asset_id') AND s.unproved_node=json_extract($1,'$.token.node_id')
 AND s.unproved_boot=json_extract($1,'$.token.boot_id') AND NOT json_extract($1,'$.unconfirmed') AND {guard}
 AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings mine WHERE mine.operation_id=json_extract($1,'$.recipe.operation_id')
  AND mine.operation_epoch=json_extract($1,'$.recipe.operation_epoch') AND mine.node_id=json_extract($1,'$.token.node_id')
  AND mine.boot_id=json_extract($1,'$.token.boot_id') AND mine.local_identity=json_extract($1,'$.local_identity')
  AND mine.source_sha256=json_extract($1,'$.recipe.source_sha256') AND mine.verified_at_ms=json_extract($1,'$.now_ms') AND mine.unconfirmed IS NULL)
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_source_bindings other WHERE other.operation_id=json_extract($1,'$.recipe.operation_id')
  AND other.node_id=json_extract($1,'$.token.node_id') AND other.boot_id=json_extract($1,'$.token.boot_id') AND other.unconfirmed IS NOT NULL
  AND (other.local_identity!=json_extract($1,'$.local_identity') OR other.source_sha256!=json_extract($1,'$.recipe.source_sha256')))"#
    );
    statements.extend(
        prove_cores(&reproved)
            .into_iter()
            .map(|sql| (sql, body.clone())),
    );
    statements.extend(vec![
 // A binding never reads as confirmed while cores it published stay unproved.
 (r#"UPDATE subtitle_translation_source_bindings SET unconfirmed='published'
 WHERE operation_id=json_extract($1,'$.recipe.operation_id') AND operation_epoch=json_extract($1,'$.recipe.operation_epoch')
 AND node_id=json_extract($1,'$.token.node_id') AND boot_id=json_extract($1,'$.token.boot_id') AND unconfirmed IS NULL
 AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=json_extract($1,'$.recipe.asset_id')
  AND s.unproved_node=json_extract($1,'$.token.node_id') AND s.unproved_boot=json_extract($1,'$.token.boot_id'))"#.into(),body.clone()),
 (format!(r#"UPDATE subtitle_translation_operations AS op SET asset_id=json_extract($1,'$.recipe.asset_id'),
 profile_json=json(json_extract($1,'$.recipe.profile')),spoken_language=json_extract($1,'$.recipe.spoken_language'),
 {progress},view_revision=view_revision+1,updated_at_ms=json_extract($1,'$.now_ms')
 WHERE {before} AND op.view_revision<9223372036854775807 AND (op.asset_id IS NULL OR op.asset_id=json_extract($1,'$.recipe.asset_id')) AND {mismatched} AND {keeps_unproved} AND op.preparation_job_id=json_extract($1,'$.token.job_id') AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE a.id=json_extract($1,'$.recipe.asset_id') AND a.operation_id=json_extract($1,'$.recipe.operation_id') AND a.retired_at_ms IS NULL AND {proved}) AND EXISTS(SELECT 1 FROM background_jobs job WHERE {OWNS})"#),body.clone()),
 (success_sql(),body.clone()),(SETTLE_WAITERS.into(),body.clone()),
 (super::subtitle_translation_tracks::store_inline(),body.clone()),
 (super::subtitle_translation_tracks::store_asset_reference(),body.clone())]);
    store.queue_transaction(statements).await?;
    settled(store, body).await
}

pub(super) async fn publish<T: QueueSql>(
    store: &T,
    input: PublishTranslationSegment,
) -> Result<bool, StoreError> {
    input.token.validate()?;
    input.source.validate()?;
    let JobPayload::SubtitleTranslationRange { recipe, .. } = &input.source else {
        return Err(StoreError::Task("not a translation range".into()));
    };
    input.segment.validate(recipe)?;
    if input.segment.provenance.worker_fence != input.token.fence || input.now_ms < 0 {
        return Err(StoreError::Task(
            "translation execution fence mismatch".into(),
        ));
    }
    let bytes = input.segment.canonical_body()?;
    let segment_body = String::from_utf8(bytes.clone())
        .map_err(|_| StoreError::Task("translation UTF-8".into()))?;
    use sha2::{Digest, Sha256};
    let body = encode(
        &json!({"token":input.token,"source":input.source,"recipe":recipe,"segment_body":segment_body,"profile_id":recipe.profile.id()?,"publication_id":uuid::Uuid::new_v4().to_string(),"segment_id":input.segment.segment_id(),"segment_digest":hex::encode(Sha256::digest(bytes)),"result_ref":input.segment.segment_id(),"now_ms":input.now_ms}),
    )?;
    body_size(&body)?;
    let progress = operation_progress();
    let continuation = continuation();
    let guard = format!(
        r#"{continuation} AND EXISTS(SELECT 1 FROM background_jobs job WHERE {OWNS}) AND EXISTS(SELECT 1 FROM subtitle_translation_operations op WHERE {CURRENT}
 AND op.view_revision<9223372036854775807 AND op.asset_id=json_extract($1,'$.recipe.asset_id') AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b
 WHERE b.operation_id=op.id AND b.operation_epoch=op.operation_epoch AND b.node_id=json_extract($1,'$.token.node_id')
 AND b.boot_id=json_extract($1,'$.token.boot_id') AND b.source_sha256=json_extract($1,'$.recipe.source_sha256')
 AND b.source_proof_kind={RECIPE_PROOF})
)"#
    );
    store.queue_transaction(vec![
 (format!(r#"INSERT INTO subtitle_translation_segments(asset_id,core_index,segment_id,publication_id,digest,body,start_ms,end_ms,accepted_revision,created_at_ms)
 SELECT a.id,json_extract($1,'$.recipe.core_index'),json_extract($1,'$.segment_id'),json_extract($1,'$.publication_id'),json_extract($1,'$.segment_digest'),json_extract($1,'$.segment_body'),json_extract(json_extract($1,'$.segment_body'),'$.start_ms'),json_extract(json_extract($1,'$.segment_body'),'$.end_ms'),a.manifest_revision+1,json_extract($1,'$.now_ms')
 FROM subtitle_translation_assets a WHERE a.id=json_extract($1,'$.recipe.asset_id') AND a.operation_id=json_extract($1,'$.recipe.operation_id') AND a.retired_at_ms IS NULL AND a.manifest_revision<9223372036854775807
 AND (SELECT COALESCE(sum(accepted_bytes),0) FROM subtitle_translation_assets working
 WHERE NOT EXISTS(SELECT 1 FROM subtitle_translation_stored_tracks stored WHERE stored.asset_id=working.id))+length(CAST(json_extract($1,'$.segment_body') AS BLOB))<=134217728 AND a.accepted_bytes+length(CAST(json_extract($1,'$.segment_body') AS BLOB))<=16777216 AND {guard}
 ON CONFLICT(asset_id,core_index) DO NOTHING"#),body.clone()),
 (r#"UPDATE subtitle_translation_assets SET manifest_revision=manifest_revision+1,
 accepted_bytes=accepted_bytes+length(CAST(json_extract($1,'$.segment_body') AS BLOB))
 WHERE id=json_extract($1,'$.recipe.asset_id') AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=subtitle_translation_assets.id
 AND s.core_index=json_extract($1,'$.recipe.core_index') AND s.publication_id=json_extract($1,'$.publication_id') AND s.accepted_revision=subtitle_translation_assets.manifest_revision+1)"#.into(),body.clone()),
 // A core published under this boot's unconfirmed binding is unproved
 // until the re-proof: it names its publisher and keeps the asset out of
 // every durable product.
 (r#"UPDATE subtitle_translation_segments SET unproved_node=json_extract($1,'$.token.node_id'),unproved_boot=json_extract($1,'$.token.boot_id')
 WHERE asset_id=json_extract($1,'$.recipe.asset_id') AND core_index=json_extract($1,'$.recipe.core_index') AND publication_id=json_extract($1,'$.publication_id')
 AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE b.operation_id=json_extract($1,'$.recipe.operation_id')
  AND b.operation_epoch=json_extract($1,'$.recipe.operation_epoch') AND b.node_id=json_extract($1,'$.token.node_id')
  AND b.boot_id=json_extract($1,'$.token.boot_id') AND b.unconfirmed IS NOT NULL)"#.into(),body.clone()),
 (r#"UPDATE subtitle_translation_source_bindings SET unconfirmed='published'
 WHERE operation_id=json_extract($1,'$.recipe.operation_id') AND operation_epoch=json_extract($1,'$.recipe.operation_epoch')
 AND node_id=json_extract($1,'$.token.node_id') AND boot_id=json_extract($1,'$.token.boot_id') AND unconfirmed='bound'
 AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=json_extract($1,'$.recipe.asset_id')
 AND s.core_index=json_extract($1,'$.recipe.core_index') AND s.publication_id=json_extract($1,'$.publication_id'))"#.into(),body.clone()),
 (format!(r#"UPDATE subtitle_translation_operations AS op SET view_revision=view_revision+1,{progress},updated_at_ms=json_extract($1,'$.now_ms')
 WHERE {CURRENT} AND {continuation} AND EXISTS(SELECT 1 FROM background_jobs job WHERE {OWNS}) AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=op.asset_id AND s.core_index=json_extract($1,'$.recipe.core_index') AND s.publication_id=json_extract($1,'$.publication_id'))"#),body.clone()),
 (success_sql(),body.clone()),(SETTLE_WAITERS.into(),body.clone()),
 (super::subtitle_translation_tracks::store_inline(),body.clone()),
 (super::subtitle_translation_tracks::store_asset_reference(),body.clone())]).await?;
    settled(store, body).await
}

// Both sides of a promotion: the provisional asset `a` and its operation `op`.
// The attesting node and boot still hold the operation's current binding, the
// catalogue still names the attested revision, and nothing has failed it.
const PROMOTABLE: &str = r#"a.id=json_extract($1,'$.asset_id') AND a.operation_id=json_extract($1,'$.operation_id')
 AND a.source_proof_kind='local' AND a.promoted_sha256 IS NULL AND a.retired_at_ms IS NULL
 AND a.source_sha256=json_extract($1,'$.revision_key')
 AND op.id=a.operation_id AND op.asset_id=a.id AND op.state!='failed'
 AND EXISTS(SELECT 1 FROM files f WHERE f.id=a.file_id AND f.size=json_extract(a.source_json,'$.source_size')
  AND f.mtime=json_extract(a.source_json,'$.source_mtime') AND f.probe_json IS NOT NULL)
 AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE b.operation_id=op.id
  AND b.operation_epoch=op.operation_epoch AND b.node_id=json_extract($1,'$.node_id')
  AND b.boot_id=json_extract($1,'$.boot_id') AND b.local_identity=json_extract($1,'$.local_identity')
  AND b.source_proof_kind='local' AND b.source_sha256=a.source_sha256)
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||json_extract($1,'$.node_id'))"#;

fn node_label(value: &str) -> bool {
    !value.is_empty() && value.len() <= 128
}

/// Record the complete digest beside a provisional asset's revision key. The
/// asset keeps its identity, so readers and accepted cores never re-key. A
/// complete finish then becomes an ordinary stored subtitle track.
pub(super) async fn promote<T: QueueSql>(
    store: &T,
    input: PromoteTranslationSource,
) -> Result<bool, StoreError> {
    use super::subtitle_translation::valid_digest;
    if !valid_digest(&input.asset_id)
        || !valid_digest(&input.revision_key)
        || !valid_digest(&input.sha256)
        || uuid::Uuid::parse_str(&input.operation_id).is_err()
        || !node_label(&input.node_id)
        || !node_label(&input.boot_id)
        || input.local_identity.is_empty()
        || input.local_identity.len() > 256
        || input.now_ms < 0
    {
        return Err(StoreError::Task(
            "invalid translation source promotion".into(),
        ));
    }
    let body = encode(&json!({
        "kind": "promotion",
        "asset_id": input.asset_id,
        "operation_id": input.operation_id,
        "node_id": input.node_id,
        "boot_id": input.boot_id,
        "local_identity": input.local_identity,
        "revision_key": input.revision_key,
        "sha256": input.sha256,
        "recipe": {"asset_id": input.asset_id},
        "now_ms": input.now_ms,
    }))?;
    // The asset promotes only while its operation can still announce it. A
    // repeated promotion re-announces it, which readers treat as a refresh.
    store.queue_transaction(vec![
        (format!("UPDATE subtitle_translation_assets AS a SET promoted_sha256=json_extract($1,'$.sha256')
 WHERE EXISTS(SELECT 1 FROM subtitle_translation_operations op WHERE op.view_revision<9223372036854775807 AND {PROMOTABLE})"), body.clone()),
        (r#"UPDATE subtitle_translation_operations AS op SET view_revision=view_revision+1,updated_at_ms=json_extract($1,'$.now_ms')
 WHERE op.id=json_extract($1,'$.operation_id') AND op.asset_id=json_extract($1,'$.asset_id') AND op.view_revision<9223372036854775807
 AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE a.id=op.asset_id AND a.operation_id=op.id AND a.retired_at_ms IS NULL
  AND a.source_proof_kind='local' AND a.source_sha256=json_extract($1,'$.revision_key') AND a.promoted_sha256=json_extract($1,'$.sha256'))"#.into(), body.clone()),
        (super::subtitle_translation_tracks::store_inline(), body.clone()),
        (super::subtitle_translation_tracks::store_asset_reference(), body.clone()),
    ]).await?;
    let rows = store
        .queue_sql(
            r#"SELECT json(CASE WHEN EXISTS(SELECT 1 FROM subtitle_translation_assets a
 WHERE a.id=json_extract($1,'$.asset_id') AND a.operation_id=json_extract($1,'$.operation_id')
 AND a.source_proof_kind='local' AND a.source_sha256=json_extract($1,'$.revision_key')
 AND a.promoted_sha256=json_extract($1,'$.sha256')) THEN 'true' ELSE 'false' END) AS result_json"#
                .into(),
            body,
            false,
            true,
        )
        .await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(|promoted| promoted.unwrap_or(false))
}

/// Retire every live digest-holding asset `a` that `scope` selects because
/// its recorded digest is not this node's source, and suspend its operation into a new
/// epoch so that no range row of the asset reaches its successor. The cores
/// go with the asset and the 'published' marks clear in the same
/// transaction, so a later bind of the same key cannot revive them: a
/// revived asset starts empty, exactly as one maintenance retired.
///
/// `scope` closes over the asset alias `a` and must not test `retired_at_ms`.
fn retire_unproved(scope: &str) -> Vec<String> {
    let scope = format!("{RECORDED_DIGEST} IS NOT NULL AND {scope}");
    let retired = format!(
        "SELECT a.id FROM subtitle_translation_assets a WHERE a.retired_at_ms=json_extract($1,'$.now_ms') AND {scope}"
    );
    vec![
        format!(
            r#"UPDATE subtitle_translation_assets AS a SET retired_at_ms=json_extract($1,'$.now_ms'),manifest_revision=manifest_revision+1
 WHERE a.retired_at_ms IS NULL AND a.manifest_revision<9223372036854775807 AND {scope}"#
        ),
        format!(
            r#"UPDATE subtitle_translation_operations
 SET asset_id=NULL,state=CASE WHEN stopped=1 THEN 'stopped' WHEN state='failed' THEN 'failed' ELSE 'suspended' END,
 operation_epoch=operation_epoch+1,view_revision=view_revision+1,updated_at_ms=max(updated_at_ms,json_extract($1,'$.now_ms'))
 WHERE view_revision<9223372036854775807 AND operation_epoch<9223372036854775806 AND asset_id IN({retired} AND a.operation_id=subtitle_translation_operations.id)"#
        ),
        format!("DELETE FROM subtitle_translation_segments WHERE asset_id IN({retired})"),
        format!("UPDATE subtitle_translation_assets SET accepted_bytes=0 WHERE id IN({retired})"),
        format!(
            r#"UPDATE subtitle_translation_source_bindings SET unconfirmed=NULL WHERE unconfirmed='published'
 AND EXISTS({retired} AND a.operation_id=subtitle_translation_source_bindings.operation_id AND a.source_sha256=subtitle_translation_source_bindings.source_sha256)"#
        ),
    ]
}

/// Prove the unproved cores `scope` selects (closing over the segment alias
/// `s`): their marks clear and their asset's manifest revision moves, so a
/// Shared reader, which never sees an unproved core, re-leases to see them.
fn prove_cores(scope: &str) -> Vec<String> {
    let proved = format!("s.unproved_boot IS NOT NULL AND {scope}");
    vec![
        format!(
            r#"UPDATE subtitle_translation_assets AS a SET manifest_revision=manifest_revision+1
 WHERE a.manifest_revision<9223372036854775807 AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=a.id AND {proved})"#
        ),
        format!("UPDATE subtitle_translation_segments AS s SET unproved_node=NULL,unproved_boot=NULL WHERE {proved}"),
    ]
}

/// Discard exactly the unproved cores `scope` selects: those a superseded or
/// gone unconfirmed binding published. The asset, its key, its recorded
/// digest and every proved core stay. For each affected asset, in one
/// transaction:
///
/// - the current epoch's succeeded range rows of those cores become
///   'cancelled' (a new range revision), so a viewer or the finish requeues
///   exactly them and no core is both kept and re-cut;
/// - accepted bytes drop by their stored size and the manifest revision moves,
///   so readers see the change;
/// - viewer read leases that could see them end, and the reader re-leases the
///   new manifest (a Shared-caption lease never sees an unproved core);
/// - a complete operation becomes partial again;
/// - a 'published' binding left without unproved cores becomes 'bound'.
///
/// `scope` closes over the segment alias `s`.
fn discard_unproved(scope: &str) -> Vec<String> {
    let doomed = format!("s.unproved_boot IS NOT NULL AND {scope}");
    vec![
        format!(
            r#"UPDATE subtitle_translation_ranges AS r SET state='cancelled',range_revision=range_revision+1,reason=NULL,retryable=0,
 updated_at_ms=max(updated_at_ms,json_extract($1,'$.now_ms'))
 WHERE r.state='succeeded' AND r.range_revision<9223372036854775807 AND EXISTS(SELECT 1 FROM subtitle_translation_operations op
  JOIN subtitle_translation_segments s ON s.asset_id=op.asset_id AND s.core_index=r.core_index
  WHERE op.id=r.operation_id AND op.operation_epoch=r.operation_epoch AND {doomed})"#
        ),
        format!(
            r#"DELETE FROM subtitle_translation_read_leases WHERE EXISTS(SELECT 1 FROM subtitle_translation_segments s
 WHERE s.asset_id=subtitle_translation_read_leases.asset_id AND s.accepted_revision<=subtitle_translation_read_leases.manifest_revision AND {doomed})"#
        ),
        format!(
            r#"UPDATE subtitle_translation_operations AS op SET state=CASE WHEN state='complete' THEN 'partial' ELSE state END,
 view_revision=view_revision+1,updated_at_ms=max(updated_at_ms,json_extract($1,'$.now_ms'))
 WHERE op.view_revision<9223372036854775807 AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=op.asset_id AND {doomed})"#
        ),
        format!(
            r#"UPDATE subtitle_translation_assets AS a SET manifest_revision=manifest_revision+1,
 accepted_bytes=max(0,accepted_bytes-(SELECT coalesce(sum(length(CAST(s.body AS BLOB))),0) FROM subtitle_translation_segments s WHERE s.asset_id=a.id AND {doomed}))
 WHERE a.manifest_revision<9223372036854775807 AND EXISTS(SELECT 1 FROM subtitle_translation_segments s WHERE s.asset_id=a.id AND {doomed})"#
        ),
        format!("DELETE FROM subtitle_translation_segments AS s WHERE {doomed}"),
        r#"UPDATE subtitle_translation_source_bindings AS b SET unconfirmed='bound' WHERE b.unconfirmed='published'
 AND json_extract($1,'$.now_ms')>=0 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_segments s JOIN subtitle_translation_assets a ON a.id=s.asset_id
  WHERE s.unproved_node=b.node_id AND s.unproved_boot=b.boot_id AND a.operation_id=b.operation_id AND a.source_sha256=b.source_sha256)"#
            .to_owned(),
    ]
}

// This node and boot's unconfirmed bindings of the named asset's key, for the
// held object the re-proof hashed. `$alias` names the binding row.
fn confirmable(alias: &str) -> String {
    format!(
        r#"{alias}.operation_id=json_extract($1,'$.operation_id') AND {alias}.node_id=json_extract($1,'$.node_id')
 AND {alias}.boot_id=json_extract($1,'$.boot_id') AND {alias}.local_identity=json_extract($1,'$.local_identity')
 AND {alias}.source_sha256=json_extract($1,'$.revision_key') AND {alias}.unconfirmed IS NOT NULL"#
    )
}
// The named asset under its key, still recording a complete digest.
const CONFIRMED_ASSET: &str = r#"a.id=json_extract($1,'$.asset_id') AND a.operation_id=json_extract($1,'$.operation_id')
 AND a.source_sha256=json_extract($1,'$.revision_key')"#;
const OWNER_PRESENT: &str = "NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||json_extract($1,'$.node_id'))";

/// Settle this node and boot's unconfirmed bindings of one digest-holding
/// asset from the background re-proof. Returns whether none remains for
/// that held object on the live asset: confirmed, released or retired.
pub(super) async fn confirm<T: QueueSql>(
    store: &T,
    input: ConfirmTranslationSource,
) -> Result<bool, StoreError> {
    use super::subtitle_translation::valid_digest;
    if !valid_digest(&input.asset_id)
        || !valid_digest(&input.revision_key)
        || input
            .sha256
            .as_deref()
            .is_some_and(|sha256| !valid_digest(sha256))
        || uuid::Uuid::parse_str(&input.operation_id).is_err()
        || !node_label(&input.node_id)
        || !node_label(&input.boot_id)
        || input.local_identity.is_empty()
        || input.local_identity.len() > 256
        || input.now_ms < 0
    {
        return Err(StoreError::Task(
            "invalid translation source confirmation".into(),
        ));
    }
    let body = encode(&json!({
        "kind": "confirmation",
        "asset_id": input.asset_id,
        "operation_id": input.operation_id,
        "node_id": input.node_id,
        "boot_id": input.boot_id,
        "local_identity": input.local_identity,
        "revision_key": input.revision_key,
        "sha256": input.sha256,
        "recipe": {"asset_id": input.asset_id},
        "now_ms": input.now_ms,
    }))?;
    let bound = confirmable("b");
    // The digest matches and the catalogue still names the asset's revision.
    let matched = format!(
        r#"{OWNER_PRESENT} AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE {CONFIRMED_ASSET}
  AND a.retired_at_ms IS NULL AND {RECORDED_DIGEST}=json_extract($1,'$.sha256')
  AND EXISTS(SELECT 1 FROM files f WHERE f.id=a.file_id AND f.size=json_extract(a.source_json,'$.source_size')
   AND f.mtime=json_extract(a.source_json,'$.source_mtime') AND f.probe_json IS NOT NULL))"#
    );
    // This node and boot's unproved cores of the named asset.
    const OWN_CORES: &str = r#"s.asset_id=json_extract($1,'$.asset_id') AND s.unproved_node=json_extract($1,'$.node_id')
 AND s.unproved_boot=json_extract($1,'$.boot_id')"#;
    let mut statements = vec![
        // Every core this boot published from the held object is proved:
        // the binding and its cores are confirmed together.
        format!("UPDATE subtitle_translation_source_bindings AS b SET unconfirmed=NULL WHERE {bound} AND {matched}"),
    ];
    statements.extend(prove_cores(&format!(
        r#"{OWN_CORES} AND {matched}
 AND NOT EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE b.operation_id=json_extract($1,'$.operation_id')
  AND b.node_id=s.unproved_node AND b.boot_id=s.unproved_boot AND b.source_sha256=json_extract($1,'$.revision_key')
  AND b.unconfirmed='published')"#
    )));
    statements.push(super::subtitle_translation_tracks::store_inline());
    statements.push(super::subtitle_translation_tracks::store_asset_reference());
    // Another digest: this node's source is not the asset's bytes, so nothing
    // of the asset survives and the operation re-proves in a new epoch.
    statements.extend(retire_unproved(&format!(
        r#"{CONFIRMED_ASSET} AND {OWNER_PRESENT} AND json_extract($1,'$.sha256') IS NOT NULL
  AND {RECORDED_DIGEST}!=json_extract($1,'$.sha256')
  AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE {bound})"#
    )));
    // A gone object proves nothing more: only the cores this boot published
    // from it go, and then its binding. The asset and every other core stay.
    statements.extend(discard_unproved(&format!(
        "json_extract($1,'$.sha256') IS NULL AND {OWNER_PRESENT} AND {OWN_CORES}"
    )));
    statements.push(format!(
        r#"DELETE FROM subtitle_translation_source_bindings WHERE json_extract($1,'$.sha256') IS NULL AND {OWNER_PRESENT}
 AND {} AND unconfirmed='bound'"#,
        confirmable("subtitle_translation_source_bindings")
    ));
    store
        .queue_transaction(
            statements
                .into_iter()
                .map(|sql| (sql, body.clone()))
                .collect(),
        )
        .await?;
    let rows = store
        .queue_sql(
            format!(
                r#"SELECT json(CASE WHEN EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b
 WHERE {bound} AND EXISTS(SELECT 1 FROM subtitle_translation_assets a WHERE {CONFIRMED_ASSET} AND a.retired_at_ms IS NULL))
 THEN 'false' ELSE 'true' END) AS result_json"#
            ),
            body,
            false,
            true,
        )
        .await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(|settled| settled.unwrap_or(false))
}

// An operation on a provisional asset this command retired re-proves its
// source in a new epoch, as for any retired asset. Callers close the asset
// subquery `a` with the scope of what they retired.
macro_rules! suspend_retired_provisional {
    ($scope:literal) => {
        concat!(
            r#"UPDATE subtitle_translation_operations
 SET asset_id=NULL,state=CASE WHEN stopped=1 THEN 'stopped' WHEN state='failed' THEN 'failed' ELSE 'suspended' END,
 operation_epoch=operation_epoch+1,view_revision=view_revision+1,
 updated_at_ms=max(updated_at_ms,(SELECT retired.retired_at_ms FROM subtitle_translation_assets retired WHERE retired.id=subtitle_translation_operations.asset_id))
 WHERE view_revision<9223372036854775807 AND operation_epoch<9223372036854775806
 AND asset_id IN(SELECT a.id FROM subtitle_translation_assets a WHERE a.retired_at_ms IS NOT NULL
  AND a.source_proof_kind='local' AND a.promoted_sha256 IS NULL AND a.operation_id=subtitle_translation_operations.id "#,
            $scope,
            ")"
        )
    };
}

/// An imported cluster holds no source binding, so no imported provisional
/// proof can be re-attested. Run after parity, like the legacy supersession.
#[cfg(feature = "hiqlite-store")]
pub(super) const RETIRE_IMPORTED_PROVISIONAL: &[&str] = &[
    r#"UPDATE subtitle_translation_assets SET retired_at_ms=last_read_at_ms,manifest_revision=manifest_revision+1
 WHERE retired_at_ms IS NULL AND source_proof_kind='local' AND promoted_sha256 IS NULL
 AND manifest_revision<9223372036854775807"#,
    suspend_retired_provisional!(""),
];

/// Discard every core published under an unconfirmed binding. An imported
/// cluster has no source bindings, so no boot can confirm such a core.
#[cfg(feature = "hiqlite-store")]
pub(super) fn discard_imported_unproved() -> Vec<String> {
    discard_unproved("json_extract($1,'$.now_ms')>=0")
}

/// Retire this node's unpromoted provisional assets that another boot
/// attested. Read leases do not protect them: no current boot can vouch for
/// their source. Their operations restart the source check in a new epoch.
///
/// A named asset is retired when this node attested it on any boot, the
/// current one included: its caller observed that the attested object no
/// longer is the catalogued source, so not even this boot can vouch for it.
pub(super) async fn discard_provisional<T: QueueSql>(
    store: &T,
    input: DiscardProvisionalSources,
) -> Result<(), StoreError> {
    if !node_label(&input.node_id)
        || !node_label(&input.boot_id)
        || input
            .asset_id
            .as_deref()
            .is_some_and(|asset| !super::subtitle_translation::valid_digest(asset))
        || input.now_ms < 0
    {
        return Err(StoreError::Task(
            "invalid provisional translation discard".into(),
        ));
    }
    let body = encode(&json!({
        "node_id": input.node_id,
        "boot_id": input.boot_id,
        "asset_id": input.asset_id,
        "now_ms": input.now_ms,
    }))?;
    let mut statements = vec![
        (r#"UPDATE subtitle_translation_assets AS a SET retired_at_ms=json_extract($1,'$.now_ms'),manifest_revision=manifest_revision+1
 WHERE a.retired_at_ms IS NULL AND a.source_proof_kind='local' AND a.promoted_sha256 IS NULL
 AND a.manifest_revision<9223372036854775807
 AND (json_extract($1,'$.asset_id') IS NULL OR a.id=json_extract($1,'$.asset_id'))
 AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE b.operation_id=a.operation_id
  AND b.node_id=json_extract($1,'$.node_id') AND (json_extract($1,'$.asset_id') IS NOT NULL OR b.boot_id!=json_extract($1,'$.boot_id'))
  AND b.source_proof_kind='local' AND b.source_sha256=a.source_sha256)"#.into(), body.clone()),
        (suspend_retired_provisional!(r#"AND a.retired_at_ms=json_extract($1,'$.now_ms')
  AND EXISTS(SELECT 1 FROM subtitle_translation_source_bindings b WHERE b.operation_id=a.operation_id
  AND b.node_id=json_extract($1,'$.node_id') AND (json_extract($1,'$.asset_id') IS NOT NULL OR b.boot_id!=json_extract($1,'$.boot_id'))
  AND b.source_proof_kind='local' AND b.source_sha256=a.source_sha256)"#).into(), body.clone()),
    ];
    // The sweep also discards every core published under an unconfirmed
    // binding no boot can confirm any more: this node's from an earlier
    // boot, or any removed node's. Only those cores go; their assets, keys,
    // recorded digests and proved cores stay.
    statements.extend(
        discard_unproved(UNPROVABLE)
            .into_iter()
            .map(|sql| (sql, body.clone())),
    );
    store.queue_transaction(statements).await
}

// A core `s` that no live boot can confirm: published unconfirmed by this
// node's earlier boot or by a removed node. Only the boot-wide sweep (no
// named asset) selects them.
const UNPROVABLE: &str = r#"json_extract($1,'$.asset_id') IS NULL
 AND ((s.unproved_node=json_extract($1,'$.node_id') AND s.unproved_boot!=json_extract($1,'$.boot_id'))
  OR EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||s.unproved_node))"#;
