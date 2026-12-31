//! Durable complete-title acquisition, independent of ordinary probe leases.
use super::background_jobs::{decode, digest, encode, JobPublishOutcome, JobToken, QueueSql};
use crate::{
    error::StoreError,
    scan::dv_title::{DvTitleStats, TitleEligibility},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub(crate) const SCHEMA_V1: &str = include_str!("dv_title_jobs.sql");
pub(crate) const MIGRATION_V2: &str = include_str!("dv_title_jobs_v2.sql");
pub(crate) const MIGRATION_V3: &str = include_str!("dv_title_jobs_v3.sql");
pub(crate) const MIGRATION_V4: &str = include_str!("dv_title_jobs_v4.sql");
pub(crate) const SCHEMA_V2: &str = concat!(
    include_str!("dv_title_jobs.sql"),
    "\n-- next statement\n",
    include_str!("dv_title_jobs_v2.sql")
);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleDemand {
    pub file_id: i64,
    /// Monotonic source/probe/scanner demand generation, not a content hash.
    pub probe_revision: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub probe_json: String,
    /// Resume the same yielded job even when its pending recipe set changed.
    pub queued_job_id: Option<String>,
    /// Current observed job, including a running owner during rolling upgrades.
    #[serde(default)]
    pub active_job_id: Option<String>,
    /// An unexpired playback interest in this exact source and scanner generation.
    #[serde(default)]
    pub playback_requested: bool,
    #[serde(default)]
    pub playback_recipes: Vec<String>,
    #[serde(default)]
    pub scanner_digest: Option<String>,
    #[serde(default)]
    pub scanner_generation: i64,
    #[serde(default)]
    pub aggregate_current: bool,
    /// The node a live viewer head or the stale-verdict sweep's reopen is for.
    #[serde(default)]
    pub fel_head_target: Option<String>,
    /// The exact recipe a viewer's head was requested for. `None` for the
    /// sweep's reopen, which has no deadline: its node measures the recipe it
    /// runs when the reopen is claimed, not the one it ran when queued.
    #[serde(default)]
    pub fel_head_recipe: Option<String>,
}
impl TitleDemand {
    /// Whether this generation's whole-title scan is still to be made by
    /// `scanner`. False for a title reopened over the aggregate it already
    /// has (an M7 evaluation, a FEL recipe): the same test as
    /// [`TitleWork::Scan`] in the maintenance query.
    pub fn awaits_scan(&self, scanner: &str) -> bool {
        !(self.aggregate_current && self.scanner_digest.as_deref() == Some(scanner))
    }
}

/// What a maintenance demand still needs from the title lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleWork {
    /// No aggregate of the installed scanner is published for the generation.
    /// Its job may already hold one in a checkpoint.
    Scan,
    /// The aggregate is published; only work built on it is open.
    Evaluation,
}

/// Rows one maintenance query returns at most.
const TITLE_PAGE: usize = 128;

/// A position in the open evaluations. A source may become admissible after this
/// worker has passed it, while new revisions keep the forward walk busy.
#[derive(Default)]
struct TitleWalk {
    forward_after: i64,
    revisit_after: i64,
    revisit_through: i64,
    revisit_next: bool,
    /// The page last returned came from the revisited range.
    revisiting: bool,
}

impl TitleWalk {
    async fn next_page(
        &mut self,
        store: &dyn super::BackgroundJobStore,
        work: TitleWork,
        scanner: &str,
        generation: i64,
        now_ms: i64,
    ) -> Result<Vec<TitleDemand>, StoreError> {
        if self.revisit_next {
            // Freeze the end of each revisit. Even a continually growing
            // outbox cannot postpone the next trip back to the oldest rows.
            if self.revisit_after >= self.revisit_through {
                self.revisit_after = 0;
                self.revisit_through = self.forward_after;
            }
            // The next poll must advance independently even if this prefix
            // contains an observation this worker cannot decode or read.
            self.revisit_next = false;
            let rows = store
                .dv_title_demands_through(
                    scanner,
                    Some(generation),
                    Some(work),
                    self.revisit_after,
                    self.revisit_through,
                    now_ms,
                )
                .await?;
            if !rows.is_empty() {
                self.revisiting = true;
                return Ok(rows);
            }
            // Everything else below the fence settled or disappeared.
            self.revisit_after = 0;
            self.revisit_through = 0;
        }

        // A failed newer page also leaves the previously observed prefix
        // eligible for its turn. At startup that prefix is still empty.
        self.revisit_next = self.forward_after > 0;
        self.revisiting = false;
        let rows = store
            .dv_title_demands_through(
                scanner,
                Some(generation),
                Some(work),
                self.forward_after,
                i64::MAX,
                now_ms,
            )
            .await?;
        if rows.is_empty() {
            *self = Self::default();
        } else {
            self.revisit_next = true;
        }
        Ok(rows)
    }

    fn examined(&mut self, revision: i64) {
        if self.revisiting {
            self.revisit_after = revision;
        } else {
            self.forward_after = revision;
        }
    }
}

/// One maintenance turn's demands, in the order to try them.
#[derive(Debug)]
pub struct TitlePage {
    pub demands: Vec<TitleDemand>,
    /// The walk over open evaluations came to its end on this turn, so more
    /// settled titles may be reopened for one.
    pub evaluations_ended: bool,
}

/// Node-local maintenance discovery over two kinds of work. An evaluation
/// reopens a title at the generation it was scanned under, so by revision
/// alone every reopened title stood ahead of the titles scanned never, and a
/// disk with one background reader ran evaluations for days while first scans
/// waited.
///
/// A turn offers the waiting scans from where the last claim left off, wraps
/// to the oldest, and puts evaluations behind them. With fewer than a page of
/// scans waiting that is all of them on every turn. With more, a lap takes
/// several turns, and evaluations follow the oldest page after a lap in which
/// no scan was newly claimed.
///
/// Neither kind can hold the other back by failing. A refused scan is passed
/// over in its turn. A scan this node claimed that hands itself back and still
/// waits stands behind the evaluations until one has been tried. Scans that
/// can be claimed do go first for as long as there are any.
#[derive(Default)]
pub struct TitleMaintenanceCursor {
    /// The last scan tried in walk order.
    scan_after: i64,
    evaluations: TitleWalk,
    /// Scans claimed here since an evaluation was last tried.
    claimed: BTreeSet<i64>,
    /// No scan outside `claimed` was claimed since the walk last passed the
    /// oldest.
    lap_refused: bool,
    page: OfferedPage,
}

/// What the cursor must remember of the page it last returned.
#[derive(Default)]
struct OfferedPage {
    /// `scan_after` when the page was read: the scans up to it are its second
    /// part, the start of a new lap.
    from: i64,
    /// The page held every waiting scan.
    whole: bool,
    /// The start of a new lap was reached.
    wrapped: bool,
    /// Scans placed behind the evaluations, out of walk order.
    behind: BTreeSet<i64>,
    /// Rows not tried yet.
    left: usize,
    claimed: bool,
}

impl TitleMaintenanceCursor {
    /// Return one turn's demands. Report each row with [`Self::examined`] as
    /// it is tried, and with [`Self::claimed`] if its job was claimed: the
    /// worker may accept a job partway through.
    pub async fn next_page(
        &mut self,
        store: &dyn super::BackgroundJobStore,
        scanner: &str,
        generation: i64,
        now_ms: i64,
    ) -> Result<TitlePage, StoreError> {
        // A turn that tried every scan in vain has no place to resume from.
        let last = &self.page;
        let from = if last.whole && last.left == 0 && !last.claimed {
            0
        } else {
            self.scan_after
        };
        let mut scans = store
            .dv_title_demands_through(
                scanner,
                Some(generation),
                Some(TitleWork::Scan),
                from,
                i64::MAX,
                now_ms,
            )
            .await?;
        let mut whole = scans.len() < TITLE_PAGE;
        let mut offer = whole && from == 0;
        if whole && from > 0 {
            let oldest = store
                .dv_title_demands_through(
                    scanner,
                    Some(generation),
                    Some(TitleWork::Scan),
                    0,
                    from,
                    now_ms,
                )
                .await?;
            whole = oldest.len() < TITLE_PAGE;
            offer = whole || self.lap_refused;
            scans.extend(oldest);
        }
        self.scan_after = from;
        self.page = OfferedPage {
            from,
            whole,
            ..OfferedPage::default()
        };
        let mut evaluations = Vec::new();
        let mut evaluations_ended = false;
        if offer {
            match self
                .evaluations
                .next_page(store, TitleWork::Evaluation, scanner, generation, now_ms)
                .await
            {
                Ok(rows) => {
                    evaluations_ended = rows.is_empty();
                    evaluations = rows;
                }
                Err(error) if scans.is_empty() => return Err(error),
                // The scans were read: they do not wait for this.
                Err(error) => {
                    tracing::warn!(%error, "open title evaluations could not be read");
                }
            }
        }
        if evaluations_ended {
            self.claimed.clear();
        }
        let demands = if evaluations.is_empty() {
            scans
        } else {
            let (behind, mut demands): (Vec<_>, Vec<_>) = scans
                .into_iter()
                .partition(|scan| self.claimed.contains(&scan.probe_revision));
            self.page.behind = behind.iter().map(|scan| scan.probe_revision).collect();
            demands.extend(evaluations);
            demands.extend(behind);
            demands
        };
        self.page.left = demands.len();
        Ok(TitlePage {
            demands,
            evaluations_ended,
        })
    }

    /// `demand` of the last page is being tried, whatever comes of it.
    pub fn examined(&mut self, demand: &TitleDemand, scanner: &str) {
        self.page.left = self.page.left.saturating_sub(1);
        let revision = demand.probe_revision;
        if !demand.awaits_scan(scanner) {
            self.evaluations.examined(revision);
            self.claimed.clear();
        } else if !self.page.behind.contains(&revision) {
            if !self.page.wrapped && (self.page.from == 0 || revision <= self.page.from) {
                self.page.wrapped = true;
                self.lap_refused = true;
            }
            self.scan_after = revision;
        }
    }

    /// The job of `demand`, last reported as examined, was claimed. `demand`
    /// carries the revision its job is bound to.
    pub fn claimed(&mut self, demand: &TitleDemand, scanner: &str) {
        self.page.claimed = true;
        if demand.awaits_scan(scanner) && self.claimed.insert(demand.probe_revision) {
            self.lap_refused = false;
        }
    }
}

/// Bounded viewer interest in one already registered exact quality recipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleViewerRequest {
    pub file_id: i64,
    pub viewer: String,
    pub request: crate::transcode::dv_fel_qualification::FelRecipeRequest,
    pub scanner_digest: String,
    pub scanner_generation: i64,
    pub deadline_ms: i64,
    pub now_ms: i64,
}

/// Prepare native output on the target worker using the exact recipe.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FelHeadRequest {
    pub file_id: i64,
    pub node: String,
    pub scanner_digest: String,
    pub request: crate::transcode::dv_fel_qualification::FelRecipeRequest,
    pub measure_if_missing: bool,
    pub now_ms: i64,
    pub purpose: FelHeadPurpose,
}

/// Who a [`FelHeadRequest`] reopens its title for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FelHeadPurpose {
    /// A play target's head: a viewer's `native_fel_head` waiter, which
    /// lapses with the viewer (at most 30 minutes after `now_ms`).
    Viewer { deadline_ms: i64 },
    /// The stale-verdict sweep: this node's own maintenance work, a
    /// [`FEL_REQUALIFICATION_KIND`] waiter with no deadline. It waits its
    /// turn for a source reader like any maintenance scan, and holds the
    /// title only for its target. It ends when the measurement settles, when
    /// the target can no longer measure (`retire_fel_requalification`), or
    /// when the target leaves the cluster (upkeep).
    ///
    /// A target that is down but not removed keeps its reopen until it
    /// returns. That holds only the titles whose claim it was refused in the
    /// turn that asked, and never playback: a viewer joins and goes first,
    /// and other nodes' sweeps wait their ordinary retry. Removal is the
    /// authority that releases a node's work.
    Requalification,
}

/// The consumer kind and request scope of the stale-verdict sweep's reopen.
/// It is not a playback consumer: pause, the scanner-bind guard and the
/// viewer gates treat it as maintenance.
pub const FEL_REQUALIFICATION_KIND: &str = "fel_requalification";
const FEL_REQUALIFICATION_SCOPE: &str = "dv-fel-requalification";

/// Advertised by each heartbeat of a binary whose claim gate knows
/// [`FEL_REQUALIFICATION_KIND`]. An older binary would read such a job as
/// unrestricted and measure its own recipe in place of the target's.
pub const FEL_REQUALIFICATION_CAPABILITY: &str = "fel_requalification_v1";

/// Whether every node still in the cluster runs a binary that honours a
/// requalification's target. A standalone server has no roster and always
/// does.
async fn fel_requalification_understood<T: QueueSql>(store: &T) -> Result<bool, StoreError> {
    #[derive(Deserialize)]
    struct Flag {
        flag: i64,
    }
    let bind = serde_json::json!({ "capability": FEL_REQUALIFICATION_CAPABILITY }).to_string();
    let read = |sql: &'static str| {
        let bind = bind.clone();
        async move {
            let rows = store.queue_sql(sql.into(), bind, false, true).await?;
            match rows.first() {
                Some(row) => Ok::<_, StoreError>(decode::<Flag>(row)?.flag == 1),
                None => Err(StoreError::Task("requalification roster read".into())),
            }
        }
    };
    if !read(
        "SELECT json_object('flag',(SELECT count(*) FROM sqlite_master WHERE type='table' \
         AND name IN ('cluster_nodes','cluster_node_capabilities'))=2 AND json_valid($1)) \
         AS result_json",
    )
    .await?
    {
        return Ok(true);
    }
    read(
        "SELECT json_object('flag',json_valid($1) AND NOT EXISTS(SELECT 1 FROM cluster_nodes n \
         WHERE n.removed_at IS NULL AND NOT EXISTS(SELECT 1 FROM cluster_node_capabilities c \
         WHERE c.node_id=n.node_id AND c.capability=json_extract($1,'$.capability') \
         AND c.last_seen_at=n.last_seen_at))) AS result_json",
    )
    .await
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TitleOutput {
    pub file_id: i64,
    pub probe_revision: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub scanner_digest: String,
    pub stats: DvTitleStats,
}
/// A complete-title aggregate the content-analysis pass read while it indexed
/// the file, offered for the title's current demand.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AnalysisTitleOutput {
    pub file_id: i64,
    pub source_size: i64,
    pub source_mtime: i64,
    pub scanner_digest: String,
    pub scanner_generation: i64,
    pub stats: DvTitleStats,
}
/// What became of an analysis pass's aggregate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnalysisTitleOutcome {
    /// Stored for the demand's current revision and scanner. The title's job
    /// reuses it instead of reading the file, and qualifies a FEL title.
    Published,
    /// That revision already holds this scanner's completed answer.
    Current,
    /// Another scanner's job is working on the title: its generation is not
    /// rotated away from under it. The job publishes its own answer.
    Busy,
    /// The catalogue row no longer describes the source the pass read, or the
    /// title is not one the scanner covers.
    NoDemand,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PublishTitleJob {
    pub token: JobToken,
    pub output: TitleOutput,
    /// The M7 evaluation's outcome, recorded with the aggregate in the same
    /// command. `None` leaves the generation's record as it was: M7 did not
    /// run (a viewer's or probe-only attempt, a native FEL head rebuild, no
    /// experiment directory).
    #[serde(default)]
    pub m7: Option<super::dv_m7_outcomes::M7TitleOutcome>,
    pub now_ms: i64,
}

