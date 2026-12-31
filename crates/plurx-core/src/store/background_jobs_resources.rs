//! Shared storage identities and all-or-none claim reservations.
use super::background_jobs::{decode, encode, identifier, QueueSql};
pub use super::storage_domain_pending_api::{
    StorageDomainApply, StorageDomainPending, StorageDomainState, StorageDomainWait,
};
use crate::error::StoreError;
use serde::{Deserialize, Serialize};

pub(crate) const SCHEMA: &str = concat!(
    include_str!("background_jobs_resources.sql"),
    "\n-- next statement\n",
    include_str!("background_job_claim_effects.sql")
);
pub const SQLITE_INTRODUCED_SCHEMA: i64 = 74;
pub const SOURCE_ARBITRATION_SQLITE_SCHEMA: i64 = 122;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StorageDomainMapping {
    pub library_id: i64,
    pub root_path: String,
    pub domain_id: String,
}

pub fn validate(mappings: &[StorageDomainMapping]) -> Result<(), StoreError> {
    let mut roots = std::collections::BTreeSet::new();
    if mappings.len() > 256
        || mappings.iter().any(|mapping| {
            mapping.library_id <= 0
                || mapping.root_path.is_empty()
                || mapping.root_path.len() > 4096
                || mapping.root_path.contains('\0')
                || !identifier(&mapping.domain_id)
                || mapping.domain_id.len() > 64
                || !roots.insert((mapping.library_id, &mapping.root_path))
        })
    {
        return Err(StoreError::Task("invalid storage domains: at most 256 unique library roots and 64-byte domain identifiers".into()));
    }
    Ok(())
}

pub(super) async fn list<T: QueueSql>(store: &T) -> Result<Vec<StorageDomainMapping>, StoreError> {
    store.queue_sql("SELECT json_object('library_id', library_id, 'root_path', root_path, 'domain_id', domain_id) AS result_json FROM background_storage_domains ORDER BY library_id, root_path LIMIT json_extract($1, '$.limit')".into(), "{\"limit\":256}".into(), false, true).await?
        .iter().map(|row| decode(row)).collect()
}

/// Both backends install the same foreground custody and continuation schema.
pub(crate) const SOURCE_ARBITRATION_SCHEMA: &str = concat!(
    include_str!("background_jobs_foreground.sql"),
    "\n-- next statement\n",
    include_str!("source_checkpoints.sql"),
    "\n-- next statement\n",
    include_str!("background_jobs_source_interest.sql"),
    "\n-- next statement\n",
    include_str!("background_jobs_source_service.sql")
);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForegroundSourcePolicy {
    Rolling,
    Transfer,
    RollingOrTransfer,
    Companion,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForegroundSourcePhase {
    Startup,
    Refill,
    Sharing,
    TransferService,
    SourceIdle,
    CleanupPending,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundSourceOwner {
    pub owner_id: String,
    pub lifetime_id: String,
    pub session_incarnation: String,
    pub producer_attempt: String,
    pub node_id: String,
    pub boot_id: String,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub source_generation: String,
    pub policy: ForegroundSourcePolicy,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundSourceToken {
    pub owner: ForegroundSourceOwner,
    pub fence: i64,
    pub lease_expires_at_ms: i64,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceServiceClass {
    Measured,
    WeightedUnqualified,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceServiceGrant {
    pub epoch_id: u64,
    pub starts_at_ms: i64,
    pub expires_at_ms: i64,
    pub foreground_bytes: u64,
    pub background_bytes: u64,
    pub foreground_floor_bps: Option<u64>,
    pub supply_floor_bps: Option<u64>,
    pub service_class: SourceServiceClass,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForegroundSourceProjection {
    pub phase: ForegroundSourcePhase,
    pub observation_version: u64,
    pub observed_at_ms: i64,
    pub observation_expires_at_ms: i64,
    pub source_quiescent: bool,
    pub contiguous_lead_ms: Option<u64>,
    pub low_ms: Option<u64>,
    pub high_ms: Option<u64>,
    pub transfer_grant: Option<SourceServiceGrant>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum BackgroundSourceOwner {
    /// Optional continuous media uses the exact physical foreground custody
    /// already retained by its producer. It borrows background byte service
    /// while unselected; this is not a second custody or cleanup owner.
    Companion { token: Box<ForegroundSourceToken> },
    Job {
        token: super::background_jobs::JobToken,
    },
    Analysis {
        request_id: String,
        node_id: String,
        fence: i64,
    },
    ReadAttestation {
        lease: crate::cluster::coordination::Lease,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    },
    /// The lowest class: a library sweep nobody asked for (scrub previews).
    /// It reads only while its root has a reader slot to spare. Its lease is
    /// stored `paused`, so it is listed with the other readers but never fills
    /// a slot and never blocks an admission; it stops as soon as other readers
    /// hold every slot ([`idle_blocks`]).
    IdleReader {
        lease: crate::cluster::coordination::Lease,
        file_id: i64,
        source_size: i64,
        source_mtime: i64,
    },
    Offline {
        package_id: String,
        node_id: String,
        claim_generation: i64,
    },
}
impl ForegroundSourceOwner {
    fn valid(&self) -> bool {
        let bounded = |value: &str| {
            !value.is_empty() && value.len() <= 128 && !value.bytes().any(|c| c.is_ascii_control())
        };
        uuid::Uuid::parse_str(&self.owner_id).is_ok()
            && bounded(&self.lifetime_id)
            && uuid::Uuid::parse_str(&self.session_incarnation).is_ok()
            && bounded(&self.producer_attempt)
            && identifier(&self.node_id)
            && uuid::Uuid::parse_str(&self.boot_id).is_ok()
            && self.file_id > 0
            && self.source_size >= 0
            && self.source_mtime >= 0
            && bounded(&self.source_generation)
    }
}
impl ForegroundSourceProjection {
    pub fn startup(now_ms: i64) -> Self {
        Self {
            phase: ForegroundSourcePhase::Startup,
            observation_version: 0,
            observed_at_ms: now_ms,
            observation_expires_at_ms: now_ms,
            source_quiescent: false,
            contiguous_lead_ms: None,
            low_ms: None,
            high_ms: None,
            transfer_grant: None,
        }
    }
    fn valid(&self, policy: &ForegroundSourcePolicy, now_ms: i64) -> bool {
        const JS_MAX: u64 = 9_007_199_254_740_991;
        if self.observation_version > JS_MAX
            || self.observed_at_ms < 0
            || self.observed_at_ms > now_ms
            || self.observation_expires_at_ms < self.observed_at_ms
            || self.observation_expires_at_ms > now_ms.saturating_add(30_000)
        {
            return false;
        }
        match self.phase {
            ForegroundSourcePhase::Sharing => matches!(policy,ForegroundSourcePolicy::Rolling|ForegroundSourcePolicy::RollingOrTransfer|ForegroundSourcePolicy::Companion) && self.source_quiescent
                && self.observation_expires_at_ms>now_ms && self.transfer_grant.is_none()
                && matches!((self.contiguous_lead_ms,self.low_ms,self.high_ms), (Some(lead),Some(low),Some(high)) if lead<=JS_MAX && low>0 && high>low && high<=JS_MAX),
            ForegroundSourcePhase::TransferService => matches!(policy,ForegroundSourcePolicy::Transfer|ForegroundSourcePolicy::RollingOrTransfer|ForegroundSourcePolicy::Companion) && self.transfer_grant.as_ref().is_some_and(|grant| {
                let duration=grant.expires_at_ms.saturating_sub(grant.starts_at_ms);
                if grant.epoch_id>JS_MAX || grant.starts_at_ms<0 || grant.starts_at_ms%5000!=0 || grant.epoch_id!=grant.starts_at_ms as u64/5000 || grant.starts_at_ms>now_ms || grant.expires_at_ms<=now_ms || duration!=5000
                    || grant.background_bytes<1_048_576 || grant.background_bytes>JS_MAX || grant.foreground_bytes>JS_MAX { return false; }
                match grant.service_class {
                    SourceServiceClass::Measured => matches!((grant.foreground_floor_bps,grant.supply_floor_bps),(Some(floor),Some(supply))
                        if floor>0 && supply>=floor && supply<=JS_MAX
                        && u128::from(grant.foreground_bytes)>=u128::from(floor)*duration as u128/8000
                        && u128::from(grant.foreground_bytes)+u128::from(grant.background_bytes)<=u128::from(supply)*duration as u128/8000),
                    SourceServiceClass::WeightedUnqualified => grant.foreground_floor_bps.is_none() && grant.supply_floor_bps.is_none()
                        && grant.foreground_bytes==grant.background_bytes.saturating_mul(2),
                }
            }),
            ForegroundSourcePhase::SourceIdle => self.source_quiescent && self.transfer_grant.is_none(),
            ForegroundSourcePhase::Startup|ForegroundSourcePhase::Refill|ForegroundSourcePhase::CleanupPending => self.transfer_grant.is_none(),
        }
    }
}

/// Missing/stale rolling evidence is refill. Idle means settled input custody,
/// never merely socket backpressure or an open descriptor without observations.
pub(crate) fn foreground_blocks(resource: &str, now: &str) -> String {
    format!(
        "({resource} LIKE 'source_io%' AND {})",
        super::source_leases::foreground_window(resource, now)
    )
}
/// Viewer-initiated preparation (a bounded read-preparation lease: title
/// detail, predicted resume, subtitle read attestation) ranks between
/// foreground playback and background analysis or jobs. While its lease
/// authority is live on an overlapping source domain, analysis and jobs
/// yield exactly as they do to foreground playback. Only live authority
/// counts, so an unsettled or stuck preparation cannot hold analysis back.
fn preparation_blocks(resource: &str, now: &str) -> String {
    format!(
        "({resource} LIKE 'source_io%' AND {})",
        super::source_leases::preparation_window(resource, now)
    )
}
/// What stops analysis and job source service: foreground playback or live
/// viewer preparation. Every gate that admits, continues or resumes analysis
/// or job reads uses this one rule, so a job is never resumed into a refusal.
pub(crate) fn analysis_blocks(resource: &str, now: &str) -> String {
    format!(
        "({} OR {})",
        foreground_blocks(resource, now),
        preparation_blocks(resource, now)
    )
}
/// What keeps an idle reader away, besides [`viewer_demand`]: playback, viewer
/// preparation, and a root or limited domain whose maintenance slots are all
/// held. Queued maintenance does not: a busy library always has some, and
/// a job takes its slot beside the idle reader, which then leaves if that was
/// the last one. Another idle reader is refused at registration only
/// ([`idle_reader_present`]), so two of them never stop each other.
fn idle_blocks(resource: &str, now: &str) -> String {
    let node = "json_extract($1,'$.lease.owner_node_id')";
    format!(
        "({resource} LIKE 'source_io%' AND ({} OR {}))",
        analysis_blocks(resource, now),
        super::source_leases::maintenance_reader(resource, node, now),
    )
}
/// A viewer waits for an analysis or a job on this root that has not ended,
/// whether or not it holds the source now: it may be what a sweep displaced.
/// This reads every live waiter, also those of queued maintenance, so it
/// belongs in a read ([`viewer_waits`]), never in a write every node repeats.
fn viewer_demand(resource: &str) -> String {
    let live = live_job_interest!(
        "demanded.id",
        "demanded.fence",
        "json_extract($1,'$.now_ms')",
        current
    );
    // As in the other windows, work whose root is unknown may read any root.
    let overlaps = format!(
        "(needed.resource_key={resource} OR needed.resource_key='source_io' OR {resource}='source_io')"
    );
    format!(
        "(EXISTS(SELECT 1 FROM background_job_waiters viewer CROSS JOIN analysis_requests demanded ON demanded.request_id=viewer.job_id
            CROSS JOIN analysis_required_resources needed ON needed.request_id=demanded.request_id
            WHERE viewer.request_scope='playback-analysis' AND viewer.state='pending' AND viewer.deadline_ms>json_extract($1,'$.now_ms')
              AND demanded.state IN ('queued','running') AND {overlaps})
          OR EXISTS(SELECT 1 FROM background_job_waiters viewer CROSS JOIN background_jobs demanded ON demanded.id=viewer.job_id
            CROSS JOIN background_job_required_resources needed ON needed.job_id=demanded.id
            WHERE viewer.state IN ('pending','awaiting_hydration') AND viewer.consumer_kind IN
                ('playback_fragment','playback_qualification','background_delivery','subtitle_translation','subtitle_translation_range','subtitle_source')
              AND demanded.state IN ('queued','running') AND {overlaps} AND {live}))"
    )
}
/// The seek bar pictures of a file a viewer opened. They displace maintenance
/// like any viewer preparation, but nobody waits for them, so they give way to
/// every read a viewer does wait for and never count against one.
const SCRUB_READ: &str = "scrub-read";
fn is_scrub_read(owner: &BackgroundSourceOwner) -> bool {
    matches!(owner, BackgroundSourceOwner::ReadAttestation { lease, .. }
        if lease.resource.starts_with("scrub-read:"))
}
/// Playback that needs the source now: as [`foreground_blocks`], but not a
/// stream whose last look, at most 15 s ago, found more than its low mark
/// buffered. A stream read by a child process never proves that it paused, so
/// it is in `refill` for the whole film, however far ahead it is. One keyframe
/// at a time beside it costs nothing its buffer does not cover.
fn hungry_playback(resource: &str, now: &str) -> String {
    format!(
        "({resource} LIKE 'source_io%' AND EXISTS(SELECT 1 FROM source_lease_permissions fg JOIN source_leases stream ON stream.lease_id=fg.lease_id
           WHERE (fg.resource_key={resource} OR fg.resource_key='source_io' OR {resource}='source_io')
             AND ((fg.expires_at_ms>{now} AND COALESCE(fg.permits_through_ms,0)<={now}
                 AND NOT COALESCE(stream.phase IN ('refill','sharing')
                   AND json_extract(stream.projection_json,'$.contiguous_lead_ms')>json_extract(stream.projection_json,'$.low_ms')
                   AND json_extract(stream.projection_json,'$.observed_at_ms')>{now}-15000,0))
               OR (fg.expires_at_ms<={now} AND fg.expires_at_ms>{now}-60000 AND fg.source_quiescent=0))))"
    )
}
/// What stops a scrub read, besides [`viewer_demand`]: playback and any other
/// viewer preparation.
fn scrub_read_blocks(resource: &str, now: &str) -> String {
    format!(
        "({resource} LIKE 'source_io%' AND ({} OR EXISTS(SELECT 1 FROM source_leases prep JOIN source_lease_effective_resources prep_key ON prep_key.lease_id=prep.lease_id
           WHERE prep.owner_kind='lease' AND prep.phase!='paused' AND prep.work_id NOT LIKE 'scrub-read:%' AND prep.expires_at_ms>{now}
             AND (prep_key.resource_key={resource} OR prep_key.resource_key='source_io' OR {resource}='source_io'))))",
        hungry_playback(resource, now),
    )
}
/// The read-preparation slot of the whole-file hash that makes a generated
/// subtitle track durable. The other slots prove a source for a reader who is
/// waiting; this one runs after the captions are already on screen.
pub const SUBTITLE_PROMOTION_SLOT: u8 = 63;
fn is_subtitle_promotion(owner: &BackgroundSourceOwner) -> bool {
    matches!(owner, BackgroundSourceOwner::ReadAttestation { lease, .. }
        if lease.resource.strip_prefix("subtitle-read-attest:")
            .and_then(|rest| rest.rsplit_once(':'))
            .and_then(|(_, slot)| slot.parse::<u8>().ok()) == Some(SUBTITLE_PROMOTION_SLOT))
}
/// Reads nobody waits for: the preview sweep, in either class, and the
/// subtitle promotion hash. They give way to [`viewer_demand`]. The hash still
/// displaces analysis and jobs that no viewer waits for.
fn gives_way(owner: &BackgroundSourceOwner) -> bool {
    matches!(owner, BackgroundSourceOwner::IdleReader { .. })
        || is_scrub_read(owner)
        || is_subtitle_promotion(owner)
}
/// Whether [`viewer_demand`] stops this owner now. Such a read asks before
/// each write that would let it read. A viewer who starts to wait after the
/// answer is seen by its next look (`background_may_continue`), like one who
/// starts to wait after the write.
async fn viewer_waits<T: QueueSql>(
    store: &T,
    owner: &BackgroundSourceOwner,
    body: &serde_json::Value,
) -> Result<bool, StoreError> {
    if !gives_way(owner) {
        return Ok(false);
    }
    let resources = background_owner_resources(owner);
    let rows = store.queue_sql(format!("SELECT 'true' AS result_json WHERE EXISTS(SELECT 1 FROM ({resources}) resource WHERE resource.resource_key LIKE 'source_io%' AND {})", viewer_demand("resource.resource_key")),encode(body)?,false,true).await?;
    Ok(!rows.is_empty())
}
/// Another live idle reader is on this root: one per root across the cluster.
fn idle_reader_present(resource: &str, now: &str) -> String {
    format!(
        "EXISTS(SELECT 1 FROM source_leases idle JOIN source_lease_effective_resources idle_key ON idle_key.lease_id=idle.lease_id
           WHERE idle.owner_kind='lease' AND idle.phase='paused' AND idle.expires_at_ms>{now}
             AND (idle_key.resource_key={resource} OR idle_key.resource_key='source_io' OR {resource}='source_io'))"
    )
}
/// What stops this background owner's source service: foreground playback
/// for every owner, live viewer preparation for analysis and jobs, and what
/// [`scrub_read_blocks`] and [`idle_blocks`] add for the preview sweep. Not
/// the whole rule for the sweep: a gate must also ask [`viewer_waits`].
fn background_blocks(owner: &BackgroundSourceOwner, resource: &str, now: &str) -> String {
    if matches!(owner, BackgroundSourceOwner::IdleReader { .. }) {
        idle_blocks(resource, now)
    } else if is_scrub_read(owner) {
        scrub_read_blocks(resource, now)
    } else if matches!(
        owner,
        BackgroundSourceOwner::Analysis { .. } | BackgroundSourceOwner::Job { .. }
    ) {
        analysis_blocks(resource, now)
    } else {
        foreground_blocks(resource, now)
    }
}
fn token_json() -> &'static str {
    "json_object('owner',json(owner_json),'fence',fence,'lease_expires_at_ms',expires_at_ms)"
}

