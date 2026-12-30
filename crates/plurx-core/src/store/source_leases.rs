//! One lease table for every source reader: who reads source media, on which
//! node, until when. A lease's expiry is a column; a row holds source
//! capacity while `expires_at_ms > now - SOURCE_LEASE_GRACE_MS`, so capacity
//! frees on time whether or not the sweep runs.
//!
//! The expand (v2) adds the table, the owner triggers that write and renew
//! job and analysis leases inside their owners' own transactions, replaces
//! the dependents that read the v1 owner tables, and carries live holders
//! over. The contract (v3) drops the v1 objects once every running binary
//! reads leases. See `docs/server/SOURCE-LEASE-TABLE-AND-NODE-CAPACITY-BUILD.md`.
use crate::error::StoreError;
use std::sync::LazyLock;

// Compatibility admission is generated from the live claim terms. The
// fixture catalogue installs it too, without the unrelated claim effects.
macro_rules! offline_service_admission {
    ($admission:ident) => {
        concat!(
    // Older binaries still propose service grants directly. Enforce expired
    // offline re-admission at the shared writer boundary as well as in the
    // new caller's statement, using the same capacity terms as every claim.
    "CREATE TRIGGER source_lease_offline_service_admission BEFORE INSERT ON background_job_commands ",
    "WHEN NEW.operation='source_service' AND NEW.result_json<>'false' ",
    "AND json_extract(NEW.request_json,'$.kind')='offline' ",
    "AND NOT EXISTS(SELECT 1 FROM source_leases owned WHERE owned.lease_id=json_extract(NEW.request_json,'$.owner_key') ",
    "AND owned.owner_kind='offline' AND owned.phase!='paused' AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000) ",
    "BEGIN ",
    // A v1 caller reads stored custody keys. If expiry allowed a domain-map
    // change, refresh that input and refuse this stale proposal so its
    // existing next grant request recalculates permission and byte service.
    "UPDATE background_source_custody SET resource_keys_json=(SELECT json_group_array(resource_key) FROM (",
    source_file_resources!("(SELECT file_id FROM offline_packages WHERE id=json_extract(NEW.request_json,'$.package_id'))"),
    " ORDER BY resource_key)) WHERE owner_kind='offline' AND owner_key=json_extract(NEW.request_json,'$.owner_key') AND (",
    "EXISTS(SELECT value FROM json_each(background_source_custody.resource_keys_json) EXCEPT ",
    source_file_resources!("(SELECT file_id FROM offline_packages WHERE id=json_extract(NEW.request_json,'$.package_id'))"),
    ") OR EXISTS(",
    source_file_resources!("(SELECT file_id FROM offline_packages WHERE id=json_extract(NEW.request_json,'$.package_id'))"),
    " EXCEPT SELECT value FROM json_each(background_source_custody.resource_keys_json))); ",
    "SELECT CASE WHEN EXISTS(SELECT value FROM json_each(NEW.result_json,'$.resource_keys') EXCEPT ",
    source_file_resources!("(SELECT file_id FROM offline_packages WHERE id=json_extract(NEW.request_json,'$.package_id'))"),
    ") OR EXISTS(",
    source_file_resources!("(SELECT file_id FROM offline_packages WHERE id=json_extract(NEW.request_json,'$.package_id'))"),
    " EXCEPT SELECT value FROM json_each(NEW.result_json,'$.resource_keys')) THEN RAISE(IGNORE) END; ",
    "SELECT CASE WHEN EXISTS(SELECT 1 FROM json_each(NEW.result_json,'$.resource_keys') resource WHERE ",
    claim_foreground_window!("resource.value", "json_extract(NEW.request_json,'$.now_ms')"),
    " OR ",
    claim_source_holders!("resource.value", "json_extract(NEW.request_json,'$.node_id')", "json_extract(NEW.request_json,'$.now_ms')"),
    " OR ",
    claim_maintenance_reader!("resource.value", "json_extract(NEW.request_json,'$.node_id')", "json_extract(NEW.request_json,'$.now_ms')", $admission),
    ") THEN RAISE(IGNORE) END; END;"
        )
    };
}