// `background_jobs_file_source` finds a file's jobs only when the other side
// has no type affinity: against a bare INTEGER column SQLite converts the
// payload value first and reads every job of the kind instead. The unary `+`
// in `json_extract(j.payload_json,'$.file_id')=+file.id` removes it. Payload
// file ids are always JSON integers, so the comparison is the same.
const DEMAND_ROWS: &str = r#"
WITH candidates AS (
 SELECT d.revision,d.terminal,d.scanner_digest,d.scanner_generation,d.aggregate_revision,file.id,file.size,file.mtime,file.probe_json,
 (SELECT json_object('node',w.target_node_id,
   'recipe',CASE w.consumer_kind WHEN 'native_fel_head' THEN w.request_digest END)
  FROM background_jobs j JOIN background_job_waiters w ON w.job_id=j.id
  WHERE ((w.consumer_kind='native_fel_head' AND w.deadline_ms>json_extract($1,'$.now'))
    OR (w.consumer_kind='fel_requalification' AND w.deadline_ms IS NULL))
    AND w.state IN ('pending','awaiting_hydration')
    AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||w.target_node_id)
    AND j.kind='dv_title_scan' AND j.payload_version=1 AND j.state IN ('queued','running')
    AND json_extract(j.payload_json,'$.file_id')=+file.id
    AND json_extract(j.payload_json,'$.source_size')=file.size
    AND json_extract(j.payload_json,'$.source_mtime')=file.mtime
    AND json_extract(j.payload_json,'$.probe_revision')=d.revision
    AND json_extract(j.payload_json,'$.scanner_digest')=d.scanner_digest
  -- A viewer's head goes first; the sweep's reopen waits behind it.
  ORDER BY w.consumer_kind='fel_requalification',w.created_at_ms,w.request_id LIMIT 1) AS fel_head,

 (SELECT json_group_array(DISTINCT w.consumer_ref)
  FROM background_jobs j JOIN background_job_waiters w ON w.job_id=j.id
  JOIN json_each(CASE WHEN json_type(file.probe_json,'$.plurx_dv_fel_requests_v3')='object'
   THEN json_extract(file.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END) r
   ON r.key=w.consumer_ref AND json_extract(r.value,'$.identity')=w.consumer_ref
  WHERE d.terminal=0 AND j.kind='dv_title_scan' AND j.payload_version=1 AND j.state IN ('queued','running')
   AND json_extract(j.payload_json,'$.file_id')=+file.id
   AND json_extract(j.payload_json,'$.source_size')=file.size
   AND json_extract(j.payload_json,'$.source_mtime')=file.mtime
   AND json_extract(j.payload_json,'$.probe_revision')=d.revision
   AND json_extract(j.payload_json,'$.scanner_digest')=d.scanner_digest
   AND json_extract(r.value,'$.source_size')=file.size AND json_extract(r.value,'$.source_mtime')=file.mtime
   AND w.consumer_kind='playback_qualification' AND w.state IN ('pending','awaiting_hydration')
   AND w.deadline_ms IS NOT NULL AND w.deadline_ms>json_extract($1,'$.now')) AS playback_recipes
 FROM dv_title_jobs_demand d JOIN files file ON file.id=d.file_id
)
SELECT json_object('file_id',file.id,'probe_revision',file.revision,
 'source_size',file.size,'source_mtime',file.mtime,'probe_json',file.probe_json,
 'scanner_digest',file.scanner_digest,'scanner_generation',file.scanner_generation,
 'aggregate_current',json(CASE WHEN file.aggregate_revision=file.revision THEN 'true' ELSE 'false' END),'playback_recipes',json(file.playback_recipes),
 'playback_requested',json(CASE WHEN json_array_length(file.playback_recipes)>0 THEN 'true' ELSE 'false' END),
 'fel_head_target',json_extract(file.fel_head,'$.node'),
 'fel_head_recipe',json_extract(file.fel_head,'$.recipe'),
 'active_job_id',(SELECT j.id FROM background_jobs j WHERE j.kind='dv_title_scan' AND j.payload_version=1 AND j.state IN ('queued','running')
  AND json_extract(j.payload_json,'$.file_id')=+file.id AND json_extract(j.payload_json,'$.probe_revision')=file.revision
  AND json_extract(j.payload_json,'$.source_size')=file.size AND json_extract(j.payload_json,'$.source_mtime')=file.mtime
  AND json_extract(j.payload_json,'$.scanner_digest')=file.scanner_digest ORDER BY CASE WHEN j.state='running' AND j.lease_expires_ms>json_extract($1,'$.now') THEN 0 WHEN j.state='queued' THEN 1 ELSE 2 END,j.created_at_ms,j.id LIMIT 1),
 'queued_job_id',(SELECT j.id FROM background_jobs j WHERE j.kind='dv_title_scan' AND j.payload_version=1 AND j.state='queued'
  AND json_extract(j.payload_json,'$.file_id')=+file.id
  AND json_extract(j.payload_json,'$.source_size')=file.size AND json_extract(j.payload_json,'$.source_mtime')=file.mtime
  AND json_extract(j.payload_json,'$.probe_revision')=file.revision
  AND json_extract(j.payload_json,'$.scanner_digest')=COALESCE(json_extract($1,'$.scanner'),file.scanner_digest)
  ORDER BY CASE WHEN j.state='running' AND j.lease_expires_ms>json_extract($1,'$.now') THEN 0 WHEN j.state='queued' THEN 1 ELSE 2 END,j.created_at_ms,j.id LIMIT 1)) AS result_json
FROM candidates file
"#;

fn maintenance_demands_sql() -> String {
    format!(
        "{DEMAND_ROWS} {}",
        r#"
WHERE file.revision>json_extract($1,'$.after') AND file.revision<=json_extract($1,'$.through')
 AND (json_extract($1,'$.file_id') IS NULL OR file.id=json_extract($1,'$.file_id'))
 AND (json_extract($1,'$.generation') IS NULL OR file.scanner_generation<json_extract($1,'$.generation')
  OR (file.scanner_generation=json_extract($1,'$.generation') AND file.scanner_digest IS json_extract($1,'$.scanner')))
 AND (file.terminal=0 OR file.scanner_digest IS NOT json_extract($1,'$.scanner'))
 AND (json_extract($1,'$.scanned') IS NULL OR json_extract($1,'$.scanned')=
  (file.aggregate_revision IS file.revision AND file.scanner_digest IS json_extract($1,'$.scanner')))
 AND (json_array_length(file.playback_recipes)>0 OR NOT EXISTS(SELECT 1 FROM json_each(CASE WHEN json_type(file.probe_json,'$.plurx_dv_fel_requests_v3')='object'
 THEN json_extract(file.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END))
 OR NOT EXISTS(SELECT 1 FROM background_jobs j WHERE j.kind='dv_title_scan' AND (j.state='cancelling' OR (j.state='running' AND j.lease_expires_ms>json_extract($1,'$.now')))
  AND json_extract(j.payload_json,'$.file_id')=+file.id))
 -- A fragment-index pass about to read this file publishes the same
 -- aggregate from the same pages through its DvTitleRide (DV-TITLE-SCAN.md).
 -- A maintenance scan started meanwhile reads the whole remux a second time
 -- from shared storage. Wait only for a pass that is reading or due now: a
 -- pass in retry backoff, one whose owner's lease lapsed, a submitted pass
 -- (its read is over) and a queued pass a day old (its target is likely
 -- gone) never hold the scan back. A viewer's demand never waits.
 AND (json_array_length(file.playback_recipes)>0 OR NOT EXISTS(SELECT 1 FROM analysis_requests ar
  WHERE ar.component='fragment_index' AND ar.cancel_requested=0
  AND ar.file_id=file.id AND ar.source_size=file.size AND ar.source_mtime=file.mtime
  AND ((ar.state='queued' AND ar.not_before_ms<=json_extract($1,'$.now')
    AND ar.created_at_ms>json_extract($1,'$.now')-86400000)
   OR (ar.state='running' AND ar.lease_expires_ms>json_extract($1,'$.now')))))
ORDER BY file.revision LIMIT 128"#
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "one bounded page: its identity, kind of work, range and clock"
)]
pub(super) async fn demands<T: QueueSql>(
    store: &T,
    scanner: &str,
    generation: Option<i64>,
    work: Option<TitleWork>,
    after: i64,
    through: i64,
    now_ms: i64,
    file_id: Option<i64>,
) -> Result<Vec<TitleDemand>, StoreError> {
    if !digest(scanner)
        || generation.is_some_and(|generation| generation <= 0)
        || after < 0
        || through < after
        || now_ms < 0
        || file_id.is_some_and(|id| id <= 0)
    {
        return Err(StoreError::Task("invalid title demand query".into()));
    }
    let rows = store
        .queue_sql(
            maintenance_demands_sql(),
            encode(&serde_json::json!({"scanner":scanner,"generation":generation,"scanned":work.map(|work| i64::from(work == TitleWork::Evaluation)),"after":after,"through":through,"now":now_ms,"file_id":file_id}))?,
            false,
            true,
        )
        .await?;
    rows.iter().map(|row| decode(row)).collect()
}

/// Read-only bounded keyset walk over exact live recipe interests. A direct
/// file lookup protects an owned live attempt independently of page pressure.
pub(super) async fn playback_demands<T: QueueSql>(
    store: &T,
    after: i64,
    now_ms: i64,
    file_id: Option<i64>,
) -> Result<Vec<TitleDemand>, StoreError> {
    if after < 0 || now_ms < 0 || file_id.is_some_and(|id| id <= 0) {
        return Err(StoreError::Task("invalid live title demand query".into()));
    }
    let rows=store.queue_sql(r#"
WITH live AS MATERIALIZED (
 SELECT job_id,consumer_ref FROM background_job_waiters
 WHERE consumer_kind='playback_qualification' AND state IN ('pending','awaiting_hydration')
  AND deadline_ms>json_extract($1,'$.now') AND length(consumer_ref)=64
), eligible AS (
 SELECT d.revision,d.scanner_digest,d.scanner_generation,d.aggregate_revision,f.id,f.size,f.mtime,f.probe_json,w.consumer_ref,j.id AS job_id,j.state,j.lease_expires_ms
 FROM live w JOIN background_jobs j ON j.id=w.job_id
 JOIN dv_title_jobs_demand d ON d.file_id=json_extract(j.payload_json,'$.file_id')
 JOIN files f ON f.id=d.file_id
 WHERE j.kind='dv_title_scan' AND j.payload_version=1 AND j.state IN ('queued','running') AND d.terminal=0
  AND json_extract(j.payload_json,'$.probe_revision')=d.revision
  AND json_extract(j.payload_json,'$.scanner_digest')=d.scanner_digest
  AND json_extract(j.payload_json,'$.source_size')=f.size AND json_extract(j.payload_json,'$.source_mtime')=f.mtime
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||w.consumer_ref||'.identity')=w.consumer_ref
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||w.consumer_ref||'.source_size')=f.size
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||w.consumer_ref||'.source_mtime')=f.mtime
  AND ((json_extract($1,'$.file') IS NOT NULL AND f.id=json_extract($1,'$.file'))
   OR (json_extract($1,'$.file') IS NULL AND d.revision>json_extract($1,'$.after')))
)
SELECT json_object('file_id',id,'probe_revision',revision,'source_size',size,'source_mtime',mtime,
 'probe_json',probe_json,'scanner_digest',scanner_digest,'scanner_generation',scanner_generation,
 'aggregate_current',json(CASE WHEN aggregate_revision=revision THEN 'true' ELSE 'false' END),'playback_requested',json('true'),
 'playback_recipes',json_group_array(DISTINCT consumer_ref),
 'active_job_id',COALESCE(min(CASE WHEN state='running' AND lease_expires_ms>json_extract($1,'$.now') THEN job_id END),min(CASE WHEN state='queued' THEN job_id END),min(job_id)),'queued_job_id',min(CASE WHEN state='queued' THEN job_id ELSE NULL END)) AS result_json
FROM eligible GROUP BY revision ORDER BY revision LIMIT 128
"#.into(),encode(&serde_json::json!({"after":after,"now":now_ms,"file":file_id}))?,false,true).await?;
    rows.iter().map(|row| decode(row)).collect()
}

pub(super) enum BindAdmission {
    Worker { now_ms: i64 },
    Analysis,
}