pub(super) async fn register_foreground<T: QueueSql>(
    store: &T,
    owner: ForegroundSourceOwner,
    now_ms: i64,
    lease_expires_at_ms: i64,
) -> Result<Option<ForegroundSourceToken>, StoreError> {
    if !owner.valid()
        || now_ms < 0
        || lease_expires_at_ms <= now_ms
        || lease_expires_at_ms > now_ms.saturating_add(30_000)
    {
        return Err(StoreError::Task(
            "invalid foreground source registration".into(),
        ));
    }
    let body = encode(
        &serde_json::json!({"owner":owner,"now_ms":now_ms,"lease_expires_at_ms":lease_expires_at_ms,
        "projection":ForegroundSourceProjection::startup(now_ms)}),
    )?;
    let rows=store.queue_sql(format!(r#"INSERT INTO source_leases(lease_id,owner_kind,work_id,node_id,owner_json,resource_keys_json,fence,phase,projection_json,started_at_ms,renewed_at_ms,expires_at_ms)
      SELECT json_extract($1,'$.owner.owner_id'),'playback',json_extract($1,'$.owner.lifetime_id'),json_extract($1,'$.owner.node_id'),json_extract($1,'$.owner'),
        (SELECT json_group_array(resource_key) FROM (SELECT resource_key FROM source_lease_file_resources WHERE file_id=file.id ORDER BY resource_key)),
        1,'startup',json_extract($1,'$.projection'),json_extract($1,'$.now_ms'),json_extract($1,'$.now_ms'),json_extract($1,'$.lease_expires_at_ms')
      FROM files file JOIN items item ON item.id=file.item_id
      WHERE file.id=json_extract($1,'$.owner.file_id') AND file.size=json_extract($1,'$.owner.source_size') AND file.mtime=json_extract($1,'$.owner.source_mtime')
        AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||json_extract($1,'$.owner.node_id'))
      ON CONFLICT(lease_id) DO UPDATE SET renewed_at_ms=source_leases.renewed_at_ms
        WHERE owner_kind='playback' AND owner_json=json_extract($1,'$.owner') AND fence=1 AND phase='startup' AND expires_at_ms>json_extract($1,'$.now_ms')
      RETURNING {} AS result_json"#,token_json()),body,true,true).await?;
    rows.first().map(|row| decode(row)).transpose()
}

pub(super) async fn project_foreground<T: QueueSql>(
    store: &T,
    token: ForegroundSourceToken,
    projection: ForegroundSourceProjection,
    now_ms: i64,
    lease_expires_at_ms: i64,
) -> Result<Option<ForegroundSourceToken>, StoreError> {
    if !token.owner.valid()
        || token.fence <= 0
        || !projection.valid(&token.owner.policy, now_ms)
        || now_ms < 0
        || lease_expires_at_ms <= now_ms
        || lease_expires_at_ms > now_ms.saturating_add(30_000)
    {
        return Err(StoreError::Task(
            "invalid foreground source projection".into(),
        ));
    }
    let body = encode(
        &serde_json::json!({"token":token,"projection":projection,"now_ms":now_ms,"lease_expires_at_ms":lease_expires_at_ms}),
    )?;
    let rows=store.queue_sql(format!(r#"UPDATE source_leases SET fence=fence+1,
        phase=CASE WHEN json_extract($1,'$.projection.phase')='sharing' THEN
          CASE WHEN json_extract($1,'$.projection.contiguous_lead_ms')>=json_extract($1,'$.projection.high_ms')
            OR (phase='sharing' AND json_extract($1,'$.projection.contiguous_lead_ms')>json_extract($1,'$.projection.low_ms'))
            THEN 'sharing' ELSE 'refill' END ELSE json_extract($1,'$.projection.phase') END,
        projection_json=json_extract($1,'$.projection'),renewed_at_ms=json_extract($1,'$.now_ms'),expires_at_ms=json_extract($1,'$.lease_expires_at_ms')
      WHERE lease_id=json_extract($1,'$.token.owner.owner_id') AND owner_kind='playback' AND owner_json=json_extract($1,'$.token.owner')
        AND fence=json_extract($1,'$.token.fence') AND fence<9223372036854775807
        AND (expires_at_ms>json_extract($1,'$.now_ms') OR json_extract($1,'$.projection.phase')='cleanup_pending')
        AND json_extract($1,'$.projection.observation_version')>json_extract(projection_json,'$.observation_version')
        AND json_extract($1,'$.projection.observed_at_ms')>=json_extract(projection_json,'$.observed_at_ms')
        AND (json_extract($1,'$.projection.transfer_grant.service_class') IS NOT 'measured' OR NOT EXISTS(
          SELECT 1 FROM source_lease_effective_resources required WHERE required.lease_id=source_leases.lease_id
            AND (COALESCE((SELECT SUM(json_extract(peer.projection_json,'$.transfer_grant.foreground_bytes'))
                FROM source_leases peer
                WHERE EXISTS(SELECT 1 FROM source_lease_effective_resources peer_resource WHERE peer_resource.lease_id=peer.lease_id
                  AND (peer_resource.resource_key=required.resource_key OR (peer_resource.resource_key LIKE 'source_io%' AND required.resource_key LIKE 'source_io%' AND (peer_resource.resource_key='source_io' OR required.resource_key='source_io')))) AND peer.owner_kind='playback' AND peer.lease_id!=source_leases.lease_id
                  AND peer.phase='transfer_service' AND peer.expires_at_ms>json_extract($1,'$.now_ms')
                  AND json_extract(peer.projection_json,'$.transfer_grant.expires_at_ms')>json_extract($1,'$.now_ms')),0)
              +json_extract($1,'$.projection.transfer_grant.foreground_bytes'))+json_extract($1,'$.projection.transfer_grant.background_bytes')
              >MIN(json_extract($1,'$.projection.transfer_grant.supply_floor_bps'),COALESCE(
                (SELECT MIN(json_extract(peer.projection_json,'$.transfer_grant.supply_floor_bps'))
                FROM source_leases peer
                WHERE EXISTS(SELECT 1 FROM source_lease_effective_resources peer_resource WHERE peer_resource.lease_id=peer.lease_id
                  AND (peer_resource.resource_key=required.resource_key OR (peer_resource.resource_key LIKE 'source_io%' AND required.resource_key LIKE 'source_io%' AND (peer_resource.resource_key='source_io' OR required.resource_key='source_io')))) AND peer.owner_kind='playback' AND peer.lease_id!=source_leases.lease_id
                  AND peer.phase='transfer_service' AND peer.expires_at_ms>json_extract($1,'$.now_ms')
                  AND json_extract(peer.projection_json,'$.transfer_grant.expires_at_ms')>json_extract($1,'$.now_ms')),
                json_extract($1,'$.projection.transfer_grant.supply_floor_bps')))*5/8))
        AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||node_id)
      RETURNING {} AS result_json"#,token_json()),body,true,true).await?;
    rows.first().map(|row| decode(row)).transpose()
}
pub(super) async fn release_foreground<T: QueueSql>(
    store: &T,
    token: ForegroundSourceToken,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if !token.owner.valid() || token.fence <= 0 || now_ms < 0 {
        return Err(StoreError::Task("invalid foreground source release".into()));
    }
    let rows=store.queue_sql("DELETE FROM source_leases WHERE lease_id=json_extract($1,'$.owner.owner_id') AND owner_kind='playback' AND owner_json=json_extract($1,'$.owner') AND fence=json_extract($1,'$.fence') RETURNING 'true' AS result_json".into(),encode(&serde_json::json!(token))?,true,true).await?;
    Ok(!rows.is_empty())
}

/// How long past its expiry a source lease still holds capacity.
pub use super::source_leases::SOURCE_LEASE_GRACE_MS;

/// Lapse after which a lease still present means the sweep itself is not
/// running: the grace plus two one-minute scheduler ticks. The metrics
/// snapshots in `hiqlite.rs` and `sqlite/mod.rs` inline it as `180000`.
pub const SOURCE_LEASE_UNCOLLECTED_MS: i64 = super::source_leases::SOURCE_LEASE_GRACE_MS + 120_000;
const _: () = assert!(SOURCE_LEASE_UNCOLLECTED_MS == 180_000);

/// Collects expired source leases. A lease already stopped holding capacity
/// at its expiry plus [`super::source_leases::SOURCE_LEASE_GRACE_MS`] (a paused
/// one at its expiry), whether or not this ran; deleting it is garbage
/// collection, never a release decision. Each sweep also clears analysis
/// coordination roles that still point at a lease it deleted.
pub(super) async fn reap_expired_source_leases<T: QueueSql>(
    store: &T,
    now_ms: i64,
) -> Result<(), StoreError> {
    let expired = "SELECT lease_id FROM source_leases
        WHERE expires_at_ms<=json_extract($1,'$.lapsed_before_ms')
           OR (phase='paused' AND expires_at_ms<=json_extract($1,'$.now_ms'))
        ORDER BY expires_at_ms,lease_id LIMIT 128";
    let body = encode(&serde_json::json!({
        "now_ms": now_ms,
        "lapsed_before_ms": now_ms.saturating_sub(super::source_leases::SOURCE_LEASE_GRACE_MS),
    }))?;
    let pending = store
        .queue_sql(
            format!("SELECT 'true' AS result_json WHERE EXISTS ({expired})"),
            body.clone(),
            false,
            true,
        )
        .await?;
    if !pending.is_empty() {
        store
            .queue_transaction(vec![(
                format!("DELETE FROM source_leases WHERE lease_id IN ({expired})"),
                body.clone(),
            )])
            .await?;
    }
    clear_orphaned_coordination_roles(store, &body).await
}

/// An analysis coordination role whose source lease the sweep deleted
/// would otherwise stay pinned: role release, the next phase start, sharing
/// retirement and request deletion all wait on `active_custody_id IS NULL`.
/// The owner's own close clears exactly these columns once its lease is
/// gone; this does the same for an owner that died first.
async fn clear_orphaned_coordination_roles<T: QueueSql>(
    store: &T,
    body: &str,
) -> Result<(), StoreError> {
    // The coordination extension is not installed on every store.
    let installed = store
        .queue_sql(
            "SELECT json_object('roles',EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='analysis_coordination_roles')) AS result_json WHERE json_valid($1)".to_owned(),
            body.to_owned(),
            false,
            true,
        )
        .await?;
    let installed = installed
        .first()
        .map(|row| decode::<serde_json::Value>(row))
        .transpose()?
        .unwrap_or_default();
    if installed["roles"] != 1 {
        return Ok(());
    }
    // The rolling bridge projects each live v1 phase under its exact UUID.
    // Only that bounded lease can keep a phase charged: an old custody row
    // left behind after owner expiry must not pin its role indefinitely.
    let orphaned = "json_valid($1) AND role.active_custody_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM source_leases lease WHERE lease.lease_id=role.active_custody_id)";
    let pending = store
        .queue_sql(
            format!("SELECT 'true' AS result_json WHERE EXISTS(SELECT 1 FROM analysis_coordination_roles role WHERE {orphaned})"),
            body.to_owned(),
            false,
            true,
        )
        .await?;
    if pending.is_empty() {
        return Ok(());
    }
    store
        .queue_transaction(vec![(
            format!("UPDATE analysis_coordination_roles AS role SET active_custody_id=NULL,physical_node_id=NULL,physical_fence=NULL WHERE {orphaned}"),
            body.to_owned(),
        )])
        .await
}

fn background_identity_sql() -> &'static str {
    r#"job.id=json_extract($1,'$.token.job_id') AND job.fence=json_extract($1,'$.token.fence')
    AND job.owner_node_id=json_extract($1,'$.token.node_id') AND job.owner_boot_id=json_extract($1,'$.token.boot_id')
    AND job.claim_id=json_extract($1,'$.token.claim_id') AND job.state='running'
    AND job.lease_expires_ms>json_extract($1,'$.now_ms')
    AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||job.owner_node_id)"#
}
/// How long a pause waits for its charge. A write that lands later is still
/// right, or does nothing once the lease is paused.
const PAUSE_CHARGE_WAIT: std::time::Duration = std::time::Duration::from_millis(250);

/// Charge the job for its read since the last renewal. The pause itself moves
/// the lease out of `active`, which the charge trigger does not count, so a
/// job that pauses more often than it renews would read almost for free.
/// Only a key another group wants keeps charges, and only then is this a write.
async fn charge_before_pause<T: QueueSql>(
    store: &T,
    token: &super::background_jobs::JobToken,
    now_ms: i64,
) -> Result<(), StoreError> {
    let body = encode(&serde_json::json!({"token": token, "now_ms": now_ms}))?;
    let lease = format!(
        "source_leases.lease_id='job:'||json_extract($1,'$.token.job_id')||':'||json_extract($1,'$.token.fence')
          AND source_leases.owner_kind='job' AND source_leases.phase='active'
          AND source_leases.renewed_at_ms<json_extract($1,'$.now_ms')
          AND EXISTS(SELECT 1 FROM background_jobs job WHERE {})",
        background_identity_sql()
    );
    let wanted = store
        .queue_sql(
            format!(
                "SELECT 'true' AS result_json FROM source_leases,json_each(source_leases.resource_keys_json) held_key
                  JOIN reader_turn_wants want ON want.resource_key=held_key.value AND want.grp!={group}
                  WHERE {lease} LIMIT 1",
                group = super::reader_turns::reader_turn_group!(
                    "json_extract(source_leases.owner_json,'$.job_kind')"
                ),
            ),
            body.clone(),
            false,
            false,
        )
        .await?;
    if wanted.is_empty() {
        return Ok(());
    }
    store
        .queue_transaction(vec![(
            format!(
                "UPDATE source_leases SET renewed_at_ms=json_extract($1,'$.now_ms') WHERE {lease}"
            ),
            body,
        )])
        .await
}

pub(super) async fn pause_background<T: QueueSql>(
    store: &T,
    token: super::background_jobs::JobToken,
    now_ms: i64,
) -> Result<bool, StoreError> {
    token.validate()?;
    if now_ms < 0 {
        return Err(StoreError::Task("invalid source pause time".into()));
    }
    // The viewer it stops for matters more than one charge, so neither a
    // failure nor a slow write keeps the job from giving its reader up.
    match tokio::time::timeout(
        PAUSE_CHARGE_WAIT,
        charge_before_pause(store, &token, now_ms),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            tracing::debug!(%error, job_id = %token.job_id, "charging a pausing job's read");
        }
        Err(_) => tracing::debug!(job_id = %token.job_id, "charging a pausing job's read is slow"),
    }
    let body = encode(
        &serde_json::json!({"id":uuid::Uuid::new_v4().to_string(),"token":token,"now_ms":now_ms}),
    )?;
    let rows=store.queue_sql(format!(r#"INSERT INTO background_job_source_commands(id,operation,request_json,result_json)
      SELECT json_extract($1,'$.id'),'source_pause',$1,CASE WHEN EXISTS(SELECT 1 FROM background_jobs job
        WHERE {} AND (EXISTS(SELECT 1 FROM background_job_reservations held WHERE held.job_id=job.id AND held.fence=job.fence AND held.resource_key LIKE 'source_io%')
          OR EXISTS(SELECT 1 FROM background_source_pauses paused WHERE paused.job_id=job.id AND paused.fence=job.fence))) THEN 'true' ELSE 'false' END
      RETURNING result_json"#,background_identity_sql()),body,true,true).await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(|value| value.unwrap_or(false))
}
/// A key that keeps a paused job from going on.
#[derive(Deserialize)]
struct ResumeRefusal {
    key: String,
    /// The job's turn group; `None` for work that takes no turns.
    grp: Option<String>,
    /// A viewer is in the way, whatever the readers.
    viewer: bool,
    /// The group's want is missing or due to be written again.
    stale: bool,
}

/// Why paused job `token` cannot have its reader back now, from this node's
/// own rows. The owner asks about four times a second, and a proposal is a
/// replicated write even when it is refused, so a refusal is settled here. A
/// lagging answer costs one more ask, or a proposal the writer refuses.
///
/// When only taken readers or another group's turn are in the way, the job's
/// group wants the key: otherwise whoever reads there is never charged, and
/// it stays that group's turn.
async fn resume_refused<T: QueueSql>(
    store: &T,
    token: &super::background_jobs::JobToken,
    now_ms: i64,
) -> Result<bool, StoreError> {
    let now = "json_extract($1,'$.now_ms')";
    let key = "required.resource_key";
    let group = super::reader_turns::reader_turn_group!("job.kind");
    let sql = format!(
        "SELECT json_object('key',key,'grp',grp,'viewer',json(CASE WHEN viewer THEN 'true' ELSE 'false' END),
            'stale',json(CASE WHEN stale THEN 'true' ELSE 'false' END)) AS result_json
         FROM (SELECT {key} AS key,{group} AS grp,{viewer} AS viewer,{stale} AS stale,{blocked} AS blocked
          FROM background_jobs job JOIN background_source_pauses paused ON paused.job_id=job.id AND paused.fence=job.fence
          JOIN background_job_required_resources required ON required.job_id=job.id AND {key} LIKE 'source_io%'
          WHERE {identity} AND paused.phase='paused' AND NOT {live})
         WHERE viewer OR blocked",
        viewer = analysis_blocks(key, now),
        stale = super::reader_turns::want_is_stale(key, group, now),
        blocked =
            super::reader_turns::paused_job_blocked_key(key, group, "job.owner_node_id", now),
        identity = background_identity_sql(),
        live = live_job_interest!("job.id", "job.fence", "json_extract($1,'$.now_ms')", current),
    );
    let refusals = store
        .queue_sql(
            sql,
            encode(&serde_json::json!({"token": token, "now_ms": now_ms}))?,
            false,
            false,
        )
        .await?
        .iter()
        .map(|row| decode::<ResumeRefusal>(row))
        .collect::<Result<Vec<_>, _>>()?;
    if refusals.is_empty() {
        return Ok(false);
    }
    if !refusals.iter().any(|refusal| refusal.viewer) {
        let wants = refusals
            .into_iter()
            .filter(|refusal| refusal.stale)
            .filter_map(|refusal| {
                Some(super::reader_turns::Blocked {
                    key: refusal.key,
                    grp: refusal.grp?,
                    joins: false,
                })
            })
            .collect::<Vec<_>>();
        super::reader_turns::write_wants(store, &wants, now_ms).await?;
    }
    Ok(true)
}

pub(super) async fn resume_background<T: QueueSql>(
    store: &T,
    token: super::background_jobs::JobToken,
    now_ms: i64,
) -> Result<bool, StoreError> {
    token.validate()?;
    if now_ms < 0 {
        return Err(StoreError::Task("invalid source resume time".into()));
    }
    if resume_refused(store, &token, now_ms).await? {
        return Ok(false);
    }
    let body = encode(
        &serde_json::json!({"id":uuid::Uuid::new_v4().to_string(),"token":token,"now_ms":now_ms}),
    )?;
    let blocked = analysis_blocks("resource.value", "json_extract($1,'$.now_ms')");
    // The job's own lease is paused, so it is not counted here.
    let holders = super::source_leases::source_holders(
        "resource.value",
        "job.owner_node_id",
        "json_extract($1,'$.now_ms')",
    );
    let live = live_job_interest!(
        "job.id",
        "job.fence",
        "json_extract($1,'$.now_ms')",
        current
    );
    let maintenance = super::source_leases::maintenance_reader(
        "resource.value",
        "job.owner_node_id",
        "json_extract($1,'$.now_ms')",
    );
    // The writer decides again: a turn may have changed since the read above.
    let turn = super::reader_turns::paused_job_turn(
        "resource.value",
        super::reader_turns::reader_turn_group!("job.kind"),
        "json_extract($1,'$.now_ms')",
    );
    let rows=store.queue_sql(format!(r#"INSERT INTO background_job_source_commands(id,operation,request_json,result_json)
      SELECT json_extract($1,'$.id'),'source_resume',$1,CASE WHEN EXISTS(SELECT 1 FROM background_jobs job
        JOIN background_source_pauses paused ON paused.job_id=job.id AND paused.fence=job.fence
          AND paused.node_id=job.owner_node_id AND paused.boot_id=job.owner_boot_id AND paused.claim_id=job.claim_id
        WHERE {identity} AND (
          (paused.phase='active' AND EXISTS(SELECT 1 FROM source_leases owned WHERE owned.lease_id='job:'||job.id||':'||job.fence
            AND owned.owner_kind='job' AND owned.node_id=job.owner_node_id AND owned.phase='active' AND owned.expires_at_ms>json_extract($1,'$.now_ms')-60000))
          OR (paused.phase='paused' AND json_array_length(paused.resource_keys_json)>0
          AND NOT EXISTS(SELECT 1 FROM (SELECT resource_key AS value FROM background_job_required_resources
            WHERE job_id=job.id AND resource_key LIKE 'source_io%') resource WHERE {blocked}
            OR {holders} OR (NOT {live} AND ({maintenance} OR {turn})))))) THEN 'true' ELSE 'false' END
      RETURNING result_json"#,identity=background_identity_sql()),body,true,true).await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(|value| value.unwrap_or(false))
}
pub(super) async fn background_may_continue<T: QueueSql>(
    store: &T,
    owner: BackgroundSourceOwner,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if now_ms < 0 {
        return Err(StoreError::Task("invalid source observation time".into()));
    }
    if super::analysis_coordination::is_coordinator_owner(store, &owner).await? {
        return Ok(false);
    }
    background_owner_key(&owner)?;
    let identity = background_owner_identity(&owner);
    let resources = background_owner_resources(&owner);
    let blocked = background_blocks(
        &owner,
        "resource.resource_key",
        "json_extract($1,'$.now_ms')",
    );
    let blocked = if gives_way(&owner) {
        format!("({blocked} OR {})", viewer_demand("resource.resource_key"))
    } else {
        blocked
    };
    let mut body =
        serde_json::to_value(owner).map_err(|error| StoreError::Task(error.to_string()))?;
    body["now_ms"] = now_ms.into();
    let rows=store.queue_sql(format!("SELECT CASE WHEN {identity} AND NOT EXISTS(SELECT 1 FROM ({resources}) resource WHERE resource.resource_key LIKE 'source_io%' AND {blocked}) THEN 'true' ELSE 'false' END AS result_json"),encode(&body)?,false,true).await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(|value| value.unwrap_or(false))
}

/// Positive evidence of a common source constraint in the current arbiter.
/// Unknown includes an uncovered owner path or silence in this snapshot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourcePlacementPressure {
    #[default]
    Unknown,
    ForegroundWindowProtected,
    BackgroundReaderSlotsHeld,
}

pub(super) async fn placement_source_pressure<T: QueueSql>(
    store: &T,
    file_id: i64,
    source_size: i64,
    source_mtime: i64,
    now_ms: i64,
) -> Result<SourcePlacementPressure, StoreError> {
    if file_id <= 0 || source_size < 0 || source_mtime < 0 || now_ms <= 0 {
        return Err(StoreError::Task(
            "invalid placement source observation".into(),
        ));
    }
    let now = "json_extract($1,'$.now_ms')";
    let blocked = foreground_blocks("required.resource_key", now);
    // Only configured roots or explicitly limited domains can exert
    // shared maintenance pressure. The unrooted fallback is node-local,
    // so it cannot rank nodes without an identified node's lease count.
    let maintenance =
        super::source_leases::maintenance_reader("required.resource_key", "NULL", now);
    let sql = format!(
        r#"WITH required AS (
            SELECT resource.resource_key
            FROM source_lease_file_resources resource JOIN files file ON file.id=resource.file_id
            WHERE file.id=json_extract($1,'$.file_id')
                AND file.size=json_extract($1,'$.source_size')
                AND file.mtime=json_extract($1,'$.source_mtime'))
        SELECT json_quote(CASE
          WHEN EXISTS(SELECT 1 FROM required WHERE {blocked})
            THEN 'foreground_window_protected'
          WHEN EXISTS(SELECT 1 FROM required WHERE required.resource_key!='source_io' AND {maintenance})
            THEN 'background_reader_slots_held'
          ELSE 'unknown' END) AS result_json"#
    );
    let rows = store
        .queue_sql(
            sql,
            encode(&serde_json::json!({
                "file_id":file_id,"source_size":source_size,
                "source_mtime":source_mtime,"now_ms":now_ms
            }))?,
            false,
            true,
        )
        .await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) async fn foreground_pressure<T: QueueSql>(
    store: &T,
    file_id: i64,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if file_id <= 0 || now_ms < 0 {
        return Err(StoreError::Task("invalid source pressure query".into()));
    }
    let blocked = foreground_blocks("required.resource_key", "json_extract($1,'$.now_ms')");
    let sql = format!(
        r#"SELECT CASE WHEN EXISTS(SELECT 1 FROM (
      SELECT resource_key FROM source_lease_file_resources WHERE file_id=json_extract($1,'$.file_id')) required WHERE {blocked}) THEN 'true' ELSE 'false' END AS result_json"#
    );
    let rows = store
        .queue_sql(
            sql,
            encode(&serde_json::json!({"file_id":file_id,"now_ms":now_ms}))?,
            false,
            true,
        )
        .await?;
    rows.first()
        .map(|row| decode(row))
        .transpose()
        .map(|value| value.unwrap_or(false))
}