// The dispatch eligibility view uses exactly the admission terms above,
// rather than another hand-copied threshold expression.
macro_rules! root_dispatch_contenders {
    () => { root_dispatch_contenders!(published) };
    ($admission:ident) => { concat!(
        "DROP VIEW IF EXISTS dispatch_turn_contenders;\n-- next statement\n",
        "CREATE VIEW dispatch_turn_contenders AS SELECT r.job_id,min(i.created_at_ms) AS queued_ms ",
        "FROM dispatch_turn_attempt a JOIN dispatch_turn_ready r ON r.expires_at_ms>a.now_ms ",
        "JOIN background_jobs j ON j.id=r.job_id AND j.state='queued' AND j.revision=r.revision ",
        "JOIN libraries l ON l.id=json_extract(j.payload_json,'$.library_id') AND l.paths=r.roots ",
        "JOIN dispatch_turn_interest i ON i.job_id=j.id AND (i.deadline_ms IS NULL OR i.deadline_ms>a.now_ms) ",
        "WHERE (j.retry_deadline_ms=0 OR j.retry_deadline_ms>a.now_ms) ",
        "AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||r.node_id) ",
        "AND NOT EXISTS(SELECT 1 FROM job_leases lease WHERE lease.resource='scan:library:'||l.id AND ",
        "(lease.expires_at_ms>a.now_ms OR lease.fence=9223372036854775807 OR lease.revision=9223372036854775807)) ",
        "AND EXISTS(SELECT 1 FROM dispatch_turn_library_resources overlap JOIN json_each(a.keys_json) wanted ",
        "ON overlap.resource_key=wanted.value OR overlap.resource_key='source_io' OR wanted.value='source_io' ",
        "WHERE overlap.job_id=r.job_id AND overlap.node_id=r.node_id AND overlap.resource_key LIKE 'source_io%') ",
        "AND NOT EXISTS(SELECT 1 FROM dispatch_turn_library_resources k WHERE k.job_id=r.job_id ",
        "AND k.node_id=r.node_id AND k.resource_key LIKE 'source_io%' AND (",
        claim_foreground_window!("k.resource_key","a.now_ms")," OR ",
        claim_source_holders!("k.resource_key","r.node_id","a.now_ms")," OR ",
        claim_maintenance_reader!("k.resource_key","r.node_id","a.now_ms",$admission),
        ")) GROUP BY r.job_id;"
    ) };
}

// A v1 independent/coordinated writer may still send domain-only keys.
// Resolve its actual file before admitting it at the shared SQL boundary.
macro_rules! legacy_root_resources {
    () => { concat!(
        "SELECT resource_key FROM analysis_required_resources WHERE NEW.owner_kind='analysis' AND request_id=NEW.work_id ",
        "UNION SELECT resource.resource_key FROM offline_packages package JOIN source_lease_file_resources resource ",
        "ON resource.file_id=package.file_id WHERE NEW.owner_kind='offline' AND package.id=NEW.work_id ",
        "UNION SELECT resource_key FROM source_lease_file_resources WHERE NEW.owner_kind='lease' ",
        "AND file_id=json_extract(NEW.owner_json,'$.file_id')"
    ) };
}
macro_rules! legacy_root_admission_trigger {
    ($name:literal,$event:literal,$extra:literal,$admission:ident) => { concat!(
        "CREATE TRIGGER ",$name," BEFORE ",$event," ON background_source_custody ",
        "WHEN NEW.owner_kind IN ('analysis','lease','offline') AND NEW.phase!='paused' ",$extra," AND NOT EXISTS(SELECT 1 FROM source_leases owned ",
        "WHERE owned.lease_id=CASE NEW.owner_kind WHEN 'analysis' THEN NEW.custody_id ELSE NEW.owner_key END ",
        "AND owned.owner_kind=NEW.owner_kind AND owned.phase!='paused' AND owned.expires_at_ms>NEW.updated_at_ms-60000) ",
        "BEGIN SELECT CASE WHEN EXISTS(SELECT 1 FROM (",legacy_root_resources!(),") required WHERE ",
        claim_foreground_window!("required.resource_key","NEW.updated_at_ms")," OR ",
        claim_source_holders!("required.resource_key",
          "CASE NEW.owner_kind WHEN 'lease' THEN json_extract(NEW.owner_json,'$.lease.owner_node_id') ELSE json_extract(NEW.owner_json,'$.node_id') END",
          "NEW.updated_at_ms")," OR (NOT (NEW.owner_kind='analysis' AND EXISTS(SELECT 1 FROM background_job_waiters viewer ",
        "WHERE viewer.request_scope='playback-analysis' AND viewer.job_id=NEW.work_id AND viewer.state='pending' ",
        "AND viewer.deadline_ms>NEW.updated_at_ms)) AND ",
        claim_maintenance_reader!("required.resource_key",
          "CASE NEW.owner_kind WHEN 'lease' THEN json_extract(NEW.owner_json,'$.lease.owner_node_id') ELSE json_extract(NEW.owner_json,'$.node_id') END",
        "NEW.updated_at_ms",$admission),
        ")) THEN RAISE(IGNORE) END; END;"
    ) };
}
macro_rules! legacy_root_admission {
    ($admission:ident) => {
        concat!(
            legacy_root_admission_trigger!(
                "source_lease_legacy_root_insert",
                "INSERT",
                "",
                $admission
            ),
            "\n-- next statement\n",
            legacy_root_admission_trigger!(
                "source_lease_legacy_root_update",
                "UPDATE",
                " AND NEW.owner_kind!='offline' AND NEW.settlement_proof IS NULL",
                $admission
            )
        )
    };
}

