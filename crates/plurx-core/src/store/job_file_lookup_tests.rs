//! Every per-title statement finds a title's jobs through
//! `background_jobs_file_source`, not by reading all jobs of the kind.

use super::super::{
    background_jobs::{BackgroundJobStore, QueueSql, ENQUEUE_SQL},
    dv_refit_jobs::{self, RefitWalk},
    sqlite::SqliteStore,
};
use crate::error::StoreError;
use std::sync::Mutex;

/// What `ANALYZE` recorded for the job indexes on a production database.
const STATISTICS: &str = "ANALYZE;
    DELETE FROM sqlite_stat1;
    INSERT INTO sqlite_stat1(tbl, idx, stat) VALUES
        ('background_jobs', 'background_jobs_file_source', '8970 1001 1001 1001 1001 1'),
        ('background_jobs', 'background_verification_locator', '8970 1001 401 19 1'),
        ('background_jobs', 'background_jobs_owner', '8970 2001 2001 501'),
        ('background_jobs', 'background_jobs_due', '8970 501 1 1 1 1'),
        ('background_jobs', 'background_jobs_active_key', '12 1'),
        ('background_jobs', 'sqlite_autoindex_background_jobs_1', '8970 1');
    ANALYZE sqlite_schema;";

/// Runs each statement on a real store and keeps its text and plan.
struct Planned {
    store: SqliteStore,
    planner: Mutex<rusqlite::Connection>,
    _dir: tempfile::TempDir,
    seen: Mutex<Vec<(String, Vec<String>)>>,
}

impl Planned {
    fn new(statistics: bool) -> Self {
        let dir = tempfile::tempdir().expect("directory");
        let path = dir.path().join("store.db");
        let store = SqliteStore::open(&path).expect("store");
        let planner = rusqlite::Connection::open(&path).expect("planner");
        if statistics {
            planner.execute_batch(STATISTICS).expect("statistics");
        }
        Self {
            store,
            planner: Mutex::new(planner),
            _dir: dir,
            seen: Mutex::default(),
        }
    }

    fn plan(&self, sql: &str) -> Vec<String> {
        let conn = self.planner.lock().expect("planner");
        let mut statement = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("plan");
        let details = statement
            .query_map(["{}"], |row| row.get(3))
            .expect("plan rows");
        details.collect::<Result<_, _>>().expect("plan details")
    }

    /// The plans, since the last call, of the statements that look a job up
    /// by its payload's file.
    fn take(&self) -> Vec<Vec<String>> {
        let seen = std::mem::take(&mut *self.seen.lock().expect("seen"));
        seen.into_iter()
            .filter(|(sql, _)| sql.contains("'$.file_id')=+") || sql.contains("'$.file_id') = +"))
            .map(|(_, plan)| plan)
            .collect()
    }
}

#[async_trait::async_trait]
impl QueueSql for Planned {
    async fn queue_transaction(&self, statements: Vec<(String, String)>) -> Result<(), StoreError> {
        self.store.queue_transaction(statements).await
    }

    async fn queue_sql(
        &self,
        sql: String,
        body: String,
        mutation: bool,
        authoritative: bool,
    ) -> Result<Vec<String>, StoreError> {
        let plan = self.plan(&sql);
        self.seen.lock().expect("seen").push((sql.clone(), plan));
        self.store
            .queue_sql(sql, body, mutation, authoritative)
            .await
    }
}

const BY_FILE: &str = "background_jobs_file_source (kind=? AND <expr>=?";

fn seeks(plan: &[String]) -> bool {
    plan.iter().any(|line| line.contains(BY_FILE))
}

/// The statement finds jobs by file, and reaches no job any other way than by
/// file or by id: not through all jobs of a kind or a state.
fn assert_seeks(name: &str, plan: &[String]) {
    assert!(seeks(plan), "{name} does not find jobs by file: {plan:#?}");
    let walk = plan.iter().find(|line| {
        let table = line.split(' ').nth(1).unwrap_or_default();
        line.starts_with("SCAN") && ["j", "job", "background_jobs"].contains(&table)
            || line.contains("INDEX background_jobs_") && !line.contains(BY_FILE)
    });
    assert_eq!(walk, None, "{name} walks jobs: {plan:#?}");
}

#[tokio::test]
async fn title_and_refit_statements_find_a_files_jobs_by_index() {
    for statistics in [false, true] {
        check(Planned::new(statistics)).await;
    }
}

async fn check(store: Planned) {
    let scanner = "a".repeat(64);
    let identity = "b".repeat(64);
    let fit = crate::transcode::dv_refit::FIT_VERSION;
    let quick = crate::transcode::dv_refit_quick::QUICK_FIT_VERSION;

    super::demands(&store, &scanner, Some(1), None, 0, i64::MAX, 1_000, None)
        .await
        .expect("title demand");
    let page = store.take();
    assert_eq!(page.len(), 1);
    assert_seeks("title demand", &page[0]);

    super::carry_forward(&store, &scanner, 2, std::slice::from_ref(&identity))
        .await
        .expect("carry forward");
    super::stale_fel_titles(&store, &identity, &scanner, "node", 1_000, 8)
        .await
        .expect("stale FEL titles");
    super::reopen_stale_m7(&store, &identity, fit, 8, 1_000)
        .await
        .expect("stale M7 titles");
    let admission = super::BindAdmission::Worker { now_ms: 1_000 };
    super::bind(&store, 1, &scanner, 1, admission)
        .await
        .expect("bind");
    let sweeps = store.take();
    assert_eq!(sweeps.len(), 4);
    for (name, plan) in ["carry forward", "stale FEL", "stale M7", "bind"]
        .iter()
        .zip(&sweeps)
    {
        assert_seeks(name, plan);
    }

    for version in [fit, quick] {
        for walk in [
            RefitWalk::Files { after_file_id: 0 },
            RefitWalk::Recent { after: None },
        ] {
            dv_refit_jobs::demands(&store, &identity, version, true, walk, 8)
                .await
                .expect("refit demand");
            let page = store.take();
            assert_eq!(page.len(), 1);
            assert_seeks("refit demand", &page[0]);
        }
    }

    // Enqueue also counts unfinished jobs by kind, for its per-kind limits.
    let enqueue = store.plan(ENQUEUE_SQL);
    assert!(seeks(&enqueue), "{enqueue:#?}");
    let missing = store.media_preparation_history(1).await;
    let history = store.take();
    assert_eq!(history.len(), 1, "{missing:?}");
    // It names the whole source, so the index gives its order too.
    let whole = format!("{BY_FILE} AND <expr>=? AND <expr>=?)");
    assert!(
        history[0].iter().any(|line| line.contains(&whole)),
        "{:#?}",
        history[0]
    );
}