/// Bind a trusted installed scanner to this revision. The command atomically
/// invalidates old scanner work without publishing fresh ordinary probe facts.
pub(super) async fn bind<T: QueueSql>(
    store: &T,
    revision: i64,
    scanner: &str,
    generation: i64,
    admission: BindAdmission,
) -> Result<Option<i64>, StoreError> {
    let now_ms = match admission {
        BindAdmission::Worker { now_ms } => Some(now_ms),
        BindAdmission::Analysis => None,
    };
    if revision <= 0 || !digest(scanner) || generation <= 0 || now_ms.is_some_and(|now| now < 0) {
        return Err(StoreError::Task("invalid title scanner binding".into()));
    }
    let body = serde_json::json!({"id":uuid::Uuid::new_v4().to_string(),"revision":revision,"scanner":scanner,"generation":generation,"now_ms":now_ms});
    let rows=store.queue_sql(r#"
INSERT INTO background_job_dv_title_commands(id,operation,request_json,result_json)
SELECT json_extract($1,'$.id'),'bind_dv_title',json($1),json_object(
 'file_id',file_id,'previous_revision',revision,
 'revision',CASE WHEN scanner_digest IS NOT NULL AND scanner_digest IS NOT json_extract($1,'$.scanner')
  THEN (SELECT seq+1 FROM sqlite_sequence WHERE name='dv_title_jobs_demand') ELSE revision END,
 'rotate',scanner_digest IS NOT NULL AND scanner_digest IS NOT json_extract($1,'$.scanner'),
 'changed',scanner_digest IS NOT json_extract($1,'$.scanner'),'bound',json('true'),
 'prepare_until_ms',prepare_until_ms)
FROM dv_title_jobs_demand d WHERE revision=json_extract($1,'$.revision')
 AND (scanner_generation<json_extract($1,'$.generation') OR
  (scanner_generation=json_extract($1,'$.generation') AND scanner_digest IS json_extract($1,'$.scanner')))
 AND (scanner_digest IS NULL OR scanner_digest IS json_extract($1,'$.scanner')
  OR ((SELECT seq FROM sqlite_sequence WHERE name='dv_title_jobs_demand')<9223372036854775807
   AND NOT EXISTS(SELECT 1 FROM background_jobs j
    WHERE j.kind='dv_title_scan' AND j.state IN ('queued','running','cancelling')
     AND json_extract(j.payload_json,'$.file_id')=+d.file_id
     AND json_extract(j.payload_json,'$.probe_revision')=d.revision
     AND (json_extract($1,'$.now_ms') IS NULL OR EXISTS(
      SELECT 1 FROM background_job_waiters w WHERE w.job_id=j.id
       AND w.consumer_kind IN ('playback_qualification','native_fel_head')
       AND w.state IN ('pending','awaiting_hydration')
       AND w.deadline_ms>json_extract($1,'$.now_ms'))))))
RETURNING result_json
"#.into(),encode(&body)?,true,true).await?;
    #[derive(Deserialize)]
    struct Bound {
        revision: i64,
    }
    rows.first()
        .map(|row| decode::<Bound>(row).map(|bound| bound.revision))
        .transpose()
}

/// Title demand a predecessor scanner left with a complete published
/// aggregate, settled or still open (an index pass's ride-along, or a title
/// reopened for FEL recipes): `scanner` reproduces exactly that aggregate.
/// Refusals are never carried: a terminal row without an aggregate may be a
/// cancellation or an exhausted retry rather than a verdict on the bytes, and
/// the catalogue's container is the file extension, not what the scanner
/// sniffs. Nothing with title work in flight.
const CARRY_FORWARD_FROM: &str = r#"
FROM dv_title_jobs_demand AS d JOIN files AS f ON f.id=d.file_id
WHERE json_valid(f.probe_json)
 AND d.scanner_generation<json_extract($1,'$.generation')
 AND d.aggregate_revision=d.revision
 AND d.scanner_digest IN (SELECT value FROM json_each(json_extract($1,'$.predecessors')))
 AND json_extract(f.probe_json,'$.plurx_dv_title_v1.complete')=1
 AND NOT EXISTS(SELECT 1 FROM background_jobs j WHERE j.kind='dv_title_scan'
  AND j.state IN ('queued','running','cancelling')
  AND json_extract(j.payload_json,'$.file_id')=+d.file_id)
"#;

/// Re-point title demand from a predecessor scanner to `scanner` in place,
/// keeping its generation, its terminal state and its published aggregate,
/// instead of the rotation [`bind`] performs, which requires a fresh read.
/// Everything else still rotates when the worker reaches it. A read decides first, so a pass with nothing
/// to carry writes nothing. Returns how many titles were carried.
pub(super) async fn carry_forward<T: QueueSql>(
    store: &T,
    scanner: &str,
    generation: i64,
    predecessors: &[String],
) -> Result<u64, StoreError> {
    if !digest(scanner)
        || generation <= 0
        || predecessors
            .iter()
            .any(|predecessor| !digest(predecessor) || predecessor == scanner)
    {
        return Err(StoreError::Task(
            "invalid title scanner carry-forward".into(),
        ));
    }
    if predecessors.is_empty() {
        return Ok(0);
    }
    let body = encode(
        &serde_json::json!({"scanner": scanner, "generation": generation, "predecessors": predecessors}),
    )?;
    #[derive(Deserialize)]
    struct Count {
        count: u64,
    }
    // Consult the local replica first. The write rechecks compatibility
    // and scanner authority against the committed state.
    let count = format!("SELECT json_object('count',count(*)) AS result_json {CARRY_FORWARD_FROM}");
    let pending = match store.local_replica_sql(count.clone(), body.clone()).await? {
        Some(rows) => rows,
        None => store.queue_sql(count, body.clone(), false, true).await?,
    };
    let pending = pending
        .first()
        .map(|row| decode::<Count>(row).map(|count| count.count))
        .transpose()?
        .unwrap_or(0);
    if pending == 0 {
        return Ok(0);
    }
    let carried = store
        .queue_sql(
            format!(
                "UPDATE dv_title_jobs_demand SET scanner_digest=json_extract($1,'$.scanner'),
 scanner_generation=json_extract($1,'$.generation')
WHERE revision IN (SELECT d.revision {CARRY_FORWARD_FROM})
RETURNING 'true' AS result_json"
            ),
            body,
            true,
            true,
        )
        .await?;
    Ok(carried.len() as u64)
}

pub(super) async fn publish<T: QueueSql>(
    store: &T,
    input: PublishTitleJob,
) -> Result<JobPublishOutcome, StoreError> {
    input.token.validate()?;
    if let Some(m7) = &input.m7 {
        m7.validate()?;
    }
    let out = &input.output;
    if input.now_ms < 0
        || out.file_id <= 0
        || out.probe_revision <= 0
        || out.source_size < 0
        || out.source_mtime < 0
        || !digest(&out.scanner_digest)
        || !out.stats.complete
        || out.stats.eligibility() == TitleEligibility::InvalidAggregate
        || encode(out)?.len() > 64 * 1024
    {
        return Err(StoreError::Task(
            "invalid complete-title publication".into(),
        ));
    }
    let body = serde_json::to_value(input).map_err(|e| StoreError::Task(e.to_string()))?;
    let rows = store
        .queue_sql(
            PUBLISH_SQL
                .replace("__TITLE_JOB_OWNS__", TITLE_JOB_OWNERSHIP)
                .replace(
                    "__CURRENT_FIT_TABLE__",
                    &super::dv_m7_outcomes::CURRENT_FIT_TABLE
                        .replace("$1", "json_extract(body,'$.m7')"),
                ),
            encode(&body)?,
            true,
            true,
        )
        .await?;
    decode(
        rows.first()
            .ok_or_else(|| StoreError::Task("no title publication verdict".into()))?,
    )
}

/// Offer an analysis pass's aggregate to the title's demand. The demand is
/// first bound to the pass's scanner exactly as the title worker binds it, so
/// a successor may rotate demand. The fresh aggregate then replaces any
/// retained result through the same `publish_dv_title` command a
/// job uses, with no job attached. The demand stays open: the title worker
/// finds this revision's aggregate already stored and settles the job without
/// a second read of the file (and qualifies a FEL title while it holds it).
pub(super) async fn publish_from_analysis<T: QueueSql>(
    store: &T,
    output: AnalysisTitleOutput,
) -> Result<AnalysisTitleOutcome, StoreError> {
    if output.file_id <= 0
        || output.source_size < 0
        || output.source_mtime < 0
        || !digest(&output.scanner_digest)
        || output.scanner_generation <= 0
        || !output.stats.complete
        || output.stats.eligibility() == TitleEligibility::InvalidAggregate
        || encode(&output)?.len() > 64 * 1024
    {
        return Err(StoreError::Task(
            "invalid complete-title analysis publication".into(),
        ));
    }
    #[derive(Deserialize)]
    struct Verdict {
        outcome: String,
        revision: Option<i64>,
    }
    for _ in 0..2 {
        let body = serde_json::json!({"id": uuid::Uuid::new_v4().to_string(), "output": output});
        let rows = store
            .queue_sql(ANALYSIS_PUBLISH_SQL.into(), encode(&body)?, true, true)
            .await?;
        let verdict =
            decode::<Verdict>(rows.first().ok_or_else(|| {
                StoreError::Task("no analysis title publication verdict".into())
            })?)?;
        match (verdict.outcome.as_str(), verdict.revision) {
            ("published", _) => return Ok(AnalysisTitleOutcome::Published),
            ("current", _) => return Ok(AnalysisTitleOutcome::Current),
            ("busy", _) => return Ok(AnalysisTitleOutcome::Busy),
            ("unbound", Some(revision)) => {
                // The bind compares in-flight work again in its own write.
                // Re-read the verdict if a concurrent enqueue wins the race.
                bind(
                    store,
                    revision,
                    &output.scanner_digest,
                    output.scanner_generation,
                    BindAdmission::Analysis,
                )
                .await?;
            }
            _ => return Ok(AnalysisTitleOutcome::NoDemand),
        }
    }
    Ok(AnalysisTitleOutcome::NoDemand)
}

/// `job_id` is null: the command's job and waiter settlements match nothing,
/// and only the probe document receives the aggregate.
const ANALYSIS_PUBLISH_SQL: &str = r#"
WITH input AS (SELECT json($1) AS body), verdict AS (
 SELECT body,d.revision AS revision,CASE
  WHEN d.revision IS NULL OR f.id IS NULL
   OR f.size IS NOT json_extract(body,'$.output.source_size')
   OR f.mtime IS NOT json_extract(body,'$.output.source_mtime')
   OR NOT (f.video_codec='hevc' AND f.dv_profile IN (5,7,8) AND f.dv_rpu_present=1
    AND json_valid(f.probe_json)) THEN 'no_demand'
  WHEN d.scanner_generation>json_extract(body,'$.output.scanner_generation')
   OR (d.scanner_generation=json_extract(body,'$.output.scanner_generation')
    AND d.scanner_digest IS NOT json_extract(body,'$.output.scanner_digest')) THEN 'no_demand'
  WHEN d.scanner_digest IS NOT json_extract(body,'$.output.scanner_digest')
   AND EXISTS(SELECT 1 FROM background_jobs job WHERE job.kind='dv_title_scan'
    AND job.state IN ('queued','running','cancelling')
    AND json_extract(job.payload_json,'$.file_id')=+d.file_id) THEN 'busy'
  WHEN d.scanner_generation<json_extract(body,'$.output.scanner_generation') THEN 'unbound'
  WHEN d.terminal=1 AND d.aggregate_revision=d.revision THEN 'current'
  ELSE 'published' END AS outcome
 FROM input LEFT JOIN dv_title_jobs_demand d ON d.file_id=json_extract(body,'$.output.file_id')
 LEFT JOIN files f ON f.id=d.file_id
)
INSERT INTO background_job_dv_title_commands(id,operation,request_json,result_json)
SELECT json_extract(body,'$.id'),'publish_dv_title',body,
 json_object('outcome',outcome,'job_id',NULL,'revision',revision,
  'file_id',json_extract(body,'$.output.file_id'))
FROM verdict RETURNING result_json
"#;

/// Conservative scheduler handoff, never a claim or publication authority.
/// The worker also checks its exact reporter and readable physical source.
pub(super) async fn probe_can_preempt<T: QueueSql>(
    store: &T,
    probe_id: &str,
    title_id: &str,
    node: &str,
    now: i64,
) -> Result<bool, StoreError> {
    if uuid::Uuid::parse_str(probe_id).is_err()
        || uuid::Uuid::parse_str(title_id).is_err()
        || !super::background_jobs::identifier(node)
        || now < 0
    {
        return Err(StoreError::Task(
            "invalid title priority observation".into(),
        ));
    }
    let rows=store.queue_sql(r#"
SELECT 'true' AS result_json FROM background_jobs job
JOIN background_jobs title ON title.id=json_extract($1,'$.title') AND title.kind IN ('dv_title_scan','dv_refit')
 AND title.state='running' AND title.owner_node_id=json_extract($1,'$.node')
 AND title.lease_expires_ms>json_extract($1,'$.now')
WHERE job.id=json_extract($1,'$.probe') AND job.kind='media_probe' AND job.payload_version=1
 AND job.priority>title.priority AND (job.target_node_id IS NULL OR job.target_node_id=json_extract($1,'$.node'))
 AND (job.state='queued' OR (job.state='running' AND job.lease_expires_ms<=json_extract($1,'$.now')))
 AND job.not_before_ms<=json_extract($1,'$.now')
 AND (job.retry_deadline_ms=0 OR job.retry_deadline_ms>json_extract($1,'$.now'))
 AND job.failed_attempts+CASE WHEN job.state='running' THEN 1 ELSE 0 END<job.attempt_limit
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||json_extract($1,'$.node'))
 AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=job.id AND w.state='pending'
  AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract($1,'$.now')))
 AND EXISTS(SELECT 1 FROM files f JOIN items i ON i.id=f.item_id WHERE f.id=json_extract(job.payload_json,'$.file_id')
  AND f.size=json_extract(job.payload_json,'$.source_size') AND f.mtime=json_extract(job.payload_json,'$.source_mtime')
  AND (json_extract(job.payload_json,'$.coordinator.resource')='repair:probe'
   OR json_extract(job.payload_json,'$.coordinator.resource')='scan:library:'||i.library_id))
 AND EXISTS(SELECT 1 FROM job_leases lease WHERE lease.resource=json_extract(job.payload_json,'$.coordinator.resource')
  AND lease.owner_node_id=json_extract(job.payload_json,'$.coordinator.node_id') AND lease.fence=json_extract(job.payload_json,'$.coordinator.fence')
  AND lease.expires_at_ms>json_extract($1,'$.now')
  AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||lease.owner_node_id)
  AND NOT EXISTS(SELECT 1 FROM background_job_domain_leases b WHERE b.resource=lease.resource
   AND (b.domain_fence!=lease.fence OR NOT EXISTS(SELECT 1 FROM background_jobs parent WHERE parent.id=b.job_id
    AND parent.fence=b.job_fence AND parent.state='running' AND parent.owner_node_id=b.node_id
    AND parent.owner_boot_id=b.boot_id AND parent.claim_id=b.claim_id AND parent.lease_expires_ms>json_extract($1,'$.now')))))
 -- Do not interrupt for work blocked on another reader. This deliberately
 -- under-admits; the real claim retains the common resource authority.
 AND NOT EXISTS(SELECT 1 FROM background_job_required_resources r WHERE r.job_id=job.id
  AND (EXISTS(SELECT 1 FROM background_job_reservations h WHERE h.resource_key=r.resource_key
   AND h.job_id!=title.id AND h.expires_at_ms>json_extract($1,'$.now'))
  OR EXISTS(SELECT 1 FROM analysis_source_reservations h WHERE h.resource_key=r.resource_key
   AND h.expires_at_ms>json_extract($1,'$.now'))))
"#.into(),encode(&serde_json::json!({"probe":probe_id,"title":title_id,"node":node,"now":now}))?,false,true).await?;
    Ok(!rows.is_empty())
}