// Old binaries may propose a resume using their former two-slot rule.
// Revalidate the current root keys under the writer, and acknowledge an
// already-admitted active phase without charging a second admission.
macro_rules! root_resume_admission {
    () => { root_resume_admission!(published) };
    ($admission:ident) => { concat!(
      "CREATE TRIGGER source_lease_resume_admission BEFORE INSERT ON background_job_commands ",
      "WHEN NEW.operation='source_resume' AND NEW.result_json='true' BEGIN ",
      "SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM background_jobs job JOIN background_source_pauses paused ",
      "ON paused.job_id=job.id AND paused.fence=job.fence AND paused.node_id=job.owner_node_id ",
      "AND paused.boot_id=job.owner_boot_id AND paused.claim_id=job.claim_id ",
      "WHERE job.id=json_extract(NEW.request_json,'$.token.job_id') AND job.fence=json_extract(NEW.request_json,'$.token.fence') ",
      "AND job.owner_node_id=json_extract(NEW.request_json,'$.token.node_id') ",
      "AND job.owner_boot_id=json_extract(NEW.request_json,'$.token.boot_id') AND job.claim_id=json_extract(NEW.request_json,'$.token.claim_id') ",
      "AND job.state='running' AND job.lease_expires_ms>json_extract(NEW.request_json,'$.now_ms') ",
      "AND NOT EXISTS(SELECT 1 FROM settings WHERE key='internal.cluster_job_owner_removed.'||job.owner_node_id) ",
      "AND ((paused.phase='active' AND EXISTS(SELECT 1 FROM source_leases owned WHERE owned.lease_id='job:'||job.id||':'||job.fence ",
      "AND owned.owner_kind='job' AND owned.node_id=job.owner_node_id AND owned.phase='active' ",
      "AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000)) ",
      "OR (paused.phase='paused' AND EXISTS(SELECT 1 FROM background_job_required_resources required WHERE required.job_id=job.id ",
      "AND required.resource_key LIKE 'source_io%') AND NOT EXISTS(SELECT 1 FROM background_job_required_resources required ",
      "WHERE required.job_id=job.id AND required.resource_key LIKE 'source_io%' AND (",
      claim_foreground_window!("required.resource_key","json_extract(NEW.request_json,'$.now_ms')")," OR ",
      claim_preparation_window!("required.resource_key","json_extract(NEW.request_json,'$.now_ms')")," OR ",
      claim_source_holders!("required.resource_key","job.owner_node_id","json_extract(NEW.request_json,'$.now_ms')"),
      " OR (NOT ",live_job_interest!("job.id","job.fence","json_extract(NEW.request_json,'$.now_ms')",$admission)," AND ",
      claim_maintenance_reader!("required.resource_key","job.owner_node_id","json_extract(NEW.request_json,'$.now_ms')",$admission),
      ")))))) THEN RAISE(IGNORE) END; END;"
    ) };
}

// Permission/budget scope follows current roots as well as the admitted
// physical snapshot. Old writers learn new keys through their existing retry.
macro_rules! service_root_resources {
    () => { concat!(
      "SELECT resource_key FROM background_job_required_resources WHERE json_extract(NEW.request_json,'$.kind')='job' ",
      "AND job_id=json_extract(NEW.request_json,'$.token.job_id') AND resource_key LIKE 'source_io%' ",
      "UNION SELECT resource_key FROM analysis_required_resources WHERE json_extract(NEW.request_json,'$.kind')='analysis' ",
      "AND request_id=json_extract(NEW.request_json,'$.request_id') ",
      "UNION SELECT resource_key FROM source_lease_file_resources WHERE json_extract(NEW.request_json,'$.kind')='read_attestation' ",
      "AND file_id=json_extract(NEW.request_json,'$.file_id') ",
      "UNION SELECT resource.resource_key FROM offline_packages package JOIN source_lease_file_resources resource ON resource.file_id=package.file_id ",
      "WHERE json_extract(NEW.request_json,'$.kind')='offline' AND package.id=json_extract(NEW.request_json,'$.package_id') ",
      "UNION SELECT resource.resource_key FROM source_lease_effective_resources resource JOIN source_leases owned ON owned.lease_id=resource.lease_id ",
      "WHERE owned.phase!='paused' AND owned.expires_at_ms>json_extract(NEW.request_json,'$.now_ms')-60000 AND (",
      "owned.lease_id=json_extract(NEW.request_json,'$.owner_key') OR owned.lease_id=json_extract(NEW.request_json,'$.custody_id') ",
      "OR (owned.owner_kind='analysis' AND json_extract(NEW.request_json,'$.kind')='analysis' ",
      "AND owned.work_id=json_extract(NEW.request_json,'$.request_id') AND owned.fence=json_extract(NEW.request_json,'$.fence')) ",
      "OR (owned.owner_kind='playback' AND json_extract(NEW.request_json,'$.kind')='companion' ",
      "AND owned.lease_id=json_extract(NEW.request_json,'$.token.owner.owner_id')))"
    ) };
}
macro_rules! legacy_service_root_refresh {
    () => { concat!(
      "UPDATE background_source_custody SET resource_keys_json=(SELECT json_group_array(resource_key) FROM (",
      service_root_resources!()," ORDER BY resource_key)) WHERE owner_key=json_extract(NEW.request_json,'$.owner_key') ",
      "AND EXISTS(SELECT 1 FROM (",service_root_resources!(),")) AND resource_keys_json IS NOT ",
      "(SELECT json_group_array(resource_key) FROM (",service_root_resources!()," ORDER BY resource_key)); "
    ) };
}
macro_rules! root_service_admission {
    ($($compat:expr),*) => { concat!(
      "CREATE TRIGGER source_lease_service_root_admission BEFORE INSERT ON background_job_commands ",
      "WHEN NEW.operation='source_service' AND NEW.result_json<>'false' BEGIN ",
      $($compat,)*
      "SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM (",service_root_resources!(),")) ",
      "OR EXISTS(SELECT 1 FROM (",service_root_resources!(),") required WHERE ",
      claim_foreground_window!("required.resource_key","json_extract(NEW.request_json,'$.now_ms')"),") ",
      "OR (NOT EXISTS(SELECT 1 FROM json_each(NEW.result_json,'$.resource_keys') WHERE value='source_io') ",
      "AND EXISTS(SELECT resource_key FROM (",service_root_resources!(),") ",
      "EXCEPT SELECT value FROM json_each(NEW.result_json,'$.resource_keys'))) THEN RAISE(IGNORE) END; END;"
    ) };
}

