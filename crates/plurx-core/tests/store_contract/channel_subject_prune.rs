use super::*;
use plurx_core::channel_subjects::{JobWrite, CACHE_TTL_MS};

const CUTOFF: i64 = 10_000;
const NOW: i64 = CACHE_TTL_MS + CUTOFF;

struct Fixture {
    seed: String,
    protected: [(i64, i64); 4],
    decision_overflow: [(i64, i64); 2],
}

impl Fixture {
    async fn new(store: &dyn Store) -> Self {
        let mut owners = Vec::new();
        for name in ["eligible", "queued", "running", "waiting", "boundary"] {
            owners.push(
                store
                    .create_user(name, "hash", false)
                    .await
                    .expect("fixture owner")
                    .id,
            );
        }
        let [eligible, queued, running, waiting, boundary] =
            owners.try_into().expect("five fixture owners");
        let old = CUTOFF - 2;
        let newer = CUTOFF - 1;
        let job_old = NOW - 2;
        let job_oldest = NOW - 3;
        let future = NOW + 1;
        // Insert the equal-expiry tail in reverse so rowid order cannot
        // select the expected boundary rows by accident.
        let seed = format!(
            "WITH RECURSIVE sequence(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM sequence WHERE n<201)
             INSERT INTO library_channel_subject_jobs
                 (id,owner_user_id,identity,state,payload,available_ms,updated_ms,expires_ms,claim_expires_ms)
             SELECT printf('expired-%03d',n),{eligible},printf('expired-%03d',n),'complete','{{}}',0,0,
                    CASE WHEN n<199 THEN {job_old} ELSE {NOW} END,{NOW} FROM sequence ORDER BY n DESC;
             INSERT INTO library_channel_subject_jobs
                 (id,owner_user_id,identity,state,payload,available_ms,updated_ms,expires_ms,claim_expires_ms)
             VALUES ('expired-000',{queued},'expired-000','complete','{{}}',0,0,{job_oldest},0),
                    ('active-queued',{queued},'queued','queued','{{}}',0,0,{future},0),
                    ('active-queued-duplicate',{queued},'queued-dupe','queued','{{}}',0,0,{future},0),
                    ('active-running',{running},'running','running','{{}}',0,0,{future},{future}),
                    ('active-waiting',{waiting},'waiting','waiting_for_provider','{{}}',0,0,{future},0),
                    ('expired-in-flight',{boundary},'expired-in-flight','running','{{}}',0,0,{NOW},{future}),
                    ('terminal-future',{eligible},'terminal','complete','{{}}',0,0,{future},0);
             WITH RECURSIVE sequence(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM sequence WHERE n<201)
             INSERT INTO library_channel_subject_decisions
                 (owner_user_id,subject_digest,item_id,metadata_digest,classifier_profile,payload,last_used_ms)
             SELECT {eligible},'subject',n,'metadata','profile','{{}}',
                    CASE WHEN n<200 THEN {old} ELSE {newer} END FROM sequence ORDER BY n DESC;
             INSERT INTO library_channel_subject_decisions
                 (owner_user_id,subject_digest,item_id,metadata_digest,classifier_profile,payload,last_used_ms)
             VALUES ({queued},'subject',600,'metadata','profile','{{}}',{old}),
                    ({running},'subject',600,'metadata','profile','{{}}',{old}),
                    ({waiting},'subject',600,'metadata','profile','{{}}',{old}),
                    ({boundary},'subject',501,'metadata','profile','{{}}',{newer}),
                    ({boundary},'subject',502,'metadata','profile','{{}}',{CUTOFF});"
        );
        Self {
            seed,
            protected: [
                (queued, 600),
                (running, 600),
                (waiting, 600),
                (boundary, 502),
            ],
            decision_overflow: [(eligible, 201), (boundary, 501)],
        }
    }
}

struct Snapshot {
    jobs: Vec<String>,
    decisions: Vec<(i64, i64)>,
}