// Both terminal title publication and the nonterminal M7 write must
// recognize the same live attempt and source generation.
pub(super) const TITLE_JOB_OWNERSHIP: &str = r#"
 job.state='running' AND job.kind='dv_title_scan' AND job.payload_version=1
 AND job.owner_node_id=json_extract(body,'$.token.node_id') AND job.owner_boot_id=json_extract(body,'$.token.boot_id')
 AND job.claim_id=json_extract(body,'$.token.claim_id') AND job.fence=json_extract(body,'$.token.fence')
 AND job.revision=json_extract(body,'$.token.revision') AND job.revision<9223372036854775807
 AND job.lease_expires_ms=json_extract(body,'$.token.lease_expires_ms') AND job.lease_expires_ms>json_extract(body,'$.now_ms')
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||job.owner_node_id)
 AND NOT EXISTS(SELECT 1 FROM background_job_required_resources r WHERE r.job_id=job.id
  AND NOT EXISTS(SELECT 1 FROM background_job_reservations h WHERE h.job_id=job.id AND h.fence=job.fence
   AND h.resource_key=r.resource_key AND h.expires_at_ms>=job.lease_expires_ms))
 AND EXISTS(SELECT 1 FROM background_job_waiters w WHERE w.job_id=job.id AND w.state='pending'
  AND (w.deadline_ms IS NULL OR w.deadline_ms>json_extract(body,'$.now_ms')))
 AND json_extract(job.payload_json,'$.file_id')=json_extract(body,'$.output.file_id')
 AND json_extract(job.payload_json,'$.probe_revision')=json_extract(body,'$.output.probe_revision')
 AND json_extract(job.payload_json,'$.source_size')=json_extract(body,'$.output.source_size')
 AND json_extract(job.payload_json,'$.source_mtime')=json_extract(body,'$.output.source_mtime')
 AND json_extract(job.payload_json,'$.scanner_digest')=json_extract(body,'$.output.scanner_digest')
 AND EXISTS(SELECT 1 FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
  WHERE d.revision=json_extract(body,'$.output.probe_revision') AND d.file_id=json_extract(body,'$.output.file_id')
  AND d.scanner_digest=json_extract(body,'$.output.scanner_digest') AND d.terminal=0
  AND f.size=json_extract(body,'$.output.source_size') AND f.mtime=json_extract(body,'$.output.source_mtime')
  AND f.video_codec='hevc' AND f.dv_profile IN (5,7,8) AND f.dv_rpu_present=1 AND json_valid(f.probe_json))
"#;

const PUBLISH_SQL: &str = r#"
WITH input AS (SELECT json($1) AS body), observation AS (
 SELECT body,job.id,job.state,job.result_ref,json_extract(body,'$.output') AS output,
 EXISTS(SELECT 1 FROM background_job_attempts a WHERE a.job_id=job.id
  AND a.fence=job.fence AND a.fence=json_extract(body,'$.token.fence') AND a.claim_id=json_extract(body,'$.token.claim_id')
  AND a.owner_node_id=json_extract(body,'$.token.node_id') AND a.owner_boot_id=json_extract(body,'$.token.boot_id')) AS same_attempt,
 __TITLE_JOB_OWNS__ AS owns
 FROM input LEFT JOIN background_jobs job ON job.id=json_extract(body,'$.token.job_id')
), verdict AS (
 SELECT *,CASE WHEN state='succeeded' AND same_attempt AND result_ref=output THEN 'already_published'
 WHEN NOT COALESCE(owns,0) THEN 'lost_ownership'
 WHEN json_extract(body,'$.m7.observed_fit_table') IS NOT NULL
  AND json_extract(body,'$.m7.observed_fit_table') IS NOT
   (SELECT __CURRENT_FIT_TABLE__ FROM files f WHERE f.id=json_extract(body,'$.output.file_id'))
 THEN 'artifact_conflict' ELSE 'published' END AS outcome FROM observation
)
INSERT INTO background_job_dv_title_commands(id,operation,request_json,result_json)
SELECT json_extract(body,'$.token.claim_id'),'publish_dv_title',body,
 CASE WHEN outcome IN ('published','already_published') THEN json_object('outcome',outcome,'job_id',id,
 'file_id',json_extract(body,'$.output.file_id'),'result_ref',output||'') ELSE json_object('outcome',outcome) END
FROM verdict RETURNING result_json
"#;

/// Compact advisory catalogue reading. Only bounded title aggregates leave
/// SQLite, never the potentially large ordinary probe document. The same
/// parser/eligibility rule used by rendering owns the eligible count.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TitleReadiness {
    pub scanned: u64,
    pub eligible: u64,
}

pub(super) async fn readiness<T: QueueSql>(store: &T) -> Result<TitleReadiness, StoreError> {
    let rows = store
        .queue_sql(
            r#"
SELECT json_extract(probe_json,'$.plurx_dv_title_v1') AS result_json
FROM files WHERE json_valid(probe_json)
AND json_type(probe_json,'$.plurx_dv_title_v1')='object'
AND json_extract(probe_json,'$.plurx_dv_title_v1.schema')=json_extract($1,'$.schema')
"#
            .into(),
            encode(&serde_json::json!({"schema": crate::scan::dv_title::SCHEMA}))?,
            false,
            false,
        )
        .await?;
    let mut result = TitleReadiness::default();
    for row in rows {
        if let Ok(stats) = decode::<DvTitleStats>(&row) {
            if stats.schema == crate::scan::dv_title::SCHEMA {
                result.scanned += 1;
                result.eligible += u64::from(stats.eligibility() == TitleEligibility::Eligible);
            }
        }
    }
    Ok(result)
}

