//! Synthetic SQL audit-history fixtures, never physical-close proof or API.
use super::*;

fn evaluate(conn: &rusqlite::Connection, predicate: &str) -> bool {
    conn.query_row(&format!("SELECT ({predicate})"), [], |row| row.get(0))
        .expect("exact schema predicate")
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn validation_reset_clears_closed_history_but_refuses_partial_adaptive_schema() {
    let (store, claim) = fixture().await;
    store
        .claim_adaptive_attempt(&claim)
        .await
        .expect("create fixture history");
    store
        .with_conn(|conn| {
            let layout = schema::Layout::Legacy;
            conn.pragma_update(None, "foreign_keys", "ON")?;
            let seed = conn.unchecked_transaction()?;
            // Seed audit rows without launching a worker or owning a real source.
            for (name, _) in schema::trigger_objects(layout) {
                seed.execute(&format!("DROP TRIGGER {name}"), [])?;
            }
            seed.execute("UPDATE media_resource_attempts SET phase='closed'", [])?;
            seed.execute(
                "INSERT INTO media_resource_close_operations
                 SELECT ?1, owner_key, request_id, request_incarnation_id,
                        attempt_id, 'close', payload_digest, request_sequence, attempt_sequence
                 FROM media_resource_operations",
                [Uuid::new_v4().to_string()],
            )?;
            for (_, sql) in schema::trigger_objects(layout) {
                seed.execute(&sql, [])?;
            }
            seed.commit()?;
            assert!(schema::sqlite_ready(conn, layout)?);

            let reset = conn.unchecked_transaction()?;
            for sql in validation::reset_statements(layout) {
                reset.execute(&sql, [])?;
            }
            reset.commit()?;
            assert!(schema::sqlite_ready(conn, layout)?);
            assert!(evaluate(
                conn,
                "NOT EXISTS(SELECT 1 FROM media_resource_close_operations)
                 AND NOT EXISTS(SELECT 1 FROM media_resource_operations)
                 AND NOT EXISTS(SELECT 1 FROM media_resource_attempts)
                 AND NOT EXISTS(SELECT 1 FROM media_resource_requests)"
            ));

            conn.execute("CREATE TABLE media_resource_unexpected (value INTEGER)", [])?;
            conn.execute(
                "INSERT INTO settings (key,value,updated_at) VALUES ('fixture.reset-marker','1',1)",
                [],
            )?;
            let partial = conn.unchecked_transaction()?;
            let mut statements = validation::reset_statements(layout);
            statements.push("DELETE FROM settings WHERE key='fixture.reset-marker'".into());
            assert!(statements
                .iter()
                .try_for_each(|sql| partial.execute(sql, []).map(|_| ()))
                .is_err());
            partial.rollback()?;
            assert!(evaluate(
                conn,
                "EXISTS(SELECT 1 FROM settings WHERE key='fixture.reset-marker')"
            ));
            Ok(())
        })
        .await
        .expect("validation reset transaction");
}

#[tokio::test]
async fn synthetic_closed_audit_keeps_three_worker_sequence_and_epoch_bound() {
    let (store, first) = fixture().await;
    let claimed = match store.claim_adaptive_attempt(&first).await.expect("first") {
        AttemptMutation::Applied(s) => s,
        other => panic!("{other:?}"),
    };
    let next = |status: &RequestStatus| {
        let mut claim = first.clone();
        claim.context.operation_id = Uuid::new_v4();
        claim.context.expected_request_sequence = status.sequence;
        claim.key.attempt_id = Uuid::new_v4();
        claim.key.route_incarnation_id = Uuid::new_v4();
        claim.key.session_id = Uuid::new_v4();
        claim.key.ordinal = status.next_ordinal;
        claim.key.owner_epoch = i64::from(status.next_ordinal);
        claim.key.worker_node_id = Uuid::new_v4().to_string();
        claim.domains = vec![claim.key.worker_node_id.clone()];
        claim
    };
    let second = next(&claimed);
    let two = match store.claim_adaptive_attempt(&second).await.expect("second") {
        AttemptMutation::Applied(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(
        store
            .claim_adaptive_attempt(&next(&two))
            .await
            .expect("third unresolved"),
        AttemptMutation::Refused(AttemptRefusal::Bound)
    );
    store
        .with_conn(|conn| {
            // Isolated no-resource fixture seeding, not a production close API.
            let tx = conn.unchecked_transaction()?;
            tx.execute("DROP TRIGGER media_resource_attempt_update", [])?;
            tx.execute("UPDATE media_resource_attempts SET phase='closed'", [])?;
            let (_, sql) = schema::trigger_objects(schema::Layout::Legacy)
                .into_iter()
                .find(|(name, _)| name == "media_resource_attempt_update")
                .expect("exact trigger");
            tx.execute(&sql, [])?;
            tx.commit()?;
            Ok(())
        })
        .await
        .expect("synthetic terminal audits");
    let status = store
        .adaptive_request_status(&first.binding.key, &first.binding.principal)
        .await
        .expect("authority")
        .expect("frozen sequence");
    let third = next(&status);
    let three = match store
        .claim_adaptive_attempt(&third)
        .await
        .expect("third total")
    {
        AttemptMutation::Applied(s) => s,
        other => panic!("{other:?}"),
    };
    assert_eq!(three.attempts.len(), 3);
    assert_eq!(three.attempts[2].key.owner_epoch, 3);
    assert_eq!(three.next_ordinal, 4);
    assert!(
        store.claim_adaptive_attempt(&next(&three)).await.is_err(),
        "no hidden fourth ordinal or wrap"
    );
}

#[tokio::test]
async fn expired_unknown_attempt_refuses_source_rebuild_and_preserves_history() {
    let (store, claim) = fixture().await;
    store
        .claim_adaptive_attempt(&claim)
        .await
        .expect("committed obligation");
    store
        .with_conn(|conn| {
            assert!(
                !evaluate(conn, &schema::migration_drained_guard()),
                "expired starting route never proves physical closure"
            );
            let transaction = conn.unchecked_transaction()?;
            assert!(transaction
                .execute(&schema::assertion(&schema::migration_drained_guard()), [])
                .is_err());
            transaction.rollback()?;
            assert_eq!(
                conn.query_row("SELECT count(*) FROM media_resource_attempts", [], |r| r
                    .get::<_, i64>(0))?,
                1
            );
            assert_eq!(
                conn.query_row("SELECT count(*) FROM media_resource_operations", [], |r| {
                    r.get::<_, i64>(0)
                })?,
                1
            );
            Ok(())
        })
        .await
        .expect("migration refusal");
}

#[tokio::test]
#[cfg(feature = "hiqlite-store")]
async fn drained_source_rebind_preserves_synthetic_terminal_audit_bytes_and_operations() {
    let (store, claim) = fixture().await;
    store
        .claim_adaptive_attempt(&claim)
        .await
        .expect("actual coordination");
    store.with_conn(|conn| {
        // No worker or resource ever exists in this fixture. Directly seed a
        // terminal audit fact after detaching guards in THIS disposable DB;
        // this is not a physical receipt and introduces no production writer.
        let tx=conn.unchecked_transaction()?;
        for (name,_) in schema::trigger_objects(schema::Layout::Legacy) { tx.execute(&format!("DROP TRIGGER {name}"),[])?; }
        tx.execute("UPDATE media_resource_attempts SET phase='closed'",[])?;
        tx.execute("UPDATE media_session_requests SET state='failed'",[])?;
        tx.execute("UPDATE media_sessions SET state='ended',terminal_reason='replaced',lease_expires_at_ms=1",[])?;
        tx.execute("UPDATE job_leases SET expires_at_ms=1",[])?;
        for (_,sql) in schema::trigger_objects(schema::Layout::Legacy) {tx.execute(&sql,[])?;}
        tx.commit()?;
        assert!(evaluate(conn,&schema::migration_drained_guard()));
        let before:(String,String,String)=conn.query_row("SELECT binding_json,key_json,payload_digest FROM media_resource_requests r JOIN media_resource_attempts a USING(owner_key,request_id,request_incarnation_id) JOIN media_resource_operations o ON o.attempt_id=a.attempt_id",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        let tx=conn.unchecked_transaction()?;
        tx.execute(&schema::assertion(&schema::migration_drained_guard()),[])?;
        for sql in crate::store::sharing_source_layout::provisioned_adaptive_layout_statements() {tx.execute(&sql,[])?;}
        tx.commit()?;
        assert!(schema::sqlite_ready(conn,schema::Layout::Principal)?);
        let after:(String,String,String)=conn.query_row("SELECT binding_json,key_json,payload_digest FROM media_resource_requests r JOIN media_resource_attempts a USING(owner_key,request_id,request_incarnation_id) JOIN media_resource_operations o ON o.attempt_id=a.attempt_id",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        assert_eq!(before,after,"immutable request/attempt/op history survives actual rebuild");
        conn.execute("CREATE TRIGGER unrecognized_principal_writer AFTER UPDATE ON media_sessions BEGIN SELECT 1; END",[])?;
        assert!(!schema::sqlite_ready(conn,schema::Layout::Principal)?);
        Ok(())
    }).await.expect("real source rebuild transaction");
}

#[tokio::test]
#[cfg(feature = "hiqlite-store")]
async fn deleting_an_account_keeps_closed_adaptive_history_and_every_fence() {
    fn catalog(conn: &rusqlite::Connection) -> Vec<(String, String)> {
        let mut query = conn.prepare(schema::CATALOG_SQL).expect("catalog");
        let rows = query
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .expect("catalog")
            .collect::<Result<Vec<_>, _>>()
            .expect("catalog");
        rows
    }
    const REFUSED_WRITE: &str =
        "UPDATE media_session_requests SET state='failed',claim_expires_at_ms=0,response_json=NULL";
    let (store, claim) = fixture().await;
    store.claim_adaptive_attempt(&claim).await.expect("claim");
    let user = claim
        .binding
        .principal
        .local_user_id()
        .expect("local owner");
    assert!(
        !store.delete_user(user).await.expect("refuse, not fail"),
        "an open attempt keeps its account in the legacy session layout too"
    );
    assert!(store
        .user_has_open_adaptive_playback(user)
        .await
        .expect("the refusal's reason"));
    let before = store
        .with_conn(|conn| {
            // A terminal audit row needs no worker in this disposable database.
            let tx = conn.unchecked_transaction()?;
            for (name, _) in schema::trigger_objects(schema::Layout::Legacy) {
                tx.execute(&format!("DROP TRIGGER {name}"), [])?;
            }
            tx.execute("UPDATE media_resource_attempts SET phase='closed'", [])?;
            tx.execute("UPDATE media_sessions SET state='ended',terminal_reason='replaced',lease_expires_at_ms=1", [])?;
            for (_, sql) in schema::trigger_objects(schema::Layout::Legacy) {
                tx.execute(&sql, [])?;
            }
            for sql in crate::store::sharing_source_layout::provisioned_adaptive_layout_statements()
            {
                tx.execute(&sql, [])?;
            }
            tx.commit()?;
            assert!(schema::sqlite_ready(conn, schema::Layout::Principal)?);
            assert!(conn.execute(REFUSED_WRITE, []).is_err());
            assert!(
                conn.execute("DELETE FROM users", []).is_err(),
                "the plain deletion of an older build runs into the fences"
            );
            Ok(catalog(conn))
        })
        .await
        .expect("closed history");
    assert!(!store
        .user_has_open_adaptive_playback(user)
        .await
        .expect("nothing open"));
    assert!(store
        .delete_user_preserving_admin(user, None)
        .await
        .expect("delete"));
    assert!(!store.user_exists(user).await.expect("owner absent"));
    let replacement = store
        .create_user("replacement", "synthetic-unused-password-hash", false)
        .await
        .expect("replacement account");
    assert!(replacement.id > user);
    store
        .with_conn(move |conn| {
            assert_eq!(catalog(conn), before, "every fence is back, unchanged");
            assert!(schema::sqlite_ready(conn, schema::Layout::Principal)?);
            assert!(conn.execute(REFUSED_WRITE, []).is_err());
            assert!(evaluate(conn, "(SELECT count(*) FROM media_session_requests WHERE state='failed' AND claim_expires_at_ms=0 AND response_json IS NULL)=1 AND (SELECT count(*) FROM media_resource_attempts WHERE phase='closed')=1 AND (SELECT count(*) FROM media_resource_operations WHERE action='claim')=1"));
            Ok(())
        })
        .await
        .expect("retained history and fences");
}

/// Every voter evaluates this guard on every guarded apply, so it may not read
/// the catalog once per expected object, and must still notice each of them.
#[cfg(feature = "hiqlite-store")]
#[tokio::test]
async fn principal_ready_guard_reads_the_catalog_a_fixed_number_of_times_and_checks_every_object() {
    let layout = schema::Layout::Principal;
    let store = SqliteStore::open_in_memory().expect("actual store");
    store
        .with_conn(move |conn| {
            schema::install_sqlite_checked(conn)?;
            for sql in crate::store::sharing_source_layout::provisioned_adaptive_layout_statements()
            {
                conn.execute(&sql, [])?;
            }
            let guard = schema::ready_guard(layout);
            assert!(evaluate(conn, &guard));

            let scans = conn
                .prepare(&format!("EXPLAIN QUERY PLAN SELECT ({guard})"))
                .expect("plan")
                .query_map([], |row| row.get::<_, String>(3))
                .expect("plan")
                .filter(|detail| {
                    detail
                        .as_ref()
                        .expect("plan row")
                        .contains("SCAN sqlite_master")
                })
                .count();
            assert!(scans <= 10, "{scans} catalog scans");

            let named = conn
                .prepare("SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL")
                .expect("catalog")
                .query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })
                .expect("catalog")
                .map(|row| row.expect("catalog row"))
                .filter(|(_, _, sql)| guard.contains(&schema::quote(sql)))
                .collect::<Vec<_>>();
            assert!(
                named.len() > schema::objects(layout).len() + 30,
                "ledger, source and session objects: {}",
                named.len()
            );
            conn.pragma_update(None, "writable_schema", "ON")
                .expect("damage fixture");
            for (kind, name, sql) in named {
                let change = |text: &str| {
                    assert_eq!(
                        conn.execute(
                            "UPDATE sqlite_master SET sql=?1 WHERE type=?2 AND name=?3",
                            [text, &kind, &name],
                        )
                        .expect("change definition"),
                        1
                    );
                };
                change(&format!("{sql} "));
                assert!(!evaluate(conn, &guard), "changed {kind} {name}");
                change(&sql);
                assert!(evaluate(conn, &guard), "restored {kind} {name}");
            }
            Ok(())
        })
        .await
        .expect("principal guard");
}

#[test]
fn partial_future_and_extra_schema_objects_remain_unavailable_without_repair() {
    for mode in ["partial", "future", "extra"] {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        SqliteStore::apply_migrations_for_test(&conn, crate::store::SQLITE_SCHEMA_VERSION)
            .expect("legacy");
        schema::install_sqlite_checked(&conn).expect("install");
        match mode {
            "partial" => {
                conn.execute("DROP TRIGGER media_resource_route_update", [])
                    .expect("partial fixture");
            }
            "future" => {
                conn.execute_batch("PRAGMA ignore_check_constraints=ON; UPDATE media_resource_schema SET version=2; PRAGMA ignore_check_constraints=OFF;").expect("synthetic future marker");
            }
            _ => {
                conn.execute("CREATE TRIGGER unknown_writer AFTER UPDATE ON media_sessions BEGIN SELECT 1; END",[]).expect("extra writer");
            }
        }
        let before=conn.query_row("SELECT group_concat(name||coalesce(sql,''),'|') FROM (SELECT name,sql FROM sqlite_master ORDER BY name)",[],|row|row.get::<_,String>(0)).expect("schema before");
        assert!(!schema::sqlite_ready(&conn, schema::Layout::Legacy).expect("unavailable"));
        schema::install_sqlite_checked(&conn).expect("preserve partial/future, never rebuild");
        let after=conn.query_row("SELECT group_concat(name||coalesce(sql,''),'|') FROM (SELECT name,sql FROM sqlite_master ORDER BY name)",[],|row|row.get::<_,String>(0)).expect("schema after");
        assert_eq!(before, after, "{mode}: no destructive repair");
    }
}

#[tokio::test]
async fn exact_v1_attempt_adjunct_upgrades_without_rewriting_history() {
    let (store, claim) = fixture().await;
    store
        .claim_adaptive_attempt(&claim)
        .await
        .expect("historical operation");
    store.with_conn(|conn| {
        let before: (String,String,String,String) = conn.query_row("SELECT r.binding_json,a.key_json,a.last_payload_digest,o.payload_digest FROM media_resource_requests r JOIN media_resource_attempts a USING(owner_key,request_id,request_incarnation_id) JOIN media_resource_operations o ON o.operation_id=a.last_operation_id", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))?;
        let old = schema::legacy_objects(schema::Layout::Legacy);
        let current = schema::objects(schema::Layout::Legacy);
        let tx = conn.unchecked_transaction()?;
        for (name, sql) in &current {
            match old.iter().find(|(candidate, _)| candidate == name) {
                Some((_, historical)) if historical != sql => {
                    tx.execute(&format!("DROP TRIGGER {name}"), [])?;
                    tx.execute(historical, [])?;
                }
                None if name != "media_resource_close_operations" => {
                    tx.execute(&format!("DROP TRIGGER {name}"), [])?;
                }
                _ => {}
            }
        }
        tx.execute("DROP TABLE media_resource_close_operations", [])?;
        tx.execute("UPDATE media_resource_schema SET revision=0", [])?;
        tx.commit()?;
        let rows = conn.prepare(schema::CATALOG_SQL)?.query_map([], |row| Ok((row.get(0)?,row.get(1)?)))?.collect::<Result<Vec<(String,String)>,_>>()?;
        assert!(schema::verify_legacy_shape(&rows,schema::Layout::Legacy));
        schema::install_sqlite_checked(conn)?;
        assert!(schema::sqlite_ready(conn,schema::Layout::Legacy)?);
        let after: (String,String,String,String) = conn.query_row("SELECT r.binding_json,a.key_json,a.last_payload_digest,o.payload_digest FROM media_resource_requests r JOIN media_resource_attempts a USING(owner_key,request_id,request_incarnation_id) JOIN media_resource_operations o ON o.operation_id=a.last_operation_id", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?,row.get(3)?)))?;
        assert_eq!(before,after,"immutable v1 rows survived exact additive upgrade");
        Ok(())
    }).await.expect("recognized v1 upgrade");
}