#[cfg(test)]
pub(crate) const ROOTS: &str = include_str!("source_roots.sql");

/// The expand, one text for both backends. It reinstalls the claim effects
/// (open-ended source reservation slots): the replicated store installs its
/// base job schema only when a cluster is created, so an upgraded cluster
/// keeps the v1 two-slot trigger unless the expand replaces it.
pub(crate) const EXPAND: &str = concat!(
    include_str!("source_roots.sql"),
    "\n-- next statement\n",
    include_str!("source_root_resources.sql"),
    "\n-- next statement\n",
    include_str!("source_leases_expand.sql"),
    "\n-- next statement\n",
    include_str!("background_job_claim_effects.sql"),
    "\n-- next statement\n",
    offline_service_admission!(published),
    "\n-- next statement\n",
    root_dispatch_contenders!(),
    "\n-- next statement\n",
    legacy_root_admission!(published),
    "\n-- next statement\n",
    root_resume_admission!(),
    "\n-- next statement\n",
    root_service_admission!(legacy_service_root_refresh!())
);
/// The contract: drops the v1 source-owner objects.
pub(crate) const CONTRACT: &str = concat!(
    include_str!("source_leases_contract.sql"),
    "\n-- next statement\n",
    root_service_admission!()
);

macro_rules! lease_translation_authority {
    ($admission:ident) => {
        concat!(
            root_dispatch_contenders!($admission),
            "\n-- next statement\n",
            "DROP TRIGGER IF EXISTS source_lease_resume_admission;\n-- next statement\n",
            root_resume_admission!($admission)
        )
    };
}

macro_rules! expanded_lease_translation_authority {
    ($admission:ident) => {
        concat!(
            lease_translation_authority!($admission),
            "\n-- next statement\n",
            "DROP TRIGGER IF EXISTS source_lease_offline_service_admission;\n-- next statement\n",
            offline_service_admission!($admission),
            "\n-- next statement\n",
            "DROP TRIGGER IF EXISTS source_lease_legacy_root_insert;\n-- next statement\n",
            "DROP TRIGGER IF EXISTS source_lease_legacy_root_update;\n-- next statement\n",
            legacy_root_admission!($admission)
        )
    };
}

/// Lease policies whose view or trigger needs the current translation authority.
/// The expanded variant also updates the three compatibility checks the
/// published contract will remove.
pub(crate) const AI_AUTHORITY_MIGRATION: &str = lease_translation_authority!(current);
pub(crate) const EXPANDED_AI_AUTHORITY_MIGRATION: &str =
    expanded_lease_translation_authority!(current);
/// Per-job required resources: replaces only `background_job_required_resources`
/// with a projection keyed on the job row, on either lease generation. A
/// correlated `required.job_id = job.id` then searches one job instead of
/// rebuilding the compound view for every job (`source_job_resources.sql`).
pub(crate) const JOB_RESOURCES_MIGRATION: &str = include_str!("source_job_resources.sql");
const JOB_RESOURCES_VIEW: &str = "background_job_required_resources";

