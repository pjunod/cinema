//! Exact progressive trigger upgrades run through the replicated migration transaction.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_import_preserves_stored_subtitle_and_its_range_state() {
    use plurx_core::store::{
        subtitle_translation::SourceRevision,
        subtitle_translation_read::{TranslationQuery, TranslationRead},
    };

    const OPERATION_ID: &str = "00000000-0000-4000-8000-000000000010";
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let target = open_contract_hiqlite_store(&cluster).await;
    target
        .validation_reset_contract_state()
        .await
        .expect("fresh subtitle import target");

    let dir = tempfile::tempdir().expect("source directory");
    let path = dir.path().join("plurx.db");
    let source = SqliteStore::open(&path).expect("SQLite source");
    let asset_id = format!("{:064x}", 32);
    {
        let mut connection = rusqlite::Connection::open(&path).expect("seed subtitle rows");
        let tx = connection.transaction().expect("fixture transaction");
        tx.execute(
            "UPDATE settings SET value=?1 WHERE key='instance.id'",
            [CONTRACT_INSTANCE_ID],
        )
        .expect("same instance through backend migration");
        tx.execute_batch(
            r#"
INSERT INTO libraries(id,name,kind,paths) VALUES(1,'movies','movies','["/media"]');
INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,1,'movie','Movie','Movie');
INSERT INTO files(id,item_id,path,size,mtime,probe_json)
VALUES(1,1,'/media/movie',100,20,'{}'),(2,1,'/media/alternate',200,21,'{}');
INSERT INTO subtitle_translation_operations
    (id,recipe_key,file_id,source_json,profile_json,audio_index,spoken_language,duration_ms,
     target_node_id,operation_epoch,view_revision,state,stopped,asset_id,created_at_ms,updated_at_ms)
VALUES('00000000-0000-4000-8000-000000000010',printf('%064x',16),1,
       '{"file_id":1,"source_size":100,"source_mtime":20}',
       '{"core_ms":30000}',0,'de',30000,'worker',1,5,'complete',0,printf('%064x',32),1000,2000);
INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
                            not_before_ms,created_at_ms,updated_at_ms)
VALUES('range','subtitle_translation_range',1,
       '{"recipe":{"operation_id":"00000000-0000-4000-8000-000000000010","operation_epoch":1,"core_index":0}}',
       'range-key',1,'queued',1000,1000,1000);
UPDATE background_jobs SET state='succeeded',updated_at_ms=2000 WHERE id='range';
INSERT INTO subtitle_translation_finish_demands(operation_id,requested_by) SELECT id,0 FROM subtitle_translation_operations;
INSERT INTO subtitle_translation_schedule_exclusions(file_id,source_size,source_mtime) VALUES(2,200,21);
INSERT INTO subtitle_translation_assets
    (id,operation_id,file_id,source_json,source_sha256,profile_json,profile_id,audio_index,
     spoken_language,duration_ms,core_count,manifest_revision,accepted_bytes,created_at_ms,last_read_at_ms)
SELECT asset_id,id,file_id,source_json,printf('%064d',1),profile_json,printf('%064d',2),audio_index,
       spoken_language,duration_ms,1,1,120,1000,2000 FROM subtitle_translation_operations;
INSERT INTO subtitle_translation_segments
    (asset_id,core_index,segment_id,publication_id,digest,body,start_ms,end_ms,accepted_revision,created_at_ms)
SELECT id,0,printf('%064d',3),'publication',printf('%064d',4),
       '{"cues":[{"start_ms":1000,"end_ms":2200,"text":"The same saved cue"}]}',0,30000,1,2000
FROM subtitle_translation_assets;
INSERT INTO subtitle_translation_stored_tracks(asset_id,file_id,source_size,source_mtime,caption_json)
SELECT id,1,100,20,json_object('source_size',100,'source_mtime',20,'provider_file_id',0,
       'language','en','title','AI subtitles','hearing_impaired',json('false'),'forced',json('false'),
       'vtt','','transcription',json_object('audio_index',0,'artifact_key',id,
       'model_sha256',printf('%064d',5),'pipeline_digest',profile_id,'adapter','fixture',
       'generated_at_ms',2000,'progressive_asset_id',id)) FROM subtitle_translation_assets;