fn snapshot(path: &std::path::Path, mark: &str) -> Option<Snapshot> {
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("open applied SQLite snapshot");
    connection
        .busy_timeout(Duration::from_secs(5))
        .expect("read timeout");
    let transaction = connection.unchecked_transaction().expect("read snapshot");
    let applied: bool = transaction
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM settings WHERE key='test.subject-prune' AND value=?1)",
            [mark],
            |row| row.get(0),
        )
        .expect("applied marker");
    if !applied {
        return None;
    }
    let jobs = transaction
        .prepare("SELECT id FROM library_channel_subject_jobs ORDER BY id")
        .expect("prepare retained job read")
        .query_map([], |row| row.get(0))
        .expect("read retained jobs")
        .collect::<Result<_, _>>()
        .expect("decode retained job IDs");
    let decisions = transaction
        .prepare("SELECT owner_user_id,item_id FROM library_channel_subject_decisions ORDER BY 1,2")
        .expect("prepare retained decision read")
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("read retained decisions")
        .collect::<Result<_, _>>()
        .expect("decode retained decision keys");
    Some(Snapshot { jobs, decisions })
}

async fn assert_prune_batches(store: &dyn Store, paths: &[PathBuf], fixture: &Fixture) {
    for batch in 0..3 {
        assert_eq!(
            store
                .subject_write(JobWrite::Prune { now: NOW })
                .await
                .expect("prune channel-subject retention batch"),
            batch < 2
        );
        let mark = batch.to_string();
        store
            .put_setting("test.subject-prune", &mark)
            .await
            .expect("write replicated marker after prune");
        let mut jobs = vec![
            "active-queued",
            "active-queued-duplicate",
            "active-running",
            "active-waiting",
            "expired-in-flight",
            "terminal-future",
        ];
        let mut decisions = fixture.protected.to_vec();
        if batch == 0 {
            jobs.extend(["expired-200", "expired-201"]);
            decisions.extend(fixture.decision_overflow);
        }
        jobs.sort_unstable();
        let jobs: Vec<_> = jobs.into_iter().map(str::to_owned).collect();
        decisions.sort_unstable();
        for path in paths {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
            loop {
                if let Some(actual) = snapshot(path, &mark) {
                    assert_eq!(actual.jobs, jobs, "jobs on {path:?}, batch {batch}");
                    assert_eq!(
                        actual.decisions, decisions,
                        "decisions on {path:?}, batch {batch}"
                    );
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "{path:?} did not apply batch {batch}"
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

#[tokio::test]
async fn channel_subject_prune_replays_bounded_stable_batches_and_retains_active_owners() {
    let directory = tempfile::tempdir().expect("SQLite fixture");
    let path = directory.path().join("subject-prune.db");
    let store = SqliteStore::open(&path).expect("full SQLite schema");
    let fixture = Fixture::new(&store).await;
    rusqlite::Connection::open(&path)
        .expect("seed connection")
        .execute_batch(&fixture.seed)
        .expect("seed standalone retention");
    assert_prune_batches(&store, &[path], &fixture).await;

    #[cfg(feature = "hiqlite-contract-tests")]
    {
        let _case = HIQLITE_CASE.lock().await;
        let cluster = ContractCluster::start().await;
        let store = open_contract_hiqlite_store(&cluster).await;
        let client = Client::remote(
            cluster.addresses.clone(),
            true,
            true,
            CONTRACT_API_SECRET.to_owned(),
            false,
            None,
        )
        .await
        .expect("replicated seed client");
        let fixture = Fixture::new(&store).await;
        for result in client
            .batch(fixture.seed.clone())
            .await
            .expect("seed replicated retention")
        {
            result.expect("replicated fixture statement");
        }
        let paths: Vec<_> = (1..=3)
            .map(|id| {
                cluster
                    ._root
                    .path()
                    .join(format!("node-{id}/state_machine/db/contract.db"))
            })
            .collect();
        assert_prune_batches(&store, &paths, &fixture).await;
    }
}