/// (predecessor, per-job) canonical text of the required-resources view.
static JOB_RESOURCES_TEXT: LazyLock<(String, String)> = LazyLock::new(|| {
    let predecessor = GENERATIONS
        .expanded
        .iter()
        .find(|(name, _)| name == JOB_RESOURCES_VIEW)
        .map(|(_, sql)| canonical(sql))
        .expect("expanded required-resources view");
    let db = rusqlite::Connection::open_in_memory().expect("per-job view fixture");
    let create = statements(JOB_RESOURCES_MIGRATION)
        .into_iter()
        .find(|sql| sql.contains("CREATE VIEW"))
        .expect("per-job view statement");
    db.execute_batch(&create).expect("per-job view");
    let per_job = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name=?1",
            [JOB_RESOURCES_VIEW],
            |row| row.get::<_, String>(0),
        )
        .expect("per-job view text");
    (predecessor, canonical(&per_job))
});

/// `installed` with a per-job required-resources view read as its
/// predecessor, and whether it was per-job. The overlay changes no other
/// object, so every generation check applies unchanged to the rest.
fn without_job_resources(installed: &[(String, String)]) -> (Vec<(String, String)>, bool) {
    let (predecessor, per_job) = &*JOB_RESOURCES_TEXT;
    let mut found = false;
    let rows = installed
        .iter()
        .map(|(name, sql)| {
            if name == JOB_RESOURCES_VIEW && canonical(sql) == *per_job {
                found = true;
                (name.clone(), predecessor.clone())
            } else {
                (name.clone(), sql.clone())
            }
        })
        .collect();
    (rows, found)
}

/// Whether an exact source lease generation carries the per-job view.
pub(crate) fn job_resources_installed(installed: &[(String, String)]) -> Result<bool, StoreError> {
    Ok(classify(installed)?.is_some_and(|(_, _, per_job)| per_job))
}

/// SQLite schema version before the expand and after it.
pub(crate) const PRE_LEASE_VERSION: usize = 139;
pub(crate) const EXPANDED_VERSION: usize = 140;
/// The SQLite schema that first carries `source_leases` (import plans).
#[cfg(feature = "hiqlite-store")]
pub(crate) const SQLITE_INTRODUCED_SCHEMA: i64 = EXPANDED_VERSION as i64;

/// How long past its expiry a lease still holds capacity: absorbs a renewal
/// racing the sweep and clock skew between nodes. Not a proof window.
pub const SOURCE_LEASE_GRACE_MS: i64 = 60_000;

/// Lease alias `held` still holds source capacity at `now`.
pub(crate) fn counted(now: &str) -> String {
    format!(lease_counted!("{now}"), now = now)
}
/// Lease alias `held` serves live demand at `now`.
pub(crate) fn live(now: &str) -> String {
    format!(lease_live!("{now}", current), now = now)
}
/// A playback window overlapping source key `key` refuses background reads.
pub(crate) fn foreground_window(key: &str, now: &str) -> String {
    format!(
        claim_foreground_window!("{key}", "{now}"),
        key = key,
        now = now
    )
}
/// A live viewer read-preparation lease overlaps source key `key`; analysis
/// and jobs yield to it.
pub(crate) fn preparation_window(key: &str, now: &str) -> String {
    format!(
        claim_preparation_window!("{key}", "{now}"),
        key = key,
        now = now
    )
}
/// The root, or explicitly limited domain, has no reader slot left.
pub(crate) fn source_holders(key: &str, node: &str, now: &str) -> String {
    source_holders_except(key, node, now, "")
}
/// [`source_holders`], counting only leases `held` that also match `extra`
/// (`" AND ..."`).
pub(crate) fn source_holders_except(key: &str, node: &str, now: &str, extra: &str) -> String {
    format!(
        claim_source_holders!("{key}", "{node}", "{now}", "{extra}"),
        key = key,
        node = node,
        now = now,
        extra = extra
    )
}
/// Maintenance readers fill the root, or an explicitly limited domain.
pub(crate) fn maintenance_reader(key: &str, node: &str, now: &str) -> String {
    maintenance_reader_except(key, node, now, "")
}
/// [`maintenance_reader`], counting only leases `held` that match `extra`.
pub(crate) fn maintenance_reader_except(key: &str, node: &str, now: &str, extra: &str) -> String {
    format!(
        claim_maintenance_reader!("{key}", "{node}", "{now}", current, "{extra}"),
        key = key,
        node = node,
        now = now,
        extra = extra
    )
}
/// SQLite's `hex()` of the text's UTF-8 bytes.
pub(crate) fn hex_upper(text: &str) -> String {
    text.bytes().map(|byte| format!("{byte:02X}")).collect()
}

/// A lease id is a kind prefix and the owner's identity, never free text.
pub(crate) fn lease_id_valid(lease_id: &str) -> bool {
    !lease_id.is_empty()
        && lease_id.len() <= 1024
        && lease_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b':' | b'-' | b'_' | b'.'))
}