/// Store a title's FEL qualification verdict beside its Dolby Vision facts in
/// its probe document, only while the measured source is still the row's.
/// A reprobe or source change rewrites the document and drops it.
///
/// A title keeps eight recipe rows. When one must go, pre-v4 rows (no encoder
/// class, written only by a node not yet upgraded) go first, then rows
/// derived from another stored measurement, then the oldest. Storing a v4 row
/// drops the v1 verdict and pending pre-v4 requests.
pub(super) async fn put_fel_verdict<T: QueueSql>(
    store: &T,
    file_id: i64,
    source_size: i64,
    source_mtime: i64,
    verdict: &serde_json::Value,
) -> Result<bool, StoreError> {
    if file_id <= 0 || source_size < 0 || source_mtime < 0 || !verdict.is_object() {
        return Err(StoreError::Task("invalid FEL verdict".into()));
    }
    if verdict.get("request").is_some() {
        let row: crate::transcode::dv_fel_qualification::FelRecipeVerdict =
            serde_json::from_value(verdict.clone()).map_err(|e| StoreError::Task(e.to_string()))?;
        if row.verdict.schema != crate::transcode::dv_fel_qualification::SCHEMA
            || !row.request.valid()
            || row.request.source_size != source_size
            || row.request.source_mtime != source_mtime
            || row.verdict.identity != row.request.identity
            || row.verdict.source_size != source_size
            || row.verdict.source_mtime != source_mtime
        {
            return Err(StoreError::Task("invalid exact FEL recipe verdict".into()));
        }
        let body = serde_json::json!({"file":file_id,"size":source_size,"mtime":source_mtime,"identity":row.request.identity,"row":row});
        if encode(&body)?.len() > 64 * 1024 {
            return Err(StoreError::Task("FEL variant receipt exceeds bound".into()));
        }
        let encoded = encode(&body)?;
        store.queue_transaction(vec![(r#"
UPDATE files SET probe_json=json_set(
 json_remove(probe_json,'$.plurx_dv_fel_v1'),
 '$.plurx_dv_fel_requests_v3',
  COALESCE((SELECT json_group_object(key,json(value)) FROM json_each(
   CASE WHEN json_type(files.probe_json,'$.plurx_dv_fel_requests_v3')='object'
    THEN json_extract(files.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END)
   WHERE key!=json_extract($1,'$.identity')
    AND (json_type($1,'$.row.encoder') IS NOT 'object' OR json_extract(value,'$.recipe_version')>=4)), '{}'),
 '$.plurx_dv_fel_variants_v3',json_set(
  COALESCE((SELECT json_group_object(key,json(value)) FROM (
   SELECT key,value FROM json_each(CASE WHEN json_type(files.probe_json,'$.plurx_dv_fel_variants_v3')='object'
    THEN json_extract(files.probe_json,'$.plurx_dv_fel_variants_v3') ELSE '{}' END)
   WHERE key!=json_extract($1,'$.identity')
   ORDER BY (json_type(value,'$.encoder') IS 'object') DESC,
    (json_extract(value,'$.verdict.derived_from') IS NULL) DESC,
    json_extract(value,'$.verdict.measured_at_ms') DESC,key LIMIT 7)), '{}'),
  '$.'||json_extract($1,'$.identity'),json(json_extract($1,'$.row'))))
WHERE id=json_extract($1,'$.file') AND size=json_extract($1,'$.size') AND mtime=json_extract($1,'$.mtime')
 AND dv_profile=7 AND dv_el_present=1 AND json_valid(probe_json)
"#.into(),encoded.clone()),(r#"
UPDATE background_job_waiters SET state='succeeded',
 result_ref='dv-fel:'||json_extract($1,'$.identity'),updated_at_ms=json_extract($1,'$.row.verdict.measured_at_ms')
WHERE consumer_kind='playback_qualification' AND consumer_ref=json_extract($1,'$.identity')
 AND state IN ('pending','awaiting_hydration')
 AND EXISTS(SELECT 1 FROM background_jobs j JOIN dv_title_jobs_demand d ON d.file_id=json_extract(j.payload_json,'$.file_id')
  JOIN files f ON f.id=d.file_id WHERE j.id=background_job_waiters.job_id
  AND j.kind='dv_title_scan' AND j.payload_version=1 AND j.state IN ('queued','running','succeeded')
  AND d.terminal=0 AND d.revision=json_extract(j.payload_json,'$.probe_revision')
  AND d.scanner_digest=json_extract(j.payload_json,'$.scanner_digest')
  AND f.id=json_extract($1,'$.file') AND f.size=json_extract($1,'$.size') AND f.mtime=json_extract($1,'$.mtime')
  AND json_extract(j.payload_json,'$.source_size')=f.size AND json_extract(j.payload_json,'$.source_mtime')=f.mtime
  AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.request.identity')=json_extract($1,'$.identity'))
"#.into(),encoded.clone())]).await?;
        let rows=store.queue_sql(r#"
SELECT 'true' AS result_json FROM files f
WHERE f.id=json_extract($1,'$.file') AND f.size=json_extract($1,'$.size') AND f.mtime=json_extract($1,'$.mtime')
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.request.identity')=json_extract($1,'$.identity')
"#.into(),encoded,false,true).await?;
        return Ok(!rows.is_empty());
    }
    let body = serde_json::json!({"file_id":file_id,"size":source_size,"mtime":source_mtime,"verdict":verdict});
    if encode(&body)?.len() > 64 * 1024 {
        return Err(StoreError::Task("FEL verdict exceeds its bound".into()));
    }
    let rows = store
        .queue_sql(
            format!(
                "UPDATE files SET probe_json=json_set(probe_json,'$.{}',json(json_extract($1,'$.verdict')))
WHERE id=json_extract($1,'$.file_id') AND size=json_extract($1,'$.size')
 AND mtime=json_extract($1,'$.mtime') AND json_valid(probe_json)
 AND dv_profile=7 AND dv_el_present=1
RETURNING 'true' AS result_json",
                crate::transcode::dv_fel_qualification::PROBE_KEY
            ),
            encode(&body)?,
            true,
            true,
        )
        .await?;
    Ok(!rows.is_empty())
}

/// Reopen the same complete title generation to build an admitted head
/// or, for the current prewarm target, measure the exact missing recipe first.
/// The existing aggregate and active title attempts retain their authority.
pub(super) async fn request_fel_head<T: QueueSql>(
    store: &T,
    input: FelHeadRequest,
) -> Result<bool, StoreError> {
    use super::background_jobs::{enqueue_body, EnqueueJob, JobPayload, JobRequest, ENQUEUE_SQL};
    if input.file_id <= 0
        || input.node.is_empty()
        || input.node.len() > 128
        || input.node.chars().any(char::is_control)
        || !digest(&input.scanner_digest)
        || !input.request.valid()
        || input.now_ms < 0
        || matches!(input.purpose, FelHeadPurpose::Viewer { deadline_ms }
            if !(1..=30 * 60 * 1000).contains(&deadline_ms.saturating_sub(input.now_ms)))
    {
        return Err(StoreError::Task("invalid native FEL head demand".into()));
    }
    // Until every node honours the target, the sweep waits its ordinary
    // retry rather than hand its node's measurement to whichever node claims.
    if input.purpose == FelHeadPurpose::Requalification
        && !fel_requalification_understood(store).await?
    {
        return Ok(false);
    }
    // A settled title, or one held open only by the stale sweep's queued
    // requalification, which a viewer may join. ENQUEUE_SQL decides whether
    // this request is admitted.
    #[derive(Deserialize)]
    struct Revision {
        revision: i64,
    }
    let rows = store
        .queue_sql(
            r#"
SELECT json_object('revision',d.revision) AS result_json FROM dv_title_jobs_demand AS d
WHERE d.file_id=json_extract($1,'$.file_id')
 AND d.scanner_digest=json_extract($1,'$.scanner_digest')
 AND (d.terminal=1 OR EXISTS(SELECT 1 FROM background_jobs j
   JOIN background_job_waiters w ON w.job_id=j.id
  WHERE j.kind='dv_title_scan' AND j.state='queued'
   AND json_extract(j.payload_json,'$.probe_revision')=d.revision
   AND w.consumer_kind='fel_requalification' AND w.state='pending'))
"#
            .into(),
            encode(&input)?,
            false,
            true,
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    let revision = decode::<Revision>(row)?.revision;
    let episode = uuid::Uuid::new_v4().to_string();
    let (scope, consumer_kind, deadline_ms) = match input.purpose {
        FelHeadPurpose::Viewer { deadline_ms } => {
            ("dv-native-fel-head", "native_fel_head", Some(deadline_ms))
        }
        FelHeadPurpose::Requalification => {
            (FEL_REQUALIFICATION_SCOPE, FEL_REQUALIFICATION_KIND, None)
        }
    };
    let enqueue = EnqueueJob {
        id: episode.clone(),
        payload: JobPayload::DvTitleScan {
            file_id: input.file_id,
            source_size: input.request.source_size,
            source_mtime: input.request.source_mtime,
            probe_revision: revision,
            scanner_digest: input.scanner_digest.clone(),
        },
        dedupe_key: format!(
            "dv-title-generation:{}:{}:{}",
            input.file_id, revision, input.scanner_digest
        ),
        priority: 0,
        not_before_ms: input.now_ms,
        now_ms: input.now_ms,
        request: JobRequest {
            scope: scope.into(),
            request_id: episode.clone(),
            request_digest: input.request.identity,
            consumer_kind: consumer_kind.into(),
            consumer_ref: input.file_id.to_string(),
            target_node_id: Some(input.node),
            deadline_ms,
            retain_identity: false,
        },
    };
    enqueue.validate()?;
    let mut body = enqueue_body(store, &enqueue).await?;
    body["native_fel_head_reopen"] = 1.into();
    if input.measure_if_missing {
        body["native_fel_head_measure_missing"] = 1.into();
    }
    let body = encode(&body)?;
    // Enqueue may admit this exact settled title within the transaction. Only
    // the resulting job and waiter authorize reopening it. A refusal leaves
    // the title settled and no worker can observe a job before it reopens. A
    // viewer may instead join the sweep's queued reopen (ENQUEUE_SQL); the
    // title is already open and the update below matches nothing.
    store
        .queue_transaction(vec![
            (ENQUEUE_SQL.to_owned(), body.clone()),
            (
                r#"
UPDATE dv_title_jobs_demand AS d SET terminal=0
WHERE d.file_id=json_extract($1,'$.payload.file_id')
 AND d.revision=json_extract($1,'$.payload.probe_revision')
 AND d.scanner_digest=json_extract($1,'$.payload.scanner_digest') AND d.terminal=1
 AND EXISTS(SELECT 1 FROM background_jobs j JOIN background_job_waiters w ON w.job_id=j.id
  WHERE j.id=json_extract($1,'$.id') AND j.kind='dv_title_scan' AND j.payload_version=1
   AND j.payload_json=json_extract($1,'$.payload') AND j.state='queued'
   AND w.request_scope=json_extract($1,'$.request.scope') AND w.request_id=json_extract($1,'$.request.request_id')
   AND w.request_digest=json_extract($1,'$.request.request_digest')
   AND w.consumer_kind=json_extract($1,'$.request.consumer_kind')
   AND w.consumer_ref=json_extract($1,'$.request.consumer_ref') AND w.state='pending'
   AND w.target_node_id=json_extract($1,'$.request.target_node_id')
   AND w.deadline_ms IS json_extract($1,'$.request.deadline_ms'))
"#
                .to_owned(),
                body,
            ),
        ])
        .await?;
    // Our waiter, on a new job or (a viewer) on the sweep's queued one.
    let rows = store
        .queue_sql(
            r#"
SELECT 'true' AS result_json FROM background_job_waiters
WHERE request_scope=json_extract($1,'$.scope') AND request_id=json_extract($1,'$.id')
 AND state='pending'
"#
            .into(),
            encode(&serde_json::json!({"scope": scope, "id": episode}))?,
            false,
            true,
        )
        .await?;
    Ok(!rows.is_empty())
}

/// End stale-verdict sweep reopens that can no longer be served: those
/// targeted at a node that left the cluster, and with `node`, that node's own
/// (it can no longer measure: FEL qualification off or no FEL backend). Each
/// waiter is cancelled through the common `cancel_waiter` command, which
/// cancels a job left with no live interest; the title then settles again,
/// to be listed afresh by whichever node still needs it. At most `limit`
/// waiters per call. How many were cancelled.
pub(super) async fn retire_fel_requalification<T>(
    store: &T,
    node: Option<&str>,
    now_ms: i64,
    limit: u32,
) -> Result<usize, StoreError>
where
    T: QueueSql + super::background_jobs::BackgroundJobStore,
{
    use super::background_jobs::CancelWaiter;
    #[derive(Deserialize)]
    struct Waiter {
        request_id: String,
    }
    let rows = store
        .queue_sql(
            r#"
SELECT json_object('request_id',w.request_id) AS result_json FROM background_job_waiters w
WHERE w.request_scope='dv-fel-requalification' AND w.consumer_kind='fel_requalification'
 AND w.state IN ('pending','awaiting_hydration')
 AND ((json_type($1,'$.node')='text' AND w.target_node_id=json_extract($1,'$.node'))
  OR EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||w.target_node_id))
ORDER BY w.created_at_ms,w.request_id LIMIT json_extract($1,'$.limit')
"#
            .into(),
            encode(&serde_json::json!({"node": node, "limit": limit}))?,
            false,
            true,
        )
        .await?;
    let mut cancelled = 0;
    for row in &rows {
        let waiter = decode::<Waiter>(row)?;
        if store
            .cancel_waiter(CancelWaiter {
                scope: FEL_REQUALIFICATION_SCOPE.into(),
                request_id: waiter.request_id,
                now_ms,
            })
            .await?
            .is_some_and(|outcome| outcome.cancelled)
        {
            cancelled += 1;
        }
    }
    Ok(cancelled)
}

/// Retire the FEL state no lookup reads, on up to `limit` titles. A title
/// whose complete-title scan rules out a full enhancement layer (MEL, or RPUs
/// that disagree; [`TITLE_SCAN_RULES_OUT_FEL`]) loses
/// every FEL key: it is never reconstructed, and a request left on it held
/// its title scan back forever. Otherwise the pre-v4 state goes: verdict rows
/// with no encoder class, requests below the v4 recipe version, and the v1
/// verdict.
/// None of it is read: a v4 lookup is keyed by the reconstruction and
/// encoder class, so a title holding only pre-v4 rows is re-measured once
/// under v4 (the exact-identity carry-over it once waited on never matched,
/// because the v3 key moved with every helper-bundle build). A title that
/// held a verdict (pre-v4 or v1) keeps a (possibly empty) variants object,
/// which is what marks it as once qualified to [`stale_fel_titles`], so its
/// re-measurement is asked for; a title with only pending requests gains no
/// such mark.
/// Idempotent; returns the number of titles rewritten, so a caller drains
/// until zero.
pub(super) async fn retire_obsolete_fel<T: QueueSql>(
    store: &T,
    limit: u32,
) -> Result<u64, StoreError> {
    if limit == 0 || limit > 512 {
        return Err(StoreError::Task(
            "invalid obsolete FEL retirement bound".into(),
        ));
    }
    let body = encode(&serde_json::json!({"limit": limit}))?;
    #[derive(Deserialize)]
    struct Count {
        count: u64,
    }
    // Consult the local replica first, so a drained catalogue costs a read,
    // not a replicated write. The write re-selects against committed state.
    let count = format!(
        "SELECT json_object('count',count(*)) AS result_json
FROM (SELECT f.id {OBSOLETE_FEL_FROM} LIMIT json_extract($1,'$.limit'))"
    );
    let pending = match store.local_replica_sql(count.clone(), body.clone()).await? {
        Some(rows) => rows,
        None => store.queue_sql(count, body.clone(), false, true).await?,
    };
    let pending = pending
        .first()
        .map(|row| decode::<Count>(row).map(|count| count.count))
        .transpose()?
        .unwrap_or(0);
    if pending == 0 {
        return Ok(0);
    }
    let rows = store
        .queue_sql(
            format!(
                r#"UPDATE files SET probe_json=CASE WHEN {rules_out}
 THEN json_remove(probe_json,'$.plurx_dv_fel_variants_v3','$.plurx_dv_fel_requests_v3','$.plurx_dv_fel_v1')
 ELSE json_remove(
 CASE WHEN json_type(probe_json,'$.plurx_dv_fel_variants_v3')='object'
   OR json_type(probe_json,'$.plurx_dv_fel_v1') IS NOT NULL
 THEN json_set(
  CASE WHEN json_type(probe_json,'$.plurx_dv_fel_requests_v3')='object'
  THEN json_set(probe_json,'$.plurx_dv_fel_requests_v3',{requests})
  ELSE probe_json END,
  '$.plurx_dv_fel_variants_v3',
  COALESCE((SELECT json_group_object(e.key,json(e.value)) FROM json_each(
   CASE WHEN json_type(files.probe_json,'$.plurx_dv_fel_variants_v3')='object'
    THEN json_extract(files.probe_json,'$.plurx_dv_fel_variants_v3') ELSE '{{}}' END) e
   WHERE CASE WHEN e.type='object' THEN json_type(e.value,'$.encoder')='object' ELSE 0 END), '{{}}'))
 ELSE json_set(probe_json,'$.plurx_dv_fel_requests_v3',{requests})
 END,
 '$.plurx_dv_fel_v1') END
WHERE id IN (SELECT f.id {OBSOLETE_FEL_FROM} ORDER BY f.id LIMIT json_extract($1,'$.limit'))
RETURNING 'true' AS result_json"#,
                requests = "COALESCE((SELECT json_group_object(e.key,json(e.value)) FROM json_each(
   json_extract(files.probe_json,'$.plurx_dv_fel_requests_v3')) e
   WHERE CASE WHEN e.type='object' THEN json_extract(e.value,'$.recipe_version')>=4 ELSE 0 END), '{}')",
                rules_out = TITLE_SCAN_RULES_OUT_FEL.replace("f.probe_json", "probe_json"),
            ),
            body,
            true,
            true,
        )
        .await?;
    Ok(rows.len() as u64)
}

/// The complete-title scan recorded that `f` has no full enhancement layer
/// (a consistent minimal one, or RPUs that disagree): the SQL form of
/// [`crate::scan::dv_title::title_scan_rules_out_fel`]. An unknown kind, a
/// malformed record or a document without one rules nothing out: always 0 or
/// 1, never NULL, so `NOT` of it keeps such a title.
macro_rules! title_scan_rules_out_fel {
    () => {
        "COALESCE(json_extract(f.probe_json,'$.plurx_dv_title_v1.el_kind.state')='inconsistent' \
OR (json_extract(f.probe_json,'$.plurx_dv_title_v1.el_kind.state')='consistent' \
AND json_extract(f.probe_json,'$.plurx_dv_title_v1.el_kind.value') = 'mel'),0)"
    };
}
pub(super) const TITLE_SCAN_RULES_OUT_FEL: &str = title_scan_rules_out_fel!();

/// Profile 7 enhancement-layer titles holding FEL state no lookup reads: any
/// FEL key on a title whose scan rules out a full layer, else pre-v4 state
/// (a v1 verdict, a verdict row with no encoder class, or a request below
/// recipe v4). An entry that is not a JSON object is pre-v4 state too, so one
/// malformed entry is dropped instead of failing every pass.
const OBSOLETE_FEL_FROM: &str = concat!(
    "FROM files f
WHERE f.dv_profile=7 AND f.dv_el_present=1 AND json_valid(f.probe_json) AND ((",
    title_scan_rules_out_fel!(),
    " AND (json_type(f.probe_json,'$.plurx_dv_fel_variants_v3') IS NOT NULL
  OR json_type(f.probe_json,'$.plurx_dv_fel_requests_v3') IS NOT NULL
  OR json_type(f.probe_json,'$.plurx_dv_fel_v1') IS NOT NULL))
  OR ",
    r#"json_type(f.probe_json,'$.plurx_dv_fel_v1') IS NOT NULL
  OR EXISTS(SELECT 1 FROM json_each(CASE WHEN json_type(f.probe_json,'$.plurx_dv_fel_variants_v3')='object'
   THEN json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3') ELSE '{}' END) v
   WHERE CASE WHEN v.type='object' THEN json_type(v.value,'$.encoder') IS NOT 'object' ELSE 1 END)
  OR EXISTS(SELECT 1 FROM json_each(CASE WHEN json_type(f.probe_json,'$.plurx_dv_fel_requests_v3')='object'
   THEN json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END) r
   WHERE CASE WHEN r.type='object' THEN COALESCE(json_extract(r.value,'$.recipe_version'),0)<4 ELSE 1 END))"#
);

/// The most of each kind of queued title one listing returns, so a pile of
/// them cannot crowd out titles not yet reopened.
const QUEUED_STALE_LISTING: u32 = 32;

/// The titles `node`'s `Requalify` turns should take, oldest generation
/// first within each part, bounded by `limit`:
///
/// - first, titles `node`'s stale sweep already reopened: a queued title job
///   carrying `node`'s pending `fel_requalification` waiter, on the current
///   demand, that `node` may claim now (no viewer's live head has joined it,
///   which is served first). The waiter is durable, so this listing is too:
///   a turn the reader cap refused, or a restart, does not lose the title to
///   the maintenance walk.
/// - then titles whose queued title job is for no node in particular (an M7
///   reopen) and which `node` may claim now. A title has one job at a time, so
///   no reopen can be queued beside it; `node` measures its verdict under that
///   job and hands it back, instead of leaving both to the maintenance walk
///   (file 5420 waited behind one from 2026-12-20). Only with a current
///   aggregate, so the turn never starts a whole-title scan.
/// - then settled titles with no title job in flight.
///
/// All are complete Profile 7 FEL titles under `scanner` whose stored
/// verdict was measured under another FEL identity (reconstruction, recipe
/// or encoder class): what a head measurement on the existing aggregate can
/// re-qualify (the same conditions its enqueue admits).
pub(super) async fn stale_fel_titles<T: QueueSql>(
    store: &T,
    identity: &str,
    scanner: &str,
    node: &str,
    now_ms: i64,
    limit: u32,
) -> Result<Vec<i64>, StoreError> {
    if !digest(identity)
        || !digest(scanner)
        || node.is_empty()
        || node.len() > 128
        || node.chars().any(char::is_control)
        || now_ms < 0
        || limit == 0
        || limit > 128
    {
        return Err(StoreError::Task("invalid FEL staleness query".into()));
    }
    #[derive(Deserialize)]
    struct Title {
        file_id: i64,
    }
    let stale = format!(
        "f.dv_profile=7 AND f.dv_el_present=1 AND json_valid(f.probe_json)
 AND json_extract(f.probe_json,'$.plurx_dv_title_v1.complete')=1
 AND NOT {rules_out}
 AND (json_type(f.probe_json,'$.{key}')='object' OR json_type(f.probe_json,'$.plurx_dv_fel_variants_v3')='object')
 AND json_extract(f.probe_json,'$.{key}.identity') IS NOT json_extract($1,'$.identity')
 AND NOT EXISTS(SELECT 1 FROM json_each(CASE WHEN json_type(f.probe_json,'$.plurx_dv_fel_variants_v3')='object'
 THEN json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3') ELSE '{{}}' END) variant
 WHERE json_extract(variant.value,'$.request.backend_identity')=json_extract($1,'$.identity')
 AND json_extract(variant.value,'$.verdict.source_size')=f.size AND json_extract(variant.value,'$.verdict.source_mtime')=f.mtime)",
        key = crate::transcode::dv_fel_qualification::PROBE_KEY,
        rules_out = TITLE_SCAN_RULES_OUT_FEL,
    );
    use super::background_jobs_observation::job_paused_sql;
    let claim = claim_state!();
    let queued = "job.kind='dv_title_scan' AND job.payload_version=1 AND job.state='queued'
     AND json_extract(job.payload_json,'$.file_id')=+f.id
     AND json_extract(job.payload_json,'$.probe_revision')=d.revision
     AND json_extract(job.payload_json,'$.scanner_digest')=d.scanner_digest
     AND json_extract(job.payload_json,'$.source_size')=f.size
     AND json_extract(job.payload_json,'$.source_mtime')=f.mtime";
    // The claim's own job gates (pause, retry backoff and deadline, attempt
    // budget, this node's membership): a job they refuse is not offered, or
    // its turn would retry every backoff until they lift.
    let claimable = format!(
        "EXISTS(SELECT 1 FROM background_jobs WHERE background_jobs.id=job.id AND {claim})"
    );
    let rows = store
        .queue_sql(
            format!(
                "SELECT json_object('file_id',id) AS result_json FROM (
 SELECT * FROM (SELECT f.id,0 AS part,d.revision AS revision
  FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
  WHERE d.terminal=0 AND d.scanner_digest=json_extract($1,'$.scanner') AND {stale}
   AND EXISTS(SELECT 1 FROM background_jobs job JOIN background_job_waiters w ON w.job_id=job.id
    WHERE {queued}
     AND w.consumer_kind='fel_requalification' AND w.state='pending'
     AND w.target_node_id=json_extract($1,'$.node')
     AND NOT EXISTS(SELECT 1 FROM background_job_waiters v WHERE v.job_id=job.id
      AND v.consumer_kind='native_fel_head' AND v.state IN ('pending','awaiting_hydration')
      AND v.deadline_ms>json_extract($1,'$.now'))
     AND {claimable})
  ORDER BY d.revision LIMIT json_extract($1,'$.queued'))
 UNION ALL
 SELECT * FROM (SELECT f.id,1 AS part,d.revision AS revision
  FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
  WHERE d.terminal=0 AND d.scanner_digest=json_extract($1,'$.scanner')
   AND d.aggregate_revision=d.revision AND {stale}
   AND EXISTS(SELECT 1 FROM background_jobs job WHERE {queued}
     AND NOT EXISTS(SELECT 1 FROM background_job_waiters v WHERE v.job_id=job.id
      AND v.consumer_kind IN ('fel_requalification','native_fel_head','playback_qualification')
      AND v.state IN ('pending','awaiting_hydration')
      AND (v.deadline_ms IS NULL OR v.deadline_ms>json_extract($1,'$.now')))
     AND {claimable})
  ORDER BY d.revision LIMIT json_extract($1,'$.queued'))
 UNION ALL
 SELECT * FROM (SELECT f.id,2 AS part,d.revision AS revision
  FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
  WHERE d.terminal=1 AND d.scanner_digest=json_extract($1,'$.scanner') AND {stale}
   AND NOT EXISTS(SELECT 1 FROM background_jobs job WHERE job.kind='dv_title_scan'
    AND job.state IN ('queued','running','cancelling')
    AND json_extract(job.payload_json,'$.file_id')=+f.id)
  ORDER BY d.revision LIMIT json_extract($1,'$.limit'))
) ORDER BY part,revision LIMIT json_extract($1,'$.limit')"
            ),
            encode(&serde_json::json!({
                "identity": identity,
                "scanner": scanner,
                "node": node,
                "now": now_ms,
                "node_id": node,
                "now_ms": now_ms,
                "queued": limit.min(QUEUED_STALE_LISTING),
                "limit": limit,
            }))?,
            false,
            true,
        )
        .await?;
    rows.iter()
        .map(|row| decode::<Title>(row).map(|title| title.file_id))
        .collect()
}

/// Reopen settled Profile 7 enhancement-layer titles whose M7 evaluation is
/// stale for `identity` (the running M7 build and tools) and the current
/// fitted F+ table under `fit_version`, each with a queued title job. Returns
/// the titles reopened; one claimed or changed in between stays as it was.
///
/// A title is stale when its generation has no recorded M7 outcome, or when
/// its outcome is `unsupported` (or the sweep's own `pending`) and was
/// recorded under another identity or another fitted table. `result`,
/// `not_applicable` and other `inconclusive` outcomes remain terminal. A
/// legacy target-bound stop can reopen once under a new M7 identity while
/// its fitted table still matches. The original outcome is archived. The reopen keeps
/// the generation, so the title job reuses its stored aggregate instead of
/// reading the source again, and records `pending` under this identity and
/// table in the same transaction: the loop-breaker, so a title reopens at most
/// once per (identity, fitted table) whatever its job then does, including
/// being cancelled or failing.
pub(super) async fn reopen_stale_m7<T: QueueSql>(
    store: &T,
    identity: &str,
    fit_version: &str,
    limit: u32,
    now_ms: i64,
) -> Result<Vec<i64>, StoreError> {
    if !digest(identity)
        || !super::dv_refit_jobs::valid_fit_version(fit_version)
        || limit == 0
        || limit > 128
        || now_ms < 0
    {
        return Err(StoreError::Task("invalid M7 title reopen".into()));
    }
    use super::background_jobs::{
        enqueue_body, BackgroundJobStore, EnqueueJob, JobPayload, JobRequest, ENQUEUE_SQL,
    };
    #[derive(Deserialize)]
    struct Title {
        file_id: i64,
        revision: i64,
        scanner_digest: String,
        source_size: i64,
        source_mtime: i64,
    }
    let current = super::dv_m7_outcomes::CURRENT_FIT_TABLE;
    let rate_gate = super::dv_m7_attempts::legacy_rate_gate_sql("o.gate");
    let legacy_stop = format!(
        "(o.outcome='inconclusive' AND o.fit_table<>'' AND o.fit_table={current}
 AND o.identity IS NOT json_extract($1,'$.identity')
 AND {rate_gate}
 AND NOT EXISTS(SELECT 1 FROM dv_m7_rate_supersessions_v1 history WHERE history.revision=d.revision))"
    );
    let candidates = format!(
        "FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
 LEFT JOIN dv_m7_title_outcomes_v1 o ON o.revision=d.revision
WHERE d.terminal=1 AND d.scanner_digest IS NOT NULL
 AND f.dv_profile=7 AND f.dv_el_present=1 AND json_valid(f.probe_json)
 AND json_type(f.probe_json,'$.{field}')='object'
 AND (o.revision IS NULL OR (o.outcome IN ('unsupported','pending')
  AND (o.identity IS NOT json_extract($1,'$.identity') OR o.fit_table IS NOT {current})) OR {legacy_stop})
 AND NOT EXISTS(SELECT 1 FROM background_jobs job WHERE job.kind='dv_title_scan'
  AND job.state IN ('queued','running','cancelling')
  AND json_extract(job.payload_json,'$.file_id')=+f.id)",
        field = crate::scan::dv_title::PROBE_FIELD
    );
    let rows = store
        .queue_sql(
            format!(
                "SELECT json_object('file_id',f.id,'revision',d.revision,'scanner_digest',d.scanner_digest,
 'source_size',f.size,'source_mtime',f.mtime) AS result_json {candidates}
ORDER BY d.revision LIMIT json_extract($1,'$.limit')"
            ),
            encode(&serde_json::json!({
                "identity": identity, "fit_version": fit_version, "limit": limit,
            }))?,
            false,
            true,
        )
        .await?;
    let titles = rows
        .iter()
        .map(|row| decode::<Title>(row))
        .collect::<Result<Vec<_>, _>>()?;
    let provided = format!(
        "WITH provided AS (SELECT json($1) AS body WHERE EXISTS(SELECT 1 {candidates}
 AND d.file_id=json_extract($1,'$.payload.file_id') AND d.revision=json_extract($1,'$.payload.probe_revision'))), input AS MATERIALIZED ("
    );
    let guarded_enqueue = ENQUEUE_SQL.replacen(
        "WITH provided AS (SELECT json($1) AS body), input AS MATERIALIZED (",
        &provided,
        1,
    );
    let mut reopened = Vec::new();
    for title in titles {
        // The title's own request identity still names the settled job, whose
        // receipt would answer a new request with it; the reopened attempt is
        // a fresh request, enqueued in the same transaction that reopens it.
        let request = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let enqueue = EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::DvTitleScan {
                file_id: title.file_id,
                source_size: title.source_size,
                source_mtime: title.source_mtime,
                probe_revision: title.revision,
                scanner_digest: title.scanner_digest.clone(),
            },
            dedupe_key: format!(
                "dv-title-generation:{}:{}:{}",
                title.file_id, title.revision, title.scanner_digest
            ),
            priority: 0,
            not_before_ms: now_ms,
            now_ms,
            request: JobRequest {
                scope: "dv-title".into(),
                request_id: request.clone(),
                request_digest: request,
                consumer_kind: "dv_title_scan".into(),
                consumer_ref: title.file_id.to_string(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        };
        enqueue.validate()?;
        let mut body = enqueue_body(store, &enqueue).await?;
        body["m7_reopen"] = 1.into();
        body["identity"] = identity.into();
        body["fit_version"] = fit_version.into();
        let body = encode(&body)?;
        let guard = encode(&serde_json::json!({
            "identity": identity,
            "fit_version": fit_version,
            "file": title.file_id,
            "revision": title.revision,
            "job": enqueue.id,
            "now": now_ms,
        }))?;
        // Admit only a title that still meets the sweep conditions. The
        // newly queued job authorizes reopening and marking its generation.
        store
            .queue_transaction(vec![
                (guarded_enqueue.clone(), body),
                (
                    "UPDATE dv_title_jobs_demand SET terminal=0
WHERE revision=json_extract($1,'$.revision') AND file_id=json_extract($1,'$.file') AND terminal=1
 AND EXISTS(SELECT 1 FROM background_jobs j WHERE j.id=json_extract($1,'$.job')
  AND j.kind='dv_title_scan' AND j.state='queued')"
                        .to_owned(),
                    guard.clone(),
                ),
                (
                    format!(
                        "INSERT INTO dv_m7_rate_supersessions_v1(revision,file_id,old_identity,new_identity,fit_table,gate,at_ms)
SELECT d.revision,d.file_id,o.identity,json_extract($1,'$.identity'),o.fit_table,o.gate,o.at_ms
FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
JOIN dv_m7_title_outcomes_v1 o ON o.revision=d.revision
WHERE d.revision=json_extract($1,'$.revision') AND d.file_id=json_extract($1,'$.file') AND d.terminal=0
 AND {legacy_stop} AND EXISTS(SELECT 1 FROM background_jobs j WHERE j.id=json_extract($1,'$.job')
  AND j.kind='dv_title_scan' AND j.state='queued')"
                    ),
                    guard.clone(),
                ),
                (
                    format!(
                        "INSERT INTO dv_m7_title_outcomes_v1(revision,file_id,identity,fit_table,outcome,gate,at_ms)
SELECT d.revision,d.file_id,json_extract($1,'$.identity'),{current},'pending',NULL,json_extract($1,'$.now')
FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
WHERE d.revision=json_extract($1,'$.revision') AND d.file_id=json_extract($1,'$.file') AND d.terminal=0
 AND EXISTS(SELECT 1 FROM background_jobs j WHERE j.id=json_extract($1,'$.job')
  AND j.kind='dv_title_scan' AND j.state='queued')
ON CONFLICT(revision) DO UPDATE SET identity=excluded.identity,fit_table=excluded.fit_table,
 outcome='pending',gate=NULL,at_ms=excluded.at_ms"
                    ),
                    guard,
                ),
            ])
            .await?;
        if store.background_job(&enqueue.id).await?.is_some() {
            reopened.push(title.file_id);
        }
    }
    Ok(reopened)
}

/// How many titles hold a FEL verdict for `identity`, and how many of those
/// admit reconstruction. Advisory (Developer tab) only. Walks the Dolby
/// Vision title demand (one row per DV title) and reads each title's row by
/// its key, so it never scans the whole catalogue.
pub(super) async fn fel_verdict_counts<T: QueueSql>(
    store: &T,
    identity: &str,
) -> Result<(u64, u64), StoreError> {
    let rows=store.queue_sql(r#"
SELECT json_object('size',f.size,'mtime',f.mtime,
 'legacy',json_extract(f.probe_json,'$.plurx_dv_fel_v1'),
 'variants',json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3')) AS result_json
FROM dv_title_jobs_demand d JOIN files f ON f.id=d.file_id
WHERE f.dv_profile=7 AND f.dv_el_present=1 AND json_valid(f.probe_json) AND json_type($1)='object'
 AND (json_type(f.probe_json,'$.plurx_dv_fel_v1')='object' OR json_type(f.probe_json,'$.plurx_dv_fel_variants_v3')='object')
"#.into(),"{}".into(),false,false).await?;
    let mut counts = (0, 0);
    for row in rows {
        let row: serde_json::Value = decode(&row)?;
        let size = row["size"].as_i64();
        let mtime = row["mtime"].as_i64();
        let mut answers = Vec::new();
        if let Ok(verdict) = serde_json::from_value::<
            crate::transcode::dv_fel_qualification::FelVerdict,
        >(row["legacy"].clone())
        {
            if verdict.identity == identity
                && Some(verdict.source_size) == size
                && Some(verdict.source_mtime) == mtime
            {
                answers.push(verdict.admitted);
            }
        }
        if let Some(variants) = row["variants"].as_object() {
            for value in variants.values().take(8) {
                if let Ok(receipt) = serde_json::from_value::<
                    crate::transcode::dv_fel_qualification::FelRecipeVerdict,
                >(value.clone())
                {
                    if receipt.request.valid()
                        && (receipt.request.backend_identity == identity
                            || receipt.request.identity == identity)
                        && Some(receipt.verdict.source_size) == size
                        && Some(receipt.verdict.source_mtime) == mtime
                    {
                        answers.push(receipt.verdict.admitted);
                    }
                }
            }
        }
        if !answers.is_empty() {
            counts.0 += 1;
            counts.1 += u64::from(answers.into_iter().any(|v| v));
        }
    }
    Ok(counts)
}

/// Persist one private, source-bound recipe request; the existing title outbox
/// reopens it after any current owner completes. No publication consumes peers.
pub(super) async fn request_fel_variant<T: QueueSql>(
    store: &T,
    file_id: i64,
    request: &crate::transcode::dv_fel_qualification::FelRecipeRequest,
) -> Result<bool, StoreError> {
    if file_id <= 0 || !request.valid() {
        return Err(StoreError::Task("invalid FEL recipe request".into()));
    }
    let body = serde_json::json!({"file":file_id,"request":request,"identity":request.identity,"size":request.source_size,"mtime":request.source_mtime,"schema":crate::transcode::dv_fel_qualification::SCHEMA});
    let encoded = encode(&body)?;
    store.queue_transaction(vec![(r#"
UPDATE files SET probe_json=json_set(probe_json,
 '$.plurx_dv_fel_requests_v3',json_set(COALESCE((SELECT json_group_object(key,json(value))
 FROM json_each(CASE WHEN json_type(files.probe_json,'$.plurx_dv_fel_requests_v3')='object'
 THEN json_extract(files.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END)
 WHERE json_extract(value,'$.source_size')=files.size AND json_extract(value,'$.source_mtime')=files.mtime
  AND (json_extract($1,'$.request.recipe_version') IS NULL OR json_extract(value,'$.recipe_version')>=4)),'{}'),
 '$.'||json_extract($1,'$.identity'),json(json_extract($1,'$.request'))))
WHERE id=json_extract($1,'$.file') AND size=json_extract($1,'$.size') AND mtime=json_extract($1,'$.mtime')
 AND dv_profile=7 AND dv_el_present=1 AND json_valid(probe_json)
 AND EXISTS(SELECT 1 FROM dv_title_jobs_demand d WHERE d.file_id=files.id)
 AND (json_type(probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')) IS NOT NULL
 OR (SELECT count(*) FROM json_each(CASE WHEN json_type(files.probe_json,'$.plurx_dv_fel_requests_v3')='object'
 THEN json_extract(files.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END)
 WHERE json_extract(value,'$.source_size')=files.size AND json_extract(value,'$.source_mtime')=files.mtime
  AND (json_extract($1,'$.request.recipe_version') IS NULL OR json_extract(value,'$.recipe_version')>=4))<8)
"#.into(),encoded.clone()),(r#"
UPDATE dv_title_jobs_demand AS d SET terminal=0 WHERE d.file_id=json_extract($1,'$.file') AND d.terminal=1
 AND NOT EXISTS(SELECT 1 FROM background_jobs j WHERE j.kind='dv_title_scan' AND j.state IN ('cancelling','cancelled','failed')
  AND json_extract(j.payload_json,'$.probe_revision')=d.revision)
 AND EXISTS(SELECT 1 FROM files f WHERE f.id=d.file_id AND f.size=json_extract($1,'$.size') AND f.mtime=json_extract($1,'$.mtime')
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')||'.identity')=json_extract($1,'$.identity')
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')||'.source_size')=f.size
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')||'.source_mtime')=f.mtime)
 AND NOT EXISTS(SELECT 1 FROM background_jobs j WHERE j.kind='dv_title_scan' AND j.state IN ('queued','running','cancelling')
  AND json_extract(j.payload_json,'$.file_id')=+d.file_id)
"#.into(),encoded.clone())]).await?;
    let rows=store.queue_sql(r#"
SELECT 'true' AS result_json FROM files f WHERE f.id=json_extract($1,'$.file')
 AND f.size=json_extract($1,'$.size') AND f.mtime=json_extract($1,'$.mtime') AND f.dv_profile=7 AND f.dv_el_present=1
 AND ((json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')||'.identity')=json_extract($1,'$.identity')
 AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')||'.source_size')=f.size
 AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.identity')||'.source_mtime')=f.mtime)
 OR (json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.request.identity')=json_extract($1,'$.identity')
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.request.source_size')=f.size
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.request.source_mtime')=f.mtime
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.verdict.source_size')=f.size
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.verdict.source_mtime')=f.mtime
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.verdict.identity')=json_extract($1,'$.identity')
 AND json_extract(f.probe_json,'$.plurx_dv_fel_variants_v3.'||json_extract($1,'$.identity')||'.verdict.schema')=json_extract($1,'$.schema')))
"#.into(),encoded,false,true).await?;
    Ok(!rows.is_empty())
}

/// Whether title `d` is the viewer's file and still wants its measurement: the
/// viewer's exact recipe is registered (so unmeasured) for the current source.
const VIEWER_WANTS_TITLE: &str = r#"d.file_id=json_extract($1,'$.title_viewer.file_id')
 AND EXISTS(SELECT 1 FROM files f WHERE f.id=d.file_id AND f.size=json_extract($1,'$.title_viewer.request.source_size')
  AND f.mtime=json_extract($1,'$.title_viewer.request.source_mtime') AND f.dv_profile=7 AND f.dv_el_present=1 AND json_valid(f.probe_json)
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.title_viewer.request.identity')||'.identity')=json_extract($1,'$.title_viewer.request.identity')
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.title_viewer.request.identity')||'.source_size')=f.size
  AND json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3.'||json_extract($1,'$.title_viewer.request.identity')||'.source_mtime')=f.mtime)"#;

/// Whether a title `$.title_viewer` wants may take its demand as it is bound
/// now: the title is unbound or bound to the viewer's own scanner, and this
/// viewer's last scan of the generation was not cancelled or failed. Every
/// statement of `attach_viewer` that writes the scan or its waiter asks this
/// with [`VIEWER_WANTS_TITLE`], so none can hold without the others.
const VIEWER_BINDING_SERVES: &str = r#"(d.scanner_digest IS NULL OR d.scanner_digest=json_extract($1,'$.title_viewer.scanner_digest'))
 AND d.scanner_generation<=json_extract($1,'$.title_viewer.scanner_generation')
 AND NOT EXISTS(SELECT 1 FROM background_job_waiters w JOIN background_jobs j ON j.id=w.job_id
  WHERE w.request_scope='playback-qualification' AND w.request_id=json_extract($1,'$.title_viewer.viewer')
   AND (w.consumer_ref=json_extract($1,'$.title_viewer.request.identity') OR w.consumer_ref=json_extract($1,'$.title_viewer.viewer'))
   AND j.kind='dv_title_scan' AND j.state IN ('cancelling','cancelled','failed')
   AND json_extract(j.payload_json,'$.probe_revision')=d.revision
   AND json_extract(j.payload_json,'$.source_size')=json_extract($1,'$.title_viewer.request.source_size')
   AND json_extract(j.payload_json,'$.source_mtime')=json_extract($1,'$.title_viewer.request.source_mtime'))"#;

/// The live scan of title `d` a viewer can join, or NULL.
const VIEWER_LIVE_SCAN: &str = r#"(SELECT live.id FROM background_jobs live
 WHERE live.kind='dv_title_scan' AND live.payload_version=1 AND live.state IN ('queued','running')
  AND json_extract(live.payload_json,'$.file_id')=+d.file_id
  AND json_extract(live.payload_json,'$.source_size')=json_extract($1,'$.title_viewer.request.source_size')
  AND json_extract(live.payload_json,'$.source_mtime')=json_extract($1,'$.title_viewer.request.source_mtime')
  AND json_extract(live.payload_json,'$.probe_revision')=d.revision
  AND json_extract(live.payload_json,'$.scanner_digest')=json_extract($1,'$.title_viewer.scanner_digest')
 ORDER BY live.created_at_ms,live.id LIMIT 1)"#;

/// The live-demand waiter a viewer holds on its title's scan while a play
/// waits for that title's FEL measurement. Background source readers take
/// turns one at a time, and only playback demand may read alongside them, so
/// a play waiting on a measurement queued behind library or subtitle work
/// would otherwise wait for all of it. The waiter is bounded by `deadline_ms`
/// and renewed by the viewer's own rendering exchanges; upkeep cancels it once
/// the viewer stops renewing and a resumed viewer revives it. An exact quality
/// receipt settles only its matching recipe interests; full aggregate publication
/// settles the remaining maintenance work. It does not lift the hard cap on
/// concurrent source readers or the foreground owner's own priority: the scan
/// still reads only in the gaps the viewer's playback leaves.
///
/// The scan and the viewer's waiter commit together under one predicate: a scan
/// is queued here only with the waiter that justifies it. A declined admission
/// (a cancelling scan, a full queue) leaves the title reopened for a later try.
///
/// A title still bound to a predecessor scanner is first rebound by [`bind`],
/// under the worker's own rule: only to a higher generation, and never while
/// another viewer waits on the predecessor's scan. Otherwise a title that did
/// not carry forward would give its viewer no priority after a scanner advance
/// until the maintenance walk reached it. A rotation drops the predecessor's
/// aggregate, so a caller first carries forward what its scanner reproduces
/// ([`carry_forward`]), as the worker does.
pub(super) async fn attach_viewer<T: QueueSql>(
    store: &T,
    input: TitleViewerRequest,
) -> Result<bool, StoreError> {
    use super::background_jobs::{enqueue_body, EnqueueJob, JobPayload, JobRequest, ENQUEUE_SQL};
    if input.file_id <= 0
        || input.viewer.is_empty()
        || input.viewer.len() > 128
        || input.viewer.chars().any(char::is_control)
        || input.now_ms < 0
        || input.deadline_ms <= input.now_ms
        || !digest(&input.scanner_digest)
        || input.scanner_generation <= 0
        || !input.request.valid()
    {
        return Err(StoreError::Task("invalid title viewer demand".into()));
    }
    #[derive(Deserialize)]
    struct Title {
        revision: i64,
        live: bool,
    }
    #[derive(Deserialize)]
    struct Predecessor {
        revision: i64,
    }
    let may_attach = format!("{VIEWER_WANTS_TITLE} AND {VIEWER_BINDING_SERVES}");
    let read_title = format!(
        "SELECT json_object('revision',d.revision,
 'live',json(CASE WHEN {VIEWER_LIVE_SCAN} IS NULL THEN 'false' ELSE 'true' END)) AS result_json
FROM dv_title_jobs_demand d WHERE {may_attach}"
    );
    let wanted = encode(&serde_json::json!({"title_viewer": input}))?;
    let mut rows = store
        .queue_sql(read_title.clone(), wanted.clone(), false, true)
        .await?;
    if rows.is_empty() {
        let predecessor = store
            .queue_sql(
                format!(
                    "SELECT json_object('revision',d.revision) AS result_json
FROM dv_title_jobs_demand d WHERE {VIEWER_WANTS_TITLE}
 AND d.scanner_digest IS NOT NULL AND d.scanner_digest<>json_extract($1,'$.title_viewer.scanner_digest')
 AND d.scanner_generation<json_extract($1,'$.title_viewer.scanner_generation')"
                ),
                wanted.clone(),
                false,
                true,
            )
            .await?;
        let Some(predecessor) = predecessor.first() else {
            return Ok(false);
        };
        // Whether or not this call won the rotation, read the title again:
        // another viewer or a worker may have just bound it to this scanner.
        bind(
            store,
            decode::<Predecessor>(predecessor)?.revision,
            &input.scanner_digest,
            input.scanner_generation,
            BindAdmission::Worker {
                now_ms: input.now_ms,
            },
        )
        .await?;
        rows = store.queue_sql(read_title, wanted, false, true).await?;
    }
    let Some(row) = rows.first() else {
        return Ok(false);
    };
    let title = decode::<Title>(row)?;
    let episode = uuid::Uuid::new_v4().to_string();
    let enqueue = EnqueueJob {
        id: episode.clone(),
        payload: JobPayload::DvTitleScan {
            file_id: input.file_id,
            source_size: input.request.source_size,
            source_mtime: input.request.source_mtime,
            probe_revision: title.revision,
            scanner_digest: input.scanner_digest.clone(),
        },
        dedupe_key: format!(
            "dv-title-generation:{}:{}:{}",
            input.file_id, title.revision, input.scanner_digest
        ),
        priority: 0,
        not_before_ms: input.now_ms,
        now_ms: input.now_ms,
        request: JobRequest {
            scope: "dv-title-maintenance".into(),
            request_id: episode,
            request_digest: input.request.identity.clone(),
            consumer_kind: "dv_title_scan".into(),
            consumer_ref: input.file_id.to_string(),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    };
    enqueue.validate()?;
    // A viewer waits on this scan, so a draining group never declines it:
    // drain holds back new background work, never a waiting viewer.
    let mut body = enqueue_body(store, &enqueue).await?;
    body["viewer_waited"] = 1.into();
    body["title_viewer"] =
        serde_json::to_value(&input).map_err(|error| StoreError::Task(error.to_string()))?;
    let body = encode(&body)?;
    let revision = "d.revision=json_extract($1,'$.payload.probe_revision')";
    // Binding an unbound generation is safe; a bound one was rotated above or
    // is the viewer's own. Reopening happens at the explicit event,
    // never in the scheduler's read-only discovery loop.
    let mut statements = vec![(
        format!(
            "UPDATE dv_title_jobs_demand AS d SET scanner_digest=json_extract($1,'$.title_viewer.scanner_digest'),
 scanner_generation=json_extract($1,'$.title_viewer.scanner_generation'),terminal=0
WHERE {revision} AND {may_attach}"
        ),
        body.clone(),
    )];
    // A renewal joins the live scan without sending an admission it would not
    // use. A scan that ends before this commits leaves the renewal unwritten,
    // and the viewer's next exchange starts another.
    if !title.live {
        let provided = format!(
            "WITH provided AS (SELECT json($1) AS body WHERE EXISTS(SELECT 1 FROM dv_title_jobs_demand d
 WHERE {revision} AND {may_attach} AND {VIEWER_LIVE_SCAN} IS NULL)), input AS MATERIALIZED ("
        );
        statements.push((
            ENQUEUE_SQL.replacen(
                "WITH provided AS (SELECT json($1) AS body), input AS MATERIALIZED (",
                &provided,
                1,
            ),
            body.clone(),
        ));
    }
    // One row per viewer, holding its current interest. Whether the viewer may
    // wait is the predicate's answer alone: a row settled for an earlier
    // request or generation does not refuse a recipe that is unmeasured again.
    statements.push((
        format!(
            "INSERT INTO background_job_waiters(request_scope,request_id,request_digest,job_id,consumer_kind,consumer_ref,
 priority,state,target_node_id,deadline_ms,receipt_expires_ms,created_at_ms,updated_at_ms)
SELECT 'playback-qualification',json_extract($1,'$.title_viewer.viewer'),json_extract($1,'$.title_viewer.viewer'),
 {VIEWER_LIVE_SCAN},'playback_qualification',json_extract($1,'$.title_viewer.request.identity'),3,'pending',NULL,
 json_extract($1,'$.title_viewer.deadline_ms'),json_extract($1,'$.title_viewer.deadline_ms'),
 json_extract($1,'$.now_ms'),json_extract($1,'$.now_ms')
FROM dv_title_jobs_demand d
WHERE {revision} AND d.terminal=0 AND {may_attach} AND {VIEWER_LIVE_SCAN} IS NOT NULL
ON CONFLICT(request_scope,request_id) DO UPDATE SET state='pending',job_id=excluded.job_id,
 consumer_ref=excluded.consumer_ref,request_digest=excluded.request_digest,result_ref=NULL,last_error_code=NULL,
 deadline_ms=excluded.deadline_ms,receipt_expires_ms=excluded.receipt_expires_ms,updated_at_ms=excluded.updated_at_ms"
        ),
        body.clone(),
    ));
    store.queue_transaction(statements).await?;
    // The waiter carrying this deadline is this call's own. A worker may
    // already have settled it; that is success too.
    let rows = store
        .queue_sql(
            r#"
SELECT 'true' AS result_json FROM background_job_waiters
WHERE request_scope='playback-qualification' AND request_id=json_extract($1,'$.title_viewer.viewer')
 AND consumer_ref=json_extract($1,'$.title_viewer.request.identity')
 AND deadline_ms>=json_extract($1,'$.title_viewer.deadline_ms')
"#
            .into(),
            body,
            false,
            true,
        )
        .await?;
    Ok(!rows.is_empty())
}

/// How long a Prepare request keeps the title ahead of the maintenance walk.
pub const PREPARE_TTL_MS: i64 = 12 * 60 * 60 * 1000;
/// Unexpired Prepare requests the whole cluster holds at once. A request
/// beyond it is refused with a retry, not queued behind the others.
pub const PREPARE_LIMIT: i64 = 64;

/// A viewer asked, from the item window, for one title's scan ahead of play.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct PrepareTitleRequest {
    pub file_id: i64,
    /// The source the viewer saw; a changed file is refused, not prepared.
    pub source_size: i64,
    pub source_mtime: i64,
    pub now_ms: i64,
    pub ttl_ms: i64,
    pub limit: i64,
}

/// What a Prepare request found. Only `Requested` and `Joined` leave work for
/// the dispatcher; every other answer wrote nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrepareTitleOutcome {
    /// The request is recorded until `until_ms`.
    Requested { until_ms: i64 },
    /// An unexpired request already stands; it keeps its own expiry.
    Joined { until_ms: i64 },
    /// The title's aggregate is stored; there is nothing to prepare.
    Ready,
    /// The current generation ended without an aggregate (a scanner verdict,
    /// a cancellation, an exhausted retry). Only a new source or scanner
    /// reopens it.
    Settled,
    /// The catalogue no longer describes the source the viewer saw, or it
    /// awaits fresh probe facts.
    SourceChanged,
    /// Not a source the title scan reads.
    NotApplicable,
    /// [`PREPARE_LIMIT`] requests already stand.
    QueueFull,
}

/// One unexpired Prepare request, in dispatch order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct PreparedTitle {
    pub file_id: i64,
    pub revision: i64,
    pub prepare_until_ms: i64,
}

/// Record a Prepare request on the title's demand row. The request is a
/// dispatch hint with an expiry: the job token still owns execution, and
/// publication or settlement clears it (`dv_title_jobs_v4.sql`). One write
/// decides the request and the cluster-wide cap; a read only explains a
/// refusal.
pub(super) async fn request_prepare<T: QueueSql>(
    store: &T,
    request: PrepareTitleRequest,
) -> Result<PrepareTitleOutcome, StoreError> {
    if request.file_id <= 0
        || request.source_size < 0
        || request.source_mtime < 0
        || request.now_ms < 0
        || request.ttl_ms <= 0
        || request.limit <= 0
    {
        return Err(StoreError::Task("invalid title prepare request".into()));
    }
    let until = request
        .now_ms
        .checked_add(request.ttl_ms)
        .ok_or_else(|| StoreError::Task("invalid title prepare expiry".into()))?;
    let body = encode(&serde_json::json!({
        "file_id": request.file_id,
        "size": request.source_size,
        "mtime": request.source_mtime,
        "now": request.now_ms,
        "until": until,
        "limit": request.limit,
    }))?;
    #[derive(Deserialize)]
    struct Recorded {
        until_ms: i64,
        requested: bool,
    }
    let rows = store
        .queue_sql(
            r#"
UPDATE dv_title_jobs_demand SET prepare_until_ms=CASE
  WHEN prepare_until_ms>json_extract($1,'$.now') THEN prepare_until_ms
  ELSE json_extract($1,'$.until') END
WHERE file_id=json_extract($1,'$.file_id') AND terminal=0
 AND aggregate_revision IS NOT revision
 AND EXISTS(SELECT 1 FROM files f WHERE f.id=dv_title_jobs_demand.file_id
  AND f.size=json_extract($1,'$.size') AND f.mtime=json_extract($1,'$.mtime')
  AND json_valid(f.probe_json) AND json_type(f.probe_json,'$.plurx_dv_title_v1') IS NULL)
 AND (prepare_until_ms>json_extract($1,'$.now')
  OR (SELECT count(*) FROM dv_title_jobs_demand o WHERE o.prepare_until_ms IS NOT NULL
   AND o.prepare_until_ms>json_extract($1,'$.now'))<json_extract($1,'$.limit'))
RETURNING json_object('until_ms',prepare_until_ms,'requested',
 json(CASE WHEN prepare_until_ms=json_extract($1,'$.until') THEN 'true' ELSE 'false' END)) AS result_json
"#
            .into(),
            body.clone(),
            true,
            true,
        )
        .await?;
    if let Some(row) = rows.first() {
        let recorded = decode::<Recorded>(row)?;
        return Ok(if recorded.requested {
            PrepareTitleOutcome::Requested {
                until_ms: recorded.until_ms,
            }
        } else {
            PrepareTitleOutcome::Joined {
                until_ms: recorded.until_ms,
            }
        });
    }
    #[derive(Deserialize)]
    struct Refusal {
        outcome: String,
        until_ms: Option<i64>,
    }
    let rows = store
        .queue_sql(
            r#"
SELECT json_object('outcome',CASE
 WHEN f.id IS NULL THEN 'not_applicable'
 WHEN f.size IS NOT json_extract($1,'$.size') OR f.mtime IS NOT json_extract($1,'$.mtime') THEN 'source_changed'
 WHEN NOT COALESCE(f.video_codec='hevc' AND f.dv_profile IN (5,7,8) AND f.dv_rpu_present=1,0) THEN 'not_applicable'
 WHEN json_valid(f.probe_json) AND json_type(f.probe_json,'$.plurx_dv_title_v1') IS NOT NULL THEN 'ready'
 WHEN d.revision IS NULL THEN 'source_changed'
 WHEN d.aggregate_revision IS d.revision THEN 'ready'
 WHEN d.terminal=1 THEN 'settled'
 WHEN d.prepare_until_ms>json_extract($1,'$.now') THEN 'joined'
 ELSE 'queue_full' END,'until_ms',d.prepare_until_ms) AS result_json
FROM (SELECT json_extract($1,'$.file_id') AS id) q
LEFT JOIN files f ON f.id=q.id LEFT JOIN dv_title_jobs_demand d ON d.file_id=f.id
"#
            .into(),
            body,
            false,
            true,
        )
        .await?;
    let refusal = decode::<Refusal>(
        rows.first()
            .ok_or_else(|| StoreError::Task("no title prepare verdict".into()))?,
    )?;
    Ok(match (refusal.outcome.as_str(), refusal.until_ms) {
        ("joined", Some(until_ms)) => PrepareTitleOutcome::Joined { until_ms },
        ("ready", _) => PrepareTitleOutcome::Ready,
        ("settled", _) => PrepareTitleOutcome::Settled,
        ("source_changed", _) => PrepareTitleOutcome::SourceChanged,
        ("not_applicable", _) => PrepareTitleOutcome::NotApplicable,
        _ => PrepareTitleOutcome::QueueFull,
    })
}

/// Unexpired Prepare requests after `after` (expiry, revision), oldest
/// expiry first: the request made earliest is dispatched first.
pub(super) async fn prepared<T: QueueSql>(
    store: &T,
    after: (i64, i64),
    now_ms: i64,
    limit: usize,
) -> Result<Vec<PreparedTitle>, StoreError> {
    if after.0 < 0 || after.1 < 0 || now_ms < 0 || !(1..=128).contains(&limit) {
        return Err(StoreError::Task("invalid prepared title query".into()));
    }
    let rows = store
        .queue_sql(
            format!(
                r#"
SELECT json_object('file_id',file_id,'revision',revision,'prepare_until_ms',prepare_until_ms) AS result_json
FROM dv_title_jobs_demand
WHERE prepare_until_ms IS NOT NULL AND prepare_until_ms>json_extract($1,'$.now') AND terminal=0
 AND (prepare_until_ms>json_extract($1,'$.until')
  OR (prepare_until_ms=json_extract($1,'$.until') AND revision>json_extract($1,'$.revision')))
ORDER BY prepare_until_ms,revision LIMIT {limit}"#
            ),
            encode(&serde_json::json!({"until": after.0, "revision": after.1, "now": now_ms}))?,
            false,
            true,
        )
        .await?;
    rows.iter().map(|row| decode(row)).collect()
}

/// The unexpired Prepare request standing on `file_id`, if any.
pub(super) async fn prepare_until<T: QueueSql>(
    store: &T,
    file_id: i64,
    now_ms: i64,
) -> Result<Option<i64>, StoreError> {
    if file_id <= 0 || now_ms < 0 {
        return Err(StoreError::Task("invalid title prepare lookup".into()));
    }
    #[derive(Deserialize)]
    struct Until {
        until_ms: i64,
    }
    // Read-your-writes: the item window shows the request its viewer just made.
    let rows = store
        .queue_sql(
            r#"
SELECT json_object('until_ms',prepare_until_ms) AS result_json FROM dv_title_jobs_demand
WHERE file_id=json_extract($1,'$.file_id') AND terminal=0
 AND prepare_until_ms IS NOT NULL AND prepare_until_ms>json_extract($1,'$.now')
"#
            .into(),
            encode(&serde_json::json!({"file_id": file_id, "now": now_ms}))?,
            false,
            true,
        )
        .await?;
    rows.first()
        .map(|row| decode::<Until>(row).map(|until| until.until_ms))
        .transpose()
}

/// Conservative advisory handoff. Real typed claim still owns admission.
pub(super) async fn title_can_preempt<T: QueueSql>(
    store: &T,
    candidate_id: &str,
    current_id: &str,
    node: &str,
    now: i64,
) -> Result<bool, StoreError> {
    if uuid::Uuid::parse_str(candidate_id).is_err()
        || uuid::Uuid::parse_str(current_id).is_err()
        || !super::background_jobs::identifier(node)
        || now < 0
    {
        return Err(StoreError::Task(
            "invalid live title priority observation".into(),
        ));
    }
    let rows=store.queue_sql(r#"
SELECT 'true' AS result_json FROM background_jobs job
JOIN background_jobs current ON current.id=json_extract($1,'$.current') AND current.kind='dv_title_scan'
 AND current.state='running' AND current.owner_node_id=json_extract($1,'$.node') AND current.lease_expires_ms>json_extract($1,'$.now')
JOIN dv_title_jobs_demand d ON d.file_id=json_extract(job.payload_json,'$.file_id')
JOIN files f ON f.id=d.file_id
WHERE job.id=json_extract($1,'$.candidate') AND job.kind='dv_title_scan' AND job.payload_version=1 AND job.state='queued'
 AND (job.target_node_id IS NULL OR job.target_node_id=json_extract($1,'$.node'))
 AND job.not_before_ms<=json_extract($1,'$.now') AND job.failed_attempts<job.attempt_limit
 AND (job.retry_deadline_ms=0 OR job.retry_deadline_ms>json_extract($1,'$.now'))
 AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||json_extract($1,'$.node'))
 AND d.terminal=0 AND d.revision=json_extract(job.payload_json,'$.probe_revision')
 AND d.scanner_digest=json_extract(job.payload_json,'$.scanner_digest')
 AND f.size=json_extract(job.payload_json,'$.source_size') AND f.mtime=json_extract(job.payload_json,'$.source_mtime')
 AND EXISTS(SELECT 1 FROM background_job_waiters w
  JOIN json_each(CASE WHEN json_type(f.probe_json,'$.plurx_dv_fel_requests_v3')='object'
   THEN json_extract(f.probe_json,'$.plurx_dv_fel_requests_v3') ELSE '{}' END) r ON r.key=w.consumer_ref
  WHERE w.job_id=job.id AND w.consumer_kind='playback_qualification' AND w.state IN ('pending','awaiting_hydration')
  AND w.deadline_ms>json_extract($1,'$.now') AND json_extract(r.value,'$.identity')=w.consumer_ref
  AND json_extract(r.value,'$.source_size')=f.size AND json_extract(r.value,'$.source_mtime')=f.mtime)
 -- The claim's own source terms, with the job it would preempt left out.
 AND NOT EXISTS(SELECT 1 FROM background_job_required_resources r WHERE r.job_id=job.id AND r.resource_key LIKE 'source_io%'
  AND ({SOURCE_TERMS}))
 AND NOT EXISTS(SELECT 1 FROM background_job_required_resources r WHERE r.job_id=job.id AND r.resource_key NOT LIKE 'source_io%'
  AND (EXISTS(SELECT 1 FROM background_job_reservations h WHERE h.resource_key=r.resource_key
   AND h.job_id!=current.id AND h.expires_at_ms>json_extract($1,'$.now'))
  OR EXISTS(SELECT 1 FROM analysis_source_reservations h WHERE h.resource_key=r.resource_key AND h.expires_at_ms>json_extract($1,'$.now'))))
"#.replace("{SOURCE_TERMS}",&format!("{} OR {}",super::source_leases::foreground_window("r.resource_key","json_extract($1,'$.now')"),super::source_leases::source_holders_except("r.resource_key","json_extract($1,'$.node')","json_extract($1,'$.now')"," AND NOT (held.owner_kind='job' AND held.work_id=current.id)"))),encode(&serde_json::json!({"candidate":candidate_id,"current":current_id,"node":node,"now":now}))?,false,true).await?;
    Ok(!rows.is_empty())
}

#[cfg(test)]
mod maintenance_query_tests {
    #[test]
    fn title_revisit_uses_both_revision_bounds_in_the_store() {
        use crate::store::sqlite::{SqliteStore, SQLITE_SCHEMA_VERSION};
        let db = rusqlite::Connection::open_in_memory().expect("fixture");
        SqliteStore::apply_migrations_for_test(&db, SQLITE_SCHEMA_VERSION).expect("schema");
        let sql = format!("EXPLAIN QUERY PLAN {}", super::maintenance_demands_sql());
        let mut statement = db.prepare(&sql).expect("query plan");
        let plan = statement
            .query_map(
                [r#"{"after":7,"through":135,"now":1000,"scanner":"scanner"}"#],
                |row| row.get::<_, String>(3),
            )
            .expect("plan rows")
            .collect::<rusqlite::Result<Vec<_>>>()
            .expect("plan details");
        assert!(
            plan.iter()
                .any(|line| line
                    .contains("SEARCH d USING INTEGER PRIMARY KEY (rowid>? AND rowid<?)")),
            "{plan:?}"
        );
    }
}

#[cfg(test)]
#[path = "job_file_lookup_tests.rs"]
mod file_lookup_tests;
