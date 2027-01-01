#![allow(clippy::upper_case_acronyms)]

use crate::helpers::{deserialize, set_path_access};
use crate::migration::Migration;
use crate::query::rows::RowOwned;
use crate::snapshot_metrics::{SnapshotOperation, SnapshotTimer};
use crate::store::state_machine::sqlite::TypeConfigSqlite;
use crate::store::state_machine::sqlite::param::Param;
use crate::store::state_machine::sqlite::snapshot_builder::{
    SQLiteSnapshotBuilder, SnapshotFileState, SnapshotPointer, clear_pending_snapshot,
    load_current_snapshot, load_pending_snapshot, publish_current_snapshot,
    publish_pending_snapshot, snapshots_cleanup, sync_directory, sync_file,
};
use crate::store::state_machine::sqlite::writer::WriterRequest::MetadataRead;
use crate::store::state_machine::sqlite::writer::{
    self, MetaPersistRequest, SqlBatch, SqlTransaction, WriterRequest,
};
use crate::store::{StorageResult, logs};
use crate::{Error, Node, NodeId};
use openraft::storage::RaftStateMachine;
use openraft::{
    EntryPayload, LogId, OptionalSend, Snapshot, SnapshotId, SnapshotMeta, StorageError,
    StorageIOError, StoredMembership,
};
use rusqlite::config::DbConfig;
use rusqlite::functions::FunctionFlags;
use rusqlite::{OpenFlags, OptionalExtension, ToSql};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::clone::Clone;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::Mutex;
use tokio::sync::oneshot;

#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLY_PAUSED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLY_PAUSE_OBSERVED: AtomicBool = AtomicBool::new(false);
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLY_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLY_OBSERVED_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLIED_BLANK: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLIED_MEMBERSHIP: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_APPLIED_NORMAL: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_SQL_CLASSES: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
#[cfg(feature = "validation-test-helpers")]
static VALIDATION_SQL_CLASS_COUNTS: std::sync::OnceLock<Vec<std::sync::atomic::AtomicU64>> =
    std::sync::OnceLock::new();

/// Pause this validation process immediately before its next SQLite
/// state-machine apply. The feature is absent from production builds.
#[cfg(feature = "validation-test-helpers")]
pub fn validation_pause_apply() {
    VALIDATION_APPLY_PAUSE_OBSERVED.store(false, Ordering::Release);
    VALIDATION_APPLY_PAUSED.store(true, Ordering::Release);
}

#[cfg(feature = "validation-test-helpers")]
pub fn validation_apply_pause_observed() -> bool {
    VALIDATION_APPLY_PAUSE_OBSERVED.load(Ordering::Acquire)
}

/// Await the existing validation pause without timer-based observation.
#[cfg(feature = "validation-test-helpers")]
pub async fn validation_wait_until_apply_paused() {
    loop {
        let observed = VALIDATION_APPLY_OBSERVED_NOTIFY.notified();
        tokio::pin!(observed);
        observed.as_mut().enable();
        if VALIDATION_APPLY_PAUSE_OBSERVED.load(Ordering::Acquire) {
            return;
        }
        observed.await;
    }
}

/// Counts of Raft entries this process's SQLite state machine has applied,
/// as `(blank, membership, normal)`. Blank entries are OpenRaft's
/// leader-establishment commits and membership entries are configuration
/// changes; neither runs SQL, so a drill that counts committed indexes cannot
/// tell them apart from acknowledged writes without this breakdown. The
/// counters are process-local, monotonic, and absent from production builds.
#[cfg(feature = "validation-test-helpers")]
pub fn validation_applied_payload_counts() -> (u64, u64, u64) {
    (
        VALIDATION_APPLIED_BLANK.load(Ordering::Acquire),
        VALIDATION_APPLIED_MEMBERSHIP.load(Ordering::Acquire),
        VALIDATION_APPLIED_NORMAL.load(Ordering::Acquire),
    )
}

/// Register the needles that classify applied normal entries by the SQL they
/// carry, in reporting order. Set-once per process, before the node starts,
/// so every counted entry saw the same classes; later calls are ignored and
/// return false. A needle starting with `^` matches a statement whose
/// (trimmed) text begins with the rest of the needle; any other needle
/// matches as a plain substring. An applied normal entry increments the
/// count of the FIRST class matching any of its statements, so classes
/// should be disjoint in practice. Exact-count drills use this to attribute
/// background writers (a lease CAS, a membership heartbeat) by name instead
/// of failing on them or absorbing them in slack.
#[cfg(feature = "validation-test-helpers")]
pub fn validation_register_applied_sql_classes(classes: &[&str]) -> bool {
    let owned: Vec<String> = classes.iter().map(|class| (*class).to_owned()).collect();
    let count = owned.len();
    let registered = VALIDATION_SQL_CLASSES.set(owned).is_ok();
    if registered {
        let counters = (0..count)
            .map(|_| std::sync::atomic::AtomicU64::new(0))
            .collect();
        VALIDATION_SQL_CLASS_COUNTS
            .set(counters)
            .expect("sql class counters follow their classes");
    }
    registered
}