// Include the objects the lease migrations replace or remove. Validating
// each extension in isolation could accept a published predecessor beside
// leases that depend on the new admission and resource views.
const REWRITTEN_OBJECTS: &[&str] = &[
    "analysis_required_resources",
    "background_job_claim_effects",
    "background_job_enqueue_command",
    "background_job_maintenance_command",
    "background_job_required_resources",
    "background_source_current_owners",
    "background_source_custody",
    "background_source_custody_owner_work",
    "background_source_pause_effects",
    "background_source_resume_effects",
    "background_source_schema",
    "background_storage_domain_affected_jobs",
    "background_storage_domain_disturbed",
    "background_storage_domain_holders",
    "dispatch_turn_contenders",
    "dispatch_turn_independent",
    "dispatch_turn_library_resources",
    "dispatch_turn_ordinary_occupancy",
    "foreground_source_owners",
    "foreground_source_permissions",
    "foreground_source_required_resources",
    "source_io_occupancy",
];

#[cfg(feature = "hiqlite-store")]
pub(crate) fn shape_sql() -> String {
    format!(
        "SELECT name,sql FROM sqlite_master WHERE sql IS NOT NULL
         AND (name GLOB 'source_lease*' OR name IN ('{}')) ORDER BY name",
        REWRITTEN_OBJECTS.join("','")
    )
}

/// Statements of an extension text, one per `-- next statement`.
pub(crate) fn statements(sql: &str) -> Vec<String> {
    sql.split("-- next statement")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

fn shape(catalogue: &[(String, String)]) -> Vec<(String, String)> {
    catalogue
        .iter()
        .filter(|(name, _)| {
            name.starts_with("source_lease") || REWRITTEN_OBJECTS.contains(&name.as_str())
        })
        .map(|(name, sql)| (name.clone(), canonical(sql)))
        .collect()
}
fn canonical(sql: &str) -> String {
    sql.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// The shapes the lease migrations left behind, read off one scratch
/// database as it passes each version. Replaying the schema history is most
/// of what opening a store costs, so nothing here replays it a second time.
pub(crate) struct Generations {
    #[cfg(any(test, feature = "hiqlite-store"))]
    pub(crate) custody_retention: Vec<(String, String)>,
    #[cfg(any(test, feature = "hiqlite-store"))]
    pub(crate) storage_domain_pending: Vec<(String, String)>,
    expanded: Vec<(String, String)>,
    contracted: Vec<(String, String)>,
}
pub(crate) static GENERATIONS: LazyLock<Generations> =
    LazyLock::new(|| Generations::replay().expect("source lease generations"));

impl Generations {
    fn replay() -> Result<Self, StoreError> {
        let conn = super::sqlite::SqliteStore::open_migrated_through(PRE_LEASE_VERSION)?;
        #[cfg(any(test, feature = "hiqlite-store"))]
        let custody_retention = super::custody_retention::rows(&conn)?;
        #[cfg(any(test, feature = "hiqlite-store"))]
        let storage_domain_pending = super::storage_domain_pending::rows(&conn)?;
        super::sqlite::SqliteStore::migrate_scratch(&conn, PRE_LEASE_VERSION, EXPANDED_VERSION)?;
        let expanded = super::sqlite::catalogue(&conn)?;
        conn.execute_batch(CONTRACT)?;
        let contracted = super::sqlite::catalogue(&conn)?;
        Ok(Self {
            #[cfg(any(test, feature = "hiqlite-store"))]
            custody_retention,
            #[cfg(any(test, feature = "hiqlite-store"))]
            storage_domain_pending,
            expanded,
            contracted,
        })
    }
}

const AUTHORITY_OBJECTS: &[&str] = &[
    "dispatch_turn_contenders",
    "source_lease_legacy_root_insert",
    "source_lease_legacy_root_update",
    "source_lease_offline_service_admission",
    "source_lease_resume_admission",
];

fn authority_catalogue(migration: &str) -> Result<Vec<(String, String)>, StoreError> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE background_job_commands(id TEXT);
         CREATE TABLE background_source_custody(custody_id TEXT);",
    )?;
    db.execute_batch(migration)?;
    Ok(super::sqlite::catalogue(&db)?
        .into_iter()
        .filter(|(name, _)| AUTHORITY_OBJECTS.contains(&name.as_str()))
        .collect())
}

fn with_ai_authority(catalogue: &[(String, String)], migration: &str) -> Vec<(String, String)> {
    let authority = authority_catalogue(migration).expect("AI source lease authority catalogue");
    catalogue
        .iter()
        .map(|object| {
            authority
                .iter()
                .find(|(name, _)| name == &object.0)
                .unwrap_or(object)
                .clone()
        })
        .collect()
}

static EXPANDED_AI_CATALOGUE: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| with_ai_authority(&GENERATIONS.expanded, EXPANDED_AI_AUTHORITY_MIGRATION));
static CONTRACTED_AI_CATALOGUE: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| with_ai_authority(&GENERATIONS.contracted, AI_AUTHORITY_MIGRATION));