/// The files among `file_ids` whose disk a viewer's job or analysis wants:
/// [`viewer_demand`] for reads that have not taken their lease yet. Files share
/// a few disks, so the live waiters are looked through once per disk.
pub(super) async fn files_viewers_wait_for<T: QueueSql>(
    store: &T,
    file_ids: Vec<i64>,
    now_ms: i64,
) -> Result<Vec<i64>, StoreError> {
    if now_ms < 0 || file_ids.iter().any(|id| *id <= 0) {
        return Err(StoreError::Task("invalid source demand query".into()));
    }
    if file_ids.is_empty() {
        return Ok(Vec::new());
    }
    let waits = viewer_demand("disk.resource_key");
    let rows = store.queue_sql(format!("WITH asked AS MATERIALIZED (SELECT file_id,resource_key FROM source_lease_file_resources WHERE file_id IN (SELECT value FROM json_each($1,'$.file_ids')) AND resource_key LIKE 'source_io%'),
          disk AS MATERIALIZED (SELECT DISTINCT resource_key FROM asked),
          wanted AS MATERIALIZED (SELECT resource_key FROM disk WHERE {waits})
        SELECT DISTINCT CAST(file_id AS TEXT) AS result_json FROM asked WHERE resource_key IN (SELECT resource_key FROM wanted)"),
        encode(&serde_json::json!({"file_ids":file_ids,"now_ms":now_ms}))?,false,true).await?;
    rows.iter().map(|row| decode(row)).collect()
}

/// Canonical SQLite definitions, used by the replicated extension installer.
/// A marker alone cannot attest tables, views or physical-owner triggers.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) fn source_arbitration_objects() -> Result<Vec<(String, String)>, StoreError> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE background_jobs(id TEXT PRIMARY KEY,state TEXT,fence INTEGER); CREATE TABLE background_job_commands(id TEXT,operation TEXT,request_json TEXT,result_json TEXT); CREATE TABLE background_job_waiters(request_scope TEXT,request_id TEXT,state TEXT,updated_at_ms INTEGER);")?;
    conn.execute_batch(SOURCE_ARBITRATION_SCHEMA)?;
    let mut statement=conn.prepare("SELECT name,sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' AND name NOT IN ('background_jobs','background_job_commands','background_job_waiters') ORDER BY name")?;
    let rows = statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub(super) async fn foreground_owners<T: QueueSql>(
    store: &T,
    node_id: &str,
) -> Result<Vec<ForegroundSourceToken>, StoreError> {
    if !identifier(node_id) {
        return Err(StoreError::Task("invalid source custody owner".into()));
    }
    store.queue_sql(format!("SELECT {} AS result_json FROM source_leases WHERE owner_kind='playback' AND node_id=json_extract($1,'$.node_id') ORDER BY started_at_ms LIMIT 1024",token_json()),encode(&serde_json::json!({"node_id":node_id}))?,false,true).await?
        .iter().map(|row|decode(row)).collect()
}

#[cfg(test)]
mod source_tests {
    use super::*;
    use async_trait::async_trait;
    use std::sync::Mutex;
    struct SourceSql(Mutex<rusqlite::Connection>);
    #[async_trait]
    impl QueueSql for SourceSql {
        async fn queue_transaction(
            &self,
            statements: Vec<(String, String)>,
        ) -> Result<(), StoreError> {
            let mut connection = self.0.lock().expect("connection");
            let transaction = connection.transaction()?;
            for (sql, body) in statements {
                transaction.execute(&sql, [body])?;
            }
            transaction.commit()?;
            Ok(())
        }
        async fn queue_sql(
            &self,
            sql: String,
            body: String,
            _mutation: bool,
            _authoritative: bool,
        ) -> Result<Vec<String>, StoreError> {
            let connection = self.0.lock().expect("connection");
            let mut statement = connection.prepare(&sql)?;
            let rows = statement
                .query_map([body], |row| row.get(0))?
                .collect::<Result<Vec<String>, _>>()?;
            Ok(rows)
        }
    }
    fn fixture() -> SourceSql {
        let connection = rusqlite::Connection::open_in_memory().expect("database");
        connection.execute_batch("CREATE TABLE libraries(id INTEGER PRIMARY KEY,paths TEXT); CREATE TABLE items(id INTEGER PRIMARY KEY,library_id INTEGER);
          CREATE TABLE files(id INTEGER PRIMARY KEY,item_id INTEGER,path TEXT,size INTEGER,mtime INTEGER); CREATE TABLE settings(key TEXT,value TEXT);
          CREATE TABLE job_leases(resource TEXT PRIMARY KEY,owner_node_id TEXT,fence INTEGER,revision INTEGER,expires_at_ms INTEGER,updated_at_ms INTEGER);
          CREATE TABLE offline_packages(id TEXT PRIMARY KEY,node_id TEXT,file_id INTEGER,source_size INTEGER,source_mtime INTEGER,claim_generation INTEGER,state TEXT,expires_at INTEGER);
          CREATE TABLE background_storage_domains(library_id INTEGER,root_path TEXT,domain_id TEXT);
          CREATE TABLE background_jobs(id TEXT PRIMARY KEY,kind TEXT,state TEXT,fence INTEGER,owner_node_id TEXT,owner_boot_id TEXT,claim_id TEXT,lease_expires_ms INTEGER,priority INTEGER DEFAULT 0,result_ref TEXT,revision INTEGER NOT NULL DEFAULT 0,updated_at_ms INTEGER NOT NULL DEFAULT 0);
          CREATE TABLE background_job_commands(id TEXT PRIMARY KEY,operation TEXT,request_json TEXT,result_json TEXT);
          CREATE TABLE background_job_waiters(request_scope TEXT,request_id TEXT,state TEXT,updated_at_ms INTEGER,request_digest TEXT,job_id TEXT,consumer_kind TEXT,consumer_ref TEXT,priority INTEGER,deadline_ms INTEGER,target_node_id TEXT,retry_deadline_ms INTEGER NOT NULL DEFAULT 0,last_error_code TEXT,result_ref TEXT,PRIMARY KEY(request_scope,request_id));
          CREATE TABLE media_session_requests(user_id INTEGER,playback_id TEXT,incarnation_id TEXT,state TEXT,claim_expires_at_ms INTEGER);
          CREATE TABLE media_sessions(user_id INTEGER,playback_id TEXT,incarnation_id TEXT,state TEXT,lease_expires_at_ms INTEGER,recipe_json TEXT);
          CREATE TABLE media_playback_pointers(user_id INTEGER,playback_id TEXT,current_incarnation_id TEXT);
          CREATE TABLE background_job_reservations(resource_key TEXT,slot INTEGER,job_id TEXT,fence INTEGER,expires_at_ms INTEGER,PRIMARY KEY(resource_key,slot));
          CREATE TABLE analysis_requests(request_id TEXT PRIMARY KEY,owner_node_id TEXT,fence INTEGER,state TEXT,cancel_requested INTEGER,lease_expires_ms INTEGER,
            requested_generation TEXT,file_id INTEGER,source_size INTEGER,source_mtime INTEGER,priority TEXT,trigger TEXT,updated_at_ms INTEGER,force_rebuild INTEGER,component TEXT,pipeline_version TEXT NOT NULL DEFAULT '',video_identity TEXT NOT NULL DEFAULT '',last_error_code TEXT,result_cache_key TEXT);
          CREATE TABLE analysis_attempts(request_id TEXT,attempt INTEGER,claim_node_id TEXT,claim_epoch INTEGER,claim_expires_at_ms INTEGER,phase TEXT,started_at_ms INTEGER,phase_updated_at_ms INTEGER,terminal_code TEXT,PRIMARY KEY(request_id,claim_epoch));
          CREATE TABLE analysis_source_reservations(resource_key TEXT,request_id TEXT,fence INTEGER,expires_at_ms INTEGER,PRIMARY KEY(request_id,resource_key));
          CREATE VIEW analysis_required_resources AS SELECT request_id,'source_io' AS resource_key FROM analysis_requests;
          INSERT INTO libraries VALUES(1,'[\"/media\"]'); INSERT INTO items VALUES(1,1);INSERT INTO files(id,item_id,path,size,mtime) VALUES(1,1,'/media/movie.mkv',100,1);").expect("existing arbiter");
        connection
            .execute_batch(SOURCE_ARBITRATION_SCHEMA)
            .expect("same new schema as both backends");
        connection
            .execute_batch(super::super::analysis_coordination::SCHEMA)
            .expect("metadata role protocol");
        connection.execute_batch("ALTER TABLE background_job_waiters ADD COLUMN created_at_ms INTEGER NOT NULL DEFAULT 0;
          ALTER TABLE files ADD COLUMN probe_json TEXT;
          ALTER TABLE analysis_requests ADD COLUMN created_at_ms INTEGER NOT NULL DEFAULT 0;
          CREATE VIEW background_job_required_resources AS SELECT id AS job_id,'source_io' AS resource_key FROM background_jobs;
          ALTER TABLE background_jobs ADD COLUMN payload_json TEXT NOT NULL DEFAULT '{}';
          ALTER TABLE background_jobs ADD COLUMN retry_deadline_ms INTEGER NOT NULL DEFAULT 0;
          ALTER TABLE background_jobs ADD COLUMN created_at_ms INTEGER NOT NULL DEFAULT 0;
          CREATE TABLE background_library_requests(request_id TEXT,job_id TEXT,input_json TEXT,result_json TEXT);
          CREATE TABLE users(id INTEGER PRIMARY KEY,is_admin INTEGER);
          CREATE TABLE subtitle_translation_operations(id TEXT,operation_epoch INTEGER,file_id INTEGER,stopped INTEGER,state TEXT,target_node_id TEXT,preparation_job_id TEXT,source_json TEXT,profile_json TEXT,asset_id TEXT);
          CREATE TABLE subtitle_translation_demands(id TEXT,operation_id TEXT,operation_epoch INTEGER,user_id INTEGER,released INTEGER,expires_at_ms INTEGER,position_ms INTEGER,playback_rate REAL,continuity_id TEXT);
          CREATE TABLE subtitle_translation_range_continuities(job_id TEXT,fence INTEGER,demand_id TEXT,continuity_id TEXT);
          CREATE TABLE subtitle_translation_assets(id TEXT,retired_at_ms INTEGER,source_json TEXT,profile_json TEXT);").expect("dispatch turn dependencies");
        super::super::source_leases::install_for_fixture(&connection);
        // This fixture keeps only the source-arbitration dependencies. Install
        // the same family table, handlers and receipt projection as v160.
        for sql in super::super::background_job_dispatch::SCHEMA.split("-- next statement") {
            let sql = sql.trim();
            if sql.starts_with("CREATE TABLE background_job_source_commands")
                || sql.split_once("BEGIN").is_some_and(|(head, _)| {
                    head.contains(" ON background_job_source_commands")
                        || head.contains("CREATE TRIGGER job_dispatch_source_lease_receipt_")
                })
                || sql.starts_with("CREATE VIEW job_dispatch_service_scopes")
            {
                connection
                    .execute_batch(sql)
                    .expect("source dispatch fixture");
            }
        }
        // These contracts insert running jobs directly rather than claiming
        // them; give each the lease its claim would have written.
        connection.execute_batch("CREATE TRIGGER fixture_claimed_job_lease AFTER INSERT ON background_jobs WHEN NEW.state='running' BEGIN
            INSERT OR IGNORE INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
            VALUES('job:'||NEW.id||':'||NEW.fence,'job',NEW.id,NEW.fence,NEW.owner_node_id,'{}','[\"source_io\"]','active',NEW.updated_at_ms,NEW.updated_at_ms,NEW.lease_expires_ms); END;").expect("claimed job leases");
        SourceSql(Mutex::new(connection))
    }
    #[tokio::test]
    async fn placement_source_pressure_requires_a_matching_stamp_and_distinct_common_holders() {
        use SourcePlacementPressure::{
            BackgroundReaderSlotsHeld, ForegroundWindowProtected, Unknown,
        };

        let store = fixture();
        {
            let connection = store.0.lock().expect("connection");
            connection
                .execute_batch(
                    "INSERT INTO background_storage_domains VALUES(1,'/media','disk-a');
                     INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,
                        resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
                     SELECT 'job:same:1','job','same',1,'node-a','{}',json_group_array(resource_key),
                        'active',1,1,2000 FROM source_lease_file_resources WHERE file_id=1;
                     INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,
                        resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
                     VALUES('job:separate:1','job','separate',1,'node-a','{}',
                        '[\"source_io:other\"]','active',1,1,2000);",
                )
                .expect("one distinct matching owner despite aliases");
        }
        assert_eq!(
            placement_source_pressure(&store, 1, 100, 1, 1000)
                .await
                .expect("current requested source pressure"),
            Unknown
        );
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,
                    resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
                 SELECT 'job:shared:1','job','shared',1,'node-b','{}',json_group_array(resource_key),
                    'active',1,1,2000 FROM source_lease_file_resources WHERE file_id=1",
                [],
            )
            .expect("other shared owner");
        assert_eq!(
            placement_source_pressure(&store, 1, 100, 1, 1000)
                .await
                .expect("current requested source pressure"),
            BackgroundReaderSlotsHeld,
        );
        assert_eq!(
            placement_source_pressure(&store, 1, 100, 2, 1000)
                .await
                .expect("current requested source pressure"),
            Unknown
        );
        assert_eq!(
            placement_source_pressure(&store, 1, 100, 1, 62_001)
                .await
                .expect("current requested source pressure"),
            Unknown
        );

        let token = register_foreground(
            &store,
            owner(ForegroundSourcePolicy::Rolling),
            62_001,
            63_000,
        )
        .await
        .expect("register foreground source")
        .expect("original owner");
        assert_eq!(
            placement_source_pressure(&store, 1, 100, 1, 62_002)
                .await
                .expect("current requested source pressure"),
            ForegroundWindowProtected,
        );
        assert!(release_foreground(&store, token, 62_003)
            .await
            .expect("retire unused source owner"));
        assert_eq!(
            placement_source_pressure(&store, 1, 100, 1, 62_004)
                .await
                .expect("current requested source pressure"),
            Unknown
        );
    }

    fn coordinator_fixture() -> (
        SourceSql,
        super::super::analysis_coordination::AnalysisCoordinationSource,
    ) {
        let store = fixture();
        {
            let connection = store.0.lock().expect("connection");
            connection.execute_batch("ALTER TABLE analysis_requests ADD COLUMN attempts INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE analysis_requests ADD COLUMN not_before_ms INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE analysis_requests ADD COLUMN expected_predecessor_generation TEXT NOT NULL DEFAULT '';
              ALTER TABLE analysis_requests ADD COLUMN target_node_id TEXT NOT NULL DEFAULT 'worker';
              ").expect("coordinator fixture columns");
        }
        let source = super::super::analysis_coordination::AnalysisCoordinationSource {
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
            origin_node_id: "worker".into(),
            object_version: "held-origin-one".into(),
            video_identity: "a".repeat(16),
            contract_version: 1,
            requested_generation: "source-contract-generation".into(),
        };
        {
            let connection = store.0.lock().expect("connection");
            connection.execute("INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,video_identity,requested_generation,priority,trigger,state,fence,attempts,not_before_ms,updated_at_ms,cancel_requested,force_rebuild) VALUES('coordinator',1,100,1,'fragment_index',?1,?2,?3,'normal','background','queued',0,0,0,1000,0,0)",rusqlite::params![source.pipeline_marker(),source.video_marker(),source.requested_generation]).expect("queued coordinator");
        }
        (store, source)
    }

    #[tokio::test]
    async fn metadata_coordination_never_reserves_or_borrows_physical_input() {
        use super::super::analysis_coordination as coordinator;
        let (store, source) = coordinator_fixture();
        coordinator::establish(&store, "coordinator", source.clone(), 1000)
            .await
            .expect("establish")
            .expect("role");
        {
            let connection = store.0.lock().expect("connection");
            connection.execute("INSERT INTO source_leases VALUES('analysis:peer-one:1','analysis','peer-one',1,'worker','{}','[\"source_io\"]','active',NULL,1,1,30000)",[]).expect("peer one");
            connection.execute("INSERT INTO source_leases VALUES('analysis:peer-two:1','analysis','peer-two',1,'worker','{}','[\"source_io\"]','active',NULL,1,1,30000)",[]).expect("peer two");
        }
        let claim = coordinator::claim(
            &store,
            "coordinator",
            source.clone(),
            "worker",
            0,
            1000,
            30000,
        )
        .await
        .expect("claim")
        .expect("metadata claim with busy source");
        let count: i64 = store
            .0
            .lock()
            .expect("connection")
            .query_row(
                "SELECT count(*) FROM analysis_source_reservations WHERE request_id='coordinator'",
                [],
                |row| row.get(0),
            )
            .expect("count");
        assert_eq!(
            count, 0,
            "metadata claim cannot double-charge the foreground input"
        );
        assert!(
            coordinator::begin_phase(&store, claim.clone(), source.clone(), 0, 1000)
                .await
                .expect("capacity decision")
                .is_none()
        );
        assert!(matches!(
            register_background_typed(&store, claim.physical_owner(), 1000)
                .await
                .expect("generic registration"),
            BackgroundSourceRegistration::LostOwnership
        ));
        assert!(
            claim_background_service(&store, claim.physical_owner(), 1000)
                .await
                .expect("generic service")
                .is_none()
        );
        let mut another_object = source;
        another_object.object_version = "same-size-same-mtime-other-object".into();
        assert!(
            coordinator::begin_phase(&store, claim, another_object, 0, 1000)
                .await
                .expect("source decision")
                .is_none()
        );
    }

    async fn v3_seeded_head_fixture() -> (
        SourceSql,
        super::super::analysis_coordination::AnalysisCoordinationSource,
        super::super::analysis_coordination::AnalysisCoordinationClaim,
        String,
    ) {
        use super::super::{
            analysis_coordination as coordinator, background_jobs::BackgroundJobStore,
        };
        let (store, source) = coordinator_fixture();
        coordinator::establish(&store, "coordinator", source.clone(), 1000)
            .await
            .expect("establish role");
        let claim = coordinator::claim(
            &store,
            "coordinator",
            source.clone(),
            "worker",
            0,
            1000,
            30000,
        )
        .await
        .expect("metadata claim")
        .expect("current owner");
        let head = store
            .ensure_copy_index_v3_head("catalogue", source.clone(), claim.clone(), 1000)
            .await
            .expect("seed current metadata head")
            .expect("pending head");
        assert_eq!(
            head.state,
            super::super::copy_index_v3::CopyIndexV3HeadState::Pending
        );
        store.0.lock().expect("connection").execute(
            "UPDATE copy_index_v3_heads SET state='healthy',head_epoch=7,contract_key=?1,blob_sha256=?2,published_generation=desired_generation WHERE source_key=?3",
            rusqlite::params!["c".repeat(64),"b".repeat(64),head.source_key],
        ).expect("fixture established published head");
        (store, source, claim, head.source_key)
    }

    async fn v3_repair_head_claim(
        store: &SourceSql,
        original: &super::super::analysis_coordination::AnalysisCoordinationSource,
        expected_epoch: i64,
        bad_blob: &str,
    ) -> (
        super::super::analysis_coordination::AnalysisCoordinationSource,
        super::super::analysis_coordination::AnalysisCoordinationClaim,
    ) {
        use super::super::{analysis_coordination as coordinator, copy_index_v3};
        let mut source = original.clone();
        let key =
            copy_index_v3::copy_index_v3_source_key("catalogue", &source).expect("source key");
        source.requested_generation =
            copy_index_v3::copy_index_v3_rebuild_generation(&key, bad_blob, expected_epoch)
                .expect("deterministic successor");
        {
            let connection = store.0.lock().expect("connection");
            connection.execute("UPDATE analysis_requests SET state='ready',owner_node_id=NULL,lease_expires_ms=NULL WHERE request_id='coordinator'",[]).expect("old request completed, never revived");
            connection.execute("INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,video_identity,requested_generation,priority,trigger,state,fence,attempts,not_before_ms,updated_at_ms,cancel_requested,force_rebuild) VALUES('repair',1,100,1,'fragment_index',?1,?2,?3,'forced','background','queued',0,0,0,1000,0,1)",rusqlite::params![source.pipeline_marker(),source.video_marker(),source.requested_generation]).expect("new repair request");
        }
        coordinator::establish(store, "repair", source.clone(), 1000)
            .await
            .expect("new repair role");
        let claim = coordinator::claim(store, "repair", source.clone(), "worker", 0, 1000, 30000)
            .await
            .expect("repair claim")
            .expect("new generation metadata owner");
        (source, claim)
    }

    #[tokio::test]
    async fn v3_head_seed_read_and_existing_pointer_require_current_metadata_scope() {
        use super::super::{
            background_jobs::BackgroundJobStore, copy_index_v3::CopyIndexV3HeadState,
        };
        let (store, source, claim, key) = v3_seeded_head_fixture().await;
        let before = store
            .copy_index_v3_head(&key)
            .await
            .expect("read valid head")
            .expect("healthy head");
        let mut stale = claim.clone();
        stale.fence += 1;
        assert!(store
            .ensure_copy_index_v3_head("other", source.clone(), stale, 1001)
            .await
            .expect("stale fence refused")
            .is_none());
        let mut other_object = source.clone();
        other_object.object_version = "different object".into();
        assert!(store
            .ensure_copy_index_v3_head("catalogue", other_object, claim.clone(), 1001)
            .await
            .expect("unowned object refused")
            .is_none());
        store.0.lock().expect("connection").execute("INSERT INTO settings(key,value) VALUES('internal.cluster_job_owner_removed.worker','true')",[]).expect("removed owner");
        assert!(store
            .ensure_copy_index_v3_head("other", source.clone(), claim.clone(), 1001)
            .await
            .expect("removed owner refused")
            .is_none());
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "DELETE FROM settings WHERE key='internal.cluster_job_owner_removed.worker'",
                [],
            )
            .expect("restore fixture owner");
        let (repair_source, repair) =
            v3_repair_head_claim(&store, &source, 7, &"b".repeat(64)).await;
        assert_eq!(
            store
                .ensure_copy_index_v3_head("catalogue", repair_source, repair, 1001)
                .await
                .expect("current successor may observe")
                .expect("existing head"),
            before,
            "seed must not change old desired generation, epoch, healthy pointers or time"
        );
        assert!(store
            .ensure_copy_index_v3_head("catalogue", source, claim, 1001)
            .await
            .expect("ready owner cannot be revived")
            .is_none());
        {
            let connection = store.0.lock().expect("connection");
            assert_eq!(
                connection
                    .query_row(
                        "SELECT count(*) FROM source_leases WHERE owner_kind!='playback'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .expect("physical custody"),
                0
            );
            assert_eq!(connection.query_row("SELECT count(*) FROM analysis_source_reservations WHERE request_id IN ('coordinator','repair')",[],|row|row.get::<_,i64>(0)).expect("source reservations"),0);
            connection
                .execute(
                    "UPDATE copy_index_v3_heads SET raw_video_identity=?1 WHERE source_key=?2",
                    rusqlite::params!["d".repeat(16), key],
                )
                .expect("fixture corrupts identity tuple");
        }
        assert!(
            store.copy_index_v3_head(&key).await.is_err(),
            "decoded head must validate source-key binding"
        );
        assert_eq!(before.state, CopyIndexV3HeadState::Healthy);
    }

    #[tokio::test]
    async fn v3_head_quarantine_is_atomic_convergent_and_keeps_the_bad_pointer() {
        use super::super::{
            background_jobs::{BackgroundJobStore, QuarantineCopyIndexV3Head},
            copy_index_v3::CopyIndexV3HeadState,
        };
        let (store, source, old_claim, key) = v3_seeded_head_fixture().await;
        let other = store
            .ensure_copy_index_v3_head("unrelated", source.clone(), old_claim, 1000)
            .await
            .expect("other namespace")
            .expect("other head");
        let (source, claim) = v3_repair_head_claim(&store, &source, 7, &"b".repeat(64)).await;
        let input = QuarantineCopyIndexV3Head {
            catalog_namespace: "catalogue".into(),
            source,
            claim,
            expected_epoch: 7,
            bad_blob_sha256: "b".repeat(64),
            code: "bad_blob".into(),
            now_ms: 1001,
        };
        store.0.lock().expect("connection").execute_batch("CREATE TEMP TRIGGER reject_fixture_quarantine BEFORE UPDATE ON copy_index_v3_heads WHEN NEW.state='quarantined' BEGIN SELECT RAISE(ABORT,'fixture refuses head update'); END;").expect("atomicity fault");
        assert!(store
            .quarantine_copy_index_v3_head(input.clone())
            .await
            .is_err());
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT count(*) FROM copy_index_v3_quarantines",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("rolled back ledger"),
            0
        );
        assert_eq!(
            store
                .copy_index_v3_head(&key)
                .await
                .expect("unchanged head")
                .expect("head")
                .state,
            CopyIndexV3HeadState::Healthy
        );
        store
            .0
            .lock()
            .expect("connection")
            .execute_batch("DROP TRIGGER reject_fixture_quarantine")
            .expect("remove fixture fault");
        assert!(store
            .quarantine_copy_index_v3_head(input.clone())
            .await
            .expect("exact current repair claim"));
        let mut replay = input.clone();
        replay.code = "different_observer_code".into();
        replay.now_ms = 1002;
        assert!(store
            .quarantine_copy_index_v3_head(replay)
            .await
            .expect("convergent exact replay"));
        let quarantined = store
            .copy_index_v3_head(&key)
            .await
            .expect("quarantined metadata")
            .expect("head");
        assert_eq!(quarantined.state, CopyIndexV3HeadState::Quarantined);
        assert_eq!(
            quarantined.desired_generation,
            input.source.requested_generation
        );
        assert_eq!(quarantined.head_epoch, 7);
        assert_eq!(quarantined.blob_sha256, Some("b".repeat(64)));
        assert_eq!(quarantined.contract_key, Some("c".repeat(64)));
        assert_eq!(quarantined.updated_at_ms, 1001);
        assert_eq!(
            store
                .copy_index_v3_head(&other.source_key)
                .await
                .expect("unrelated head")
                .expect("present"),
            other
        );
        let mut stale = input;
        stale.claim.fence += 1;
        assert!(!store
            .quarantine_copy_index_v3_head(stale)
            .await
            .expect("replay still needs live exact owner"));
        let connection = store.0.lock().expect("connection");
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM copy_index_v3_quarantines",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("one ledger row"),
            1
        );
        assert_eq!(
            connection
                .query_row("SELECT code FROM copy_index_v3_quarantines", [], |row| {
                    row.get::<_, String>(0)
                })
                .expect("first code retained"),
            "bad_blob"
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT state FROM analysis_requests WHERE request_id='coordinator'",
                    [],
                    |row| row.get::<_, String>(0)
                )
                .expect("old request remains completed"),
            "ready"
        );
    }

    #[tokio::test]
    async fn v3_head_quarantine_rejects_stale_head_and_metadata_owners_without_mutation() {
        use super::super::background_jobs::{BackgroundJobStore, QuarantineCopyIndexV3Head};
        for refusal in [
            "epoch", "blob", "fence", "lease", "removed", "file", "ready",
        ] {
            let (store, original, _, key) = v3_seeded_head_fixture().await;
            let epoch = if refusal == "epoch" { 8 } else { 7 };
            let blob = if refusal == "blob" {
                "d".repeat(64)
            } else {
                "b".repeat(64)
            };
            let (source, claim) = v3_repair_head_claim(&store, &original, epoch, &blob).await;
            let before = store
                .copy_index_v3_head(&key)
                .await
                .expect("before")
                .expect("head");
            let mut input = QuarantineCopyIndexV3Head {
                catalog_namespace: "catalogue".into(),
                source,
                claim,
                expected_epoch: epoch,
                bad_blob_sha256: blob,
                code: "bad_blob".into(),
                now_ms: 1001,
            };
            match refusal {
                "fence" => input.claim.fence += 1,
                "lease" => {
                    store.0.lock().expect("connection").execute("UPDATE analysis_requests SET lease_expires_ms=1001 WHERE request_id='repair'",[]).expect("expired owner");
                }
                "removed" => {
                    store.0.lock().expect("connection").execute("INSERT INTO settings(key,value) VALUES('internal.cluster_job_owner_removed.worker','true')",[]).expect("removed owner");
                }
                "file" => {
                    store
                        .0
                        .lock()
                        .expect("connection")
                        .execute("UPDATE files SET size=101 WHERE id=1", [])
                        .expect("source replaced");
                }
                "ready" => {
                    store
                        .0
                        .lock()
                        .expect("connection")
                        .execute(
                            "UPDATE analysis_requests SET state='ready' WHERE request_id='repair'",
                            [],
                        )
                        .expect("claim completed");
                }
                _ => {}
            }
            assert!(
                !store
                    .quarantine_copy_index_v3_head(input)
                    .await
                    .expect("ordinary guard refusal"),
                "{refusal}"
            );
            assert_eq!(
                store
                    .copy_index_v3_head(&key)
                    .await
                    .expect("after")
                    .expect("same head"),
                before,
                "{refusal}"
            );
            assert_eq!(
                store
                    .0
                    .lock()
                    .expect("connection")
                    .query_row(
                        "SELECT count(*) FROM copy_index_v3_quarantines",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .expect("no ledger mutation"),
                0,
                "{refusal}"
            );
        }
    }

    #[tokio::test]
    async fn source_attestation_is_bound_immutable_and_survives_phase_close() {
        use super::super::{
            analysis_coordination as coordinator, background_jobs::BackgroundJobStore,
            copy_index_v3::CopyIndexSourceAttestation,
        };

        let (store, source) = coordinator_fixture();
        // A local play's request id grows when encoded into the physical lease.
        let request_id = "a".repeat(64);
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "UPDATE analysis_requests SET request_id=?1 WHERE request_id='coordinator'",
                [&request_id],
            )
            .expect("local play request");
        coordinator::establish(&store, &request_id, source.clone(), 1000)
            .await
            .expect("establish");
        let claim = coordinator::claim(
            &store,
            &request_id,
            source.clone(),
            "worker",
            0,
            1000,
            30000,
        )
        .await
        .expect("claim")
        .expect("claimed");
        let phase = coordinator::begin_phase(&store, claim, source.clone(), 0, 1000)
            .await
            .expect("begin")
            .expect("active phase");

        let receipt = |phase: &super::super::analysis_coordination::AnalysisPhysicalPhase,
                       hash: &str| {
            CopyIndexSourceAttestation {
                origin_node_id: phase.source.origin_node_id.clone(),
                file_id: phase.source.file_id,
                object_version: phase.source.object_version.clone(),
                source_size: phase.source.source_size,
                source_mtime: phase.source.source_mtime,
                source_sha256: hash.into(),
                regime_revision: 1,
                completed_at_ms: 999,
                analysis_request_id: phase.claim.request_id.clone(),
                analysis_fence: phase.claim.fence,
                phase_sequence: phase.phase_sequence,
                custody_id: phase.custody.custody_id.clone(),
            }
        };
        let original = receipt(&phase, &"a".repeat(64));
        assert!(store
            .record_copy_index_source_attestation(phase.clone(), original.clone(), 1000)
            .await
            .expect("record exact phase receipt"));
        assert!(store
            .record_copy_index_source_attestation(phase.clone(), original.clone(), 1000)
            .await
            .expect("exact replay is idempotent"));
        assert_eq!(
            store
                .copy_index_source_attestation("worker", 1, "held-origin-one")
                .await
                .expect("read receipt"),
            Some(original.clone())
        );

        let conflict = receipt(&phase, &"b".repeat(64));
        assert!(!store
            .record_copy_index_source_attestation(phase.clone(), conflict, 1000)
            .await
            .expect("conflicting hash cannot replace object receipt"));

        let mut wrong_stamp = original.clone();
        wrong_stamp.source_mtime += 1;
        assert!(store
            .record_copy_index_source_attestation(phase.clone(), wrong_stamp, 1000)
            .await
            .is_err());

        let mut wrong_uuid_phase = phase.clone();
        wrong_uuid_phase.custody.custody_id = uuid::Uuid::new_v4().to_string();
        let wrong_uuid = receipt(&wrong_uuid_phase, &"c".repeat(64));
        assert!(!store
            .record_copy_index_source_attestation(wrong_uuid_phase, wrong_uuid, 1000)
            .await
            .expect("wrong physical phase UUID rejected"));

        let mut wrong_fence_phase = phase.clone();
        wrong_fence_phase.claim.fence += 1;
        if let BackgroundSourceOwner::Analysis { fence, .. } = &mut wrong_fence_phase.custody.owner
        {
            *fence += 1;
        }
        let wrong_fence = receipt(&wrong_fence_phase, &"d".repeat(64));
        assert!(!store
            .record_copy_index_source_attestation(wrong_fence_phase, wrong_fence, 1000)
            .await
            .expect("wrong analysis fence rejected"));

        let mut wrong_sequence_phase = phase.clone();
        wrong_sequence_phase.phase_sequence += 1;
        let wrong_sequence = receipt(&wrong_sequence_phase, &"e".repeat(64));
        assert!(!store
            .record_copy_index_source_attestation(wrong_sequence_phase, wrong_sequence, 1000)
            .await
            .expect("wrong phase sequence rejected"));

        let settled_phase_receipt = receipt(&phase, &"f".repeat(64));
        assert!(!store
            .record_copy_index_source_attestation(phase.clone(), settled_phase_receipt, 1000)
            .await
            .expect("settled phase cannot mint or update"));
        assert!(
            release_background_custody(&store, phase.custody.clone(), 1000)
                .await
                .expect("release settled custody")
        );
        assert!(coordinator::finish_phase(&store, phase.clone())
            .await
            .expect("finish phase"));
        let finished_phase_receipt = receipt(&phase, &"9".repeat(64));
        assert!(!store
            .record_copy_index_source_attestation(phase.clone(), finished_phase_receipt, 1000)
            .await
            .expect("finished phase cannot update"));
        assert_eq!(
            store
                .copy_index_source_attestation("worker", 1, "held-origin-one")
                .await
                .expect("cached read-only receipt remains valid"),
            Some(original)
        );
    }

    /// Mutation: drop the `background_source_custody` clause from the
    /// orphaned-role sweep (a new node then clears a v1 node's coordinated
    /// phase every minute of the roll).
    #[tokio::test]
    async fn a_v1_nodes_phase_is_not_orphaned_while_its_custody_row_exists() {
        use super::super::analysis_coordination as coordinator;
        let (store, source) = coordinator_fixture();
        coordinator::establish(&store, "coordinator", source.clone(), 1000)
            .await
            .expect("establish");
        let claim = coordinator::claim(
            &store,
            "coordinator",
            source.clone(),
            "worker",
            0,
            1000,
            30000,
        )
        .await
        .expect("claim")
        .expect("claimed");
        coordinator::begin_phase(&store, claim, source, 0, 1000)
            .await
            .expect("begin")
            .expect("phase");
        // What a v1 binary writes: the phase names a custody UUID, and
        // the migration bridge writes its bounded lease in that transaction.
        let active = || {
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT active_custody_id FROM analysis_coordination_roles WHERE request_id='coordinator'",
                    [],
                    |row| row.get::<_, Option<String>>(0),
                )
                .expect("role")
        };
        store
            .0
            .lock()
            .expect("connection")
            .execute_batch(
                "DELETE FROM source_leases;
                 UPDATE analysis_coordination_roles SET active_custody_id='v1-custody' WHERE request_id='coordinator';
                 INSERT INTO background_source_custody(custody_id,owner_key,owner_json,resource_keys_json,owner_kind,work_id,fence,phase,started_at_ms,updated_at_ms,lease_expires_at_ms)
                   VALUES('v1-custody','analysis:v1','{\"kind\":\"analysis\",\"request_id\":\"coordinator\",\"node_id\":\"worker\",\"fence\":1}','[\"source_io\"]','analysis','coordinator',1,'active',1000,1000,31000);",
            )
            .expect("v1 phase");
        reap_expired_source_leases(&store, 2000)
            .await
            .expect("sweep");
        assert_eq!(
            active().as_deref(),
            Some("v1-custody"),
            "the live v1 row has a projected lease"
        );
        reap_expired_source_leases(&store, 100_000)
            .await
            .expect("expiry and grace elapsed");
        assert_eq!(active(), None, "a preserved v1 corpse cannot pin its role");
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT count(*) FROM background_source_custody WHERE custody_id='v1-custody'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("old writer still owns its row"),
            1
        );
        store
            .0
            .lock()
            .expect("connection")
            .execute("DELETE FROM background_source_custody", [])
            .expect("the v1 node released it");
        reap_expired_source_leases(&store, 100_001)
            .await
            .expect("sweep");
        assert_eq!(active(), None, "legacy cleanup does not restore the role");
    }

    #[tokio::test]
    async fn physical_phases_use_exact_incarnations_and_cannot_resurrect() {
        use super::super::analysis_coordination as coordinator;
        let (store, source) = coordinator_fixture();
        coordinator::establish(&store, "coordinator", source.clone(), 1000)
            .await
            .expect("establish");
        let claim = coordinator::claim(
            &store,
            "coordinator",
            source.clone(),
            "worker",
            0,
            1000,
            30000,
        )
        .await
        .expect("claim")
        .expect("claimed");
        let first = coordinator::begin_phase(&store, claim.clone(), source.clone(), 0, 1000)
            .await
            .expect("begin")
            .expect("first phase");
        let replay = coordinator::begin_phase(&store, claim.clone(), source.clone(), 0, 1000)
            .await
            .expect("replay")
            .expect("same phase");
        assert_eq!(first.custody.custody_id, replay.custody.custody_id);
        assert!(coordinator::phase_current(&store, &first, 1000)
            .await
            .expect("current"));
        assert!(claim_analysis_phase_service(&store, &first, 1000)
            .await
            .expect("exact service")
            .is_some());
        // The owner closes the phase once its reads joined: the lease goes
        // in the same transaction, with no separate release before it.
        assert!(coordinator::finish_phase(&store, first.clone())
            .await
            .expect("close phase"));
        assert!(
            !release_background_custody(&store, first.custody.clone(), 1000)
                .await
                .expect("release after close"),
            "closing the phase deleted its lease"
        );
        assert!(
            coordinator::begin_phase(&store, claim.clone(), source.clone(), 0, 1000)
                .await
                .expect("stale registration")
                .is_none()
        );
        let second = coordinator::begin_phase(&store, claim, source, 1, 1000)
            .await
            .expect("next begin")
            .expect("second phase");
        assert_ne!(first.custody.custody_id, second.custody.custody_id);
        assert!(
            !release_background_custody(&store, first.custody.clone(), 1000)
                .await
                .expect("stale release")
        );
        assert!(!coordinator::phase_current(&store, &first, 1000)
            .await
            .expect("old phase"));
        assert!(claim_analysis_phase_service(&store, &first, 1000)
            .await
            .expect("old service")
            .is_none());
        assert_eq!(second.phase_sequence, 2);
    }

    #[tokio::test]
    async fn old_claims_and_reconciliation_cannot_acquire_or_rewrite_coordinator() {
        use super::super::analysis_coordination as coordinator;
        let (store, source) = coordinator_fixture();
        coordinator::establish(&store, "coordinator", source.clone(), 1000)
            .await
            .expect("establish");
        {
            let connection = store.0.lock().expect("connection");
            let engine = "b".repeat(64);
            let old_some:i64=connection.query_row("SELECT count(*) FROM analysis_requests WHERE state='queued' AND component<>'subtitle_source' AND (component<>'fragment_index' OR pipeline_version=?1)",[&engine],|row|row.get(0)).expect("old engine filter");
            assert_eq!(old_some, 0);
            let old_none=connection.execute("UPDATE analysis_requests SET state='running',owner_node_id='old',fence=fence+1,lease_expires_ms=30000 WHERE request_id='coordinator' AND state='queued'",[]).expect("old unversioned claim is ignored");
            assert_eq!(old_none, 0);
            let original =
                serde_json::json!({"request_id":"coordinator","fence":0,"updated_at_ms":1000})
                    .to_string();
            let replacement=serde_json::json!({"request_id":"old-replacement","source_size":100,"source_mtime":1,"pipeline_version":engine,"requested_generation":"old-generation","target_node_id":"worker"}).to_string();
            for statement in include_str!("analysis_reconcile.sql")
                .split("-- next\n")
                .filter(|sql| !sql.trim().is_empty())
            {
                connection
                    .execute(statement, rusqlite::params![original, replacement, 2000])
                    .expect("old reconciliation SQL");
            }
            let state: String = connection
                .query_row(
                    "SELECT state FROM analysis_requests WHERE request_id='coordinator'",
                    [],
                    |row| row.get(0),
                )
                .expect("state");
            assert_eq!(state, "queued");
            let clones: i64 = connection
                .query_row(
                    "SELECT count(*) FROM analysis_requests WHERE request_id='old-replacement'",
                    [],
                    |row| row.get(0),
                )
                .expect("clones");
            assert_eq!(clones, 0);
            connection.execute("INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,video_identity,requested_generation,state,fence,cancel_requested,force_rebuild) VALUES('different-legacy',1,100,1,'fragment_index',?1,'different-recipe','different-source-generation','queued',0,0,0)",["c".repeat(64)]).expect("materially different legacy request remains admissible");
        }
        assert!(
            coordinator::claim(&store, "coordinator", source, "worker", 0, 1000, 30000)
                .await
                .expect("new protocol")
                .is_some()
        );
    }

    fn owner(policy: ForegroundSourcePolicy) -> ForegroundSourceOwner {
        ForegroundSourceOwner {
            owner_id: uuid::Uuid::new_v4().to_string(),
            lifetime_id: "original-gesture".into(),
            session_incarnation: uuid::Uuid::new_v4().to_string(),
            producer_attempt: "producer-1".into(),
            node_id: "worker".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
            source_generation: "source-generation".into(),
            policy,
        }
    }
    fn sharing(version: u64, lead: u64, now_ms: i64) -> ForegroundSourceProjection {
        ForegroundSourceProjection {
            phase: ForegroundSourcePhase::Sharing,
            observation_version: version,
            observed_at_ms: now_ms,
            observation_expires_at_ms: now_ms + 1000,
            source_quiescent: true,
            contiguous_lead_ms: Some(lead),
            low_ms: Some(40),
            high_ms: Some(100),
            transfer_grant: None,
        }
    }
    fn seed_job(store: &SourceSql) -> super::super::background_jobs::JobToken {
        let token = super::super::background_jobs::JobToken {
            job_id: uuid::Uuid::new_v4().to_string(),
            node_id: "worker".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            fence: 1,
            revision: 1,
            lease_expires_ms: 30_000,
        };
        let connection = store.0.lock().expect("connection");
        connection
            .execute(
                "INSERT INTO background_jobs(id,kind,state,fence,owner_node_id,owner_boot_id,claim_id,lease_expires_ms) VALUES(?1,'library_scan','running',1,?2,?3,?4,30000)",
                rusqlite::params![token.job_id, token.node_id, token.boot_id, token.claim_id],
            )
            .expect("job");
        connection
            .execute(
                "INSERT INTO background_job_reservations SELECT 'source_io',COALESCE(MAX(slot),-1)+1,?1,1,30000 FROM background_job_reservations",
                [&token.job_id],
            )
            .expect("charged source");
        token
    }
    #[tokio::test]
    async fn typed_foreground_identity_roundtrips_through_projection_replay_and_join() {
        let store = fixture();
        let original =
            register_foreground(&store, owner(ForegroundSourcePolicy::Rolling), 1000, 2000)
                .await
                .expect("register exact owner")
                .expect("typed token");
        assert_eq!(
            resolve_foreground(&store, original.clone())
                .await
                .expect("resolve typed registration"),
            Some(original.clone())
        );
        let current =
            project_foreground(&store, original.clone(), sharing(1, 100, 1001), 1001, 2000)
                .await
                .expect("update exact owner")
                .expect("projected token");
        assert_eq!(
            resolve_foreground(&store, original.clone())
                .await
                .expect("resolve current revision"),
            Some(current.clone())
        );
        let mut wrong_attempt = current.clone();
        wrong_attempt.owner.producer_attempt = "another producer".into();
        assert!(!release_foreground(&store, wrong_attempt, 1002)
            .await
            .expect("wrong attempt cannot delete"));
        assert!(release_foreground(&store, current.clone(), 1003)
            .await
            .expect("exact deletion"));
        assert!(resolve_foreground(&store, current)
            .await
            .expect("row is retired")
            .is_none());
    }

    #[tokio::test]
    async fn committed_registration_with_lost_ack_replays_no_reader_exact_owner() {
        let store = fixture();
        let job = seed_job(&store);
        let owner = BackgroundSourceOwner::Job { token: job };
        let committed = register_background_custody(&store, owner.clone(), 1000)
            .await
            .expect("commit before lost reply")
            .expect("receipt");
        // The caller never receives `committed`, so no input can be armed.
        let recovered = register_background_typed(&store, owner, 1001)
            .await
            .expect("resolve exact owner");
        let BackgroundSourceRegistration::Registered(recovered) = recovered else {
            panic!("committed registration must resolve");
        };
        assert_eq!(recovered.custody_id, committed.custody_id);
        assert!(release_background_custody(&store, recovered, 1002)
            .await
            .expect("no-reader delete"));
    }

    #[test]
    fn analysis_phase_leases_keep_owner_and_sequence_across_the_receipt_limit() {
        let key = |n, fence| {
            background_owner_key(&BackgroundSourceOwner::Analysis {
                request_id: "a".repeat(n),
                node_id: "worker".into(),
                fence,
            })
            .expect("valid Analysis claim")
        };
        // analysis: + 2*55 hex bytes + :1:1 is 123 bytes. A longer fence
        // or sequence can cross the limit for the very same request.
        let owner = key(55, 1);
        let old = format!("{owner}:1");
        assert_eq!(analysis_phase_lease_id(&owner, 1), old);
        assert!(lease_of_owner(&old, &owner));
        for n in [55, 60, 64, 128] {
            let owner = key(n, i64::MAX);
            let legacy = format!("{owner}:{}", i64::MAX);
            let id = analysis_phase_lease_id(&owner, i64::MAX);
            assert!(legacy.len() > 128);
            assert!(id.len() <= 128);
            assert!(lease_of_owner(&id, &owner));
            assert!(lease_of_owner(&legacy, &owner));
            assert!(!lease_of_owner(&id, &key(n, i64::MAX - 1)));
            assert_ne!(id, analysis_phase_lease_id(&owner, i64::MAX - 1));
        }
    }

    #[test]
    fn analysis_source_owner_preserves_bounded_queue_identity_and_fence_isolation() {
        let request_id = "a".repeat(64);
        let request_id = request_id.as_str();
        let owner = |request: &str, node: &str, fence| BackgroundSourceOwner::Analysis {
            request_id: request.into(),
            node_id: node.into(),
            fence,
        };
        let key = background_owner_key(&owner(request_id, "worker", 7))
            .expect("digest ID is a queue identifier");
        // A fence names one claim, so the lease id is request and fence; the
        // node is the claim's, never a second identity.
        for other in [
            owner(&"b".repeat(64), "worker", 7),
            owner(request_id, "worker", 8),
        ] {
            assert_ne!(key, background_owner_key(&other).expect("distinct owner"));
        }
        for valid in [
            "request with spaces",
            "../request/control:part?name='quoted'",
            "字幕 / demande",
            "request\0suffix\ncontrol",
            &"é".repeat(32),
            &"opaque / legacy ".repeat(8),
            &"é".repeat(64),
        ] {
            assert!(background_owner_key(&owner(valid, "worker", 7)).is_ok());
        }
        assert!(
            !super::super::fragment_index_cluster::new_analysis_request_id_is_valid(
                &"a".repeat(65)
            )
        );
        assert!(
            super::super::fragment_index_cluster::new_analysis_request_id_is_valid(&"é".repeat(32))
        );
        assert!(
            super::super::fragment_index_cluster::analysis_request_id_is_valid(&"é".repeat(64))
        );
        for invalid in [
            owner("", "worker", 7),
            owner(&"a".repeat(129), "worker", 7),
            owner(&"é".repeat(65), "worker", 7),
            owner(request_id, "", 7),
            owner(request_id, "worker", 0),
            owner(request_id, "worker", -1),
        ] {
            assert!(background_owner_key(&invalid).is_err());
        }
    }

    #[tokio::test]
    async fn foreground_source_hysteresis_requires_all_owners_and_stale_custody_stays_charged() {
        let store = fixture();
        let job = seed_job(&store);
        let background = BackgroundSourceOwner::Job { token: job };
        let first = register_foreground(&store, owner(ForegroundSourcePolicy::Rolling), 1000, 2000)
            .await
            .expect("register")
            .expect("token");
        assert!(!background_may_continue(&store, background.clone(), 1001)
            .await
            .expect("pressure"));
        let first = project_foreground(&store, first, sharing(1, 50, 1002), 1002, 2000)
            .await
            .expect("project")
            .expect("token");
        assert!(!background_may_continue(&store, background.clone(), 1003)
            .await
            .expect("below high"));
        let first = project_foreground(&store, first, sharing(2, 100, 1004), 1004, 2000)
            .await
            .expect("high")
            .expect("token");
        assert!(background_may_continue(&store, background.clone(), 1005)
            .await
            .expect("sharing"));
        let second =
            register_foreground(&store, owner(ForegroundSourcePolicy::Rolling), 1006, 1100)
                .await
                .expect("overlap")
                .expect("second owner");
        assert!(!background_may_continue(&store, background.clone(), 1007)
            .await
            .expect("domain conjunction"));
        assert!(!background_may_continue(&store, background.clone(), 1200)
            .await
            .expect("expired physical custody remains"));
        assert!(release_foreground(&store, second, 1201)
            .await
            .expect("exact settled custody"));
        assert!(background_may_continue(&store, background.clone(), 1202)
            .await
            .expect("remaining fresh sharing owner"));
        assert!(background_may_continue(&store, background, 2005)
            .await
            .expect("quiescent demand expires without reviving active reads"));
        assert!(release_foreground(&store, first, 2006)
            .await
            .expect("release"));
    }
    #[tokio::test]
    async fn background_source_pause_preserves_fence_and_keys_until_atomic_resume() {
        let store = fixture();
        let job = seed_job(&store);
        assert!(pause_background(&store, job.clone(), 1000)
            .await
            .expect("verified pause"));
        assert!(pause_background(&store, job.clone(), 1001)
            .await
            .expect("pause replay"));
        {
            let connection = store.0.lock().expect("connection");
            assert_eq!(
                connection
                    .query_row(
                        "SELECT count(*) FROM background_job_reservations",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .expect("occupancy"),
                0
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT resource_keys_json FROM background_source_pauses",
                        [],
                        |row| row.get::<_, String>(0)
                    )
                    .expect("fixed keys"),
                "[\"source_io\"]"
            );
        }
        let foreground =
            register_foreground(&store, owner(ForegroundSourcePolicy::Transfer), 1002, 2000)
                .await
                .expect("immediate foreground overlap")
                .expect("foreground");
        let writes = || store.0.lock().expect("connection").total_changes();
        let before = writes();
        assert!(!resume_background(&store, job.clone(), 1003)
            .await
            .expect("resume blocked"));
        assert_eq!(writes(), before, "a refused resume writes nothing");
        let mut stale = job.clone();
        stale.fence += 1;
        assert!(!resume_background(&store, stale, 1003)
            .await
            .expect("wrong fence"));
        release_foreground(&store, foreground, 1004)
            .await
            .expect("foreground settled");
        assert!(resume_background(&store, job.clone(), 1005)
            .await
            .expect("readmit before SIGCONT"));
        assert!(resume_background(&store, job, 1006)
            .await
            .expect("lost acknowledgement replay"));
        let connection = store.0.lock().expect("connection");
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM background_job_reservations",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("charged"),
            1
        );
        assert_eq!(
            connection
                .query_row(
                    "SELECT count(*) FROM background_job_source_commands",
                    [],
                    |row| { row.get::<_, i64>(0) }
                )
                .expect("bounded commands"),
            0
        );
    }
    #[test]
    fn transfer_service_grants_are_finite_and_unknown_supply_is_explicitly_unqualified() {
        let mut projection = ForegroundSourceProjection::startup(1000);
        projection.phase = ForegroundSourcePhase::TransferService;
        projection.observation_version = 1;
        projection.observation_expires_at_ms = 6000;
        projection.transfer_grant = Some(SourceServiceGrant {
            epoch_id: 0,
            starts_at_ms: 0,
            expires_at_ms: 5000,
            foreground_bytes: 2 * 1_048_576,
            background_bytes: 1_048_576,
            foreground_floor_bps: None,
            supply_floor_bps: None,
            service_class: SourceServiceClass::WeightedUnqualified,
        });
        assert!(projection.valid(&ForegroundSourcePolicy::Transfer, 1001));
        projection
            .transfer_grant
            .as_mut()
            .expect("grant")
            .expires_at_ms = 6001;
        assert!(!projection.valid(&ForegroundSourcePolicy::Transfer, 1001));
        projection
            .transfer_grant
            .as_mut()
            .expect("grant")
            .expires_at_ms = 6000;
        projection
            .transfer_grant
            .as_mut()
            .expect("grant")
            .service_class = SourceServiceClass::Measured;
        assert!(
            !projection.valid(&ForegroundSourcePolicy::Transfer, 1001),
            "a measured supply claim needs actual floors"
        );
    }
    #[test]
    fn source_extension_shape_covers_owner_views_pause_triggers_and_checkpoint_boundary() {
        let objects = source_arbitration_objects().expect("canonical SQL");
        for name in [
            "foreground_source_owners",
            "foreground_source_permissions",
            "background_source_pauses",
            "background_source_resume_effects",
            "analysis_source_checkpoints",
        ] {
            assert!(
                objects.iter().any(|(candidate, _)| candidate == name),
                "missing {name}"
            );
        }
    }
    fn owner_for_overlap() -> ForegroundSourceOwner {
        owner(ForegroundSourcePolicy::Transfer)
    }
    #[tokio::test]
    async fn background_epoch_budget_is_shared_declared_headroom_not_a_per_reader_minimum() {
        let store = fixture();
        let a = BackgroundSourceOwner::Job {
            token: seed_job(&store),
        };
        let b = BackgroundSourceOwner::Job {
            token: seed_job(&store),
        };
        register_background_custody(&store, a.clone(), 1000)
            .await
            .expect("first custody")
            .expect("first");
        register_background_custody(&store, b.clone(), 1000)
            .await
            .expect("second custody")
            .expect("second");
        let foreground =
            register_foreground(&store, owner(ForegroundSourcePolicy::Transfer), 1000, 10000)
                .await
                .expect("foreground")
                .expect("token");
        let mut service = ForegroundSourceProjection::startup(1001);
        service.phase = ForegroundSourcePhase::TransferService;
        service.observation_version = 1;
        service.observation_expires_at_ms = 5000;
        service.transfer_grant = Some(SourceServiceGrant {
            epoch_id: 0,
            starts_at_ms: 0,
            expires_at_ms: 5000,
            foreground_bytes: 16 * 1048576,
            background_bytes: 8 * 1048576,
            foreground_floor_bps: None,
            supply_floor_bps: None,
            service_class: SourceServiceClass::WeightedUnqualified,
        });
        project_foreground(&store, foreground, service, 1001, 10000)
            .await
            .expect("finite service")
            .expect("token");
        let first = claim_background_service(&store, a.clone(), 1002)
            .await
            .expect("first grant")
            .expect("grant");
        let second = claim_background_service(&store, b, 1002)
            .await
            .expect("second grant")
            .expect("grant");
        assert_eq!(first.byte_allowance, Some(4 * 1048576));
        assert_eq!(second.byte_allowance, Some(4 * 1048576));
        let replay = claim_background_service(&store, a.clone(), 1003)
            .await
            .expect("lost ack replay")
            .expect("same receipt");
        assert_eq!(
            first.receipt_id, replay.receipt_id,
            "replay must not reset a physical owner's spend ledger"
        );
        assert_eq!(store.0.lock().expect("connection").query_row("SELECT allocated_bytes FROM background_source_service_epochs WHERE resource_key='source_io' AND epoch_id=0",[],|row|row.get::<_,i64>(0)).expect("aggregate"),8*1048576);
        register_foreground(&store, owner(ForegroundSourcePolicy::Rolling), 1004, 10000)
            .await
            .expect("second viewer starts immediately")
            .expect("startup");
        assert!(claim_background_service(&store, a, 1005)
            .await
            .expect("new foreground revokes opportunity")
            .is_none());
    }
    /// Each lease view resolves every live lease. The grant's gates name them
    /// more than a dozen times, so the statement must resolve them once.
    #[test]
    fn a_source_grant_resolves_the_lease_views_once() {
        let store = fixture();
        let connection = store.0.lock().expect("connection");
        let job = BackgroundSourceOwner::Job {
            token: crate::store::background_jobs::JobToken {
                job_id: "job".into(),
                node_id: "node".into(),
                boot_id: "boot".into(),
                claim_id: "claim".into(),
                fence: 1,
                revision: 1,
                lease_expires_ms: 1,
            },
        };
        for exact_phase in [false, true] {
            let sql = background_service_sql(&job, exact_phase, "background_job_commands");
            let plan = connection
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .expect("grant statement")
                .query_map(["{}"], |row| row.get::<_, String>(3))
                .expect("grant plan")
                .collect::<Result<Vec<_>, _>>()
                .expect("plan rows");
            let count = |needle: &str| plan.iter().filter(|step| step.contains(needle)).count();
            for view in [
                "source_lease_effective_resources",
                "source_lease_permissions",
            ] {
                assert_eq!(count(&format!("MATERIALIZE {view}")), 1, "{view}: {plan:?}");
            }
            // One evaluation for each materialized view: permissions are a
            // projection of the effective resources.
            assert_eq!(
                count("CO-ROUTINE source_lease_effective_resources"),
                2,
                "a gate resolved every lease again: {plan:?}"
            );
        }
    }
    #[tokio::test]
    async fn deferred_companion_yields_original_reads_to_primary_refill() {
        let store = fixture();
        let primary =
            register_foreground(&store, owner(ForegroundSourcePolicy::Rolling), 1000, 10000)
                .await
                .expect("primary registration")
                .expect("primary custody");
        let primary = project_foreground(&store, primary, sharing(1, 200, 1001), 1001, 10000)
            .await
            .expect("primary sharing")
            .expect("current primary");
        let mut companions = Vec::new();
        for _ in 0..2 {
            let token = register_foreground(
                &store,
                owner(ForegroundSourcePolicy::Companion),
                1001,
                10000,
            )
            .await
            .expect("optional registration")
            .expect("optional custody");
            let mut service = ForegroundSourceProjection::startup(1002);
            service.phase = ForegroundSourcePhase::TransferService;
            service.observation_version = 1;
            service.observation_expires_at_ms = 5000;
            service.transfer_grant = Some(SourceServiceGrant {
                epoch_id: 0,
                starts_at_ms: 0,
                expires_at_ms: 5000,
                foreground_bytes: 16 * 1048576,
                background_bytes: 8 * 1048576,
                foreground_floor_bps: None,
                supply_floor_bps: None,
                service_class: SourceServiceClass::WeightedUnqualified,
            });
            let token = project_foreground(&store, token, service, 1002, 10000)
                .await
                .expect("finite optional service")
                .expect("current optional owner");
            companions.push(token);
        }
        let owners = companions
            .iter()
            .cloned()
            .map(|token| BackgroundSourceOwner::Companion {
                token: Box::new(token),
            })
            .collect::<Vec<_>>();
        let first = claim_background_service(&store, owners[0].clone(), 1003)
            .await
            .expect("first optional claim")
            .expect("first grant");
        let second = claim_background_service(&store, owners[1].clone(), 1003)
            .await
            .expect("second optional claim")
            .expect("second grant");
        assert_eq!(first.byte_allowance, Some(4 * 1048576));
        assert_eq!(second.byte_allowance, Some(4 * 1048576));
        let mut refill = ForegroundSourceProjection::startup(1004);
        refill.observation_version = 2;
        let primary = project_foreground(&store, primary, refill, 1004, 10000)
            .await
            .expect("selected primary refill")
            .expect("current primary");
        for optional in &owners {
            assert!(
                claim_background_service(&store, optional.clone(), 1005)
                    .await
                    .expect("pressure revalidation")
                    .is_none(),
                "both optional owners yield before another original read"
            );
        }
        let primary = project_foreground(&store, primary, sharing(3, 200, 1006), 1006, 10000)
            .await
            .expect("restored primary sharing")
            .expect("current primary");
        assert!(claim_background_service(&store, owners[0].clone(), 1007)
            .await
            .expect("same optional owner resumes")
            .is_some());
        let mut selected = ForegroundSourceProjection::startup(1008);
        selected.observation_version = 2;
        project_foreground(&store, companions[0].clone(), selected, 1008, 10000)
            .await
            .expect("accepted companion selection")
            .expect("selected owner");
        assert!(claim_background_service(&store, owners[0].clone(), 1009)
            .await
            .expect("selected owner no longer claims optional bytes")
            .is_none());
        assert!(claim_background_service(&store, owners[1].clone(), 1009)
            .await
            .expect("other optional yields to selected refill")
            .is_none());
        let _ = primary;
    }
    #[tokio::test]
    async fn rolling_fallback_interest_receipts_preserve_other_viewers_and_never_revive_a_successor(
    ) {
        let store = fixture();
        let analysis = uuid::Uuid::new_v4().to_string();
        let incarnation = uuid::Uuid::new_v4().to_string();
        {
            let connection = store.0.lock().expect("connection");
            let retired = include_str!("background_jobs_viewer_analysis.sql")
                .split("-- next statement\n")
                .find(|sql| {
                    sql.contains("CREATE TRIGGER IF NOT EXISTS background_analysis_viewer_retired")
                })
                .expect("actual reduction trigger");
            connection
                .execute_batch(retired)
                .expect("existing authority reduction");
            connection.execute("INSERT INTO analysis_requests(request_id,owner_node_id,fence,state,cancel_requested,lease_expires_ms,requested_generation,file_id,source_size,source_mtime,priority,trigger,updated_at_ms,force_rebuild,component) VALUES(?1,'worker',0,'queued',0,0,'generation',1,100,1,'foreground','playback',1000,0,'fragment_index')",[&analysis]).expect("durable preparation");
            for (consumer, user) in [("viewer-a", 1), ("viewer-b", 2)] {
                connection.execute("INSERT INTO background_job_waiters(request_scope,request_id,state,updated_at_ms,request_digest,job_id,consumer_kind,consumer_ref,priority,deadline_ms) VALUES('playback-analysis',?1,'pending',1000,'generation',?2,'playback_analysis',?3,3,10000)",rusqlite::params![consumer,analysis,serde_json::json!({"user_id":user,"playback_id":"movie","file_id":1,"analysis_request_id":analysis}).to_string()]).expect("separate viewer");
            }
            connection
                .execute(
                    "INSERT INTO media_session_requests VALUES(1,'movie',?1,'starting',10000)",
                    [&incarnation],
                )
                .expect("exact original intent");
        }
        let receipt = PlaybackAnalysisSuspension {
            receipt_id: uuid::Uuid::new_v4().to_string(),
            principal: crate::playback_principal::PlaybackPrincipal::LocalUser { user_id: 1 },
            playback_id: "movie".into(),
            incarnation_id: incarnation.clone(),
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        };
        let state = |consumer: &str| {
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT state FROM background_job_waiters WHERE request_id=?1",
                    [consumer],
                    |row| row.get::<_, String>(0),
                )
                .expect("waiter")
        };
        let first = suspend_analysis_interest(&store, receipt.clone(), 1001)
            .await
            .expect("suspend exact viewer")
            .expect("receipt");
        assert_eq!(state("viewer-a"), "cancelled");
        assert_eq!(state("viewer-b"), "pending");
        store.0.lock().expect("connection").execute("UPDATE background_job_waiters SET state='pending',updated_at_ms=1002 WHERE request_id='viewer-a'",[]).expect("join/refresh attempt");
        assert_eq!(
            state("viewer-a"),
            "cancelled",
            "active fallback cannot regain foreground preparation priority"
        );
        assert!(restore_analysis_interest(&store, first, 1003)
            .await
            .expect("failed fallback restores same starting demand"));
        assert_eq!(state("viewer-a"), "pending");
        let second = suspend_analysis_interest(
            &store,
            PlaybackAnalysisSuspension {
                receipt_id: uuid::Uuid::new_v4().to_string(),
                ..receipt.clone()
            },
            1004,
        )
        .await
        .expect("second fallback")
        .expect("second receipt");
        let third = suspend_analysis_interest(
            &store,
            PlaybackAnalysisSuspension {
                receipt_id: uuid::Uuid::new_v4().to_string(),
                ..receipt
            },
            1005,
        )
        .await
        .expect("overlapping fallback")
        .expect("separate receipt");
        restore_analysis_interest(&store, second, 1006)
            .await
            .expect("one fallback retires");
        assert_eq!(state("viewer-a"), "cancelled");
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "UPDATE media_session_requests SET state='failed' WHERE user_id=1",
                [],
            )
            .expect("original intent ended");
        restore_analysis_interest(&store, third, 1007)
            .await
            .expect("last fallback retires");
        assert_eq!(state("viewer-a"), "cancelled");
        assert_eq!(state("viewer-b"), "pending");
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row("SELECT count(*) FROM analysis_requests", [], |row| row
                    .get::<_, i64>(0))
                .expect("durable preparation survives"),
            1
        );
    }
    #[tokio::test]
    async fn generic_source_io_fallback_is_node_local_and_bounded() {
        // Only unrooted source_io uses a node-local fallback. Rooted resources
        // get independent budgets unless an aggregate domain cap is configured.
        let store = fixture();
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO settings VALUES('jobs.source_readers_per_root','1')",
                [],
            )
            .expect("one generic fallback reader");
        let first = seed_job(&store);
        let second = seed_job(&store);
        let target = seed_job(&store);
        pause_background(&store, target.clone(), 1000)
            .await
            .expect("verified target pause");
        assert!(
            !resume_background(&store, target.clone(), 1001)
                .await
                .expect("generic source capacity"),
            "two generic maintenance readers exceed the one-reader cap"
        );
        pause_background(&store, first, 1002)
            .await
            .expect("first generic reader stops");
        assert!(
            !resume_background(&store, target.clone(), 1003)
                .await
                .expect("remaining generic source capacity"),
            "the remaining maintenance reader fills the configured fallback"
        );
        pause_background(&store, second, 1004)
            .await
            .expect("second generic reader stops");
        assert!(resume_background(&store, target, 1005)
            .await
            .expect("generic source credit reacquired after both readers stop"));
    }
    #[tokio::test]
    async fn same_epoch_unlimited_receipt_is_capped_after_foreground_pressure_without_resetting_identity(
    ) {
        let store = fixture();
        let background = BackgroundSourceOwner::Job {
            token: seed_job(&store),
        };
        register_background_custody(&store, background.clone(), 1000)
            .await
            .expect("physical source")
            .expect("receipt");
        let original = claim_background_service(&store, background.clone(), 1001)
            .await
            .expect("idle service")
            .expect("unlimited class");
        assert_eq!(original.byte_allowance, None);
        let foreground =
            register_foreground(&store, owner(ForegroundSourcePolicy::Transfer), 1002, 10000)
                .await
                .expect("foreground priority")
                .expect("token");
        assert!(claim_background_service(&store, background.clone(), 1003)
            .await
            .expect("startup revokes service")
            .is_none());
        let mut projection = ForegroundSourceProjection::startup(1004);
        projection.phase = ForegroundSourcePhase::TransferService;
        projection.observation_version = 1;
        projection.observation_expires_at_ms = 5000;
        projection.transfer_grant = Some(SourceServiceGrant {
            epoch_id: 0,
            starts_at_ms: 0,
            expires_at_ms: 5000,
            foreground_bytes: 16 * 1048576,
            background_bytes: 8 * 1048576,
            foreground_floor_bps: None,
            supply_floor_bps: None,
            service_class: SourceServiceClass::WeightedUnqualified,
        });
        project_foreground(&store, foreground, projection.clone(), 1004, 10000)
            .await
            .expect("finite transfer")
            .expect("token");
        // An idle reader is on its way out and shares nobody's allowance.
        store.0.lock().expect("connection").execute(
            "INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms) \
             VALUES('idle','lease','idle-read:worker:0',1,'worker','{}','[\"source_io\"]','paused',1000,1000,30000)", []).expect("idle reader");
        let capped = claim_background_service(&store, background.clone(), 1005)
            .await
            .expect("resume revalidates old receipt")
            .expect("finite");
        assert_eq!(
            capped.receipt_id, original.receipt_id,
            "all bytes spent before pressure remain charged by the caller's shared receipt ledger"
        );
        assert_eq!(capped.byte_allowance, Some(8 * 1048576));
        let other =
            register_foreground(&store, owner(ForegroundSourcePolicy::Transfer), 1006, 10000)
                .await
                .expect("another viewer")
                .expect("token");
        projection.observed_at_ms = 1007;
        projection
            .transfer_grant
            .as_mut()
            .expect("grant")
            .foreground_bytes = 8 * 1048576;
        projection
            .transfer_grant
            .as_mut()
            .expect("grant")
            .background_bytes = 4 * 1048576;
        project_foreground(&store, other, projection, 1007, 10000)
            .await
            .expect("lower current shared allowance")
            .expect("token");
        let revoked = claim_background_service(&store, background, 1008)
            .await
            .expect("all-owner budget reduction")
            .expect("same receipt");
        assert_eq!(revoked.receipt_id, original.receipt_id);
        assert_eq!(revoked.byte_allowance, Some(0));
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT allocated_bytes FROM background_source_service_grants",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("old promise remains charged"),
            8 * 1048576
        );
    }
    #[tokio::test]
    async fn viewer_preparation_outranks_running_analysis_on_the_same_source() {
        let store = fixture();
        let lease = crate::cluster::coordination::Lease {
            resource: "subtitle-read-attest:worker:0".into(),
            owner_node_id: "worker".into(),
            fence: 1,
            revision: 1,
            expires_at_unix_ms: 30000,
        };
        let analysis = BackgroundSourceOwner::Analysis {
            request_id: "index-other-title".into(),
            node_id: "worker".into(),
            fence: 1,
        };
        {
            let connection = store.0.lock().expect("connection");
            connection
                .execute(
                    "INSERT INTO job_leases VALUES(?1,'worker',1,1,30000,1000)",
                    [&lease.resource],
                )
                .expect("bounded preparation lease");
            connection.execute("INSERT INTO analysis_requests(request_id,owner_node_id,fence,state,cancel_requested,lease_expires_ms,requested_generation,file_id,source_size,source_mtime,priority,trigger,updated_at_ms,force_rebuild,component) VALUES('index-other-title','worker',1,'running',0,30000,'generation',1,100,1,'normal','admin',1000,0,'fragment_index')",[]).expect("running analysis");
            connection
                .execute(
                    "INSERT INTO analysis_source_reservations VALUES('source_io','index-other-title',1,30000)",
                    [],
                )
                .expect("analysis holds source I/O");
        }
        assert!(
            background_may_continue(&store, analysis.clone(), 1000)
                .await
                .expect("analysis authority"),
            "analysis runs while no viewer is preparing"
        );
        let read = BackgroundSourceOwner::ReadAttestation {
            lease: lease.clone(),
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        };
        assert!(
            matches!(
                register_background_typed(&store, read.clone(), 1001)
                    .await
                    .expect("preparation admission"),
                BackgroundSourceRegistration::Registered(_)
            ),
            "a running analysis no longer refuses viewer preparation"
        );
        assert!(
            !background_may_continue(&store, analysis.clone(), 1002)
                .await
                .expect("analysis authority"),
            "analysis yields while the preparation lease is live"
        );
        store
            .0
            .lock()
            .expect("connection")
            .execute("UPDATE job_leases SET expires_at_ms=1500", [])
            .expect("preparation lease ends");
        assert!(
            background_may_continue(&store, analysis, 2000)
                .await
                .expect("analysis authority"),
            "an expired preparation cannot hold analysis back"
        );
    }
    #[tokio::test]
    async fn a_job_paused_for_viewer_preparation_stays_paused_until_the_lease_ends() {
        let store = fixture();
        let job = seed_job(&store);
        assert!(pause_background(&store, job.clone(), 1000)
            .await
            .expect("verified pause"));
        let lease = crate::cluster::coordination::Lease {
            resource: "subtitle-read-attest:worker:0".into(),
            owner_node_id: "worker".into(),
            fence: 1,
            revision: 1,
            expires_at_unix_ms: 30000,
        };
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO job_leases VALUES(?1,'worker',1,1,30000,1000)",
                [&lease.resource],
            )
            .expect("bounded preparation lease");
        let read = BackgroundSourceOwner::ReadAttestation {
            lease,
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        };
        assert!(matches!(
            register_background_typed(&store, read, 1001)
                .await
                .expect("preparation admission"),
            BackgroundSourceRegistration::Registered(_)
        ));
        // Resume must apply the same rule as the next byte grant, or the job
        // flaps between resume and refusal and spends its pause budget.
        assert!(
            !resume_background(&store, job.clone(), 1002)
                .await
                .expect("resume refused"),
            "a live preparation lease keeps the paused job paused"
        );
        store
            .0
            .lock()
            .expect("connection")
            .execute("UPDATE job_leases SET expires_at_ms=1500", [])
            .expect("preparation lease ends");
        assert!(
            resume_background(&store, job, 2000)
                .await
                .expect("resume admitted"),
            "an expired preparation cannot hold the job back"
        );
    }
    fn idle_reader(store: &SourceSql, slot: u8) -> BackgroundSourceOwner {
        let lease = crate::cluster::coordination::Lease {
            resource: format!("idle-read:worker:{slot}"),
            owner_node_id: "worker".into(),
            fence: 1,
            revision: 1,
            expires_at_unix_ms: 60_000,
        };
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO job_leases VALUES(?1,'worker',1,1,60000,1000)",
                [&lease.resource],
            )
            .expect("idle reader lease");
        BackgroundSourceOwner::IdleReader {
            lease,
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        }
    }
    /// A running analysis with its source lease, on the fixture's one root.
    fn analysis_reader(store: &SourceSql, id: &str) -> BackgroundSourceOwner {
        store.0.lock().expect("connection").execute_batch(&format!("INSERT INTO analysis_requests(request_id,owner_node_id,fence,state,cancel_requested,lease_expires_ms,requested_generation,file_id,source_size,source_mtime,priority,trigger,updated_at_ms,force_rebuild,component) VALUES('{id}','worker',1,'running',0,30000,'generation',1,100,1,'normal','admin',1000,0,'fragment_index');
            INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
              VALUES('analysis:{id}:1','analysis','{id}',1,'worker','{{}}','[\"source_io\"]','active',1000,1000,30000);")).expect("running analysis");
        BackgroundSourceOwner::Analysis {
            request_id: id.into(),
            node_id: "worker".into(),
            fence: 1,
        }
    }
    fn set_readers(store: &SourceSql, readers: u8) {
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO settings(key,value) VALUES(?1,?2)",
                [
                    crate::store::keys::JOB_SOURCE_READERS_PER_ROOT,
                    &readers.to_string(),
                ],
            )
            .expect("reader limit");
    }
    /// A busy library: one job reads the root and freshly queued work never
    /// runs out. The idle reader works in the slot that is left.
    #[tokio::test]
    async fn an_idle_reader_works_beside_a_backlog_until_every_slot_is_held() {
        let store = fixture();
        set_readers(&store, 2);
        store.0.lock().expect("connection").execute_batch("INSERT INTO background_jobs(id,kind,state,fence,updated_at_ms) VALUES('next','media_probe','queued',0,1000);
            INSERT INTO analysis_requests(request_id,state,updated_at_ms,file_id) VALUES('retrying','queued',1000,1);").expect("fresh backlog");
        let first = analysis_reader(&store, "first");
        let idle = idle_reader(&store, 0);
        let receipt = register_background_custody(&store, idle.clone(), 1000)
            .await
            .expect("idle admission")
            .expect("one of two slots is free");
        assert!(background_may_continue(&store, idle.clone(), 1001)
            .await
            .expect("idle authority"));
        assert!(
            register_background_custody(&store, idle_reader(&store, 1), 1001)
                .await
                .expect("second idle reader")
                .is_none(),
            "one idle reader per root"
        );
        // The last slot goes to a job, which sends the idle reader away.
        let second = analysis_reader(&store, "second");
        for job in [first, second] {
            assert!(
                background_may_continue(&store, job, 1002)
                    .await
                    .expect("analysis authority"),
                "an idle reader never blocks analysis"
            );
        }
        assert!(!background_may_continue(&store, idle.clone(), 1002)
            .await
            .expect("idle authority"));
        close_read_attestation_lease(&store, idle.clone(), 1003)
            .await
            .expect("idle close");
        assert!(release_background_custody(&store, receipt, 1003)
            .await
            .expect("idle release"));
        assert!(!background_may_continue(&store, idle, 1004)
            .await
            .expect("closed authority"));
    }
    /// The operator allows one reader and a job has it: the sweep keeps out,
    /// and the pictures of a file a viewer opened go before the job.
    #[tokio::test]
    async fn on_a_full_root_only_pictures_a_viewer_wants_are_made() {
        let store = fixture();
        set_readers(&store, 1);
        let job = analysis_reader(&store, "only");
        let idle = idle_reader(&store, 0);
        assert!(
            register_background_custody(&store, idle.clone(), 1000)
                .await
                .expect("idle admission")
                .is_none(),
            "the operator's limit holds"
        );
        let BackgroundSourceOwner::IdleReader { mut lease, .. } = idle else {
            unreachable!()
        };
        lease.resource = "scrub-read:worker:0".into();
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO job_leases VALUES(?1,'worker',1,1,60000,1000)",
                [&lease.resource],
            )
            .expect("viewer lease");
        let wanted = BackgroundSourceOwner::ReadAttestation {
            lease,
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        };
        let receipt = register_background_custody(&store, wanted.clone(), 1001)
            .await
            .expect("viewer admission")
            .expect("ahead of the job");
        assert!(
            !background_may_continue(&store, job.clone(), 1002)
                .await
                .expect("analysis authority"),
            "the job makes way, so the root still has one reader"
        );
        close_read_attestation_lease(&store, wanted, 1003)
            .await
            .expect("viewer close");
        assert!(release_background_custody(&store, receipt, 1003)
            .await
            .expect("viewer release"));
        assert!(
            background_may_continue(&store, job, 1004)
                .await
                .expect("analysis authority"),
            "and goes on after the run"
        );
    }
    fn preparation(store: &SourceSql, resource: &str) -> BackgroundSourceOwner {
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO job_leases VALUES(?1,'worker',1,1,60000,1000)",
                [resource],
            )
            .expect("preparation lease");
        BackgroundSourceOwner::ReadAttestation {
            lease: crate::cluster::coordination::Lease {
                resource: resource.into(),
                owner_node_id: "worker".into(),
                fence: 1,
                revision: 1,
                expires_at_unix_ms: 60_000,
            },
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        }
    }
    /// Nobody waits for a picture, so a subtitle a viewer picks is admitted
    /// beside the pictures on a one-reader root, and the pictures leave.
    #[tokio::test]
    async fn wanted_pictures_never_refuse_another_viewers_preparation() {
        let store = fixture();
        set_readers(&store, 1);
        let pictures = preparation(&store, "scrub-read:worker:0");
        assert!(register_background_custody(&store, pictures.clone(), 1000)
            .await
            .expect("pictures")
            .is_some());
        let second = preparation(&store, "scrub-read:worker:1");
        assert!(
            register_background_custody(&store, second, 1000)
                .await
                .expect("second pictures")
                .is_none(),
            "pictures still count each other"
        );
        let subtitle = preparation(&store, "subtitle-read-attest:worker:0");
        assert!(register_background_custody(&store, subtitle.clone(), 1001)
            .await
            .expect("subtitle")
            .is_some());
        assert!(background_may_continue(&store, subtitle, 1002)
            .await
            .expect("subtitle authority"));
        assert!(!background_may_continue(&store, pictures, 1002)
            .await
            .expect("pictures authority"));
    }
    /// The hash that makes a finished track durable outranks background work,
    /// so it must leave for a viewer: beside it, a caption job was claimed and
    /// refused its bytes once a second for the whole film. A hash a reader
    /// waits for keeps its rank.
    #[tokio::test]
    async fn the_subtitle_promotion_hash_leaves_for_a_waiting_viewer() {
        let store = fixture();
        set_readers(&store, 2);
        let promotion = preparation(
            &store,
            &format!("subtitle-read-attest:worker:{SUBTITLE_PROMOTION_SLOT}"),
        );
        let reader = preparation(&store, "subtitle-read-attest:worker:0");
        for owner in [&promotion, &reader] {
            assert!(register_background_custody(&store, owner.clone(), 1000)
                .await
                .expect("admission")
                .is_some());
            assert!(background_may_continue(&store, owner.clone(), 1001)
                .await
                .expect("authority"));
        }
        assert_eq!(
            files_viewers_wait_for(&store, vec![1], 1001)
                .await
                .expect("demand"),
            [0_i64; 0]
        );
        store.0.lock().expect("connection").execute_batch("INSERT INTO analysis_requests(request_id,state,updated_at_ms,file_id,component) VALUES('awaited','queued',1000,1,'fragment_index');
            INSERT INTO background_job_waiters(request_scope,request_id,state,job_id,deadline_ms) VALUES('playback-analysis','viewer','pending','awaited',5000);").expect("awaited analysis");
        assert_eq!(
            files_viewers_wait_for(&store, vec![1], 1002)
                .await
                .expect("demand"),
            [1]
        );
        assert!(!background_may_continue(&store, promotion.clone(), 1002)
            .await
            .expect("promotion authority"));
        assert!(claim_background_service(&store, promotion.clone(), 1002)
            .await
            .expect("promotion service")
            .is_none());
        assert!(background_may_continue(&store, reader, 1002)
            .await
            .expect("reader authority"));
        assert_eq!(
            files_viewers_wait_for(&store, vec![1], 5001)
                .await
                .expect("demand"),
            [0_i64; 0]
        );
        assert!(background_may_continue(&store, promotion, 5001)
            .await
            .expect("promotion authority"));
    }
    /// A viewer waits for an analysis that still has to start. Neither sweep
    /// class may keep it from the source, even below the reader limit.
    #[tokio::test]
    async fn the_sweep_leaves_when_a_viewer_waits_for_an_analysis() {
        let store = fixture();
        set_readers(&store, 2);
        let idle = idle_reader(&store, 0);
        assert!(register_background_custody(&store, idle.clone(), 999)
            .await
            .expect("idle admission")
            .is_some());
        assert!(background_may_continue(&store, idle.clone(), 999)
            .await
            .expect("idle authority"));
        let pictures = preparation(&store, "scrub-read:worker:0");
        assert!(register_background_custody(&store, pictures.clone(), 1000)
            .await
            .expect("pictures")
            .is_some());
        assert!(background_may_continue(&store, pictures.clone(), 1001)
            .await
            .expect("pictures authority"));
        store.0.lock().expect("connection").execute_batch("INSERT INTO analysis_requests(request_id,state,updated_at_ms,file_id,component) VALUES('awaited','queued',1000,1,'fragment_index');
            INSERT INTO background_job_waiters(request_scope,request_id,state,job_id,deadline_ms) VALUES('playback-analysis','viewer','pending','awaited',5000);").expect("awaited analysis");
        assert!(!background_may_continue(&store, pictures.clone(), 1002)
            .await
            .expect("pictures authority"));
        assert!(!background_may_continue(&store, idle.clone(), 1002)
            .await
            .expect("idle authority"));
        assert!(
            register_background_custody(&store, idle_reader(&store, 1), 1002)
                .await
                .expect("idle admission")
                .is_none()
        );
        assert!(
            background_may_continue(&store, pictures, 5001)
                .await
                .expect("pictures authority"),
            "a viewer who gave up holds nothing back"
        );
    }
    /// Runs on a [`SourceSql`] and keeps each statement and whether it writes.
    struct Recorded(SourceSql, Mutex<Vec<(bool, String)>>);
    #[async_trait]
    impl QueueSql for Recorded {
        async fn queue_transaction(
            &self,
            statements: Vec<(String, String)>,
        ) -> Result<(), StoreError> {
            self.1
                .lock()
                .expect("statements")
                .extend(statements.iter().map(|(sql, _)| (true, sql.clone())));
            self.0.queue_transaction(statements).await
        }
        async fn queue_sql(
            &self,
            sql: String,
            body: String,
            mutation: bool,
            authoritative: bool,
        ) -> Result<Vec<String>, StoreError> {
            self.1
                .lock()
                .expect("statements")
                .push((mutation, sql.clone()));
            self.0.queue_sql(sql, body, mutation, authoritative).await
        }
    }
    /// Every node repeats a write, so none may look through the live waiters
    /// for a waiting viewer. The sweep asks in a read and still stays away.
    #[tokio::test]
    async fn no_write_of_the_sweep_looks_for_waiting_viewers() {
        let store = Recorded(fixture(), Mutex::default());
        let sweep = [
            preparation(&store.0, "scrub-read:worker:0"),
            idle_reader(&store.0, 0),
        ];
        for owner in &sweep {
            let receipt = register_background_custody(&store, owner.clone(), 1000)
                .await
                .expect("admission")
                .expect("nobody waits");
            claim_background_service(&store, owner.clone(), 1001)
                .await
                .expect("service");
            assert!(release_background_custody(&store, receipt, 1002)
                .await
                .expect("release"));
        }
        store.0 .0.lock().expect("connection").execute_batch("INSERT INTO analysis_requests(request_id,state,updated_at_ms,file_id,component) VALUES('awaited','queued',1000,1,'fragment_index');
            INSERT INTO background_job_waiters(request_scope,request_id,state,job_id,deadline_ms) VALUES('playback-analysis','viewer','pending','awaited',5000);").expect("awaited analysis");
        let writes = |looking: bool| {
            let marker = "background_job_waiters viewer CROSS JOIN";
            assert!(viewer_demand("root").contains(marker));
            let statements = store.1.lock().expect("statements");
            statements
                .iter()
                .filter(|(writes, sql)| *writes && (!looking || sql.contains(marker)))
                .count()
        };
        let before = writes(false);
        assert_eq!(before, 6, "each registered, asked for service and left");
        for owner in &sweep {
            assert!(register_background_custody(&store, owner.clone(), 1003)
                .await
                .expect("admission")
                .is_none());
            assert!(claim_background_service(&store, owner.clone(), 1003)
                .await
                .expect("service")
                .is_none());
        }
        assert_eq!(writes(false), before, "a refused sweep writes nothing");
        assert_eq!(writes(true), 0, "no write looks for viewers");
    }
    #[tokio::test]
    async fn an_idle_reader_yields_to_playback() {
        let store = fixture();
        let idle = idle_reader(&store, 0);
        assert!(register_background_custody(&store, idle.clone(), 1000)
            .await
            .expect("idle admission")
            .is_some());
        register_foreground(
            &store,
            owner(ForegroundSourcePolicy::Transfer),
            1001,
            11_001,
        )
        .await
        .expect("foreground")
        .expect("token");
        assert!(!background_may_continue(&store, idle, 1002)
            .await
            .expect("idle authority"));
    }
    #[tokio::test]
    async fn read_attestation_lease_yields_to_foreground_and_close_fences_delayed_registration() {
        let store = fixture();
        let lease = crate::cluster::coordination::Lease {
            resource: "subtitle-read-attest:worker:0".into(),
            owner_node_id: "worker".into(),
            fence: 1,
            revision: 1,
            expires_at_unix_ms: 30000,
        };
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO job_leases VALUES(?1,'worker',1,1,30000,1000)",
                [&lease.resource],
            )
            .expect("real bounded preparation lease");
        let read = BackgroundSourceOwner::ReadAttestation {
            lease: lease.clone(),
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        };
        let foreground =
            register_foreground(&store, owner(ForegroundSourcePolicy::Transfer), 1000, 10000)
                .await
                .expect("foreground")
                .expect("token");
        assert!(matches!(
            register_background_typed(&store, read.clone(), 1001)
                .await
                .expect("preparation admission"),
            BackgroundSourceRegistration::LostOwnership
        ));
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT count(*) FROM source_leases WHERE owner_kind!='playback'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("no competing hash"),
            0
        );
        close_read_attestation_lease(&store, read.clone(), 1002)
            .await
            .expect("joined/no-input close");
        assert!(
            register_background_custody(&store, read.clone(), 1001)
                .await
                .expect("delayed old clock registration")
                .is_none(),
            "closed revision must fence even an old now_ms"
        );
        release_foreground(&store, foreground, 1003)
            .await
            .expect("foreground settled");
        let resumed_lease = crate::cluster::coordination::Lease {
            fence: 2,
            revision: 3,
            ..lease
        };
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "UPDATE job_leases SET fence=2,revision=3,expires_at_ms=30000",
                [],
            )
            .expect("next bounded slot incarnation");
        let resumed = BackgroundSourceOwner::ReadAttestation {
            lease: resumed_lease,
            file_id: 1,
            source_size: 100,
            source_mtime: 1,
        };
        let receipt = match register_background_typed(&store, resumed.clone(), 1004)
            .await
            .expect("resume only after source admission")
        {
            BackgroundSourceRegistration::Registered(receipt) => receipt,
            other => panic!("expected read custody, got {other:?}"),
        };
        assert!(claim_background_service(&store, resumed.clone(), 1005)
            .await
            .expect("finite service owner")
            .is_some());
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "UPDATE job_leases SET fence=3,revision=4,expires_at_ms=40000",
                [],
            )
            .expect("later lease generation");
        assert!(!background_may_continue(&store, resumed.clone(), 1006)
            .await
            .expect("old hash cannot read"));
        assert!(!close_read_attestation_lease(&store, resumed, 1007)
            .await
            .expect("stale cleanup cannot close successor"));
        assert_eq!(store.0.lock().expect("connection").query_row("SELECT count(*) FROM source_leases WHERE owner_kind='lease' AND phase!='paused'",[],|row|row.get::<_,i64>(0)).expect("old reader's lease survives"),1);
        assert!(release_background_custody(&store, receipt, 1008)
            .await
            .expect("only after blocking join"));
    }
    /// Mutations: register the offline lease with the package's expiry, or
    /// drop `source_lease_offline_renew`.
    #[tokio::test]
    async fn an_offline_lease_lives_while_its_reader_takes_service() {
        let store = fixture();
        let package = uuid::Uuid::new_v4().to_string();
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',604800)",
                [&package],
            )
            .expect("offline claim with a seven-day package");
        let owner = BackgroundSourceOwner::Offline {
            package_id: package.clone(),
            node_id: "worker".into(),
            claim_generation: 1,
        };
        assert!(matches!(
            register_background_typed(&store, owner.clone(), 1_000)
                .await
                .expect("register"),
            BackgroundSourceRegistration::Registered(_)
        ));
        let expiry = || {
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT expires_at_ms FROM source_leases WHERE owner_kind='offline'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .expect("offline lease")
        };
        assert_eq!(expiry(), 31_000, "a job-length lease, not the package's");
        assert!(claim_background_service(&store, owner, 20_000)
            .await
            .expect("service")
            .is_some());
        assert_eq!(expiry(), 50_000, "reading renews it");
    }
    /// Mutation: omit the total-holder term from independent registration.
    #[tokio::test]
    async fn independent_readers_refuse_a_node_or_domain_full_of_live_holders() {
        for domain_full in [false, true] {
            for attestation in [false, true] {
                let store = fixture();
                let package = uuid::Uuid::new_v4().to_string();
                let lease = crate::cluster::coordination::Lease {
                    resource: "subtitle-read-attest:worker:0".into(),
                    owner_node_id: "worker".into(),
                    fence: 1,
                    revision: 1,
                    expires_at_unix_ms: 200_000,
                };
                {
                    let db = store.0.lock().expect("connection");
                    db.execute("INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',604800)", [&package]).expect("package");
                    db.execute(
                        "INSERT INTO job_leases VALUES(?1,'worker',1,1,200000,1000)",
                        [&lease.resource],
                    )
                    .expect("attestation");
                    db.execute(
                        "INSERT INTO background_storage_domains VALUES(1,'/media','disk')",
                        [],
                    )
                    .expect("domain");
                    if domain_full {
                        db.execute(
                            "INSERT INTO settings VALUES('jobs.domain_source_readers.disk','1')",
                            [],
                        )
                        .expect("explicit aggregate-domain cap");
                    }
                    let count = if domain_full { 2 } else { 3 };
                    for index in 0..count {
                        let id = format!("viewer-{index}");
                        let node = if domain_full {
                            format!("peer-{index}")
                        } else {
                            "worker".into()
                        };
                        let keys = if domain_full {
                            // A mapped domain is capped only by the explicit setting above.
                            r#"["source_io:disk"]"#
                        } else {
                            // The exact generic key exercises the bounded node-local fallback.
                            r#"["source_io"]"#
                        };
                        // Viewer preparation outranks analysis and jobs, so a read
                        // attestation is refused only by readers it still counts.
                        let kind = if attestation { "offline" } else { "analysis" };
                        db.execute("INSERT INTO source_leases VALUES(?1,?2,?3,1,?4,'{}',?5,'active',NULL,1000,1000,200000)",rusqlite::params![format!("{kind}:{id}:1"),kind,id,node,keys]).expect("live holder");
                        db.execute("INSERT INTO background_job_waiters(request_scope,request_id,state,job_id,deadline_ms) VALUES('playback-analysis',?1,'pending',?1,200000)", [&id]).expect("live interest, no maintenance occupancy");
                    }
                }
                let owner = if attestation {
                    BackgroundSourceOwner::ReadAttestation {
                        lease,
                        file_id: 1,
                        source_size: 100,
                        source_mtime: 1,
                    }
                } else {
                    BackgroundSourceOwner::Offline {
                        package_id: package,
                        node_id: "worker".into(),
                        claim_generation: 1,
                    }
                };
                let independent = || {
                    store.0.lock().expect("connection").query_row("SELECT count(*) FROM source_leases WHERE owner_kind IN ('offline','lease')",[],|row|row.get::<_,i64>(0)).expect("independent readers")
                };
                let before = independent();
                assert!(
                    register_background_custody(&store, owner, 2_000)
                        .await
                        .expect("admission")
                        .is_none(),
                    "domain_full={domain_full}, attestation={attestation}"
                );
                assert_eq!(independent(), before, "no over-admission");
            }
        }
    }

    /// Mutations: omit offline re-admission, omit its capacity predicates,
    /// or keep the update-only service renewal trigger.
    #[tokio::test]
    async fn an_expired_offline_reader_readmits_atomically_with_or_without_collection() {
        for swept in [false, true] {
            let store = fixture();
            let package = uuid::Uuid::new_v4().to_string();
            store
                .0
                .lock()
                .expect("connection")
                .execute(
                    "INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',604800)",
                    [&package],
                )
                .expect("package");
            let owner = BackgroundSourceOwner::Offline {
                package_id: package,
                node_id: "worker".into(),
                claim_generation: 1,
            };
            assert!(register_background_custody(&store, owner.clone(), 1_000)
                .await
                .expect("register")
                .is_some());
            // No grants during a long playback block: the offline row's
            // 30 s expiry and 60 s grace have both elapsed.
            if swept {
                reap_expired_source_leases(&store, 100_000)
                    .await
                    .expect("sweep");
            }
            {
                let db = store.0.lock().expect("connection");
                db.execute(
                    "INSERT INTO settings VALUES('jobs.source_readers_per_root','1')",
                    [],
                )
                .expect("one maintenance slot");
                db.execute("INSERT INTO source_leases VALUES('lease:other:1','lease','other',1,'worker','{}','[\"source_io\"]','active',NULL,100000,100000,200000)",[]).expect("freed slot taken");
            }
            assert!(
                claim_background_service(&store, owner.clone(), 100_000)
                    .await
                    .expect("blocked re-admission")
                    .is_none(),
                "swept={swept}"
            );
            let rows=store.0.lock().expect("connection").query_row("SELECT count(*) FROM source_leases WHERE owner_kind='offline' AND expires_at_ms>100000",[],|row|row.get::<_,i64>(0)).expect("expired stays uncounted");
            assert_eq!(rows, 0, "a stale row must not revive over capacity");
            store
                .0
                .lock()
                .expect("connection")
                .execute("DELETE FROM source_leases WHERE work_id='other'", [])
                .expect("slot free");
            let resumed = claim_background_service(&store, owner.clone(), 100_001)
                .await
                .expect("resume without another registration call")
                .expect("re-admitted");
            assert_eq!(
                store
                    .0
                    .lock()
                    .expect("connection")
                    .query_row(
                        "SELECT expires_at_ms FROM source_leases WHERE owner_kind='offline'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .expect("lease recreated/renewed"),
                130_001
            );
            let replay = claim_background_service(&store, owner, 100_002)
                .await
                .expect("same epoch")
                .expect("grant replay");
            assert_eq!(
                resumed.receipt_id, replay.receipt_id,
                "re-admission preserves the spend receipt"
            );
        }
    }

    /// Mutation: remove source_lease_offline_service_admission. Old binaries
    /// do not have the new caller-side re-admission predicate.
    #[tokio::test]
    async fn a_v1_offline_service_proposal_cannot_revive_a_reader_above_capacity() {
        let store = fixture();
        let package = uuid::Uuid::new_v4().to_string();
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',604800)",
                [&package],
            )
            .expect("package");
        let owner = BackgroundSourceOwner::Offline {
            package_id: package,
            node_id: "worker".into(),
            claim_generation: 1,
        };
        assert!(register_background_custody(&store, owner.clone(), 1_000)
            .await
            .expect("register")
            .is_some());
        reap_expired_source_leases(&store, 100_000)
            .await
            .expect("sweep");
        {
            let db = store.0.lock().expect("connection");
            db.execute(
                "INSERT INTO settings VALUES('jobs.source_readers_per_root','1')",
                [],
            )
            .expect("one maintenance slot");
            db.execute("INSERT INTO source_leases VALUES('lease:other:1','lease','other',1,'worker','{}','[\"source_io\"]','active',NULL,100000,100000,200000)",[]).expect("slot taken");
        }
        // Exactly the flattened v1 owner body; there is no nested `owner`.
        let mut body = serde_json::to_value(&owner).expect("body");
        body["owner_key"] = background_owner_key(&owner).expect("key").into();
        body["now_ms"] = 100_000.into();
        body["epoch_id"] = 20.into();
        body["charge_bytes"] = 0.into();
        body["id"] = uuid::Uuid::new_v4().to_string().into();
        let grant = serde_json::json!({"receipt_id":uuid::Uuid::new_v4().to_string(),"epoch_id":20,"expires_at_ms":105_000,"byte_allowance":null,"resource_keys":[format!("source_io:root/1/{}",super::super::source_leases::hex_upper("/media"))]});
        body["grant"] = grant;
        let propose = |body: String| {
            store.queue_sql("INSERT INTO background_job_commands(id,operation,request_json,result_json) VALUES(json_extract($1,'$.id'),'source_service',$1,json_extract($1,'$.grant')) RETURNING result_json".into(),body,true,true)
        };
        assert!(propose(encode(&body).expect("body"))
            .await
            .expect("old proposal refused")
            .is_empty());
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT count(*) FROM source_leases WHERE owner_kind='offline'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("not revived"),
            0
        );
        store
            .0
            .lock()
            .expect("connection")
            .execute("DELETE FROM source_leases WHERE work_id='other'", [])
            .expect("slot free");
        assert!(!propose(encode(&body).expect("same old proposal"))
            .await
            .expect("old writer readmitted")
            .is_empty());
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT expires_at_ms FROM source_leases WHERE owner_kind='offline'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("old body renews exact lease"),
            130_000
        );
    }

    /// A delayed v1 activation is metadata, not a new admission or grant.
    #[tokio::test]
    async fn legacy_offline_metadata_cannot_reacquire_expired_capacity() {
        for swept in [false, true] {
            let store = fixture();
            let package = uuid::Uuid::new_v4().to_string();
            let owner = BackgroundSourceOwner::Offline {
                package_id: package.clone(),
                node_id: "worker".into(),
                claim_generation: 1,
            };
            let key = background_owner_key(&owner).expect("key");
            {
                let db = store.0.lock().expect("connection");
                db.execute(
                    "INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',604800)",
                    [&package],
                )
                .expect("package");
                db.execute(
                    "INSERT INTO settings VALUES('jobs.source_readers_per_root','1')",
                    [],
                )
                .expect("one maintenance slot");
                db.execute("INSERT INTO background_source_custody(custody_id,owner_key,owner_json,resource_keys_json,owner_kind,work_id,fence,phase,started_at_ms,updated_at_ms,lease_expires_at_ms) VALUES('legacy-offline-uuid',?1,?2,'[\"source_io\"]','offline',?3,1,'active',1000,1000,604800000)",rusqlite::params![key,serde_json::to_string(&owner).expect("owner"),package]).expect("v1 registration");
            }
            if swept {
                reap_expired_source_leases(&store, 100_000)
                    .await
                    .expect("sweep");
            }
            {
                let db = store.0.lock().expect("connection");
                db.execute("INSERT INTO source_leases VALUES('lease:other:1','lease','other',1,'worker','{}','[\"source_io\"]','active',NULL,100000,100000,200000)",[]).expect("freed slot taken");
                db.execute("UPDATE background_source_custody SET activation_id='late-activation',settlement_proof=NULL,updated_at_ms=100000 WHERE custody_id='legacy-offline-uuid'",[]).expect("delayed v1 activation");
            }
            assert_eq!(store.0.lock().expect("connection").query_row("SELECT count(*) FROM source_leases WHERE owner_kind='offline' AND expires_at_ms>100000",[],|row|row.get::<_,i64>(0)).expect("no metadata revival"),0,"swept={swept}");
            assert!(claim_background_service(&store, owner.clone(), 100_001)
                .await
                .expect("still needs capacity")
                .is_none());
            store
                .0
                .lock()
                .expect("connection")
                .execute("DELETE FROM source_leases WHERE work_id='other'", [])
                .expect("slot free");
            assert!(claim_background_service(&store, owner, 100_002)
                .await
                .expect("admitted grant resumes it")
                .is_some());
        }
    }

    /// Mutation: omit the v1 grant's stored-resource refresh after expiry.
    #[tokio::test]
    async fn a_v1_offline_grant_refreshes_changed_domains_before_readmission() {
        for swept in [false, true] {
            let store = fixture();
            let package = uuid::Uuid::new_v4().to_string();
            let owner = BackgroundSourceOwner::Offline {
                package_id: package.clone(),
                node_id: "worker".into(),
                claim_generation: 1,
            };
            let key = background_owner_key(&owner).expect("key");
            let expected_resources = vec![
                "source_io:new".to_owned(),
                format!(
                    "source_io:root/1/{}",
                    super::super::source_leases::hex_upper("/media")
                ),
            ];
            {
                let db = store.0.lock().expect("connection");
                db.execute(
                    "INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',604800)",
                    [&package],
                )
                .expect("package");
                db.execute(
                    "INSERT INTO background_storage_domains VALUES(1,'/media','old')",
                    [],
                )
                .expect("original mapping");
                db.execute("INSERT INTO background_source_custody(custody_id,owner_key,owner_json,resource_keys_json,owner_kind,work_id,fence,phase,started_at_ms,updated_at_ms,lease_expires_at_ms) VALUES('legacy-domain-reader',?1,?2,'[\"source_io:old\"]','offline',?3,1,'active',1000,1000,604800000)",rusqlite::params![key,serde_json::to_string(&owner).expect("owner"),package]).expect("old node registers once");
            }
            if swept {
                reap_expired_source_leases(&store, 100_000)
                    .await
                    .expect("sweep");
            }
            {
                let db = store.0.lock().expect("connection");
                // With expiry plus grace elapsed, the mapping may apply.
                db.execute(
                    "INSERT INTO settings VALUES('jobs.domain_source_readers.new','1')",
                    [],
                )
                .expect("explicit aggregate domain limit");
                db.execute("UPDATE background_storage_domains SET domain_id='new'", [])
                    .expect("new mapping");
                db.execute("INSERT INTO source_leases VALUES('lease:peer:1','lease','peer',1,'peer','{}','[\"source_io:new\"]','active',NULL,100000,100000,200000)",[]).expect("new domain maintenance slot is occupied");
            }
            let mut body = serde_json::to_value(&owner).expect("flat v1 body");
            body["id"] = uuid::Uuid::new_v4().to_string().into();
            body["owner_key"] = key.into();
            body["now_ms"] = 100_000.into();
            body["epoch_id"] = 20.into();
            body["charge_bytes"] = 0.into();
            body["grant"] = serde_json::json!({"receipt_id":uuid::Uuid::new_v4().to_string(),"epoch_id":20,"expires_at_ms":105000,"byte_allowance":null,"resource_keys":["source_io:old"]});
            let propose = |body: String| {
                store.queue_sql("INSERT INTO background_job_commands(id,operation,request_json,result_json) VALUES(json_extract($1,'$.id'),'source_service',$1,json_extract($1,'$.grant')) RETURNING result_json".into(),body,true,true)
            };
            assert!(
                propose(encode(&body).expect("body"))
                    .await
                    .expect("stale grant is refused")
                    .is_empty(),
                "swept={swept}"
            );
            let keys:String=store.0.lock().expect("connection").query_row("SELECT resource_keys_json FROM background_source_custody WHERE custody_id='legacy-domain-reader'",[],|r|r.get(0)).expect("legacy reader input refreshed");
            assert_eq!(
                serde_json::from_str::<Vec<String>>(&keys).expect("keys"),
                expected_resources
            );
            assert_eq!(store.0.lock().expect("connection").query_row("SELECT count(*) FROM source_leases WHERE owner_kind='offline' AND expires_at_ms>100000",[],|r|r.get::<_,i64>(0)).expect("metadata does not readmit"),0);
            // The old caller's existing retry now computes from current
            // custody keys, so the current domain cap must still refuse it.
            body["grant"]["resource_keys"] =
                serde_json::to_value(&expected_resources).expect("current root/domain keys");
            assert!(propose(encode(&body).expect("retry"))
                .await
                .expect("current domain is full")
                .is_empty());
            store
                .0
                .lock()
                .expect("connection")
                .execute("DELETE FROM source_leases WHERE work_id='peer'", [])
                .expect("domain free");
            assert!(!propose(encode(&body).expect("same epoch"))
                .await
                .expect("new domain admitted")
                .is_empty());
            let keys: String = store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT resource_keys_json FROM source_leases WHERE owner_kind='offline'",
                    [],
                    |r| r.get(0),
                )
                .expect("lease uses current domain");
            assert_eq!(
                serde_json::from_str::<Vec<String>>(&keys).expect("keys"),
                expected_resources
            );
        }
    }

    #[tokio::test]
    async fn offline_source_owner_uses_exact_package_generation_and_keeps_old_physical_custody() {
        let store = fixture();
        let package = uuid::Uuid::new_v4().to_string();
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "INSERT INTO offline_packages VALUES(?1,'worker',1,100,1,1,'preparing',60)",
                [&package],
            )
            .expect("existing offline claim");
        let owner = BackgroundSourceOwner::Offline {
            package_id: package.clone(),
            node_id: "worker".into(),
            claim_generation: 1,
        };
        let invalid = BackgroundSourceOwner::Offline {
            package_id: package.clone(),
            node_id: "worker".into(),
            claim_generation: 2,
        };
        assert!(matches!(
            register_background_typed(&store, invalid, 1000)
                .await
                .expect("wrong generation"),
            BackgroundSourceRegistration::LostOwnership
        ));
        let receipt = match register_background_typed(&store, owner.clone(), 1001)
            .await
            .expect("offline original-source admission")
        {
            BackgroundSourceRegistration::Registered(receipt) => receipt,
            other => panic!("expected offline custody, got {other:?}"),
        };
        register_foreground(&store, owner_for_overlap(), 1002, 10000)
            .await
            .expect("playback never waits for offline reap")
            .expect("token");
        assert!(!background_may_continue(&store, owner.clone(), 1003)
            .await
            .expect("offline yields to startup"));
        store
            .0
            .lock()
            .expect("connection")
            .execute(
                "UPDATE offline_packages SET claim_generation=2,state='queued'",
                [],
            )
            .expect("ownership lost");
        // The package left `preparing`: its lease ended with it.
        assert_eq!(
            store
                .0
                .lock()
                .expect("connection")
                .query_row(
                    "SELECT count(*) FROM source_leases WHERE owner_kind='offline'",
                    [],
                    |row| row.get::<_, i64>(0)
                )
                .expect("lease follows the package"),
            0
        );
        assert!(!release_background_custody(&store, receipt, 1004)
            .await
            .expect("already ended"));
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlaybackAnalysisSuspension {
    pub receipt_id: String,
    pub principal: crate::playback_principal::PlaybackPrincipal,
    pub playback_id: String,
    pub incarnation_id: String,
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
}
impl PlaybackAnalysisSuspension {
    fn valid(&self) -> bool {
        uuid::Uuid::parse_str(&self.receipt_id).is_ok()
            && self.principal.local_user_id().is_some_and(|id| id > 0)
            && !self.playback_id.is_empty()
            && self.playback_id.len() <= 128
            && uuid::Uuid::parse_str(&self.incarnation_id).is_ok()
            && self.file_id > 0
            && self.source_size >= 0
            && self.source_mtime >= 0
    }
}
pub(super) async fn suspend_analysis_interest<T: QueueSql>(
    store: &T,
    receipt: PlaybackAnalysisSuspension,
    now_ms: i64,
) -> Result<Option<PlaybackAnalysisSuspension>, StoreError> {
    if !receipt.valid() || now_ms < 0 {
        return Err(StoreError::Task("invalid exact fallback interest".into()));
    }
    let mut body = serde_json::to_value(&receipt).map_err(|e| StoreError::Task(e.to_string()))?;
    body["user_id"] = receipt.principal.local_user_id().into();
    body["now_ms"] = now_ms.into();
    body["id"] = uuid::Uuid::new_v4().to_string().into();
    let rows=store.queue_sql(r#"INSERT INTO background_job_source_commands(id,operation,request_json,result_json)
      SELECT json_extract($1,'$.id'),'source_suspend_interest',$1,CASE WHEN EXISTS(
        SELECT 1 FROM background_job_waiters waiter JOIN analysis_requests request ON request.request_id=json_extract(waiter.consumer_ref,'$.analysis_request_id')
        JOIN files file ON file.id=request.file_id AND file.size=request.source_size AND file.mtime=request.source_mtime
        WHERE waiter.request_scope='playback-analysis' AND (waiter.state IN ('pending','awaiting_hydration') OR (waiter.state='cancelled' AND EXISTS(SELECT 1 FROM playback_analysis_suspensions prior WHERE prior.consumer_id=waiter.request_id AND prior.phase='suspended' AND prior.expires_at_ms>json_extract($1,'$.now_ms'))))
          AND waiter.deadline_ms>json_extract($1,'$.now_ms') AND waiter.request_digest=request.requested_generation
          AND json_extract(waiter.consumer_ref,'$.user_id')=json_extract($1,'$.user_id')
          AND json_extract(waiter.consumer_ref,'$.playback_id')=json_extract($1,'$.playback_id')
          AND request.file_id=json_extract($1,'$.file_id') AND request.source_size=json_extract($1,'$.source_size')
          AND request.source_mtime=json_extract($1,'$.source_mtime') AND request.state IN ('queued','running','submitted'))
        THEN 'true' ELSE 'false' END RETURNING result_json"#.into(),encode(&body)?,true,true).await?;
    Ok(rows
        .first()
        .map(|row| decode::<bool>(row))
        .transpose()?
        .unwrap_or(false)
        .then_some(receipt))
}
pub(super) async fn restore_analysis_interest<T: QueueSql>(
    store: &T,
    receipt: PlaybackAnalysisSuspension,
    now_ms: i64,
) -> Result<bool, StoreError> {
    if !receipt.valid() || now_ms < 0 {
        return Err(StoreError::Task(
            "invalid exact fallback restoration".into(),
        ));
    }
    let mut body = serde_json::to_value(&receipt).map_err(|e| StoreError::Task(e.to_string()))?;
    body["user_id"] = receipt.principal.local_user_id().into();
    body["now_ms"] = now_ms.into();
    body["id"] = uuid::Uuid::new_v4().to_string().into();
    // Older voters detach and restore this trigger during the session rebuild.
    let rows=store.queue_sql(r#"INSERT INTO background_job_commands(id,operation,request_json,result_json)
      SELECT json_extract($1,'$.id'),'source_restore_interest',$1,CASE WHEN EXISTS(SELECT 1 FROM playback_analysis_suspensions held
        WHERE held.receipt_id=json_extract($1,'$.receipt_id') AND held.user_id=json_extract($1,'$.user_id')
          AND held.playback_id=json_extract($1,'$.playback_id') AND held.incarnation_id=json_extract($1,'$.incarnation_id')
          AND held.file_id=json_extract($1,'$.file_id') AND held.source_size=json_extract($1,'$.source_size') AND held.source_mtime=json_extract($1,'$.source_mtime'))
        THEN 'true' ELSE 'false' END RETURNING result_json"#.into(),encode(&body)?,true,true).await?;
    Ok(rows
        .first()
        .map(|row| decode::<bool>(row))
        .transpose()?
        .unwrap_or(false))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSourceCustodyToken {
    pub custody_id: String,
    pub owner: BackgroundSourceOwner,
}
/// The owner's source lease id: its kind and immutable identity, computed
/// the same way by the triggers that write job and analysis leases. A lost
/// registration acknowledgement therefore resolves by primary key.
pub fn background_owner_key(owner: &BackgroundSourceOwner) -> Result<String, StoreError> {
    Ok(match owner {
        BackgroundSourceOwner::Companion { token } => {
            if !token.owner.valid() || token.fence <= 0 {
                return Err(StoreError::Task("invalid companion source owner".into()));
            }
            // Byte-service ledger key only: a companion borrows its producer's
            // playback lease and never has a lease of its own.
            format!(
                "companion:{}",
                crate::segplan::argv_fingerprint(&[
                    "companion".into(),
                    token.owner.owner_id.clone(),
                    token.owner.session_incarnation.clone(),
                    token.owner.source_generation.clone(),
                ])
            )
        }
        BackgroundSourceOwner::Job { token } => {
            token.validate()?;
            format!("job:{}:{}", token.job_id, token.fence)
        }
        BackgroundSourceOwner::Analysis {
            request_id,
            node_id,
            fence,
        } => {
            if !super::fragment_index_cluster::analysis_request_id_is_valid(request_id)
                || !identifier(node_id)
                || *fence <= 0
            {
                return Err(StoreError::Task("invalid analysis source custody".into()));
            }
            // Request ids are opaque text; the id carries them as hex, as
            // the claim trigger's `hex(request_id)` does.
            format!(
                "analysis:{}:{fence}",
                super::source_leases::hex_upper(request_id)
            )
        }
        BackgroundSourceOwner::ReadAttestation {
            lease,
            file_id,
            source_size,
            source_mtime,
        }
        | BackgroundSourceOwner::IdleReader {
            lease,
            file_id,
            source_size,
            source_mtime,
        } => {
            // A preparation is a subtitle attestation, or the seek bar
            // pictures of a file a viewer opened.
            let classes: &[&str] = if matches!(owner, BackgroundSourceOwner::IdleReader { .. }) {
                &["idle-read"]
            } else {
                &["subtitle-read-attest", SCRUB_READ]
            };
            if !identifier(&lease.owner_node_id)
                || !classes.iter().any(|class| {
                    lease
                        .resource
                        .strip_prefix(&format!("{class}:{}:", lease.owner_node_id))
                        .and_then(|slot| slot.parse::<u8>().ok())
                        .is_some_and(|slot| slot < 64)
                })
                || lease.fence == 0
                || lease.fence > i64::MAX as u64
                || lease.revision == 0
                || lease.revision > i64::MAX as u64
                || *file_id <= 0
                || *source_size < 0
                || *source_mtime < 0
            {
                return Err(StoreError::Task(
                    "invalid source read-preparation lease".into(),
                ));
            }
            format!("lease:{}:{}", lease.resource, lease.fence)
        }
        BackgroundSourceOwner::Offline {
            package_id,
            node_id,
            claim_generation,
        } => {
            if uuid::Uuid::parse_str(package_id).is_err()
                || !identifier(node_id)
                || *claim_generation <= 0
            {
                return Err(StoreError::Task("invalid offline source owner".into()));
            }
            format!("offline:{package_id}:{claim_generation}")
        }
    })
}
/// Job and analysis leases are written by their claims (triggers on the owner
/// row); registering one only resolves it while its owner still holds it.
/// A read attestation or offline package registers its own lease here,
/// admitted by the same capacity terms as a maintenance claim on its node.
pub(super) async fn register_background_custody<T: QueueSql>(
    store: &T,
    owner: BackgroundSourceOwner,
    now_ms: i64,
) -> Result<Option<BackgroundSourceCustodyToken>, StoreError> {
    if now_ms < 0 {
        return Err(StoreError::Task("invalid source custody clock".into()));
    }
    if super::analysis_coordination::is_coordinator_owner(store, &owner).await? {
        return Ok(None);
    }
    let lease_id = background_owner_key(&owner)?;
    let mut identity = background_owner_identity(&owner);
    let resources = background_owner_resources(&owner);
    let mut body = serde_json::to_value(&owner).map_err(|e| StoreError::Task(e.to_string()))?;
    body["owner"] = serde_json::to_value(&owner).map_err(|e| StoreError::Task(e.to_string()))?;
    body["now_ms"] = now_ms.into();
    body["lease_id"] = lease_id.clone().into();
    let token = |rows: Vec<String>| {
        (!rows.is_empty()).then(|| BackgroundSourceCustodyToken {
            custody_id: lease_id.clone(),
            owner: owner.clone(),
        })
    };
    match &owner {
        BackgroundSourceOwner::Companion { .. } => {
            return Err(StoreError::Task(
                "companion retains its exact foreground custody".into(),
            ))
        }
        BackgroundSourceOwner::Job { .. } | BackgroundSourceOwner::Analysis { .. } => {
            let rows = store.queue_sql(format!("SELECT 'true' AS result_json FROM source_leases WHERE lease_id=json_extract($1,'$.lease_id') AND {identity}"),encode(&body)?,false,true).await?;
            return Ok(token(rows));
        }
        BackgroundSourceOwner::ReadAttestation { .. }
        | BackgroundSourceOwner::IdleReader { .. }
        | BackgroundSourceOwner::Offline { .. } => {}
    }
    // A lost acknowledgement resolves by primary key, even after the owner's
    // authority lapsed; the row never authorizes new input on its own.
    let existing = store.queue_sql("SELECT 'true' AS result_json FROM source_leases WHERE lease_id=json_extract($1,'$.lease_id')".into(),encode(&body)?,false,true).await?;
    if !existing.is_empty() {
        return Ok(token(existing));
    }
    if viewer_waits(store, &owner, &body).await? {
        return Ok(None);
    }
    let (kind, work, fence, node, expiry) = match &owner {
        BackgroundSourceOwner::ReadAttestation { .. }
        | BackgroundSourceOwner::IdleReader { .. } => {
            identity=format!("{identity} AND EXISTS(SELECT 1 FROM job_leases exact WHERE exact.resource=json_extract($1,'$.lease.resource') AND exact.revision=json_extract($1,'$.lease.revision') AND exact.expires_at_ms=json_extract($1,'$.lease.expires_at_unix_ms'))");
            (
                "lease",
                "json_extract($1,'$.lease.resource')",
                "json_extract($1,'$.lease.fence')",
                "json_extract($1,'$.lease.owner_node_id')",
                "json_extract($1,'$.lease.expires_at_unix_ms')",
            )
        }
        // An offline reader holds a job-length lease, renewed by its own
        // service grants (`source_lease_offline_renew`), so a dead node's
        // reader frees like any other instead of at the package's expiry.
        _ => (
            "offline",
            "json_extract($1,'$.package_id')",
            "json_extract($1,'$.claim_generation')",
            "json_extract($1,'$.node_id')",
            OFFLINE_LEASE_EXPIRY,
        ),
    };
    let now = "json_extract($1,'$.now_ms')";
    // An idle reader is admitted only to a root with a slot to spare, and its
    // row takes none, so jobs and analysis are admitted beside it.
    let (blocked, phase) = if matches!(owner, BackgroundSourceOwner::IdleReader { .. }) {
        (
            format!(
                "({} OR {})",
                idle_blocks("required.resource_key", now),
                idle_reader_present("required.resource_key", now)
            ),
            "paused",
        )
    } else {
        (
            background_blocks(&owner, "required.resource_key", now),
            "active",
        )
    };
    // Viewer preparation outranks analysis and jobs: those holders yield to
    // it (see `preparation_blocks`) instead of refusing it. Offline packages
    // keep their ordinary admission. A preparation also outranks a scrub read,
    // which leaves within its next look; scrub reads count each other.
    let outranked = if is_scrub_read(&owner) {
        " AND held.owner_kind NOT IN ('analysis','job')"
    } else if kind == "lease" {
        " AND held.owner_kind NOT IN ('analysis','job') AND held.work_id NOT LIKE 'scrub-read:%'"
    } else {
        ""
    };
    let maintenance = super::source_leases::maintenance_reader_except(
        "required.resource_key",
        node,
        now,
        outranked,
    );
    let holders =
        super::source_leases::source_holders_except("required.resource_key", node, now, outranked);
    let rows=store.queue_sql(format!(r#"INSERT INTO source_leases(lease_id,owner_kind,work_id,fence,node_id,owner_json,resource_keys_json,phase,started_at_ms,renewed_at_ms,expires_at_ms)
      SELECT json_extract($1,'$.lease_id'),'{kind}',{work},{fence},{node},json_extract($1,'$.owner'),
        (SELECT json_group_array(resource_key) FROM ({resources})),'{phase}',{now},{now},{expiry}
      WHERE {identity} AND EXISTS(SELECT 1 FROM ({resources}))
        AND NOT EXISTS(SELECT 1 FROM ({resources}) required WHERE {blocked} OR {holders} OR {maintenance})
      ON CONFLICT(lease_id) DO NOTHING
      RETURNING 'true' AS result_json"#),encode(&body)?,true,true).await?;
    Ok(token(rows))
}
const OFFLINE_LEASE_EXPIRY: &str = "json_extract($1,'$.now_ms')+30000";
const _: () = assert!(super::background_jobs::JOB_LEASE_MS == 30_000);
/// A physical read must fit the 128-byte full-source receipt. Analysis owner
/// keys hex-encode up to 128 request bytes before adding the fence. Keep the
/// old spelling where it fits. A separate prefix prevents a digest from
/// aliasing a short request whose hex spelling happens to be that digest.
pub fn analysis_phase_lease_id(owner_key: &str, sequence: i64) -> String {
    use sha2::{Digest, Sha256};

    let id = format!("{owner_key}:{sequence}");
    if id.len() <= 128 {
        return id;
    }
    let digest = Sha256::digest(owner_key.as_bytes());
    format!("analysis-phase:{digest:x}:{sequence}")
}

fn lease_of_owner(lease_id: &str, key: &str) -> bool {
    if !super::source_leases::lease_id_valid(lease_id) {
        return false;
    }
    if lease_id == key {
        return true;
    }
    let Some((prefix, phase)) = lease_id.rsplit_once(':') else {
        return false;
    };
    // A rolling upgrade must still release phases begun with the full key.
    key.starts_with("analysis:")
        && phase
            .parse::<i64>()
            .is_ok_and(|n| n > 0 && (prefix == key || lease_id == analysis_phase_lease_id(key, n)))
}
pub(super) async fn release_background_custody<T: QueueSql>(
    store: &T,
    token: BackgroundSourceCustodyToken,
    now_ms: i64,
) -> Result<bool, StoreError> {
    let key = background_owner_key(&token.owner)?;
    if !lease_of_owner(&token.custody_id, &key) || now_ms < 0 {
        return Err(StoreError::Task("invalid source lease release".into()));
    }
    let rows=store.queue_sql("DELETE FROM source_leases WHERE lease_id=json_extract($1,'$.lease_id') AND owner_kind!='playback' RETURNING 'true' AS result_json".into(),encode(&serde_json::json!({"lease_id":token.custody_id}))?,true,true).await?;
    Ok(!rows.is_empty())
}

pub(super) async fn resolve_background_custody<T: QueueSql>(
    store: &T,
    token: BackgroundSourceCustodyToken,
) -> Result<Option<BackgroundSourceCustodyToken>, StoreError> {
    let key = background_owner_key(&token.owner)?;
    if !lease_of_owner(&token.custody_id, &key) {
        return Err(StoreError::Task("invalid background custody lookup".into()));
    }
    let rows = store.queue_sql(
        "SELECT 'true' AS result_json FROM source_leases WHERE lease_id=json_extract($1,'$.lease_id') AND owner_kind!='playback'".into(),
        encode(&serde_json::json!({"lease_id":token.custody_id}))?,
        false, true,
    ).await?;
    Ok((!rows.is_empty()).then_some(token))
}

/// One physical owner's shared budget. Replaying a receipt never replenishes
/// local bytes: all readers of this owner share its receipt-id spend ledger.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSourceServiceGrant {
    pub receipt_id: String,
    pub epoch_id: i64,
    pub expires_at_ms: i64,
    pub byte_allowance: Option<u64>,
    pub resource_keys: Vec<String>,
}
pub(super) async fn claim_background_service<T: QueueSql>(
    store: &T,
    owner: BackgroundSourceOwner,
    now_ms: i64,
) -> Result<Option<BackgroundSourceServiceGrant>, StoreError> {
    if super::analysis_coordination::is_coordinator_owner(store, &owner).await? {
        return Ok(None);
    }
    claim_background_service_inner(store, owner, now_ms, None).await
}
pub(super) async fn claim_analysis_phase_service<T: QueueSql>(
    store: &T,
    phase: &super::analysis_coordination::AnalysisPhysicalPhase,
    now_ms: i64,
) -> Result<Option<BackgroundSourceServiceGrant>, StoreError> {
    if !super::analysis_coordination::phase_current(store, phase, now_ms).await? {
        return Ok(None);
    }
    claim_background_service_inner(store, phase.custody.owner.clone(), now_ms, Some(phase)).await
}
/// Both lease views resolve every live lease on each evaluation, and the
/// grant's gates name them many times over. These CTEs shadow the views, so one
/// statement resolves the leases once however many gates consult them.
/// Goes after `custody`: the slow-apply fingerprint reads only the statement's
/// first 512 bytes, and the custody text is what tells the owners apart.
const SOURCE_LEASE_VIEWS_ONCE: &str = "source_lease_effective_resources AS MATERIALIZED (
        SELECT lease_id,resource_key FROM main.source_lease_effective_resources),
      source_lease_permissions AS MATERIALIZED (
        SELECT * FROM main.source_lease_permissions)";
fn background_service_sql(
    owner: &BackgroundSourceOwner,
    exact_phase: bool,
    command_table: &str,
) -> String {
    let identity = background_owner_identity(owner);
    let companion = matches!(owner, BackgroundSourceOwner::Companion { .. });
    let blocked = background_blocks(owner, "resource.value", "json_extract($1,'$.now_ms')");
    let offline = matches!(owner, BackgroundSourceOwner::Offline { .. });
    let now = "json_extract($1,'$.now_ms')";
    let counted_offline = format!("EXISTS(SELECT 1 FROM source_leases owned WHERE owned.lease_id=json_extract($1,'$.owner_key') AND owned.owner_kind='offline' AND owned.phase!='paused' AND owned.expires_at_ms>{now}-60000)");
    // Expiry frees capacity independently of collection. A preparing package
    // that resumes after that boundary must reacquire capacity in this same
    // write, whether its expired row is still present or has been collected.
    let offline_resources = background_owner_resources(owner);
    let offline_custody = format!("SELECT (SELECT json_group_array(resource_key) FROM (SELECT resource_key FROM source_lease_effective_resources WHERE lease_id=source_leases.lease_id ORDER BY resource_key)) AS resource_keys_json FROM source_leases WHERE lease_id=json_extract($1,'$.owner_key') AND ({counted_offline}) UNION ALL SELECT json_group_array(resource_key) AS resource_keys_json FROM ({offline_resources}) WHERE NOT ({counted_offline}) HAVING count(*)>0");
    let custody = if offline {
        offline_custody.as_str()
    } else if exact_phase {
        "SELECT (SELECT json_group_array(resource_key) FROM (SELECT resource_key FROM source_lease_effective_resources WHERE lease_id=owned.lease_id ORDER BY resource_key)) AS resource_keys_json FROM source_leases owned JOIN analysis_coordination_roles role ON role.active_custody_id=owned.lease_id AND role.request_id=owned.work_id AND role.physical_fence=owned.fence WHERE owned.lease_id=json_extract($1,'$.custody_id') AND owned.owner_kind='analysis' AND role.phase_sequence=json_extract($1,'$.phase_sequence') AND owned.phase IN ('active','paused')"
    } else if companion {
        "SELECT (SELECT json_group_array(resource_key) FROM (SELECT resource_key FROM source_lease_effective_resources WHERE lease_id=fg.lease_id ORDER BY resource_key)) AS resource_keys_json FROM source_leases fg WHERE fg.lease_id=json_extract($1,'$.token.owner.owner_id') AND fg.owner_kind='playback' AND fg.owner_json=json_extract($1,'$.token.owner') AND json_extract(fg.owner_json,'$.policy')='companion' AND fg.phase='transfer_service' AND fg.expires_at_ms>json_extract($1,'$.now_ms') AND json_extract(fg.projection_json,'$.transfer_grant.expires_at_ms')>json_extract($1,'$.now_ms')"
    } else {
        "SELECT (SELECT json_group_array(resource_key) FROM (SELECT resource_key FROM source_lease_effective_resources WHERE lease_id=owned.lease_id ORDER BY resource_key)) AS resource_keys_json FROM source_leases owned WHERE owned.lease_id=json_extract($1,'$.owner_key') AND owned.owner_kind!='playback' AND owned.phase IN ('active','paused')"
    };
    let readmission = if offline {
        let node = "json_extract($1,'$.node_id')";
        let holders = super::source_leases::source_holders("resource.value", node, now);
        let maintenance = super::source_leases::maintenance_reader("resource.value", node, now);
        format!(" AND (({counted_offline}) OR NOT EXISTS(SELECT 1 FROM custody,json_each(custody.resource_keys_json) resource WHERE {holders} OR {maintenance}))")
    } else {
        String::new()
    };
    let eligibility = format!(
        r#"{identity} AND NOT EXISTS(SELECT 1 FROM custody,json_each(custody.resource_keys_json) resource WHERE {blocked}){readmission}"#
    );
    // Revalidate and reduce a replay in the same transaction as allocation.
    // A pre-pressure unlimited receipt becomes finite under the SAME identity;
    // its local spend ledger therefore cannot be reset by a resumed reader.
    format!(
        r#"INSERT INTO {command_table}(id,operation,request_json,result_json)
      WITH custody AS ({custody}),
      {SOURCE_LEASE_VIEWS_ONCE},
      prior AS (SELECT * FROM background_source_service_grants WHERE owner_key=json_extract($1,'$.owner_key') AND epoch_id=json_extract($1,'$.epoch_id')),
      resource_set AS (SELECT CASE WHEN EXISTS(SELECT 1 FROM source_lease_permissions fg WHERE fg.resource_key='source_io'
          AND (fg.expires_at_ms>json_extract($1,'$.now_ms') OR (fg.expires_at_ms>json_extract($1,'$.now_ms')-60000 AND fg.source_quiescent=0)))
          OR EXISTS(SELECT 1 FROM source_leases peer,json_each(peer.resource_keys_json) resource WHERE peer.owner_kind!='playback' AND resource.value='source_io')
        THEN '["source_io"]' ELSE resource_keys_json END AS resources FROM custody),
      policy AS (SELECT EXISTS(SELECT 1 FROM custody,json_each(custody.resource_keys_json) resource,
          source_leases fg JOIN (SELECT lease_id,resource_key AS value FROM source_lease_effective_resources) fg_resource ON fg_resource.lease_id=fg.lease_id WHERE fg.owner_kind='playback'
            AND (fg_resource.value=resource.value OR fg_resource.value='source_io' OR resource.value='source_io')
            AND fg.phase='transfer_service' AND fg.expires_at_ms>json_extract($1,'$.now_ms')
            AND json_extract(fg.projection_json,'$.transfer_grant.expires_at_ms')>json_extract($1,'$.now_ms')) AS finite,
        (SELECT MIN(json_extract(fg.projection_json,'$.transfer_grant.background_bytes')) FROM custody,json_each(custody.resource_keys_json) resource,
          source_leases fg JOIN (SELECT lease_id,resource_key AS value FROM source_lease_effective_resources) fg_resource ON fg_resource.lease_id=fg.lease_id WHERE fg.owner_kind='playback'
            AND (fg_resource.value=resource.value OR fg_resource.value='source_io' OR resource.value='source_io')
            AND fg.phase='transfer_service' AND fg.expires_at_ms>json_extract($1,'$.now_ms')
            AND json_extract(fg.projection_json,'$.transfer_grant.expires_at_ms')>json_extract($1,'$.now_ms')) AS quota,
        (SELECT MAX(1,COUNT(*)
          + (SELECT COUNT(*) FROM source_leases peer WHERE peer.owner_kind='playback' AND peer.phase='transfer_service' AND json_extract(peer.owner_json,'$.policy')='companion' AND peer.expires_at_ms>json_extract($1,'$.now_ms')
            AND EXISTS(SELECT 1 FROM source_lease_effective_resources a,custody,json_each(custody.resource_keys_json) b
              WHERE a.lease_id=peer.lease_id AND (a.resource_key=b.value OR a.resource_key='source_io' OR b.value='source_io'))))
          FROM source_leases peer WHERE peer.owner_kind!='playback' AND NOT (peer.owner_kind='lease' AND peer.phase='paused') AND peer.expires_at_ms>json_extract($1,'$.now_ms')
          AND EXISTS(SELECT 1 FROM source_lease_effective_resources a,custody,json_each(custody.resource_keys_json) b
            WHERE a.lease_id=peer.lease_id AND (a.resource_key=b.value OR a.resource_key='source_io' OR b.value='source_io'))) AS readers,
        COALESCE((SELECT SUM(grant_row.allocated_bytes) FROM background_source_service_grants grant_row
          WHERE grant_row.epoch_id=json_extract($1,'$.epoch_id') AND (
          EXISTS(SELECT 1 FROM json_each(grant_row.grant_json,'$.resource_keys') held,
            resource_set,json_each(resource_set.resources) required WHERE held.value=required.value OR held.value='source_io' OR required.value='source_io')
          OR EXISTS(SELECT 1 FROM source_lease_receipt_resources scope,
            resource_set,json_each(resource_set.resources) required
            WHERE scope.receipt_id=grant_row.receipt_id AND
              (scope.resource_key=required.value OR scope.resource_key='source_io' OR required.value='source_io')))),0) AS allocated,
        COALESCE((SELECT allocated_bytes FROM prior),0) AS owned),
      allowance AS (SELECT CASE WHEN finite=1 THEN CASE WHEN owned>0 THEN
          CASE WHEN allocated>quota THEN 0 ELSE MIN(owned,quota/readers) END
        ELSE MIN(quota/readers,MAX(0,quota-allocated)) END
        WHEN owned>0 THEN owned ELSE NULL END AS bytes,
        CASE WHEN finite=1 AND owned=0 THEN MIN(quota/readers,MAX(0,quota-allocated)) ELSE 0 END AS charge FROM policy)
      SELECT json_extract($1,'$.id'),'source_service',json_set($1,'$.charge_bytes',COALESCE(allowance.charge,0)),CASE WHEN {eligibility}
          AND EXISTS(SELECT 1 FROM custody) AND (allowance.bytes IS NULL OR allowance.bytes>0 OR EXISTS(SELECT 1 FROM prior))
        THEN json_object('receipt_id',COALESCE((SELECT receipt_id FROM prior),json_extract($1,'$.id')),'epoch_id',json_extract($1,'$.epoch_id'),
          'expires_at_ms',MIN((json_extract($1,'$.epoch_id')+1)*5000,COALESCE((SELECT MIN(fg.permits_through_ms)
            FROM source_lease_permissions fg,custody,json_each(custody.resource_keys_json) resource
            WHERE (fg.resource_key=resource.value OR fg.resource_key='source_io' OR resource.value='source_io')
              AND (fg.expires_at_ms>json_extract($1,'$.now_ms') OR (fg.expires_at_ms>json_extract($1,'$.now_ms')-60000 AND fg.source_quiescent=0))
              AND fg.permits_through_ms>json_extract($1,'$.now_ms')),(json_extract($1,'$.epoch_id')+1)*5000)),
          'byte_allowance',allowance.bytes,'resource_keys',json(resource_set.resources))
        ELSE 'false' END FROM allowance,resource_set RETURNING result_json"#
    )
}
async fn claim_background_service_inner<T: QueueSql>(
    store: &T,
    owner: BackgroundSourceOwner,
    now_ms: i64,
    exact_phase: Option<&super::analysis_coordination::AnalysisPhysicalPhase>,
) -> Result<Option<BackgroundSourceServiceGrant>, StoreError> {
    if !(0..=i64::MAX - 5000).contains(&now_ms) {
        return Err(StoreError::Task("invalid source service epoch".into()));
    }
    let owner_key = background_owner_key(&owner)?;
    let mut body = serde_json::to_value(&owner).map_err(|e| StoreError::Task(e.to_string()))?;
    body["id"] = uuid::Uuid::new_v4().to_string().into();
    body["owner_key"] = owner_key.into();
    body["owner"] = serde_json::to_value(&owner).map_err(|e| StoreError::Task(e.to_string()))?;
    body["now_ms"] = now_ms.into();
    body["epoch_id"] = (now_ms / 5000).into();
    if let Some(phase) = exact_phase {
        body["custody_id"] = phase.custody.custody_id.clone().into();
        body["phase_sequence"] = phase.phase_sequence.into();
    }
    if viewer_waits(store, &owner, &body).await? {
        return Ok(None);
    }
    let command_table = store.source_service_command_table().await?;
    let sql = background_service_sql(&owner, exact_phase.is_some(), command_table);

    let rows = store.queue_sql(sql, encode(&body)?, true, true).await?;
    match rows.first() {
        Some(row) if row != "false" => decode(row).map(Some),
        _ => Ok(None),
    }
}

pub(super) async fn resolve_foreground<T: QueueSql>(
    store: &T,
    token: ForegroundSourceToken,
) -> Result<Option<ForegroundSourceToken>, StoreError> {
    if !token.owner.valid() {
        return Err(StoreError::Task(
            "invalid foreground custody resolution".into(),
        ));
    }
    let rows=store.queue_sql(format!("SELECT {} AS result_json FROM source_leases WHERE lease_id=json_extract($1,'$.owner.owner_id') AND owner_kind='playback' AND owner_json=json_extract($1,'$.owner')",token_json()),encode(&serde_json::json!(token))?,false,true).await?;
    rows.first().map(|row| decode(row)).transpose()
}

fn background_owner_identity(owner: &BackgroundSourceOwner) -> String {
    match owner {
        BackgroundSourceOwner::Companion{..}=>"EXISTS(SELECT 1 FROM source_leases fg WHERE fg.lease_id=json_extract($1,'$.token.owner.owner_id') AND fg.owner_kind='playback' AND fg.owner_json=json_extract($1,'$.token.owner') AND json_extract(fg.owner_json,'$.policy')='companion' AND fg.expires_at_ms>json_extract($1,'$.now_ms') AND fg.phase='transfer_service' AND json_extract(fg.projection_json,'$.transfer_grant.expires_at_ms')>json_extract($1,'$.now_ms'))".to_owned(),
        BackgroundSourceOwner::Job{..}=>format!("EXISTS(SELECT 1 FROM background_jobs job WHERE {})",background_identity_sql()),
        BackgroundSourceOwner::Analysis{..}=>"EXISTS(SELECT 1 FROM analysis_requests request WHERE request.request_id=json_extract($1,'$.request_id') AND request.owner_node_id=json_extract($1,'$.node_id') AND request.fence=json_extract($1,'$.fence') AND request.state='running' AND request.cancel_requested=0 AND request.lease_expires_ms>json_extract($1,'$.now_ms') AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||request.owner_node_id))".to_owned(),
        BackgroundSourceOwner::ReadAttestation{..}|BackgroundSourceOwner::IdleReader{..}=>"EXISTS(SELECT 1 FROM job_leases lease JOIN files file ON file.id=json_extract($1,'$.file_id') AND file.size=json_extract($1,'$.source_size') AND file.mtime=json_extract($1,'$.source_mtime') WHERE lease.resource=json_extract($1,'$.lease.resource') AND lease.owner_node_id=json_extract($1,'$.lease.owner_node_id') AND lease.fence=json_extract($1,'$.lease.fence') AND lease.expires_at_ms>json_extract($1,'$.now_ms') AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||lease.owner_node_id))".to_owned(),
        BackgroundSourceOwner::Offline{..}=>"EXISTS(SELECT 1 FROM offline_packages package JOIN files file ON file.id=package.file_id AND file.size=package.source_size AND file.mtime=package.source_mtime WHERE package.id=json_extract($1,'$.package_id') AND package.node_id=json_extract($1,'$.node_id') AND package.claim_generation=json_extract($1,'$.claim_generation') AND package.state='preparing' AND package.expires_at*1000>json_extract($1,'$.now_ms') AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||package.node_id))".to_owned(),
    }
}
fn background_owner_resources(owner: &BackgroundSourceOwner) -> String {
    match owner {
        BackgroundSourceOwner::Companion{..}=>"SELECT resource.resource_key FROM source_leases fg JOIN source_lease_effective_resources resource ON resource.lease_id=fg.lease_id WHERE fg.lease_id=json_extract($1,'$.token.owner.owner_id') AND fg.owner_kind='playback' AND fg.owner_json=json_extract($1,'$.token.owner')".to_owned(),
        BackgroundSourceOwner::Job{..}=>"SELECT resource_key FROM background_job_required_resources WHERE job_id=json_extract($1,'$.token.job_id') AND resource_key LIKE 'source_io%'".to_owned(),
        BackgroundSourceOwner::Analysis{..}=>"SELECT resource_key FROM analysis_required_resources WHERE request_id=json_extract($1,'$.request_id')".to_owned(),
        BackgroundSourceOwner::ReadAttestation{..}|BackgroundSourceOwner::IdleReader{..}|BackgroundSourceOwner::Offline{..}=>{
            let file=if matches!(owner,BackgroundSourceOwner::Offline{..}){"(SELECT file_id FROM offline_packages WHERE id=json_extract($1,'$.package_id'))"}else{"json_extract($1,'$.file_id')"};
            format!(source_file_resources!("{file}"), file=file)
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum BackgroundSourceRegistration {
    Registered(BackgroundSourceCustodyToken),
    NotRequired,
    LostOwnership,
}
pub(super) async fn register_background_typed<T: QueueSql>(
    store: &T,
    owner: BackgroundSourceOwner,
    now_ms: i64,
) -> Result<BackgroundSourceRegistration, StoreError> {
    if now_ms < 0 {
        return Err(StoreError::Task("invalid source registration clock".into()));
    }
    if super::analysis_coordination::is_coordinator_owner(store, &owner).await? {
        return Ok(BackgroundSourceRegistration::LostOwnership);
    }
    background_owner_key(&owner)?;
    if matches!(owner, BackgroundSourceOwner::Job { .. }) {
        let identity = background_owner_identity(&owner);
        let mut body = serde_json::to_value(&owner).map_err(|e| StoreError::Task(e.to_string()))?;
        body["now_ms"] = now_ms.into();
        let rows=store.queue_sql(format!("SELECT CASE WHEN {identity} AND NOT EXISTS(SELECT 1 FROM background_job_required_resources WHERE job_id=json_extract($1,'$.token.job_id') AND resource_key LIKE 'source_io%') THEN 'true' ELSE 'false' END AS result_json"),encode(&body)?,false,true).await?;
        if rows
            .first()
            .map(|row| decode::<bool>(row))
            .transpose()?
            .unwrap_or(false)
        {
            return Ok(BackgroundSourceRegistration::NotRequired);
        }
    }
    if let Some(receipt) = register_background_custody(store, owner, now_ms).await? {
        return Ok(BackgroundSourceRegistration::Registered(receipt));
    }
    Ok(BackgroundSourceRegistration::LostOwnership)
}

/// Called only by the existing read-preparation owner after all blocking reads
/// joined. Closing its exact fence also fences a delayed registration write;
/// revision uncertainty from a lost renewal ack cannot revive input authority.
pub(super) async fn close_read_attestation_lease<T: QueueSql>(
    store: &T,
    owner: BackgroundSourceOwner,
    now_ms: i64,
) -> Result<bool, StoreError> {
    background_owner_key(&owner)?;
    if !matches!(
        owner,
        BackgroundSourceOwner::ReadAttestation { .. } | BackgroundSourceOwner::IdleReader { .. }
    ) || now_ms < 0
    {
        return Err(StoreError::Task(
            "invalid read-preparation settlement".into(),
        ));
    }
    let mut body = serde_json::to_value(owner).map_err(|e| StoreError::Task(e.to_string()))?;
    body["now_ms"] = now_ms.into();
    let rows=store.queue_sql("UPDATE job_leases SET expires_at_ms=MIN(expires_at_ms,json_extract($1,'$.now_ms')),revision=CASE WHEN revision<9223372036854775807 THEN revision+1 ELSE revision END,updated_at_ms=json_extract($1,'$.now_ms') WHERE resource=json_extract($1,'$.lease.resource') AND owner_node_id=json_extract($1,'$.lease.owner_node_id') AND fence=json_extract($1,'$.lease.fence') RETURNING 'true' AS result_json".into(),encode(&body)?,true,true).await?;
    Ok(!rows.is_empty())
}