"#,
        )
        .expect("completed asset and retained queue history");
        tx.commit().expect("finished source fixture");
    }
    let query = || TranslationRead {
        user_id: 0,
        now_ms: 3000,
        query: TranslationQuery::CompletedVtt {
            asset_id: asset_id.clone(),
            source: SourceRevision {
                file_id: 1,
                source_size: 100,
                source_mtime: 20,
            },
        },
    };
    let original = source
        .read_subtitle_translation(query())
        .await
        .expect("source stored WebVTT");
    assert!(original[0]
        .as_str()
        .expect("stored subtitle is WebVTT text")
        .contains("The same saved cue"));

    let prepared = prepare_sqlite_import(dir.path()).expect("source backup");
    let report = target
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
        .expect("replay queue and subtitle records with exact parity");
    for name in [
        "subtitle_translation_ranges",
        "subtitle_translation_stored_tracks",
        "subtitle_translation_schedule_exclusions",
    ] {
        assert_eq!(
            report
                .tables
                .iter()
                .find(|table| table.table == name)
                .expect("subtitle table in import report")
                .row_count,
            1,
            "{name}"
        );
    }
    let file = target
        .get_file(1)
        .await
        .expect("read imported file")
        .expect("imported file exists");
    let subtitle = file
        .downloaded_subtitle(0)
        .expect("imported subtitle track");
    assert_eq!(subtitle.stable_id(), asset_id);
    assert_eq!(
        target
            .read_subtitle_translation(query())
            .await
            .expect("imported VTT"),
        original
    );
    let range = target
        .read_subtitle_translation(TranslationRead {
            user_id: 0,
            now_ms: 3000,
            query: TranslationQuery::CoreState {
                operation_id: OPERATION_ID.into(),
                operation_epoch: 1,
                core_index: 0,
            },
        })
        .await
        .expect("imported range state");
    assert_eq!(range[0]["state"], "succeeded");
    assert_eq!(range[0]["range_revision"], 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_import_retires_unpromoted_provisional_assets_and_keeps_promoted_ones() {
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let target = open_contract_hiqlite_store(&cluster).await;
    target
        .validation_reset_contract_state()
        .await
        .expect("fresh provisional import target");

    let dir = tempfile::tempdir().expect("source directory");
    let path = dir.path().join("plurx.db");
    let _source = SqliteStore::open(&path).expect("SQLite source");
    {
        let mut connection = rusqlite::Connection::open(&path).expect("seed provisional rows");
        let tx = connection.transaction().expect("fixture transaction");
        tx.execute(
            "UPDATE settings SET value=?1 WHERE key='instance.id'",
            [CONTRACT_INSTANCE_ID],
        )
        .expect("same instance through backend migration");
        tx.execute_batch(
            r#"
INSERT INTO libraries(id,name,kind,paths) VALUES(1,'movies','movies','["/media"]');
INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,1,'movie','Movie','Movie');
INSERT INTO files(id,item_id,path,size,mtime,probe_json) VALUES(1,1,'/media/movie',100,20,'{}');
INSERT INTO subtitle_translation_operations
    (id,recipe_key,file_id,source_json,profile_json,audio_index,spoken_language,duration_ms,
     target_node_id,operation_epoch,view_revision,state,stopped,asset_id,created_at_ms,updated_at_ms)
VALUES('00000000-0000-4000-8000-000000000011',printf('%064x',17),1,
       '{"file_id":1,"source_size":100,"source_mtime":20}','{"core_ms":30000}',0,'de',30000,
       'worker',3,5,'partial',0,printf('%064x',41),1000,2000),
      ('00000000-0000-4000-8000-000000000012',printf('%064x',18),1,
       '{"file_id":1,"source_size":100,"source_mtime":20}','{"core_ms":30000}',1,'de',30000,
       'worker',1,5,'partial',0,printf('%064x',42),1000,2000);
INSERT INTO subtitle_translation_assets
    (id,operation_id,file_id,source_json,source_sha256,source_proof_kind,promoted_sha256,profile_json,
     profile_id,audio_index,spoken_language,duration_ms,core_count,manifest_revision,accepted_bytes,
     created_at_ms,last_read_at_ms)
SELECT asset_id,id,file_id,source_json,printf('%064d',audio_index+1),'local',
       CASE WHEN audio_index=1 THEN printf('%064d',9) END,profile_json,printf('%064d',2),audio_index,
       spoken_language,duration_ms,1,0,0,1000,2000 FROM subtitle_translation_operations;
"#,
        )
        .expect("provisional and promoted assets");
        tx.commit().expect("provisional source fixture");
    }
    let prepared = prepare_sqlite_import(dir.path()).expect("source backup");
    target
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
        .expect("import with exact parity");
    let client = Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("remote reader");
    let mut rows = client
        .query_consistent(
            "SELECT a.id,a.retired_at_ms IS NOT NULL AS retired,COALESCE(a.promoted_sha256,'') AS promoted,COALESCE(op.asset_id,'') AS bound,op.operation_epoch AS epoch,op.state AS state FROM subtitle_translation_assets a JOIN subtitle_translation_operations op ON op.id=a.operation_id ORDER BY a.id",
            hiqlite::params!(),
        )
        .await
        .expect("imported provisional rows");
    assert_eq!(rows.len(), 2);
    let mut unpromoted = rows.remove(0);
    assert_eq!(unpromoted.get::<i64>("retired"), 1);
    assert_eq!(unpromoted.get::<String>("bound"), "");
    assert_eq!(unpromoted.get::<i64>("epoch"), 4);
    assert_eq!(unpromoted.get::<String>("state"), "suspended");
    let mut promoted = rows.remove(0);
    assert_eq!(promoted.get::<i64>("retired"), 0);
    assert_eq!(promoted.get::<String>("promoted"), format!("{:064}", 9));
    assert_eq!(promoted.get::<String>("bound"), format!("{:064x}", 42));
    assert_eq!(promoted.get::<i64>("epoch"), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sqlite_import_discards_only_unproved_cores_and_requeues_their_ranges() {
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let target = open_contract_hiqlite_store(&cluster).await;
    target
        .validation_reset_contract_state()
        .await
        .expect("fresh unproved import target");

    let dir = tempfile::tempdir().expect("source directory");
    let path = dir.path().join("plurx.db");
    let _source = SqliteStore::open(&path).expect("SQLite source");
    let proved_bytes: i64;
    {
        let mut connection = rusqlite::Connection::open(&path).expect("seed unproved rows");
        let tx = connection.transaction().expect("fixture transaction");
        tx.execute(
            "UPDATE settings SET value=?1 WHERE key='instance.id'",
            [CONTRACT_INSTANCE_ID],
        )
        .expect("same instance through backend migration");
        // A finished full-digest asset: core 0 proved, core 1 published
        // under a boot's unconfirmed binding (bindings are never imported).
        tx.execute_batch(
            r#"
INSERT INTO libraries(id,name,kind,paths) VALUES(1,'movies','movies','["/media"]');
INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,1,'movie','Movie','Movie');
INSERT INTO files(id,item_id,path,size,mtime,probe_json) VALUES(1,1,'/media/movie',100,20,'{}');
INSERT INTO subtitle_translation_operations
    (id,recipe_key,file_id,source_json,profile_json,audio_index,spoken_language,duration_ms,
     target_node_id,operation_epoch,view_revision,state,stopped,asset_id,created_at_ms,updated_at_ms)
VALUES('00000000-0000-4000-8000-000000000013',printf('%064x',19),1,
       '{"file_id":1,"source_size":100,"source_mtime":20}','{"core_ms":30000}',0,'de',60000,
       'worker',1,5,'complete',0,printf('%064x',43),1000,2000);
INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,
                            not_before_ms,created_at_ms,updated_at_ms)
VALUES('range-0','subtitle_translation_range',1,
       '{"recipe":{"operation_id":"00000000-0000-4000-8000-000000000013","operation_epoch":1,"core_index":0}}',
       'range-0',1,'queued',1000,1000,1000),
      ('range-1','subtitle_translation_range',1,
       '{"recipe":{"operation_id":"00000000-0000-4000-8000-000000000013","operation_epoch":1,"core_index":1}}',
       'range-1',1,'queued',1000,1000,1000);
UPDATE background_jobs SET state='succeeded',updated_at_ms=2000 WHERE id IN ('range-0','range-1');
INSERT INTO subtitle_translation_assets
    (id,operation_id,file_id,source_json,source_sha256,profile_json,profile_id,audio_index,
     spoken_language,duration_ms,core_count,manifest_revision,accepted_bytes,created_at_ms,last_read_at_ms)
SELECT asset_id,id,file_id,source_json,printf('%064d',1),profile_json,printf('%064d',2),audio_index,
       spoken_language,duration_ms,2,2,0,1000,2000 FROM subtitle_translation_operations;
INSERT INTO subtitle_translation_segments
    (asset_id,core_index,segment_id,publication_id,digest,body,start_ms,end_ms,accepted_revision,created_at_ms,
     unproved_node,unproved_boot)
SELECT id,0,printf('%064d',3),'publication-0',printf('%064d',4),
       '{"cues":[{"start_ms":1000,"end_ms":2200,"text":"Proved"}]}',0,30000,1,2000,NULL,NULL
FROM subtitle_translation_assets
UNION ALL
SELECT id,1,printf('%064d',5),'publication-1',printf('%064d',6),
       '{"cues":[{"start_ms":31000,"end_ms":32200,"text":"Unproved cue"}]}',30000,60000,2,2000,'worker','boot'
FROM subtitle_translation_assets;
UPDATE subtitle_translation_assets SET accepted_bytes=(SELECT sum(length(CAST(body AS BLOB))) FROM subtitle_translation_segments);
"#,
        )
        .expect("asset with one unproved core");
        proved_bytes = tx
            .query_row(
                "SELECT length(CAST(body AS BLOB)) FROM subtitle_translation_segments WHERE core_index=0",
                [],
                |row| row.get(0),
            )
            .expect("proved size");
        tx.commit().expect("unproved source fixture");
    }
    let prepared = prepare_sqlite_import(dir.path()).expect("source backup");
    target
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
        .expect("import with exact parity");
    let client = Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("remote reader");
    let mut rows = client
        .query_consistent(
            "SELECT a.retired_at_ms IS NOT NULL AS retired,a.manifest_revision AS revision,a.accepted_bytes AS bytes,op.state AS state,op.operation_epoch AS epoch,COALESCE(op.asset_id,'') AS bound,(SELECT group_concat(core_index) FROM subtitle_translation_segments s WHERE s.asset_id=a.id) AS cores,(SELECT count(*) FROM subtitle_translation_segments s WHERE s.unproved_boot IS NOT NULL) AS unproved,(SELECT group_concat(core_index||':'||state) FROM (SELECT core_index,state FROM subtitle_translation_ranges ORDER BY core_index)) AS ranges FROM subtitle_translation_assets a JOIN subtitle_translation_operations op ON op.id=a.operation_id",
            hiqlite::params!(),
        )
        .await
        .expect("imported rows");
    assert_eq!(rows.len(), 1);
    let mut row = rows.remove(0);
    assert_eq!(row.get::<i64>("retired"), 0, "the asset stays");
    assert_eq!(row.get::<String>("bound"), format!("{:064x}", 43));
    assert_eq!(row.get::<i64>("epoch"), 1);
    assert_eq!(row.get::<String>("cores"), "0");
    assert_eq!(row.get::<i64>("unproved"), 0);
    assert_eq!(row.get::<i64>("bytes"), proved_bytes);
    assert_eq!(row.get::<i64>("revision"), 3);
    assert_eq!(row.get::<String>("state"), "partial");
    assert_eq!(row.get::<String>("ranges"), "0:succeeded,1:cancelled");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replicated_progressive_retarget_upgrade_preserves_owned_data_and_refuses_unknown_shapes() {
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let client = Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("remote fixture");
    let path = cluster._root.path().join("progressive-upgrade.db");
    let current = HiqliteAuthStore::bootstrap(client.clone(), CONTRACT_INSTANCE_ID, &path)
        .await
        .expect("current");
    current
        .validation_reset_contract_state()
        .await
        .expect("owned fixture reset");
    let legacy = include_str!("../../src/store/subtitle_translation.sql")
        .split("-- next statement")
        .find(|sql| {
            sql.trim_start()
                .starts_with("CREATE TRIGGER subtitle_translation_mutate ")
        })
        .expect("published trigger");
    // The v124 dispatch views refer to both the continuity table and its demand
    // column. The historical translation fixture predates that extension.
    assert_unactivated_contract_baseline(&client).await;
    let mut rewind = replicated_dispatch_drops(&client).await;
    rewind.extend(
        replicated_source_tail_drops(&client, |name| name.starts_with("dispatch_turn_")).await,
    );
    let mut statements: Vec<_> = rewind
        .into_iter()
        .map(|sql| (sql, hiqlite::params!()))
        .collect();
    statements.extend([
        ("DROP INDEX subtitle_translation_segments_unproved".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_segments DROP COLUMN unproved_boot".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_segments DROP COLUMN unproved_node".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_source_bindings DROP COLUMN unconfirmed".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_source_bindings DROP COLUMN source_proof_kind".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_assets DROP COLUMN promoted_sha256".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_assets DROP COLUMN source_proof_kind".to_owned(),hiqlite::params!()),
        ("DROP TABLE subtitle_translation_stored_tracks".to_owned(),hiqlite::params!()),
        ("DROP TABLE subtitle_translation_finish_demands".to_owned(),hiqlite::params!()),
        ("DROP TABLE subtitle_translation_schedule_exclusions".to_owned(),hiqlite::params!()),
        ("DROP TRIGGER subtitle_translation_mutate".to_owned(),hiqlite::params!()),
        ("DROP TRIGGER subtitle_translation_capture_continuity".to_owned(),hiqlite::params!()),
        ("DROP TRIGGER subtitle_translation_retire_continuity".to_owned(),hiqlite::params!()),
        ("DROP TRIGGER subtitle_translation_revoke_continuity".to_owned(),hiqlite::params!()),
        ("DROP TABLE subtitle_translation_range_continuities".to_owned(),hiqlite::params!()),
        ("ALTER TABLE subtitle_translation_demands DROP COLUMN continuity_id".to_owned(),hiqlite::params!()),
        (legacy.to_owned(),hiqlite::params!()),
        ("INSERT INTO subtitle_translation_capabilities VALUES('fixture-node','fixture-model',printf('%064d',0),'{\"preserve\":true}')".to_owned(),hiqlite::params!()),
    ]);
    client
        .txn(statements)
        .await
        .expect("published shape fixture")
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .expect("atomic legacy fixture");
    let marker = replicated_schema_marker(&client).await;
    HiqliteAuthStore::bootstrap(client.clone(), CONTRACT_INSTANCE_ID, &path)
        .await
        .expect("recognized upgrade");
    assert_eq!(replicated_schema_marker(&client).await, marker);
    let mut receipt=client.query_consistent("SELECT receipt_json FROM subtitle_translation_capabilities WHERE node_id='fixture-node'",hiqlite::params!()).await.expect("retained data");
    assert_eq!(
        receipt[0].get::<String>("receipt_json"),
        "{\"preserve\":true}"
    );
    let mut trigger = client
        .query_consistent(
            "SELECT sql FROM sqlite_master WHERE name='subtitle_translation_mutate'",
            hiqlite::params!(),
        )
        .await
        .expect("current trigger");
    assert!(trigger[0]
        .get::<String>("sql")
        .contains("producer_retargeted"));
    client.txn([
        ("DROP TRIGGER subtitle_translation_mutate".to_owned(),hiqlite::params!()),
        ("CREATE TRIGGER subtitle_translation_mutate AFTER INSERT ON subtitle_translation_commands BEGIN SELECT 1; END".to_owned(),hiqlite::params!()),
    ]).await.expect("unknown fixture").into_iter().collect::<Result<Vec<_>,_>>().expect("atomic unknown shape");
    assert!(
        HiqliteAuthStore::bootstrap(client.clone(), CONTRACT_INSTANCE_ID, &path)
            .await
            .is_err()
    );
    let mut untouched = client
        .query_consistent(
            "SELECT sql FROM sqlite_master WHERE name='subtitle_translation_mutate'",
            hiqlite::params!(),
        )
        .await
        .expect("refusal preserves shape");
    assert!(untouched[0].get::<String>("sql").contains("SELECT 1"));
}