/// Whether `installed` is another extension's objects as this binary
/// installs them (`own`), or as the source-lease expand or contract left
/// those same names, including the later AI authority upgrade.
pub(crate) fn accepts_extension_shape(
    installed: &[(String, String)],
    own: &[(String, String)],
) -> bool {
    let (installed, _) = without_job_resources(installed);
    let canonical_rows = |rows: &[(String, String)]| {
        let mut rows = rows
            .iter()
            .map(|(name, sql)| (name.clone(), canonical(sql)))
            .collect::<Vec<_>>();
        rows.sort();
        rows
    };
    let installed = canonical_rows(&installed);
    let variant = |catalogue: &[(String, String)]| {
        canonical_rows(
            &catalogue
                .iter()
                .filter(|(name, _)| own.iter().any(|(own, _)| own == name))
                .cloned()
                .collect::<Vec<_>>(),
        )
    };
    installed == canonical_rows(own)
        || installed == variant(&GENERATIONS.expanded)
        || installed == variant(&GENERATIONS.contracted)
        || installed == variant(&EXPANDED_AI_CATALOGUE)
        || installed == variant(&CONTRACTED_AI_CATALOGUE)
}

static EXPANDED: LazyLock<Vec<(String, String)>> = LazyLock::new(|| shape(&GENERATIONS.expanded));
static CONTRACTED: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| shape(&GENERATIONS.contracted));
static EXPANDED_AI: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| shape(&EXPANDED_AI_CATALOGUE));
static CONTRACTED_AI: LazyLock<Vec<(String, String)>> =
    LazyLock::new(|| shape(&CONTRACTED_AI_CATALOGUE));

/// The expanded catalogue with the contract applied.
#[cfg(test)]
fn contracted_catalogue() -> Result<Vec<(String, String)>, StoreError> {
    let conn = super::sqlite::SqliteStore::open_migrated_through(EXPANDED_VERSION)?;
    conn.execute_batch(CONTRACT)?;
    super::sqlite::catalogue(&conn)
}

/// `None`: no lease objects (v1 only). `Some(2)`: expanded. `Some(3)`:
/// contracted. An installed generation requires the exact objects written by
/// its migration, including the views and triggers borrowed from earlier steps.
pub(crate) fn version(installed: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    Ok(classify(installed)?.map(|(generation, _, _)| generation))
}

/// Whether the exact installed source lease generation uses AI subtitle authority.
pub(crate) fn ai_authority_installed(installed: &[(String, String)]) -> Result<bool, StoreError> {
    Ok(classify(installed)?.is_some_and(|(_, ai_authority, _)| ai_authority))
}

/// (generation, AI authority, per-job required resources) of an exact layout.
fn classify(installed: &[(String, String)]) -> Result<Option<(i64, bool, bool)>, StoreError> {
    let (installed, per_job) = without_job_resources(installed);
    let installed = shape(&installed);
    if !installed
        .iter()
        .any(|(name, _)| name.starts_with("source_lease"))
    {
        Ok(None)
    } else if installed == *EXPANDED {
        Ok(Some((2, false, per_job)))
    } else if installed == *CONTRACTED {
        Ok(Some((3, false, per_job)))
    } else if installed == *EXPANDED_AI {
        Ok(Some((2, true, per_job)))
    } else if installed == *CONTRACTED_AI {
        Ok(Some((3, true, per_job)))
    } else {
        Err(StoreError::Migration(
            "source lease schema partial or incompatible".into(),
        ))
    }
}