/// The per-class applied-entry counts, in registration order. Empty when no
/// classes were registered.
#[cfg(feature = "validation-test-helpers")]
pub fn validation_applied_sql_class_counts() -> Vec<u64> {
    VALIDATION_SQL_CLASS_COUNTS
        .get()
        .map(|counters| {
            counters
                .iter()
                .map(|counter| counter.load(Ordering::Acquire))
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(feature = "validation-test-helpers")]
fn validation_classify_applied_sql(payload: &QueryWrite) {
    let Some(classes) = VALIDATION_SQL_CLASSES.get() else {
        return;
    };
    let Some(counters) = VALIDATION_SQL_CLASS_COUNTS.get() else {
        return;
    };
    let statement_matches = |sql: &str, needle: &str| match needle.strip_prefix('^') {
        Some(prefix) => sql.trim_start().starts_with(prefix),
        None => sql.contains(needle),
    };
    let matches = |needle: &str| match payload {
        QueryWrite::Execute(query) | QueryWrite::ExecuteReturning(query) => {
            statement_matches(&query.sql, needle)
        }
        QueryWrite::Transaction(queries) => queries
            .iter()
            .any(|query| statement_matches(&query.sql, needle)),
        QueryWrite::Batch(sql) => statement_matches(sql, needle),
        _ => false,
    };
    if let Some(position) = classes.iter().position(|class| matches(class)) {
        counters[position].fetch_add(1, Ordering::Release);
    }
}

#[cfg(feature = "validation-test-helpers")]
pub fn validation_resume_apply() {
    VALIDATION_APPLY_PAUSED.store(false, Ordering::Release);
    VALIDATION_APPLY_PAUSE_OBSERVED.store(false, Ordering::Release);
    VALIDATION_APPLY_NOTIFY.notify_waiters();
}

#[cfg(feature = "validation-test-helpers")]
async fn validation_wait_for_apply() {
    while VALIDATION_APPLY_PAUSED.load(Ordering::Acquire) {
        // Register the waiter before publishing that the pause was observed.
        // `Notify::notify_waiters()` does not retain a permit, so enabling the
        // future closes the lost-wakeup window between the flag recheck and
        // the await.
        let notified = VALIDATION_APPLY_NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        VALIDATION_APPLY_PAUSE_OBSERVED.store(true, Ordering::Release);
        VALIDATION_APPLY_OBSERVED_NOTIFY.notify_waiters();
        if !VALIDATION_APPLY_PAUSED.load(Ordering::Acquire) {
            break;
        }
        notified.as_mut().await;
    }
}
use tokio::{fs, task, time};
use tracing::{debug, error, info, warn};
use uuid::Uuid;

mod apply_diagnostics;

use super::apply_stages::ApplyStages;
use super::checkpointer;

fn warn_slow_apply(
    diagnostic: &apply_diagnostics::ApplyDiagnostic,
    log_id: &LogId<NodeId>,
    elapsed: Duration,
    stages: &ApplyStages,
) {
    if elapsed >= Duration::from_millis(100) {
        let (shape, schema_token) = diagnostic.sql_evidence().unzip();
        let stages = stages.totals();
        warn!(
            raft_index = log_id.index,
            term = log_id.leader_id.term,
            operation_class = diagnostic.class,
            sql_shape_v1 = shape.as_deref(),
            sampled_schema_token = schema_token.flatten(),
            sql_statements = diagnostic.statement_count,
            sql_shape_partial = diagnostic.partial,
            elapsed_ms = elapsed.as_millis() as u64,
            prepare_ms = stages.prepare.as_millis() as u64,
            execute_ms = stages.execute.as_millis() as u64,
            vm_steps = stages.vm_steps,
            recompiles = stages.recompiles,
            "slow database state-machine apply"
        );
    }
}

type Entry = openraft::Entry<TypeConfigSqlite>;
type SnapshotData = tokio::fs::File;

#[cfg(any(feature = "backup", test))]
fn committed_backup_owner(log_id: &LogId<NodeId>) -> NodeId {
    log_id.leader_id.node_id
}

// TODO uses a `Mutex<_>` inside. We could make this pool a lot
//  faster by building our own lock-free one.
pub type SqlitePool = deadpool::unmanaged::Pool<rusqlite::Connection>;

pub type Params = Vec<Param>;

pub struct PathDb(pub String);
pub struct PathBackups(pub String);
pub struct PathSnapshots(pub String);
pub struct PathLockFile(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum QueryWrite {
    Execute(Query),
    ExecuteReturning(Query),
    Transaction(Vec<Query>),
    Batch(Cow<'static, str>),
    Migration(Vec<Migration>),
    RTT,
    // Appended after every variant shipped by the no-backup build. This is
    // deliberately reserved even when the handler is disabled: inserting it
    // before RTT changed RTT's bincode ordinal during a rolling upgrade.
    Backup((NodeId, i64)),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Query {
    pub sql: Cow<'static, str>,
    pub params: Params,
}

#[derive(Debug, Serialize, Deserialize)]
pub enum Response {
    Empty,
    Execute(ResponseExecute),
    ExecuteReturning(ResponseExecuteReturning),
    Transaction(Result<Vec<Result<usize, Error>>, Error>),
    Batch(ResponseBatch),
    Migrate(Result<(), Error>),
    Backup(Result<(), Error>),
    RTT,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ResponseExecute {
    pub result: Result<usize, Error>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ResponseExecuteReturning {
    pub result: Result<Vec<Result<RowOwned, Error>>, Error>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ResponseBatch {
    pub result: Result<Vec<Result<usize, Error>>, Error>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StoredSnapshot {
    pub meta: SnapshotMeta<NodeId, Node>,
    pub path: String,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct StateMachineData {
    pub last_applied_log_id: Option<LogId<NodeId>>,
    pub last_membership: StoredMembership<NodeId, Node>,
    pub last_snapshot_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct StateMachineSqlite {
    // pub data: StateMachineData,
    this_node: NodeId,
    path_snapshots: String,
    #[cfg(feature = "backup")]
    path_backups: String,
    path_lock_file: String,
    path_db: String,
    filename_db: String,
    prepared_statement_cache_capacity: usize,
    read_pool_size: usize,
    snapshot_storage_deferral: std::time::Duration,
    snapshot_files: Arc<Mutex<SnapshotFileState>>,
    snapshot_recovery_pending: Arc<AtomicBool>,
    /// Plurx patch 27: odd from before `SnapshotApply` is sent until the read
    /// pool has been reconnected to the replaced image.
    applied_mark: Arc<crate::applied_mark::AppliedMark>,

    #[cfg(feature = "s3")]
    s3_config: Option<Arc<crate::s3::S3Config>>,

    pub(crate) read_pool: SqlitePool,
    pub(crate) write_tx: flume::Sender<WriterRequest>,
    // Fields drop in declaration order: retire only after owned pools and
    // descriptors have finished their destructors.
    pub(crate) storage_owner: crate::startup_cleanup::SqliteStorageOwner,
}

fn enforce_read_pool_contract(conn: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
    use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
    conn.pragma_update(None, "query_only", true)?;
    // A pooled query cannot turn itself into a writer or leave another
    // reader on its transaction or attached database. Ordinary queries and
    // read pragmas still use the same configured connection.
    conn.authorizer(Some(|context: AuthContext<'_>| match context.action {
        AuthAction::Pragma {
            pragma_name,
            pragma_value: Some(_),
        } if pragma_name.eq_ignore_ascii_case("query_only") => Authorization::Deny,
        AuthAction::Attach { .. }
        | AuthAction::Detach { .. }
        | AuthAction::Transaction { .. }
        | AuthAction::Savepoint { .. } => Authorization::Deny,
        _ => Authorization::Allow,
    }))
}

#[cfg(test)]
#[test]
fn pooled_reads_cannot_turn_off_query_only_or_leave_transaction_state() {
    let reader = rusqlite::Connection::open_in_memory().expect("reader");
    reader
        .execute_batch("CREATE TABLE test(id INTEGER); INSERT INTO test VALUES(1);")
        .expect("seed");
    enforce_read_pool_contract(&reader).expect("read contract");
    for sql in [
        "PRAGMA query_only = OFF",
        "BEGIN",
        "SAVEPOINT retained",
        "ATTACH ':memory:' AS extra",
        "DELETE FROM test",
    ] {
        assert!(reader.execute_batch(sql).is_err(), "{sql}");
    }
    assert_eq!(
        reader
            .query_row("PRAGMA query_only", [], |row| row.get::<_, u32>(0))
            .expect("read pragma"),
        1,
    );
    assert_eq!(
        reader
            .query_row("SELECT id FROM test", [], |row| row.get::<_, u32>(0))
            .expect("read row"),
        1,
    );
    assert!(reader.is_autocommit());
}

/// Pauses between attempts at an entry this node's storage refuses, and how
/// often the wait is logged.
const APPLY_RETRY_FIRST: Duration = Duration::from_millis(100);
const APPLY_RETRY_MAX: Duration = Duration::from_secs(5);
const APPLY_RETRY_REPORT: Duration = Duration::from_secs(30);

impl StateMachineSqlite {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn new(
        data_dir: &str,
        filename_db: &str,
        this_node: NodeId,
        log_statements: bool,
        prepared_statement_cache_capacity: usize,
        read_pool_size: usize,
        snapshot_storage_deferral: std::time::Duration,
        #[cfg(feature = "s3")] s3_config: Option<Arc<crate::s3::S3Config>>,
        do_reset_metadata: bool,
        #[cfg(feature = "backup")] local_backup_keep_days: u16,
        staged_startup: bool,
        applied_mark: Arc<crate::applied_mark::AppliedMark>,
    ) -> Result<StateMachineSqlite, StorageError<NodeId>> {
        let mut startup_writer = crate::startup_cleanup::StartupStorageOwner::new(staged_startup);
        // IMPORTANT: Do NOT change the order of the db exists check!
        // DB recovery will fail otherwise!
        let mut db_exists = Self::db_exists(data_dir, filename_db).await;
        debug!("db_exists in state_machine::new(): {db_exists}");

        let (
            PathDb(path_db),
            PathBackups(path_backups),
            PathSnapshots(path_snapshots),
            PathLockFile(path_lock_file),
        ) = Self::build_folders(data_dir, true).await;
        Self::check_set_lock_file(&path_lock_file, &path_db, &mut db_exists).await;
        // Plurx patch 34: this process now owns the directory and nothing
        // builds yet, so a build temporary here was abandoned by a crash or
        // a full disk.
        super::snapshot_builder::remove_abandoned_build_temps(&path_snapshots).await;

        // Always start the writer first! -> creates mandatory tables
        let conn = Self::connect(
            path_db.to_string(),
            filename_db.to_string(),
            false,
            prepared_statement_cache_capacity,
        )
        .await
        .map_err(|err| StorageError::IO {
            source: StorageIOError::write(&err),
        })?;
        let write_tx = writer::spawn_writer(
            conn,
            this_node,
            path_lock_file.clone(),
            log_statements,
            do_reset_metadata,
            #[cfg(feature = "backup")]
            local_backup_keep_days,
            Arc::clone(&applied_mark),
        );
        // Retain the handle before the first post-spawn await. Recoverable
        // read-pool/recovery errors and constructor panic cannot orphan it.
        startup_writer.protect_writer(write_tx.clone());

        let read_pool = Self::connect_read_pool(
            path_db.as_ref(),
            filename_db,
            prepared_statement_cache_capacity,
            read_pool_size,
        )
        .await
        .map_err(|err| StorageError::IO {
            source: StorageIOError::read(&err),
        })?;

        let mut slf = Self {
            // data: state_machine_data,
            this_node,
            path_snapshots,
            #[cfg(feature = "backup")]
            path_backups,
            path_lock_file,
            path_db: path_db.clone(),
            filename_db: filename_db.to_owned(),
            prepared_statement_cache_capacity,
            read_pool_size,
            snapshot_files: Arc::new(Mutex::new(SnapshotFileState::default())),
            snapshot_storage_deferral,
            snapshot_recovery_pending: Arc::new(AtomicBool::new(false)),
            applied_mark,
            #[cfg(feature = "s3")]
            s3_config,
            read_pool,
            write_tx,
            storage_owner: Default::default(),
        };

        slf.initialize_snapshot_pointer(db_exists).await?;
        let recovered_pending = slf.recover_pending_snapshot().await?;

        if !db_exists
            && !recovered_pending
            && let Some(snapshot) = slf.read_current_snapshot().await?
        {
            slf.update_state_machine_(snapshot.path).await?;
        }

        startup_writer.handoff();
        Ok(slf)
    }

    async fn db_exists(data_dir: &str, filename_db: &str) -> bool {
        let path_db = Self::path_db(data_dir);
        let path_db_full = format!("{path_db}/{filename_db}");
        fs::File::open(&path_db_full).await.is_ok()
    }

    pub fn path_base(data_dir: &str) -> String {
        format!("{data_dir}/state_machine")
    }

    fn path_db(data_dir: &str) -> String {
        format!("{}/db", Self::path_base(data_dir))
    }

    pub async fn build_folders(
        data_dir: &str,
        create: bool,
    ) -> (PathDb, PathBackups, PathSnapshots, PathLockFile) {
        let path_base = Self::path_base(data_dir);

        let path_db = Self::path_db(data_dir);
        let path_backups = format!("{path_base}/backups");
        let path_snapshots = format!("{path_base}/snapshots");
        let path_lock_file = format!("{path_base}/lock");

        if create {
            // this may error if we did already re-create it in a lock file recovery before
            let _ = fs::create_dir_all(&path_db).await;
            set_path_access(&path_base, 0o700)
                .await
                .expect("Cannot set access rights for path_base");
            set_path_access(&path_db, 0o700)
                .await
                .expect("Cannot set access rights for path_db");

            fs::create_dir_all(&path_backups)
                .await
                .expect("create state machine folder backups");
            set_path_access(&path_backups, 0o700)
                .await
                .expect("Cannot set access rights for path_backups");

            fs::create_dir_all(&path_snapshots)
                .await
                .expect("create state machine folder snapshots");
            set_path_access(&path_snapshots, 0o700)
                .await
                .expect("Cannot set access rights for path_snapshots");
        }

        (
            PathDb(path_db),
            PathBackups(path_backups),
            PathSnapshots(path_snapshots),
            PathLockFile(path_lock_file),
        )
    }

    async fn check_set_lock_file(path_lock_file: &str, path_db: &str, db_exists: &mut bool) {
        let is_locked = fs::File::open(path_lock_file).await.is_ok();

        if is_locked {
            #[cfg(feature = "auto-heal")]
            {
                warn!(
                    "Lock file already exists: {path_lock_file}\n\
                    Node did not shut down gracefully - auto-rebuilding State Machine"
                );

                // if we can't create the lock file, we will delete the current state machine
                // data so it can be rebuilt.
                // TODO is it enough to delete DB only, or do we need to do a full wipe?
                let _ = fs::remove_dir_all(path_db).await;

                // re-create the DB folder
                if let Err(err) = fs::create_dir_all(path_db).await {
                    panic!("Cannot re-create DB folder {path_db}: {err}");
                }

                *db_exists = false;
            }

            #[cfg(not(feature = "auto-heal"))]
            panic!(
                "Lock file already exists: {}\n\
                Node did not shut down gracefully - needs manual interaction",
                path_lock_file
            );
        } else {
            // An older build's clean stop leaves the mark behind; it says
            // nothing about the image this start opens.
            let _ = fs::remove_file(Self::path_condemned(path_lock_file)).await;
            if let Err(err) = fs::File::create(path_lock_file).await {
                panic!("Error creating lock file {path_lock_file}: {err}");
            }
        }
    }

    /// The mark of an image that must be rebuilt, beside the lock file.
    pub(crate) fn path_condemned(path_lock_file: &str) -> String {
        format!("{path_lock_file}.rebuild")
    }

    pub(crate) fn remove_lock_file(path: &str) -> std::io::Result<()> {
        // The lock goes last: without it the next start trusts the image.
        for path in [Self::path_condemned(path).as_str(), path] {
            match std::fs::remove_file(path) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        Ok(())
    }

    pub async fn connect(
        path: String,
        filename_db: String,
        read_only: bool,
        prepared_statement_cache_capacity: usize,
    ) -> Result<rusqlite::Connection, Error> {
        task::spawn_blocking(move || {
            let path_full = format!("{path}/{filename_db}");
            let conn = rusqlite::Connection::open(path_full)?;

            Self::apply_pragmas(&conn, read_only, prepared_statement_cache_capacity)?;
            if !read_only {
                Self::overwrite_non_det_fns(&conn);
            }

            Ok(conn)
        })
        .await?
    }

    async fn connect_read_pool(
        path: &str,
        filename_db: &str,
        prepared_statement_cache_capacity: usize,
        pool_size: usize,
    ) -> Result<SqlitePool, Error> {
        let path_full = format!("{path}/{filename_db}");

        let mut conns = Vec::with_capacity(pool_size);
        for _ in 0..pool_size {
            let mut conn = Self::connect(
                path.to_string(),
                filename_db.to_string(),
                true,
                prepared_statement_cache_capacity,
            )
            .await;
            while conn.is_err() {
                time::sleep(Duration::from_millis(10)).await;
                conn = Self::connect(
                    path.to_string(),
                    filename_db.to_string(),
                    true,
                    prepared_statement_cache_capacity,
                )
                .await;
            }
            conns.push(conn?);
        }

        let pool = deadpool::unmanaged::Pool::from(conns);
        let conn = pool.get().await?;
        task::spawn_blocking(move || {
            let _ = conn.query_row("SELECT 1", (), |row| {
                let res: i64 = row.get(0)?;
                Ok(res)
            })?;
            Ok::<(), Error>(())
        })
        .await?;

        Ok(pool)
    }

    async fn reconnect_read_pool(
        read_pool: &SqlitePool,
        path_db: &str,
        filename_db: &str,
        prepared_statement_cache_capacity: usize,
        read_pool_size: usize,
    ) -> Result<(), StorageError<NodeId>> {
        let mut retired = Vec::with_capacity(read_pool_size);
        for _ in 0..read_pool_size {
            retired.push(read_pool.remove().await.map_err(|error| StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            })?);
        }
        drop(retired);

        for _ in 0..read_pool_size {
            let connection = Self::connect(
                path_db.to_owned(),
                filename_db.to_owned(),
                true,
                prepared_statement_cache_capacity,
            )
            .await
            .map_err(|error| StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            })?;
            if let Err((connection, error)) = read_pool.add(connection).await {
                drop(connection);
                return Err(StorageError::IO {
                    source: StorageIOError::read_state_machine(&error),
                });
            }
        }
        Ok(())
    }

    /// The writer's page cache, in SQLite's negative-KiB form (64 MiB).
    const WRITER_CACHE_SIZE_KIB: i64 = -65_536;

    fn apply_pragmas(
        conn: &rusqlite::Connection,
        read_only: bool,
        prepared_statement_cache_capacity: usize,
    ) -> Result<(), rusqlite::Error> {
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // synchronous set to OFF is not an issue in our case.
        // If the OS crashes before it could flush any buffers to disk, we will rebuild the DB
        // anyway from the logs store just to be 100% sure that all cluster members are in a
        // consistent state. Setting it to OFF here gives us an ~18% boost compared to NORMAL while
        // not having any disadvantage with the Raft setup.
        conn.pragma_update(None, "synchronous", "OFF")?;

        conn.pragma_update(None, "page_size", 4096)?;
        // Plurx patch 49: keep the log file's blocks for the next round. The
        // writer hands this threshold to its checkpoint thread.
        conn.pragma_update(None, "journal_size_limit", checkpointer::KEPT_LOG_BYTES)?;
        conn.pragma_update(None, "wal_autocheckpoint", checkpointer::THRESHOLD_PAGES)?;

        // setting in-memory temp_store actually slows down SELECTs a little bit
        // conn.pragma_update(None, "temp_store", "memory")?;

        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "auto_vacuum", "INCREMENTAL")?;
        conn.pragma_update(None, "optimize", "0x10002")?;

        // note:
        // in tests, `mmap_size` did not show any performance benefit with the settings above

        // only allow select statements
        if read_only {
            enforce_read_pool_contract(conn)?;
        } else {
            // Replicated writes reuse prepared statements with different values.
            // Bind-sensitive planning can recompile expensive triggers inside
            // the serialized apply path. Keep writer plans stable across binds
            // while SQLite continues to reprepare after schema changes.
            conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG, true)?;
            // Every replicated apply runs on this one connection, serially.
            // SQLite's 2 MiB default page cache re-reads the hot indexes and
            // trigger targets of a database hundreds of MiB large on each
            // apply; 64 MiB keeps them resident. The read pool keeps the
            // default, so the cost is one connection's cache per node.
            conn.pragma_update(None, "cache_size", Self::WRITER_CACHE_SIZE_KIB)?;
        }

        // TODO make configurable
        conn.set_prepared_statement_cache_capacity(prepared_statement_cache_capacity);

        Ok(())
    }

    fn overwrite_non_det_fns(conn: &rusqlite::Connection) {
        conn.create_scalar_function(
            "date",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `date()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "datetime",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `datetime()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "julianday",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `julianday()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                );
            },
        );
        conn.create_scalar_function(
            "now",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `now()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "random",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `random()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "randomblob",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `randomblob()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "strftime",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `strftime()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "time",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `time()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "timediff",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `timediff()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
        conn.create_scalar_function(
            "unixepoch",
            -1,
            FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
            |_| -> rusqlite::Result<String> {
                panic!(
                    "forbidden usage of `unixepoch()` - non-deterministic functions must never be \
                    used for writing connections in a Raft cluster"
                )
            },
        );
    }

    /// Start-up restore (no database file, a current snapshot) and pending
    /// snapshot recovery both replace the image here.
    async fn update_state_machine_(
        &mut self,
        snapshot_path: String,
    ) -> Result<(), StorageError<NodeId>> {
        // Plurx patch 27: odd before the restore is sent, even only after the
        // read pool sees the new image. An early return leaves it odd.
        let replacement = self.applied_mark.begin_replacement();
        let (tx, rx) = oneshot::channel();
        self.write_tx
            .send_async(WriterRequest::SnapshotApply((snapshot_path, tx)))
            .await
            .expect("SQLite Writer rx to always be listening");

        rx.await
            .expect("snapshot writer to return an apply result")?;
        Self::reconnect_read_pool(
            &self.read_pool,
            &self.path_db,
            &self.filename_db,
            self.prepared_statement_cache_capacity,
            self.read_pool_size,
        )
        .await?;
        replacement.complete();
        Ok(())
    }

    /// Plurx patch 43: apply one committed entry, however long this node's
    /// own storage takes to accept it.
    ///
    /// The entry is committed and the other nodes apply it, so there is no
    /// outcome here but applying it too. While a full disk or an I/O error
    /// lasts, the entry is retried and the applied index stays behind it: the
    /// node reports lag, and catches up by itself once the storage recovers.
    /// The error returned instead, when the image is damaged or this node is
    /// stopping, stops this node's Raft core rather than skip the entry.
    async fn apply_until_stored<T>(
        &self,
        log_id: &LogId<NodeId>,
        request: impl Fn(oneshot::Sender<Result<T, Error>>) -> WriterRequest,
    ) -> Result<Result<T, Error>, StorageError<NodeId>> {
        let stopped = |reason: String| StorageError::IO {
            source: StorageIOError::apply(*log_id, &std::io::Error::other(reason)),
        };
        let started = std::time::Instant::now();
        let since = time::Instant::now();
        let mut holding = None;
        let mut reported: Option<std::time::Instant> = None;
        let mut delay = APPLY_RETRY_FIRST;
        loop {
            let (tx, rx) = oneshot::channel();
            self.write_tx
                .send_async(request(tx))
                .await
                .map_err(|_| stopped("the SQL writer has stopped".to_owned()))?;
            let message = match rx
                .await
                .map_err(|_| stopped("the SQL writer stopped while applying".to_owned()))?
            {
                Err(Error::LocalStorage {
                    message,
                    rebuild: true,
                }) => {
                    error!(
                        index = log_id.index,
                        error = message,
                        "this node's database is damaged or half-applied; stopping until a \
                         restart rebuilds it"
                    );
                    return Err(stopped(message));
                }
                Err(Error::LocalStorage { message, .. }) => message,
                result => {
                    if reported.is_some() {
                        info!(
                            index = log_id.index,
                            held_ms = started.elapsed().as_millis(),
                            "applied the held entry: this node's storage accepts writes again"
                        );
                    }
                    return Ok(result);
                }
            };
            holding.get_or_insert_with(|| {
                self.storage_owner.hold(crate::HeldEntry {
                    index: log_id.index,
                    since,
                })
            });
            if reported.is_none_or(|at| at.elapsed() >= APPLY_RETRY_REPORT) {
                error!(
                    index = log_id.index,
                    held_ms = started.elapsed().as_millis(),
                    error = message,
                    "this node cannot store a committed entry; holding it and every later one \
                     until its storage recovers"
                );
                reported = Some(std::time::Instant::now());
            }
            // Only between attempts: the entry is not applied here, so a node
            // that is stopping can leave it for its next start.
            tokio::select! {
                () = time::sleep(delay) => {}
                () = self.storage_owner.held_entries_released() => {
                    return Err(stopped(format!(
                        "this node is stopping before its storage accepted the entry: {message}"
                    )));
                }
            }
            delay = (delay * 2).min(APPLY_RETRY_MAX);
        }
    }

    async fn initialize_snapshot_pointer(&mut self, db_exists: bool) -> StorageResult<()> {
        let snapshot_files = self.snapshot_files.clone();
        let mut snapshot_files_guard = snapshot_files.lock().await;
        let snapshot_id = match load_current_snapshot(&self.path_snapshots).await? {
            SnapshotPointer::Snapshot(snapshot_id) => Some(snapshot_id),
            SnapshotPointer::Empty => None,
            SnapshotPointer::Missing => {
                let snapshot_id = if db_exists {
                    match self.read_authoritative_snapshot_id().await? {
                        Some(snapshot_id) => {
                            match self.read_snapshot_metadata(&snapshot_id).await {
                                Ok(_) => Some(snapshot_id),
                                Err(error) => {
                                    warn!(
                                        "Ignoring invalid snapshot named by live database metadata: {error}"
                                    );
                                    self.find_legacy_current_snapshot_id(false).await?
                                }
                            }
                        }
                        None => None,
                    }
                } else {
                    self.find_legacy_current_snapshot_id(true).await?
                };
                if let Some(snapshot_id) = &snapshot_id {
                    self.read_snapshot_metadata(snapshot_id).await?;
                }
                publish_current_snapshot(&self.path_snapshots, snapshot_id.as_deref()).await?;
                snapshot_id
            }
        };
        if let Some(snapshot_id) = &snapshot_id {
            self.read_snapshot_metadata(snapshot_id).await?;
        }
        snapshot_files_guard.current_id = snapshot_id;
        Ok(())
    }

    async fn recover_pending_snapshot(&mut self) -> StorageResult<bool> {
        let snapshot_id = match load_pending_snapshot(&self.path_snapshots).await? {
            SnapshotPointer::Missing => return Ok(false),
            SnapshotPointer::Snapshot(snapshot_id) => snapshot_id,
            SnapshotPointer::Empty => unreachable!("pending loader rejects empty pointers"),
        };

        self.snapshot_recovery_pending
            .store(true, Ordering::Release);
        let snapshot_files = self.snapshot_files.clone();
        let mut snapshot_files_guard = snapshot_files.lock().await;
        snapshot_files_guard.pending_id = Some(snapshot_id.clone());
        self.read_snapshot_metadata(&snapshot_id).await?;
        let path = format!("{}/{}", self.path_snapshots, snapshot_id);
        self.update_state_machine_(path).await?;
        publish_current_snapshot(&self.path_snapshots, Some(&snapshot_id)).await?;
        snapshot_files_guard.current_id = Some(snapshot_id);
        clear_pending_snapshot(&self.path_snapshots).await?;
        snapshot_files_guard.pending_id = None;
        self.snapshot_recovery_pending
            .store(false, Ordering::Release);
        Ok(true)
    }

    async fn read_authoritative_snapshot_id(&self) -> StorageResult<Option<String>> {
        let (ack, rx) = oneshot::channel();
        self.write_tx
            .send_async(WriterRequest::MetadataRead(ack))
            .await
            .map_err(|error| StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            })?;
        let metadata = rx.await.map_err(|error| StorageError::IO {
            source: StorageIOError::read_state_machine(&error),
        })?;
        match metadata.last_snapshot_id {
            Some(snapshot_id) => Uuid::parse_str(&snapshot_id)
                .map(|id| Some(id.to_string()))
                .map_err(|error| StorageError::IO {
                    source: StorageIOError::read_state_machine(&error),
                }),
            None => Ok(None),
        }
    }

    async fn read_current_snapshot(&mut self) -> StorageResult<Option<StoredSnapshot>> {
        let snapshot_files = self.snapshot_files.clone();
        let mut snapshot_files_guard = snapshot_files.lock().await;
        self.read_current_snapshot_locked(&mut snapshot_files_guard)
            .await
    }

    async fn resolve_current_snapshot_id(
        &self,
        snapshot_files: &mut SnapshotFileState,
    ) -> StorageResult<Option<String>> {
        let snapshot_id = match load_current_snapshot(&self.path_snapshots).await? {
            SnapshotPointer::Snapshot(snapshot_id) => Some(snapshot_id),
            SnapshotPointer::Empty => None,
            SnapshotPointer::Missing => {
                let error = std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "current snapshot pointer disappeared after initialization",
                );
                return Err(StorageError::IO {
                    source: StorageIOError::read_state_machine(&error),
                });
            }
        };

        if let Some(snapshot_id) = &snapshot_id {
            self.validate_snapshot_file(snapshot_id).await?;
        }

        snapshot_files.current_id.clone_from(&snapshot_id);
        Ok(snapshot_id)
    }

    async fn find_legacy_current_snapshot_id(
        &self,
        require_valid_candidate: bool,
    ) -> StorageResult<Option<String>> {
        let mut list = tokio::fs::read_dir(&self.path_snapshots)
            .await
            .map_err(|err| StorageError::IO {
                source: StorageIOError::read(&err),
            })?;

        let mut current: Option<(Option<LogId<NodeId>>, Uuid)> = None;
        let mut first_candidate_error = None;
        loop {
            let Some(entry) = list.next_entry().await.map_err(|error| StorageError::IO {
                source: StorageIOError::read(&error),
            })?
            else {
                break;
            };
            let file_name = entry.file_name();
            let name = file_name.to_str().unwrap_or("UNKNOWN");
            let id = match Uuid::parse_str(name) {
                Ok(uuid) => uuid,
                Err(_) => {
                    debug!("Non-UUID in snapshots folder");
                    continue;
                }
            };

            let meta = entry.metadata().await.map_err(|err| StorageError::IO {
                source: StorageIOError::read(&err),
            })?;
            if !meta.is_file() {
                warn!("Invalid folder in snapshots dir: {}", name);
                continue;
            }

            let snapshot_id = id.to_string();
            match self.read_snapshot_metadata(&snapshot_id).await {
                Ok(metadata) => {
                    let candidate = (metadata.last_applied_log_id, id);
                    if current.is_none_or(|best| candidate > best) {
                        current = Some(candidate);
                    }
                }
                Err(error) => {
                    warn!("Ignoring invalid legacy snapshot {snapshot_id}: {error}");
                    if first_candidate_error.is_none() {
                        first_candidate_error = Some(error);
                    }
                }
            }
        }

        match current {
            Some((_, id)) => Ok(Some(id.to_string())),
            None => match (require_valid_candidate, first_candidate_error) {
                (true, Some(error)) => Err(error),
                _ => Ok(None),
            },
        }
    }

    async fn validate_snapshot_file(&self, snapshot_id: &str) -> StorageResult<()> {
        let path = format!("{}/{}", self.path_snapshots, snapshot_id);
        let metadata = fs::metadata(&path)
            .await
            .map_err(|error| StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            })?;
        if metadata.is_file() {
            Ok(())
        } else {
            let error = std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("current snapshot is not a file: {path}"),
            );
            Err(StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            })
        }
    }

    async fn read_snapshot_metadata(&self, snapshot_id: &str) -> StorageResult<StateMachineData> {
        self.validate_snapshot_file(snapshot_id).await?;
        let path_snapshot = format!("{}/{}", self.path_snapshots, snapshot_id);
        let expected_id = snapshot_id.to_owned();
        let path_debug = path_snapshot.clone();
        let metadata = task::spawn_blocking(move || {
            // Snapshot generations are immutable after fsync + rename. Inspect
            // them through a genuinely read-only connection and do not run the
            // live database's write-capable pragma setup on these files.
            let conn = rusqlite::Connection::open_with_flags(
                &path_debug,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|error| {
                Error::Sqlite(
                    format!("Error opening snapshot '{path_debug}' read-only: {error}").into(),
                )
            })?;
            let mut stmt = conn
                .prepare("SELECT data FROM _metadata WHERE key = 'meta'")
                .map_err(|error| {
                    Error::Sqlite(
                        format!(
                            "Error preparing metadata read from snapshot '{path_debug}': {error}"
                        )
                        .into(),
                    )
                })?;
            let meta_bytes =
                stmt.query_row((), |row| row.get::<_, Vec<u8>>(0))
                    .map_err(|error| {
                        Error::Sqlite(
                            format!("Error reading metadata from snapshot '{path_debug}': {error}")
                                .into(),
                        )
                    })?;
            let metadata: StateMachineData = deserialize(&meta_bytes).map_err(Error::from)?;
            if metadata.last_snapshot_id.as_deref() != Some(expected_id.as_str()) {
                return Err(Error::Sqlite(
                    format!(
                        "Snapshot '{path_debug}' metadata names {:?}, expected {expected_id}",
                        metadata.last_snapshot_id
                    )
                    .into(),
                ));
            }
            Ok::<StateMachineData, Error>(metadata)
        })
        .await
        .map_err(|error| StorageError::IO {
            source: StorageIOError::read_state_machine(&error),
        })?;

        metadata.map_err(|error| StorageError::IO {
            source: StorageIOError::read_state_machine(&error),
        })
    }

    async fn read_current_snapshot_locked(
        &mut self,
        snapshot_files: &mut SnapshotFileState,
    ) -> StorageResult<Option<StoredSnapshot>> {
        let Some(snapshot_id) = self.resolve_current_snapshot_id(snapshot_files).await? else {
            return Ok(None);
        };

        let path_snapshot = format!("{}/{}", self.path_snapshots, snapshot_id);
        let metadata = self.read_snapshot_metadata(&snapshot_id).await?;

        let meta = SnapshotMeta {
            last_log_id: metadata.last_applied_log_id,
            last_membership: metadata.last_membership,
            snapshot_id,
        };
        let snapshot = StoredSnapshot {
            meta,
            path: path_snapshot,
        };

        Ok(Some(snapshot))
    }
}

impl RaftStateMachine<TypeConfigSqlite> for StateMachineSqlite {
    type SnapshotBuilder = SQLiteSnapshotBuilder;

    async fn applied_state(
        &mut self,
    ) -> Result<(Option<LogId<NodeId>>, StoredMembership<NodeId, Node>), StorageError<NodeId>> {
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "applied state unavailable until pending snapshot recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            });
        }
        let (ack, rx) = oneshot::channel();
        self.write_tx
            .send_async(WriterRequest::MetadataRead(ack))
            .await
            .map_err(|err| StorageError::IO {
                source: StorageIOError::read(&err),
            })?;
        let data = rx.await.expect("To always get Metadata from DB");

        debug!("applied_state: {:?}", data);

        Ok((data.last_applied_log_id, data.last_membership))
    }

    async fn apply<I>(&mut self, entries: I) -> Result<Vec<Response>, StorageError<NodeId>>
    where
        I: IntoIterator<Item = Entry> + OptionalSend,
        I::IntoIter: OptionalSend,
    {
        #[cfg(feature = "validation-test-helpers")]
        validation_wait_for_apply().await;
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "state-machine apply refused until pending snapshot recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::write_state_machine(&error),
            });
        }
        let entries = entries.into_iter();

        let (bound_lower, bound_upper) = entries.size_hint();
        let entries_len = bound_upper
            .expect("We always expect an upper bound to entries in apply()")
            - bound_lower
            + 1;
        let mut replies = Vec::with_capacity(entries_len);

        for entry in entries {
            #[cfg(feature = "backup")]
            let backup_owner = committed_backup_owner(&entry.log_id);
            let last_applied_log_id = Some(entry.log_id);
            let apply_started = std::time::Instant::now();
            self.applied_mark.stages.begin();
            let diagnostic = apply_diagnostics::ApplyDiagnostic::capture(&entry.payload);

            #[cfg(feature = "validation-test-helpers")]
            {
                match &entry.payload {
                    EntryPayload::Blank => &VALIDATION_APPLIED_BLANK,
                    EntryPayload::Membership(_) => &VALIDATION_APPLIED_MEMBERSHIP,
                    EntryPayload::Normal(_) => &VALIDATION_APPLIED_NORMAL,
                }
                .fetch_add(1, Ordering::Release);
                if let EntryPayload::Normal(payload) = &entry.payload {
                    validation_classify_applied_sql(payload);
                }
                // Env-gated apply log: one line per applied entry with its
                // index and payload, so an exact-count investigation can name
                // the precise entry that contaminated a window. Off unless
                // PLURX_VALIDATION_LOG_APPLIED is set at process start.
                static VALIDATION_LOG_APPLIED: std::sync::OnceLock<bool> =
                    std::sync::OnceLock::new();
                if *VALIDATION_LOG_APPLIED
                    .get_or_init(|| std::env::var_os("PLURX_VALIDATION_LOG_APPLIED").is_some())
                {
                    let mut payload = match &entry.payload {
                        EntryPayload::Blank => "blank".to_owned(),
                        EntryPayload::Membership(_) => "membership".to_owned(),
                        EntryPayload::Normal(query) => format!("{query:?}"),
                    };
                    if payload.len() > 600 {
                        let mut cut = 600;
                        while !payload.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        payload.truncate(cut);
                        payload.push('…');
                    }
                    eprintln!("validation-applied {} {payload}", entry.log_id.index);
                }
            }

            // TODO if we always collect 1 in-flight req in a temp var to always have 1 req prepared
            // before we await the rx before, we could probably improve the throughput here a bit
            // in exchange for a more complicated logic -> test!

            let resp = match entry.payload {
                EntryPayload::Blank => {
                    let (ack, rx) = oneshot::channel();
                    self.write_tx
                        .send_async(WriterRequest::MetadataApplied((last_applied_log_id, ack)))
                        .await
                        .expect("sql writer to always be listening");
                    rx.await.expect("to always get a response from sql writer");
                    Response::Empty
                }

                EntryPayload::Normal(QueryWrite::Execute(Query { sql, params })) => {
                    let result = self
                        .apply_until_stored(&entry.log_id, |tx| {
                            WriterRequest::Query(writer::Query::Execute(writer::SqlExecute {
                                sql: sql.clone(),
                                params: params.clone(),
                                last_applied_log_id,
                                tx,
                            }))
                        })
                        .await?;
                    Response::Execute(ResponseExecute { result })
                }

                EntryPayload::Normal(QueryWrite::ExecuteReturning(Query { sql, params })) => {
                    let result = self
                        .apply_until_stored(&entry.log_id, |tx| {
                            WriterRequest::Query(writer::Query::ExecuteReturning(
                                writer::SqlExecuteReturning {
                                    sql: sql.clone(),
                                    params: params.clone(),
                                    last_applied_log_id,
                                    tx,
                                },
                            ))
                        })
                        .await?;
                    Response::ExecuteReturning(ResponseExecuteReturning { result })
                }

                EntryPayload::Normal(QueryWrite::Transaction(queries)) => {
                    let result = self
                        .apply_until_stored(&entry.log_id, |tx| {
                            WriterRequest::Query(writer::Query::Transaction(SqlTransaction {
                                queries: queries.clone(),
                                last_applied_log_id,
                                tx,
                            }))
                        })
                        .await?;
                    Response::Transaction(result)
                }

                EntryPayload::Normal(QueryWrite::Batch(sql)) => {
                    let result = self
                        .apply_until_stored(&entry.log_id, |tx| {
                            WriterRequest::Query(writer::Query::Batch(SqlBatch {
                                sql: sql.clone(),
                                last_applied_log_id,
                                tx,
                            }))
                        })
                        .await?;
                    Response::Batch(ResponseBatch { result })
                }

                #[cfg(feature = "backup")]
                EntryPayload::Normal(QueryWrite::Backup((_requested_node_id, ts))) => {
                    let (ack, rx) = oneshot::channel();
                    let req = WriterRequest::Backup(writer::BackupRequest {
                        node_id: backup_owner,
                        target_folder: self.path_backups.clone(),
                        ts,
                        #[cfg(feature = "s3")]
                        s3_config: self.s3_config.clone(),
                        last_applied_log_id,
                        ack,
                    });

                    self.write_tx
                        .send_async(req)
                        .await
                        .expect("sql writer to always be listening");

                    let result = rx.await.expect("to always get a response from sql writer");
                    Response::Backup(result)
                }

                #[cfg(not(feature = "backup"))]
                EntryPayload::Normal(QueryWrite::Backup(_)) => Response::Backup(Err(
                    Error::Config("backup support is not enabled in this build".into()),
                )),

                EntryPayload::Normal(QueryWrite::Migration(migrations)) => {
                    let result = self
                        .apply_until_stored(&entry.log_id, |tx| {
                            WriterRequest::Migrate(writer::Migrate {
                                migrations: migrations.clone(),
                                last_applied_log_id,
                                tx,
                            })
                        })
                        .await?;
                    Response::Migrate(result)
                }

                EntryPayload::Normal(QueryWrite::RTT) => {
                    let (ack, rx) = oneshot::channel();
                    let req = WriterRequest::RTT(writer::RTTRequest {
                        last_applied_log_id,
                        ack,
                    });

                    self.write_tx
                        .send_async(req)
                        .await
                        .expect("sql writer to always be listening");

                    rx.await.expect("to always get a response from sql writer");
                    Response::RTT
                }

                EntryPayload::Membership(mem) => {
                    let (ack, rx) = oneshot::channel();
                    let req = WriterRequest::MetadataMembership(writer::MetaMembershipRequest {
                        last_membership: StoredMembership::new(Some(entry.log_id), mem),
                        last_applied_log_id,
                        ack,
                    });

                    self.write_tx
                        .send_async(req)
                        .await
                        .expect("sql writer to always be listening");

                    rx.await.expect("to always get a response from sql writer");

                    Response::Empty
                }
            };

            warn_slow_apply(
                &diagnostic,
                &entry.log_id,
                apply_started.elapsed(),
                &self.applied_mark.stages,
            );
            replies.push(resp);
        }

        Ok(replies)
    }

    #[tracing::instrument(level = "trace", skip(self))]
    async fn get_snapshot_builder(&mut self) -> Self::SnapshotBuilder {
        // TODO clean up possibly existing restore files inside snapshot builder upon success

        SQLiteSnapshotBuilder {
            _storage_owner: self.storage_owner.clone(),
            #[cfg(feature = "backup")]
            path_backups: self.path_backups.clone(),
            path_snapshots: self.path_snapshots.clone(),
            database_path: std::path::Path::new(&self.path_db).join(&self.filename_db),
            storage_deferral: self.snapshot_storage_deferral,
            write_tx: self.write_tx.clone(),
            snapshot_files: self.snapshot_files.clone(),
            snapshot_recovery_pending: self.snapshot_recovery_pending.clone(),
        }
    }

    #[tracing::instrument(level = "trace", skip(self))]
    async fn begin_receiving_snapshot(&mut self) -> Result<Box<fs::File>, StorageError<NodeId>> {
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "snapshot receive refused until pending recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::write_state_machine(&error),
            });
        }
        let snapshot_files = self.snapshot_files.clone();
        let _snapshot_files_guard = snapshot_files.lock().await;
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "snapshot receive refused until pending recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::write_state_machine(&error),
            });
        }
        let path = format!("{}/temp", self.path_snapshots);

        // clean up possible existing old data
        let _ = fs::remove_file(&path).await;

        match fs::File::create(path).await {
            Ok(file) => Ok(Box::new(file)),
            Err(err) => Err(StorageError::IO {
                source: StorageIOError::write(&err),
            }),
        }
    }

    #[tracing::instrument(level = "trace", skip(self, _snapshot))]
    async fn install_snapshot(
        &mut self,
        meta: &SnapshotMeta<NodeId, Node>,
        _snapshot: Box<SnapshotData>,
    ) -> Result<(), StorageError<NodeId>> {
        let timer = SnapshotTimer::start(SnapshotOperation::Install);
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "snapshot install refused until pending recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::write_state_machine(&error),
            });
        }
        let snapshot_files = self.snapshot_files.clone();
        let snapshot_files_guard = snapshot_files.clone().lock_owned().await;
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "snapshot install refused until pending recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::write_state_machine(&error),
            });
        }
        let snapshot_id = Uuid::parse_str(&meta.snapshot_id)
            .map_err(|error| StorageError::IO {
                source: StorageIOError::write_state_machine(&error),
            })?
            .to_string();
        let src = format!("{}/temp", self.path_snapshots);
        let dest = format!("{}/{}", self.path_snapshots, snapshot_id);
        let staged = format!("{dest}.installing");
        let _ = fs::remove_file(&staged).await;
        fs::copy(&src, &staged)
            .await
            .map_err(|err| StorageError::IO {
                source: StorageIOError::write(&err),
            })?;
        sync_file(&staged).await?;
        fs::rename(&staged, &dest)
            .await
            .map_err(|err| StorageError::IO {
                source: StorageIOError::write_state_machine(&err),
            })?;
        sync_directory(&self.path_snapshots).await?;
        let candidate_metadata = self.read_snapshot_metadata(&snapshot_id).await?;
        if candidate_metadata.last_applied_log_id != meta.last_log_id
            || candidate_metadata.last_membership != meta.last_membership
        {
            let error = std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "received snapshot metadata does not match its Raft envelope",
            );
            return Err(StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            });
        }
        drop(_snapshot);

        // Once the durable snapshot file exists, finish validating, applying,
        // and publishing it even if OpenRaft cancels the caller's future. The
        // ownership lock prevents readers and cleanup from observing an
        // intermediate state, and the pointer advances only after restore has
        // accepted the candidate.
        let write_tx = self.write_tx.clone();
        let read_pool = self.read_pool.clone();
        let path_db = self.path_db.clone();
        let filename_db = self.filename_db.clone();
        let prepared_statement_cache_capacity = self.prepared_statement_cache_capacity;
        let read_pool_size = self.read_pool_size;
        let path_snapshots = self.path_snapshots.clone();
        let snapshot_recovery_pending = self.snapshot_recovery_pending.clone();
        let applied_mark = Arc::clone(&self.applied_mark);
        let storage_owner = self.storage_owner.clone();
        #[cfg(feature = "backup")]
        let path_backups = self.path_backups.clone();
        snapshot_recovery_pending.store(true, Ordering::Release);
        task::spawn(async move {
            let mut snapshot_files_guard = snapshot_files_guard;
            if let Err(publish_error) =
                publish_pending_snapshot(&path_snapshots, &snapshot_id).await
            {
                match load_pending_snapshot(&path_snapshots).await {
                    Ok(SnapshotPointer::Snapshot(durable_id)) if durable_id == snapshot_id => {
                        warn!(
                            "Pending snapshot pointer rename completed before durability error; continuing guarded recovery: {publish_error}"
                        );
                    }
                    _ => {
                        snapshot_recovery_pending.store(false, Ordering::Release);
                        return Err(publish_error);
                    }
                }
            }
            snapshot_files_guard.pending_id = Some(snapshot_id.clone());
            // Plurx patch 27: the install's own replacement guard, paired at
            // this reconnect point like `update_state_machine_`.
            let replacement = applied_mark.begin_replacement();
            let (tx, rx) = oneshot::channel();
            write_tx
                .send_async(WriterRequest::SnapshotApply((dest, tx)))
                .await
                .expect("SQLite Writer rx to always be listening");
            rx.await
                .expect("snapshot writer to return an apply result")?;
            StateMachineSqlite::reconnect_read_pool(
                &read_pool,
                &path_db,
                &filename_db,
                prepared_statement_cache_capacity,
                read_pool_size,
            )
            .await?;
            replacement.complete();
            publish_current_snapshot(&path_snapshots, Some(&snapshot_id)).await?;
            snapshot_files_guard.current_id = Some(snapshot_id);
            clear_pending_snapshot(&path_snapshots).await?;
            let _ = fs::remove_file(src).await;
            snapshot_files_guard.pending_id = None;
            snapshot_recovery_pending.store(false, Ordering::Release);
            drop(snapshot_files_guard);
            task::spawn(snapshots_cleanup(
                path_snapshots,
                #[cfg(feature = "backup")]
                path_backups,
                snapshot_files,
                storage_owner,
            ));
            Ok::<(), StorageError<NodeId>>(())
        })
        .await
        .map_err(|error| StorageError::IO {
            source: StorageIOError::write_state_machine(&error),
        })??;
        timer.success();
        Ok(())
    }

    #[tracing::instrument(level = "trace", skip(self))]
    async fn get_current_snapshot(
        &mut self,
    ) -> Result<Option<Snapshot<TypeConfigSqlite>>, StorageError<NodeId>> {
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "current snapshot unavailable until pending recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            });
        }
        let snapshot_files = self.snapshot_files.clone();
        let mut snapshot_files_guard = snapshot_files.lock().await;
        if self.snapshot_recovery_pending.load(Ordering::Acquire) {
            let error = std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "current snapshot unavailable until pending recovery completes",
            );
            return Err(StorageError::IO {
                source: StorageIOError::read_state_machine(&error),
            });
        }
        match self
            .read_current_snapshot_locked(&mut snapshot_files_guard)
            .await?
        {
            None => Ok(None),
            Some(snap) => {
                let file = fs::File::open(&snap.path)
                    .await
                    .map_err(|err| StorageError::IO {
                        source: StorageIOError::read(&err),
                    })?;

                Ok(Some(Snapshot {
                    meta: snap.meta,
                    snapshot: Box::new(file),
                }))
            }
        }
    }
}

#[cfg(test)]
mod writer_plan_contracts {
    use super::{DbConfig, StateMachineSqlite};
    use rusqlite::{Connection, StatementStatus};

    #[test]
    fn only_the_writer_gets_the_larger_page_cache() -> rusqlite::Result<()> {
        let cache_size = |conn: &Connection| -> rusqlite::Result<i64> {
            conn.pragma_query_value(None, "cache_size", |row| row.get(0))
        };
        let writer = Connection::open_in_memory()?;
        StateMachineSqlite::apply_pragmas(&writer, false, 32)?;
        let reader = Connection::open_in_memory()?;
        let reader_default = cache_size(&reader)?;
        StateMachineSqlite::apply_pragmas(&reader, true, 32)?;

        assert_eq!(cache_size(&writer)?, -65_536);
        assert_eq!(cache_size(&reader)?, reader_default);
        assert_ne!(reader_default, -65_536);
        Ok(())
    }

    #[test]
    fn bind_stable_writer_reprepares_after_trigger_ddl() -> rusqlite::Result<()> {
        let writer = Connection::open_in_memory()?;
        StateMachineSqlite::apply_pragmas(&writer, false, 32)?;
        let reader = Connection::open_in_memory()?;
        let reader_default = reader.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG)?;
        StateMachineSqlite::apply_pragmas(&reader, true, 32)?;

        assert!(writer.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG)?);
        assert_eq!(
            reader.db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_QPSG)?,
            reader_default
        );
        writer.execute_batch(
            "CREATE TABLE media (id INTEGER PRIMARY KEY, owner TEXT, revision INTEGER DEFAULT 0);
             CREATE INDEX media_owner ON media(owner);
             CREATE TABLE audit (id INTEGER);
             WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<1000)
             INSERT INTO media (id, owner)
             SELECT i, CASE WHEN i<990 THEN 'common' ELSE 'rare' END FROM n;
             ANALYZE;",
        )?;
        let mut update =
            writer.prepare_cached("UPDATE media SET revision=revision+1 WHERE owner=?1")?;
        assert_eq!(update.execute(["common"])?, 989);
        assert_eq!(update.execute(["rare"])?, 11);
        assert_eq!(update.get_status(StatementStatus::RePrepare), 0);

        writer.execute_batch(
            "CREATE TRIGGER audit_media AFTER UPDATE ON media
             BEGIN INSERT INTO audit VALUES (NEW.id); END;",
        )?;
        assert_eq!(update.execute(["rare"])?, 11);
        assert!(update.get_status(StatementStatus::RePrepare) > 0);
        let audited: i64 = writer.query_row("SELECT COUNT(*) FROM audit", [], |row| row.get(0))?;
        assert_eq!(audited, 11);
        Ok(())
    }
}

#[cfg(test)]
mod backup_owner_contracts {
    use super::{QueryWrite, committed_backup_owner};
    use openraft::{CommittedLeaderId, LogId};
    use serde::{Deserialize, Serialize};

    /// Exact write enum shipped before the unconditional Backup reservation.
    ///
    /// The payloads before RTT are immaterial to this compatibility check;
    /// their positions are what bincode writes on the wire.
    #[derive(Debug, Serialize, Deserialize)]
    enum LegacyQueryWrite {
        Execute(()),
        ExecuteReturning(()),
        Transaction(()),
        Batch(()),
        Migration(()),
        RTT,
    }

    #[test]
    fn backup_owner_follows_the_accepting_leader_after_a_client_handoff() {
        let stale_client_sample = 1;
        let accepted = LogId::new(CommittedLeaderId::new(7, 2), 41);

        assert_eq!(committed_backup_owner(&accepted), 2);
        assert_ne!(committed_backup_owner(&accepted), stale_client_sample);
    }

    #[test]
    fn old_and_reserved_backup_builds_decode_each_others_rtt() {
        let old_bytes =
            crate::helpers::serialize(&LegacyQueryWrite::RTT).expect("serialize deployed RTT");
        let new_bytes =
            crate::helpers::serialize(&QueryWrite::RTT).expect("serialize reserved-variant RTT");
        assert_eq!(old_bytes, [5, 0, 0, 0]);
        assert_eq!(new_bytes, old_bytes);

        let (new_from_old, _): (QueryWrite, usize) =
            bincode::serde::decode_from_slice(&old_bytes, bincode::config::legacy())
                .expect("new build decodes deployed RTT");
        assert!(matches!(new_from_old, QueryWrite::RTT));

        let (old_from_new, _): (LegacyQueryWrite, usize) =
            bincode::serde::decode_from_slice(&new_bytes, bincode::config::legacy())
                .expect("deployed build decodes reserved-variant RTT");
        assert!(matches!(old_from_new, LegacyQueryWrite::RTT));
    }
}

#[cfg(test)]
mod snapshot_metrics_contracts {
    use super::*;
    use crate::LocalDbSnapshotMetrics;
    use crate::helpers::serialize;
    use crate::store::state_machine::sqlite::snapshot_builder::{
        CURRENT_PUBLICATION_RENAMED, RELEASE_CURRENT_PUBLICATION,
        inject_current_publication_failure,
    };
    use openraft::{CommittedLeaderId, RaftSnapshotBuilder};
    use tokio::io::AsyncWriteExt;

    pub(super) async fn new_test_state(
        root: &str,
        filename: &str,
    ) -> Result<StateMachineSqlite, StorageError<NodeId>> {
        StateMachineSqlite::new(
            root,
            filename,
            1,
            false,
            16,
            1,
            std::time::Duration::from_secs(600),
            #[cfg(feature = "s3")]
            None,
            false,
            #[cfg(feature = "backup")]
            30,
            false,
            crate::applied_mark::AppliedMark::new(&["applied_rows"]),
        )
        .await
    }

    async fn write_snapshot_fixture(path: String, snapshot_id: &str, applied_index: u64) {
        let snapshot_id = snapshot_id.to_owned();
        task::spawn_blocking(move || {
            let conn = rusqlite::Connection::open(path).expect("open snapshot fixture");
            conn.execute(
                "CREATE TABLE _metadata (key TEXT PRIMARY KEY, data BLOB NOT NULL)",
                (),
            )
            .expect("create snapshot metadata table");
            let metadata = StateMachineData {
                last_applied_log_id: Some(LogId::new(CommittedLeaderId::new(3, 1), applied_index)),
                last_membership: StoredMembership::default(),
                last_snapshot_id: Some(snapshot_id),
            };
            let bytes = serialize(&metadata).expect("serialize snapshot metadata");
            conn.execute(
                "INSERT INTO _metadata (key, data) VALUES ('meta', ?1)",
                [bytes],
            )
            .expect("insert snapshot metadata");
        })
        .await
        .expect("write snapshot fixture task");
    }

    pub(super) async fn shutdown_state(state: &StateMachineSqlite) {
        let (shutdown, shutdown_ack) = oneshot::channel();
        state
            .write_tx
            .send_async(WriterRequest::Shutdown(shutdown))
            .await
            .expect("request writer shutdown");
        shutdown_ack.await.expect("writer shutdown ack");
    }

    #[cfg(feature = "validation-test-helpers")]
    #[tokio::test]
    async fn validation_apply_resume_cannot_miss_the_registered_waiter() {
        validation_pause_apply();
        let waiter = tokio::spawn(validation_wait_for_apply());

        while !validation_apply_pause_observed() {
            tokio::task::yield_now().await;
        }
        validation_resume_apply();

        tokio::time::timeout(Duration::from_millis(100), waiter)
            .await
            .expect("registered apply waiter must observe resume")
            .expect("apply waiter task must complete");
    }

    #[tokio::test]
    async fn snapshot_metrics_real_build_install_outcomes() {
        let root =
            std::env::temp_dir().join(format!("hiqlite-snapshot-metrics-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).await.expect("create test root");
        let root = root.to_str().expect("UTF-8 temp path").to_owned();
        let mut state = new_test_state(&root, "metrics.db")
            .await
            .expect("create SQLite state machine");
        let handle = LocalDbSnapshotMetrics::new();
        let before = handle.snapshot();

        let mut builder = state.get_snapshot_builder().await;
        let snapshot = builder
            .build_snapshot()
            .await
            .expect("build real SQLite snapshot");
        let snapshot_path = format!("{}/{}", state.path_snapshots, snapshot.meta.snapshot_id);
        let receive_path = format!("{}/temp", state.path_snapshots);
        fs::copy(&snapshot_path, &receive_path)
            .await
            .expect("stage real snapshot install");
        let receive = fs::File::open(&receive_path)
            .await
            .expect("open staged snapshot");
        state
            .install_snapshot(&snapshot.meta, Box::new(receive))
            .await
            .expect("install real SQLite snapshot");

        // A canceled build/install can leave a fully renamed UUID file. It is
        // not current until the durable pointer names it, even when its UUID
        // sorts after the installed snapshot.
        let newer_orphan_id = "ffffffff-ffff-7fff-bfff-ffffffffffff";
        let newer_orphan_path = format!("{}/{}", state.path_snapshots, newer_orphan_id);
        fs::copy(&snapshot_path, &newer_orphan_path)
            .await
            .expect("create newer interrupted publication");
        let current = state
            .get_current_snapshot()
            .await
            .expect("read current snapshot")
            .expect("current snapshot exists");
        assert_eq!(current.meta.snapshot_id, snapshot.meta.snapshot_id);
        drop(current);

        let mut failing_builder = state.get_snapshot_builder().await;
        failing_builder.path_snapshots = format!("{root}/missing/snapshots");
        assert!(failing_builder.build_snapshot().await.is_err());

        let rejected_id = "aaaaaaaa-aaaa-7aaa-aaaa-aaaaaaaaaaaa";
        fs::write(&receive_path, b"not a SQLite snapshot")
            .await
            .expect("stage corrupt snapshot install");
        let placeholder = fs::File::open(&receive_path)
            .await
            .expect("open corrupt snapshot placeholder");
        let missing_meta = SnapshotMeta {
            last_log_id: snapshot.meta.last_log_id,
            last_membership: snapshot.meta.last_membership.clone(),
            snapshot_id: rejected_id.to_owned(),
        };
        assert!(
            state
                .install_snapshot(&missing_meta, Box::new(placeholder))
                .await
                .is_err()
        );
        assert_eq!(
            load_current_snapshot(&state.path_snapshots)
                .await
                .expect("load pointer after rejected restore"),
            SnapshotPointer::Snapshot(snapshot.meta.snapshot_id.clone())
        );
        let current = state
            .get_current_snapshot()
            .await
            .expect("read current snapshot after rejected restore")
            .expect("current snapshot survives rejected restore");
        assert_eq!(current.meta.snapshot_id, snapshot.meta.snapshot_id);
        drop(current);

        let after = handle.snapshot();
        assert_eq!(after.build_ok.count, before.build_ok.count + 1);
        assert_eq!(after.install_ok.count, before.install_ok.count + 1);
        assert_eq!(after.build_error.count, before.build_error.count + 1);
        assert_eq!(after.install_error.count, before.install_error.count + 1);

        shutdown_state(&state).await;

        drop(state);
        fs::write(format!("{root}/state_machine/lock"), b"simulate crash")
            .await
            .expect("create crash-recovery lock");
        let mut restarted = new_test_state(&root, "metrics.db")
            .await
            .expect("restart SQLite state machine");
        let current = restarted
            .get_current_snapshot()
            .await
            .expect("read current snapshot after restart")
            .expect("current snapshot exists after restart");
        assert_eq!(current.meta.snapshot_id, snapshot.meta.snapshot_id);
        drop(current);
        shutdown_state(&restarted).await;
        fs::remove_dir_all(&root).await.expect("remove test root");
    }

    /// The install task's guard: odd from before `SnapshotApply` is sent
    /// (the writer is held, so the restore cannot have run yet) until the
    /// read pool is reconnected; every slot moves with the restore.
    #[tokio::test]
    async fn install_snapshot_holds_the_generation_odd_until_the_pool_reconnects() {
        let root = std::env::temp_dir().join(format!("hiqlite-mark-install-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).await.expect("create test root");
        let root = root.to_str().expect("UTF-8 temp path").to_owned();
        let mut state = new_test_state(&root, "mark.db")
            .await
            .expect("create SQLite state machine");
        let mark = state.applied_mark.handle();
        let slot = mark.slot("applied_rows").expect("registered test table");
        assert_eq!(mark.generation(), 0);

        let mut builder = state.get_snapshot_builder().await;
        let snapshot = builder.build_snapshot().await.expect("build snapshot");
        let snapshot_path = format!("{}/{}", state.path_snapshots, snapshot.meta.snapshot_id);
        let receive_path = format!("{}/temp", state.path_snapshots);
        fs::copy(&snapshot_path, &receive_path)
            .await
            .expect("stage snapshot install");
        let receive = fs::File::open(&receive_path)
            .await
            .expect("open staged snapshot");
        let before = mark.revision(slot);

        let (entered, entered_rx) = oneshot::channel();
        let (release, release_rx) = oneshot::channel();
        state
            .write_tx
            .send_async(WriterRequest::HoldForStartupDrain {
                entered,
                release: release_rx,
            })
            .await
            .expect("hold the writer");
        entered_rx.await.expect("writer held");

        let meta = snapshot.meta.clone();
        let install = task::spawn(async move {
            let result = state.install_snapshot(&meta, Box::new(receive)).await;
            (state, result)
        });
        time::timeout(Duration::from_secs(5), async {
            while mark.generation() & 1 == 0 {
                time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the install marks the image as being replaced");
        assert_eq!(mark.revision(slot), before, "the restore has not run");

        release.send(()).expect("release the writer");
        let (state, result) = install.await.expect("install task");
        result.expect("install real SQLite snapshot");
        assert_eq!(mark.generation(), 2);
        assert_eq!(mark.revision(slot), before + 1);
        assert_eq!(mark.observation().failed_replacements, 0);
        shutdown_state(&state).await;
        drop(state);
        fs::remove_dir_all(root).await.expect("remove test root");
    }

    /// A restore that fails leaves the image odd: the view stays closed until
    /// restart rather than reopening on an image nobody vouched for.
    #[tokio::test]
    async fn a_failed_restore_leaves_the_generation_odd() {
        let root = std::env::temp_dir().join(format!("hiqlite-mark-failed-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).await.expect("create test root");
        let root = root.to_str().expect("UTF-8 temp path").to_owned();
        let mut state = new_test_state(&root, "mark.db")
            .await
            .expect("create SQLite state machine");
        let mark = state.applied_mark.handle();
        let corrupt = format!("{root}/not-a-database");
        fs::write(&corrupt, b"not an SQLite image")
            .await
            .expect("write corrupt snapshot");
        assert!(state.update_state_machine_(corrupt).await.is_err());
        assert_eq!(mark.generation() & 1, 1);
        assert_eq!(mark.observation().failed_replacements, 1);
        shutdown_state(&state).await;
        drop(state);
        fs::remove_dir_all(root).await.expect("remove test root");
    }

    #[tokio::test]
    async fn storage_deferral_does_not_block_incoming_receive_or_install() {
        use std::future::Future;
        use std::task::{Context, Poll, Waker};
        let root = std::env::temp_dir().join(format!("hiqlite-admission-live-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).await.expect("create test root");
        let mut state = new_test_state(root.to_str().expect("UTF-8 root"), "admission.db")
            .await
            .expect("create live state");
        let snapshot = state
            .get_snapshot_builder()
            .await
            .build_snapshot()
            .await
            .expect("build incoming snapshot fixture");
        let source = format!("{}/{}", state.path_snapshots, snapshot.meta.snapshot_id);
        let mut builder = state.get_snapshot_builder().await;
        // An actual missing database probe is Unknown and enters bounded
        // admission, without simulating filesystem success or waiting 600s.
        builder.database_path = root.join("missing-database.db");
        let mut deferred = Box::pin(builder.build_snapshot());
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(
            deferred.as_mut().poll(&mut context),
            Poll::Pending
        ));
        let receive =
            tokio::time::timeout(Duration::from_secs(2), state.begin_receiving_snapshot())
                .await
                .expect("storage deferral cannot block receive")
                .expect("begin receive during deferral");
        fs::copy(&source, format!("{}/temp", state.path_snapshots))
            .await
            .expect("stage incoming image");
        tokio::time::timeout(
            Duration::from_secs(2),
            state.install_snapshot(&snapshot.meta, receive),
        )
        .await
        .expect("storage deferral cannot block install")
        .expect("install during deferral");
        assert!(matches!(
            deferred.as_mut().poll(&mut context),
            Poll::Pending
        ));
        drop(deferred);
        drop(snapshot);
        shutdown_state(&state).await;
        drop(state);
        fs::remove_dir_all(root)
            .await
            .expect("remove owned test fixture");
    }

    #[tokio::test]
    async fn off_writer_copy_failure_preserves_published_generation_and_live_integrity() {
        let root = std::env::temp_dir().join(format!("hiqlite-copy-failure-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).await.unwrap();
        let mut state = new_test_state(root.to_str().unwrap(), "copy.db")
            .await
            .unwrap();
        let snapshot = state
            .get_snapshot_builder()
            .await
            .build_snapshot()
            .await
            .unwrap();
        let before_id = snapshot.meta.snapshot_id.clone();
        drop(snapshot);
        writer::inject_snapshot_copy_full(format!("{}/", state.path_snapshots));
        assert!(
            state
                .get_snapshot_builder()
                .await
                .build_snapshot()
                .await
                .is_err()
        );
        // Plurx patch 34: the failed build removed its image and journal.
        assert_eq!(
            build_temporaries(&state.path_snapshots).await,
            Vec::<String>::new(),
            "a failed build leaves nothing behind"
        );
        let current = state.get_current_snapshot().await.unwrap().unwrap();
        assert_eq!(current.meta.snapshot_id, before_id);
        drop(current);
        let database = format!("{}/{}", state.path_db, state.filename_db);
        let expected_id = before_id.clone();
        task::spawn_blocking(move || {
            let conn = rusqlite::Connection::open(database).unwrap();
            assert_eq!(
                conn.query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                    .unwrap(),
                "ok"
            );
            let bytes: Vec<u8> = conn
                .query_row("SELECT data FROM _metadata WHERE key='meta'", [], |row| {
                    row.get(0)
                })
                .unwrap();
            let meta: StateMachineData = deserialize(&bytes).unwrap();
            assert_eq!(meta.last_snapshot_id.as_deref(), Some(expected_id.as_str()));
        })
        .await
        .unwrap();
        // A build a crash abandoned mid-copy: its image and journal stay on
        // disk until the next start sweeps them.
        let path_snapshots = state.path_snapshots.clone();
        shutdown_state(&state).await;
        drop(state);
        let abandoned = format!("{path_snapshots}/{}.temp", Uuid::now_v7());
        fs::copy(format!("{path_snapshots}/{before_id}"), &abandoned)
            .await
            .unwrap();
        fs::write(format!("{abandoned}-journal"), b"journal")
            .await
            .unwrap();
        assert_eq!(build_temporaries(&path_snapshots).await.len(), 2);
        let mut restarted = new_test_state(root.to_str().unwrap(), "copy.db")
            .await
            .unwrap();
        assert_eq!(
            build_temporaries(&restarted.path_snapshots).await,
            Vec::<String>::new(),
            "startup removes what an abandoned build wrote"
        );
        let current = restarted.get_current_snapshot().await.unwrap().unwrap();
        assert_eq!(current.meta.snapshot_id, before_id);
        drop(current);
        shutdown_state(&restarted).await;
        drop(restarted);
        fs::remove_dir_all(root).await.unwrap();
    }

    /// Snapshot build temporaries (`<uuid>.temp`, `<uuid>.temp-journal`) in a
    /// snapshots directory.
    async fn build_temporaries(path_snapshots: &str) -> Vec<String> {
        let mut found = Vec::new();
        let mut list = fs::read_dir(path_snapshots).await.unwrap();
        while let Some(entry) = list.next_entry().await.unwrap() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.contains(".temp")
                && !name.starts_with("current")
                && !name.starts_with("pending")
            {
                found.push(name);
            }
        }
        found.sort();
        found
    }

    #[tokio::test]
    async fn blank_entry_advances_the_actual_snapshot_cut() {
        let root = std::env::temp_dir().join(format!("hiqlite-blank-cut-{}", Uuid::now_v7()));
        fs::create_dir_all(&root).await.unwrap();
        let mut state = new_test_state(root.to_str().unwrap(), "blank.db")
            .await
            .unwrap();
        let applied = LogId::new(CommittedLeaderId::new(3, 1), 42);
        state
            .apply([openraft::Entry {
                log_id: applied,
                payload: EntryPayload::Blank,
            }])
            .await
            .unwrap();
        let snapshot = state
            .get_snapshot_builder()
            .await
            .build_snapshot()
            .await
            .unwrap();
        assert_eq!(snapshot.meta.last_log_id, Some(applied));
        drop(snapshot);
        shutdown_state(&state).await;
        drop(state);
        fs::remove_dir_all(root).await.unwrap();
    }

    #[tokio::test]
    async fn snapshot_metrics_legacy_pointer_uses_applied_index_and_survives_auto_heal() {
        let root = std::env::temp_dir().join(format!(
            "hiqlite-snapshot-legacy-recovery-{}",
            Uuid::now_v7()
        ));
        let snapshots = root.join("state_machine/snapshots");
        fs::create_dir_all(&snapshots)
            .await
            .expect("create legacy snapshot directory");
        let installed_id = "018f0000-0000-7000-8000-000000000001";
        let newer_local_id = "019f0000-0000-7000-8000-000000000002";
        write_snapshot_fixture(
            snapshots.join(installed_id).display().to_string(),
            installed_id,
            200,
        )
        .await;
        write_snapshot_fixture(
            snapshots.join(newer_local_id).display().to_string(),
            newer_local_id,
            100,
        )
        .await;
        let installed_bytes_before = fs::read(snapshots.join(installed_id))
            .await
            .expect("read immutable installed snapshot before migration");

        let root = root.to_str().expect("UTF-8 legacy root").to_owned();
        let mut state = new_test_state(&root, "legacy.db")
            .await
            .expect("recover legacy snapshots");
        // No database file and a current snapshot: the start-up restore
        // went odd and back to even through `update_state_machine_`.
        assert_eq!(state.applied_mark.handle().generation(), 2);
        assert_eq!(state.applied_mark.handle().applied_index(), 200);
        let current = state
            .get_current_snapshot()
            .await
            .expect("read migrated snapshot")
            .expect("migrated snapshot exists");
        assert_eq!(current.meta.snapshot_id, installed_id);
        assert_eq!(current.meta.last_log_id.map(|id| id.index), Some(200));
        drop(current);
        assert_eq!(
            fs::read(format!("{}/{}", state.path_snapshots, installed_id))
                .await
                .expect("read immutable installed snapshot after migration"),
            installed_bytes_before
        );
        assert!(!snapshots.join(format!("{installed_id}-wal")).exists());
        assert!(!snapshots.join(format!("{installed_id}-shm")).exists());
        shutdown_state(&state).await;
        drop(state);

        fs::write(format!("{root}/state_machine/lock"), b"simulate crash")
            .await
            .expect("create legacy auto-heal lock");
        let mut restarted = new_test_state(&root, "legacy.db")
            .await
            .expect("auto-heal migrated snapshot");
        let current = restarted
            .get_current_snapshot()
            .await
            .expect("read auto-healed snapshot")
            .expect("auto-healed snapshot exists");
        assert_eq!(current.meta.snapshot_id, installed_id);
        assert_eq!(current.meta.last_log_id.map(|id| id.index), Some(200));
        drop(current);
        shutdown_state(&restarted).await;
        fs::remove_dir_all(&root)
            .await
            .expect("remove legacy recovery root");
    }

    #[tokio::test]
    async fn snapshot_metrics_legacy_pointer_prefers_live_database_metadata() {
        let root = std::env::temp_dir().join(format!(
            "hiqlite-snapshot-legacy-live-db-{}",
            Uuid::now_v7()
        ));
        let snapshots = root.join("state_machine/snapshots");
        let database = root.join("state_machine/db");
        fs::create_dir_all(&snapshots)
            .await
            .expect("create legacy snapshot directory");
        fs::create_dir_all(&database)
            .await
            .expect("create legacy database directory");
        let live_id = "018f0000-0000-7000-8000-000000000001";
        let higher_index_orphan_id = "019f0000-0000-7000-8000-000000000002";
        write_snapshot_fixture(snapshots.join(live_id).display().to_string(), live_id, 100).await;
        write_snapshot_fixture(
            snapshots.join(higher_index_orphan_id).display().to_string(),
            higher_index_orphan_id,
            200,
        )
        .await;
        fs::copy(snapshots.join(live_id), database.join("legacy.db"))
            .await
            .expect("create live legacy database");

        let root = root.to_str().expect("UTF-8 legacy root").to_owned();
        let mut state = new_test_state(&root, "legacy.db")
            .await
            .expect("migrate live database snapshot pointer");
        let current = state
            .get_current_snapshot()
            .await
            .expect("read live database snapshot")
            .expect("live database snapshot exists");
        assert_eq!(current.meta.snapshot_id, live_id);
        assert_eq!(
            load_current_snapshot(&state.path_snapshots)
                .await
                .expect("load migrated live pointer"),
            SnapshotPointer::Snapshot(live_id.to_owned())
        );
        drop(current);
        shutdown_state(&state).await;
        fs::remove_dir_all(&root)
            .await
            .expect("remove live legacy root");
    }

    #[tokio::test]
    async fn snapshot_metrics_legacy_failed_build_falls_back_before_publication() {
        let root = std::env::temp_dir().join(format!(
            "hiqlite-snapshot-legacy-failed-build-{}",
            Uuid::now_v7()
        ));
        let snapshots = root.join("state_machine/snapshots");
        let database = root.join("state_machine/db");
        fs::create_dir_all(&snapshots)
            .await
            .expect("create failed-build snapshot directory");
        fs::create_dir_all(&database)
            .await
            .expect("create failed-build database directory");
        let fallback_id = "018f0000-0000-7000-8000-000000000001";
        let missing_failed_id = "019f0000-0000-7000-8000-000000000002";
        write_snapshot_fixture(
            snapshots.join(fallback_id).display().to_string(),
            fallback_id,
            100,
        )
        .await;
        write_snapshot_fixture(
            database.join("legacy.db").display().to_string(),
            missing_failed_id,
            200,
        )
        .await;

        let root = root.to_str().expect("UTF-8 failed-build root").to_owned();
        let mut state = new_test_state(&root, "legacy.db")
            .await
            .expect("migrate failed legacy build");
        assert_eq!(
            load_current_snapshot(&state.path_snapshots)
                .await
                .expect("load failed-build fallback pointer"),
            SnapshotPointer::Snapshot(fallback_id.to_owned())
        );
        let current = state
            .get_current_snapshot()
            .await
            .expect("read failed-build fallback")
            .expect("failed-build fallback exists");
        assert_eq!(current.meta.snapshot_id, fallback_id);
        drop(current);
        shutdown_state(&state).await;
        fs::remove_dir_all(&root)
            .await
            .expect("remove failed-build root");
    }

    #[tokio::test]
    async fn snapshot_metrics_pending_generation_recovers_after_cancelled_promotion() {
        let root = std::env::temp_dir().join(format!(
            "hiqlite-snapshot-pending-recovery-{}",
            Uuid::now_v7()
        ));
        fs::create_dir_all(&root)
            .await
            .expect("create pending root");
        let root = root.to_str().expect("UTF-8 pending root").to_owned();
        let mut state = new_test_state(&root, "pending.db")
            .await
            .expect("create pending state machine");
        let candidate_id = "028f0000-0000-7000-8000-000000000001";
        let receive_path = format!("{}/temp", state.path_snapshots);
        write_snapshot_fixture(receive_path.clone(), candidate_id, 300).await;
        let receive = fs::File::open(&receive_path)
            .await
            .expect("open pending candidate");
        let candidate_meta = SnapshotMeta {
            last_log_id: Some(LogId::new(CommittedLeaderId::new(3, 1), 300)),
            last_membership: StoredMembership::default(),
            snapshot_id: candidate_id.to_owned(),
        };
        let mut receiving_state = state.clone();

        let renamed = CURRENT_PUBLICATION_RENAMED.notified();
        tokio::pin!(renamed);
        inject_current_publication_failure(&state.path_snapshots);
        let install = task::spawn(async move {
            let result = state
                .install_snapshot(&candidate_meta, Box::new(receive))
                .await;
            (state, result)
        });
        renamed.await;
        assert!(
            receiving_state.begin_receiving_snapshot().await.is_err(),
            "replacement receive must fail closed during pending recovery"
        );
        drop(receiving_state);
        install.abort();
        RELEASE_CURRENT_PUBLICATION.notify_one();
        assert!(
            install
                .await
                .expect_err("cancel install caller")
                .is_cancelled()
        );

        let lock_path = format!("{root}/state_machine/lock");
        time::timeout(Duration::from_secs(5), async {
            while fs::metadata(&lock_path).await.is_ok() {
                time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("detached publication exits and writer releases lock");

        let mut restarted = new_test_state(&root, "pending.db")
            .await
            .expect("recover durable pending generation");
        // Pending-snapshot recovery is the second caller of the same guard.
        assert_eq!(restarted.applied_mark.handle().generation(), 2);
        assert_eq!(
            restarted
                .applied_mark
                .handle()
                .observation()
                .failed_replacements,
            0
        );
        let current = restarted
            .get_current_snapshot()
            .await
            .expect("read recovered pending snapshot")
            .expect("recovered pending snapshot exists");
        assert_eq!(current.meta.snapshot_id, candidate_id);
        assert_eq!(current.meta.last_log_id.map(|id| id.index), Some(300));
        drop(current);
        assert_eq!(
            load_pending_snapshot(&restarted.path_snapshots)
                .await
                .expect("pending pointer cleared after recovery"),
            SnapshotPointer::Missing
        );
        let mut replacement = restarted
            .begin_receiving_snapshot()
            .await
            .expect("begin replacement receive after recovery");
        replacement
            .write_all(b"replacement snapshot bytes")
            .await
            .expect("write replacement receive bytes");
        replacement
            .sync_all()
            .await
            .expect("sync replacement receive bytes");
        drop(replacement);
        assert_eq!(
            fs::read(format!("{}/temp", restarted.path_snapshots))
                .await
                .expect("read replacement receive after recovery"),
            b"replacement snapshot bytes"
        );
        shutdown_state(&restarted).await;
        fs::remove_dir_all(&root)
            .await
            .expect("remove pending recovery root");
    }
}

/// Plurx patch 43: what this node does with a committed entry its own storage
/// refuses, against a genuine `SQLITE_FULL`.
#[cfg(test)]
mod held_entry_contracts {
    use super::snapshot_metrics_contracts::{new_test_state, shutdown_state};
    use super::*;
    use openraft::{CommittedLeaderId, RaftSnapshotBuilder};

    fn full_disk_entry(index: u64, payload: QueryWrite) -> Entry {
        openraft::Entry {
            log_id: LogId::new(CommittedLeaderId::new(3, 1), index),
            payload: EntryPayload::Normal(payload),
        }
    }

    fn full_disk_query(sql: &'static str) -> Query {
        Query {
            sql: sql.into(),
            params: vec![],
        }
    }

    /// Bound the live database to `pages`, so the writer meets a genuine
    /// `SQLITE_FULL`. Asks the writer itself: the limit is per connection.
    async fn limit_database_pages(write_tx: &flume::Sender<WriterRequest>, pages: u32) {
        set_writer_pragma(write_tx, format!("PRAGMA max_page_count={pages}")).await;
    }

    /// Runs beside the log: the applied index stays where it is.
    async fn set_writer_pragma(write_tx: &flume::Sender<WriterRequest>, pragma: String) {
        let (tx, rx) = oneshot::channel();
        write_tx
            .send_async(WriterRequest::MetadataRead(tx))
            .await
            .unwrap();
        let applied = rx.await.unwrap().last_applied_log_id;
        let (tx, rx) = oneshot::channel();
        write_tx
            .send_async(WriterRequest::Query(writer::Query::ExecuteReturning(
                writer::SqlExecuteReturning {
                    sql: pragma.into(),
                    params: vec![],
                    last_applied_log_id: applied,
                    tx,
                },
            )))
            .await
            .unwrap();
        rx.await.unwrap().unwrap();
    }

    async fn full_disk_state(root: &std::path::Path) -> StateMachineSqlite {
        fs::create_dir_all(root).await.unwrap();
        let mut state = new_test_state(root.to_str().unwrap(), "full.db")
            .await
            .unwrap();
        state
            .apply([full_disk_entry(
                1,
                QueryWrite::Execute(full_disk_query("CREATE TABLE leases (body BLOB NOT NULL)")),
            )])
            .await
            .unwrap();
        // SQLite never lowers the limit below the current size: no new page.
        limit_database_pages(&state.write_tx, 1).await;
        state
    }

    fn leases_tables(root: &std::path::Path) -> i64 {
        rusqlite::Connection::open(root.join("state_machine/db/full.db"))
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='leases'",
                [],
                |row| row.get(0),
            )
            .unwrap()
    }

    fn full_disk_rows(root: &std::path::Path) -> i64 {
        rusqlite::Connection::open(root.join("state_machine/db/full.db"))
            .unwrap()
            .query_row("SELECT COUNT(*) FROM leases", [], |row| row.get(0))
            .unwrap()
    }

    /// A full disk on one node is that node's problem, not the entry's. The
    /// entry committed and every other node applied it, so skipping it here
    /// leaves this replica different for good, with no lag to show for it.
    #[tokio::test]
    async fn a_full_disk_holds_the_entry_until_it_applies() {
        const INSERT: &str = "INSERT INTO leases VALUES (zeroblob(262144))";
        const RETURNING: &str = "INSERT INTO leases VALUES (zeroblob(262144)) RETURNING 1 AS one";
        let writes = [
            ("execute", QueryWrite::Execute(full_disk_query(INSERT))),
            (
                "returning",
                QueryWrite::ExecuteReturning(full_disk_query(RETURNING)),
            ),
            (
                "transaction",
                QueryWrite::Transaction(vec![full_disk_query("SELECT 1"), full_disk_query(INSERT)]),
            ),
            ("batch", QueryWrite::Batch(INSERT.into())),
            (
                "batch-unchanged-prefix",
                QueryWrite::Batch(
                    format!("CREATE TABLE IF NOT EXISTS leases (body BLOB); {INSERT}").into(),
                ),
            ),
        ];
        for (name, write) in writes {
            let root = std::env::temp_dir().join(format!("hiqlite-full-{name}-{}", Uuid::now_v7()));
            let mut state = full_disk_state(&root).await;
            let write_tx = state.write_tx.clone();
            let mark = state.applied_mark.handle();
            let applying =
                tokio::spawn(
                    async move { (state.apply([full_disk_entry(2, write)]).await, state) },
                );
            time::sleep(Duration::from_millis(300)).await;
            assert_eq!(
                mark.applied_index(),
                1,
                "{name}: the index moved past an entry this node did not apply"
            );
            assert!(!applying.is_finished(), "{name}: the entry was dropped");

            limit_database_pages(&write_tx, 1_000_000).await;
            let (replies, state) = time::timeout(Duration::from_secs(20), applying)
                .await
                .expect("the entry applies once there is space")
                .unwrap();
            assert_eq!(replies.unwrap().len(), 1);
            assert_eq!(mark.applied_index(), 2, "{name}");
            assert_eq!(full_disk_rows(&root), 1, "{name}: applied exactly once");
            shutdown_state(&state).await;
            drop(state);
            fs::remove_dir_all(root).await.unwrap();
        }
    }

    /// FTS5 counts the index rows it wrote and then rolled back, so the first
    /// statement of a batch can move the change counter and change nothing.
    #[tokio::test]
    async fn a_batch_whose_first_statement_fails_is_held() {
        const FILL: &str = "INSERT INTO words SELECT printf('%0200d w%d x%d', i, i * 7919, i * 104729) FROM \
            (WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i < 3000) \
            SELECT i FROM n)";
        let root = std::env::temp_dir().join(format!("hiqlite-held-fts-{}", Uuid::now_v7()));
        let mut state = full_disk_state(&root).await;
        let write_tx = state.write_tx.clone();
        limit_database_pages(&write_tx, 1_000_000).await;
        state
            .apply([full_disk_entry(
                2,
                QueryWrite::Batch("CREATE VIRTUAL TABLE words USING fts5(word)".into()),
            )])
            .await
            .unwrap();
        limit_database_pages(&write_tx, 40).await;
        let mark = state.applied_mark.handle();
        let applying = tokio::spawn(async move {
            (
                state
                    .apply([full_disk_entry(3, QueryWrite::Batch(FILL.into()))])
                    .await,
                state,
            )
        });
        time::sleep(Duration::from_millis(500)).await;
        assert!(!applying.is_finished(), "held, not stopped for a rebuild");
        assert_eq!(mark.applied_index(), 2);
        limit_database_pages(&write_tx, 1_000_000).await;
        let (replies, state) = time::timeout(Duration::from_secs(20), applying)
            .await
            .expect("the batch applies once there is space")
            .unwrap();
        replies.unwrap();
        assert_eq!(mark.applied_index(), 3);
        shutdown_state(&state).await;
        drop(state);
        assert!(!root.join("state_machine/lock").exists());
        fs::remove_dir_all(root).await.unwrap();
    }

    /// A failure every node shares belongs to the entry: it is answered once
    /// and the log moves on, or one bad statement would stop the cluster.
    #[tokio::test]
    async fn a_failure_every_node_shares_is_answered_and_passed() {
        let root = std::env::temp_dir().join(format!("hiqlite-shared-{}", Uuid::now_v7()));
        let mut state = full_disk_state(&root).await;
        for (index, sql) in [
            (2, "INSERT INTO leases VALUES (NULL)"),
            (3, "INSERT INTO absent VALUES (1)"),
        ] {
            let replies = time::timeout(
                Duration::from_secs(5),
                state.apply([full_disk_entry(
                    index,
                    QueryWrite::Execute(full_disk_query(sql)),
                )]),
            )
            .await
            .expect("answered at once")
            .unwrap();
            assert!(matches!(
                &replies[0],
                Response::Execute(ResponseExecute { result: Err(_) })
            ));
            assert_eq!(state.applied_mark.handle().applied_index(), index);
        }
        shutdown_state(&state).await;
        drop(state);
        fs::remove_dir_all(root).await.unwrap();
    }

    const HELD_INSERT: &str = "INSERT INTO leases VALUES (zeroblob(262144))";

    /// Stopping a node whose disk is still full must not wait for space, and
    /// must leave the entry for the next start, on both production teardowns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_node_holding_an_entry_still_stops() {
        for (retained, phase) in [
            (true, crate::start::StartupPhase::ClockObservation),
            (false, crate::start::StartupPhase::Normal),
        ] {
            let root = std::env::temp_dir().join(format!("hiqlite-held-stop-{}", Uuid::now_v7()));
            fs::create_dir_all(&root).await.unwrap();
            let client = held_node(&root, phase).await;
            client
                .execute("CREATE TABLE leases (body BLOB NOT NULL)", vec![])
                .await
                .unwrap();
            let raft_db = &client.inner.state.as_ref().unwrap().raft_db;
            limit_database_pages(&raft_db.sql_writer, 1).await;
            let applied = raft_db
                .raft
                .metrics()
                .borrow()
                .last_applied
                .map(|id| id.index);
            let writing = client.clone();
            let write = tokio::spawn(async move { writing.execute(HELD_INSERT, vec![]).await });
            time::timeout(Duration::from_secs(20), async {
                while raft_db.raft.metrics().borrow().last_log_index <= applied {
                    time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the entry reaches the log");
            time::sleep(Duration::from_millis(300)).await;
            assert!(!write.is_finished(), "the entry is held");

            time::timeout(Duration::from_secs(20), async {
                if retained {
                    client.shutdown_retained_startup().await
                } else {
                    client.shutdown().await
                }
            })
            .await
            .expect("a held entry does not hold the shutdown")
            .unwrap();
            write.abort();
            let _ = write.await;
            assert!(!root.join("db/state_machine/lock").exists(), "a clean stop");
            drop(client);

            let client = held_node(&root, crate::start::StartupPhase::ClockObservation).await;
            // Healthy means only that there is a leader. This also waits until
            // the entries before it are applied.
            let raft = &client.inner.state.as_ref().unwrap().raft_db.raft;
            time::timeout(Duration::from_secs(20), raft.ensure_linearizable())
                .await
                .expect("the waiting entries apply")
                .unwrap();
            let leases: i64 = client
                .query_raw_one("SELECT COUNT(*) AS leases FROM leases", vec![])
                .await
                .unwrap()
                .get("leases");
            assert_eq!(leases, 1, "the next start applies the entry, once");
            client.shutdown_retained_startup().await.unwrap();
            drop(client);
            fs::remove_dir_all(root).await.unwrap();
        }
    }

    async fn held_node(root: &std::path::Path, phase: crate::start::StartupPhase) -> crate::Client {
        let reserve = || {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            listener
        };
        let (raft, api) = (reserve(), reserve());
        let config = crate::NodeConfig {
            node_id: 1,
            nodes: vec![Node {
                id: 1,
                addr_raft: raft.local_addr().unwrap().to_string(),
                addr_api: api.local_addr().unwrap().to_string(),
            }],
            data_dir: root.join("db").to_string_lossy().into_owned().into(),
            listen_addr_api: "127.0.0.1".into(),
            listen_addr_raft: "127.0.0.1".into(),
            secret_raft: "held-entry-raft-secret".into(),
            secret_api: "held-entry-api-secret".into(),
            listeners: Some(crate::NodeListeners { raft, api }),
            ..Default::default()
        };
        let client =
            crate::start::start_node_inner::<crate::empty::Empty>(Box::new(config), None, phase)
                .await
                .unwrap();
        client.wait_until_healthy_db().await;
        client
    }

    /// `Raft::new` applies the committed tail inline, so a cancelled startup
    /// has to end that wait too, or its cleanup never finishes.
    #[tokio::test]
    async fn a_cancelled_startup_releases_the_entry_it_holds() {
        let root = std::env::temp_dir().join(format!("hiqlite-held-start-{}", Uuid::now_v7()));
        let mut state = full_disk_state(&root).await;
        let writer = state.write_tx.clone();
        let producers = state.storage_owner.drain();
        let wal = hiqlite_wal::LogStore::<TypeConfigSqlite>::start_staged(
            root.join("wal").to_string_lossy().into_owned(),
            hiqlite_wal::LogSync::Immediate,
            1024 * 1024,
        )
        .await
        .unwrap();
        let startup = tokio::spawn(crate::startup_cleanup::construct_db_raft(
            async move {
                let error = state
                    .apply([full_disk_entry(
                        2,
                        QueryWrite::Execute(full_disk_query(HELD_INSERT)),
                    )])
                    .await
                    .expect_err("the entry was not applied");
                Err(openraft::error::Fatal::StorageError(error))
            },
            producers,
            wal.shutdown_handle(),
            writer.clone(),
            None,
        ));
        time::sleep(Duration::from_millis(300)).await;
        startup.abort();
        assert!(startup.await.is_err_and(|error| error.is_cancelled()));
        time::timeout(Duration::from_secs(20), async {
            while !writer.is_disconnected() {
                time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the cleanup reaches the writer");
        assert!(!root.join("state_machine/lock").exists());
        drop(wal);
        fs::remove_dir_all(root).await.unwrap();
    }

    /// The disk can refuse the applied index itself. The rows are then ahead
    /// of the recorded index, so the image must not be trusted again.
    #[tokio::test]
    async fn a_stop_that_cannot_record_the_index_forces_a_rebuild() {
        let root = std::env::temp_dir().join(format!("hiqlite-held-index-{}", Uuid::now_v7()));
        let state = full_disk_state(&root).await;
        set_writer_pragma(&state.write_tx, "PRAGMA query_only=1".to_owned()).await;
        shutdown_state(&state).await;
        drop(state);
        assert!(root.join("state_machine/lock").exists());
        assert!(
            !root.join("state_machine/lock.rebuild").exists(),
            "the rows are whole: only the index beside them is not"
        );

        let state = new_test_state(root.to_str().unwrap(), "full.db")
            .await
            .unwrap();
        assert_eq!(leases_tables(&root), 0, "the image was rebuilt");
        shutdown_state(&state).await;
        drop(state);
        assert!(!root.join("state_machine/lock").exists());
        fs::remove_dir_all(root).await.unwrap();
    }

    /// A batch commits each statement, so one that fails part way cannot run
    /// again. The node stops, and its next start rebuilds the database.
    #[tokio::test]
    async fn a_half_applied_batch_stops_the_node_and_forces_a_rebuild() {
        let root = std::env::temp_dir().join(format!("hiqlite-half-batch-{}", Uuid::now_v7()));
        let mut state = full_disk_state(&root).await;
        let error = state
            .apply([full_disk_entry(
                2,
                QueryWrite::Batch(
                    "INSERT INTO leases VALUES (x'01'); \
                     INSERT INTO leases VALUES (zeroblob(262144));"
                        .into(),
                ),
            )])
            .await
            .expect_err("a half-applied batch is not skipped");
        assert!(
            root.join("state_machine/lock.rebuild").exists(),
            "marked before the failure is known, so a crash cannot lose it"
        );
        assert!(error.to_string().contains("full"), "{error}");
        assert_eq!(state.applied_mark.handle().applied_index(), 1);
        state
            .get_snapshot_builder()
            .await
            .build_snapshot()
            .await
            .expect_err("a half-applied image is never copied");
        shutdown_state(&state).await;
        drop(state);
        assert!(root.join("state_machine/lock").exists());

        let state = new_test_state(root.to_str().unwrap(), "full.db")
            .await
            .unwrap();
        assert_eq!(leases_tables(&root), 0, "the half-applied image is gone");
        assert!(root.join("state_machine/lock.rebuild").exists());
        shutdown_state(&state).await;
        drop(state);
        assert!(
            !root.join("state_machine/lock.rebuild").exists(),
            "a clean stop ends the rebuild"
        );

        std::fs::write(root.join("state_machine/lock.rebuild"), []).unwrap();
        let state = new_test_state(root.to_str().unwrap(), "full.db")
            .await
            .unwrap();
        assert!(
            !root.join("state_machine/lock.rebuild").exists(),
            "a mark without a lock is stale"
        );
        shutdown_state(&state).await;
        drop(state);
        fs::remove_dir_all(root).await.unwrap();
    }
}