/// Test fixtures that build a hand-made catalogue: add the dispatch-turn
/// objects (when absent) and the expand, once.
#[cfg(test)]
pub(crate) fn install_for_fixture(conn: &rusqlite::Connection) {
    let present = |name: &str| {
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE name=?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .expect("fixture catalogue")
            > 0
    };
    // A migrated catalogue can hold the leases and stop before the turns.
    let install_turns = || {
        if !present("reader_turn_wants") {
            conn.execute_batch(super::reader_turns::SCHEMA)
                .expect("fixture reader turns");
        }
    };
    if present("source_leases") {
        install_turns();
        return;
    }
    if !present("dispatch_turn_ready") {
        conn.execute_batch(super::background_job_turns::SCHEMA)
            .expect("fixture dispatch turns");
    }
    // The expand restores the v85/v86 retention triggers; a hand-made
    // catalogue without queue retention keeps none.
    let retention = present("background_job_enqueue_command");
    // The lease objects only: a hand-made catalogue has no attempt ledger
    // for the claim effects to write.
    conn.execute_batch(ROOTS).expect("fixture source roots");
    conn.execute_batch(include_str!("source_leases_expand.sql"))
        .expect("fixture source leases");
    conn.execute_batch(offline_service_admission!(published))
        .expect("fixture offline service admission");
    conn.execute_batch(root_dispatch_contenders!())
        .expect("fixture root dispatch");
    conn.execute_batch(root_service_admission!(legacy_service_root_refresh!()))
        .expect("fixture root service");
    conn.execute_batch(root_resume_admission!())
        .expect("fixture root resume");
    conn.execute_batch(legacy_root_admission!(published))
        .expect("fixture legacy root admission");
    install_turns();
    if !retention {
        conn.execute_batch(
            "DROP TRIGGER background_job_enqueue_command; DROP TRIGGER background_job_maintenance_command;",
        )
        .expect("fixture without retention");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_replay_reads_every_generation_as_its_own_replay_would() {
        use super::super::{custody_retention, sqlite::SqliteStore, storage_domain_pending};
        let before = SqliteStore::scratch_replays();
        LazyLock::force(&EXPANDED);
        LazyLock::force(&CONTRACTED);
        LazyLock::force(&EXPANDED_AI);
        LazyLock::force(&CONTRACTED_AI);
        LazyLock::force(&JOB_RESOURCES_TEXT);
        custody_retention::version(&GENERATIONS.custody_retention).expect("custody retention");
        storage_domain_pending::version(&GENERATIONS.storage_domain_pending)
            .expect("storage domain pending");
        // None when another test of this process forced them first.
        assert!(
            SqliteStore::scratch_replays() - before <= 1,
            "every oracle must come from one replay of the schema history"
        );

        let pre = SqliteStore::open_migrated_through(PRE_LEASE_VERSION).expect("pre-lease");
        assert_eq!(
            GENERATIONS.custody_retention,
            custody_retention::rows(&pre).expect("custody retention rows")
        );
        assert_eq!(
            GENERATIONS.storage_domain_pending,
            storage_domain_pending::rows(&pre).expect("storage domain rows")
        );
        assert_eq!(
            GENERATIONS.expanded,
            super::super::sqlite::catalogue_through(EXPANDED_VERSION).expect("expanded")
        );
        assert_eq!(
            GENERATIONS.contracted,
            contracted_catalogue().expect("contracted")
        );
    }

    #[test]
    fn the_sqlite_migrations_are_the_expand_then_the_contract() {
        let pre = super::super::sqlite::catalogue_through(PRE_LEASE_VERSION).expect("pre");
        assert_eq!(version(&pre).expect("pre-lease"), None);
        let expanded = super::super::sqlite::catalogue_through(EXPANDED_VERSION).expect("v2");
        assert_eq!(version(&expanded).expect("expanded"), Some(2));
        let contracted = contracted_catalogue().expect("v3");
        assert_eq!(version(&contracted).expect("contracted"), Some(3));
        assert!(
            expanded
                .iter()
                .any(|(name, _)| name == "source_lease_bridge_insert")
                && !contracted
                    .iter()
                    .any(|(name, _)| name.starts_with("source_lease_bridge")),
            "the bridge lives only between expand and contract"
        );
        let mut partial = expanded.clone();
        partial.retain(|(name, _)| name != "source_lease_job_renew");
        assert!(
            version(&partial).is_err(),
            "a missing owner trigger is refused"
        );
    }

    #[test]
    fn ai_translation_authority_requires_the_whole_lease_overlay() {
        use super::super::sqlite::{catalogue, SqliteStore};

        let connection =
            SqliteStore::open_migrated_through(EXPANDED_VERSION).expect("published expand");
        let initial = catalogue(&connection).expect("expanded catalogue");
        assert!(!ai_authority_installed(&initial).expect("published authority"));

        connection
            .execute_batch(root_dispatch_contenders!(current))
            .expect("apply only one overlay object");
        let partial = catalogue(&connection).expect("partial catalogue");
        assert!(version(&partial).is_err());
        assert!(ai_authority_installed(&partial).is_err());

        connection
            .execute_batch(EXPANDED_AI_AUTHORITY_MIGRATION)
            .expect("expanded AI authority");
        let expanded = catalogue(&connection).expect("expanded AI catalogue");
        assert_eq!(version(&expanded).expect("expanded generation"), Some(2));
        assert!(ai_authority_installed(&expanded).expect("expanded AI authority"));

        connection
            .execute_batch(CONTRACT)
            .expect("published contract");
        let contracted = catalogue(&connection).expect("contracted AI catalogue");
        assert_eq!(
            version(&contracted).expect("contracted generation"),
            Some(3)
        );
        assert!(ai_authority_installed(&contracted).expect("contracted AI authority"));

        let connection =
            SqliteStore::open_migrated_through(EXPANDED_VERSION + 1).expect("published contract");
        connection
            .execute_batch(AI_AUTHORITY_MIGRATION)
            .expect("contracted AI authority");
        assert_eq!(
            shape(&catalogue(&connection).expect("direct contracted AI catalogue")),
            shape(&contracted),
        );
    }
}
