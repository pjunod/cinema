//! Test the shipped statements on schemas supplied by the full backend chains.
use rusqlite::{params, Connection, StatementStatus};

/// `keys` is the terminal DELETE's candidate array; the SELECT takes none.
fn work(conn: &Connection, sql: &str, keys: Option<&str>) -> i32 {
    let mut statement = conn.prepare(sql).expect("production prune statement");
    let Some(keys) = keys else {
        let rows = statement
            .query_map(params![100, 128], |row| row.get::<_, String>(0))
            .expect("candidate SELECT")
            .collect::<Result<Vec<_>, _>>()
            .expect("candidates");
        assert!(rows.is_empty(), "current failed sources are retained");
        return statement.get_status(StatementStatus::VmStep);
    };
    assert_eq!(
        statement
            .execute(params![keys, 100, 128])
            .expect("terminal DELETE"),
        0
    );
    statement.get_status(StatementStatus::VmStep)
}

pub fn assert_plans_and_work(conn: &Connection, candidates: &str, terminal: &str) {
    let index: String = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'analysis_requests_result_target_force'",
            [],
            |row| row.get(0),
        )
        .expect("full migration chain retained lookup index");
    assert!(
        !index.to_uppercase().contains(" WHERE "),
        "lookup includes empty keys"
    );
    for sql in [candidates, terminal] {
        // A plan does not depend on the values, so none are bound.
        let plan = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("plan")
            .raw_query()
            .mapped(|row| row.get::<_, String>(3))
            .collect::<Result<Vec<_>, _>>()
            .expect("plan details")
            .join("\n");
        assert!(plan.contains("SEARCH request USING COVERING INDEX analysis_requests_result_target_force (result_cache_key=? AND target_node_id=? AND force_rebuild=?)"), "{plan}");
        assert!(plan.contains("SEARCH active_request USING INDEX analysis_requests_result_target_force (result_cache_key=?)"), "{plan}");
    }
    conn.execute_batch("BEGIN").expect("rollback-only workload");
    let populated: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM libraries WHERE id = 991)",
            [],
            |row| row.get(0),
        )
        .expect("upgrade workload presence");
    if !populated {
        conn.execute_batch(include_str!("../fixtures/fragment-prune-worst.sql"))
            .expect("retained-failure workload");
    }
    conn.execute_batch("ANALYZE").expect("planner statistics");
    let (every_key, one_key): (String, String) = conn
        .query_row(
            "SELECT json_group_array(cache_key), json_array(min(cache_key))
               FROM (SELECT DISTINCT cache_key FROM cluster_fragment_index_jobs)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("retained keys");
    // Statistics belong to each voter: they may be representative, missing, or
    // date from a much smaller table.
    for statistics in [
        "",
        "DELETE FROM sqlite_stat1; ANALYZE sqlite_schema;",
        "INSERT INTO sqlite_stat1(tbl,idx,stat) VALUES
          ('cluster_fragment_index_jobs','sqlite_autoindex_cluster_fragment_index_jobs_1','20 1 1'),
          ('cluster_fragment_index_jobs','cluster_fragment_index_jobs_status_history','20 10 2 1 1');
         ANALYZE sqlite_schema;",
    ] {
        conn.execute_batch(statistics).expect("voter statistics");
        let steps = work(conn, terminal, Some(&one_key));
        assert!(
            steps < 1000,
            "the DELETE must read its candidates' jobs, not the history: {steps} with {statistics:?}"
        );
    }
    conn.execute_batch("ANALYZE")
        .expect("representative statistics");
    let statements = [(candidates, None), (terminal, Some(every_key.as_str()))];
    let mut fixed = Vec::new();
    for (sql, keys) in statements {
        let steps = work(conn, sql, keys);
        assert!(
            steps < 4000 * 150,
            "indexed work must grow by rows, not row pairs: {steps}"
        );
        fixed.push(steps);
    }
    conn.execute_batch("DROP INDEX analysis_requests_result_target_force")
        .expect("baseline fixture only");
    for ((sql, keys), steps) in statements.into_iter().zip(fixed) {
        let baseline = work(conn, sql, keys);
        assert!(
            baseline > steps * 10,
            "fixture must reproduce the defect: baseline={baseline}, indexed={steps}"
        );
        eprintln!(
            "fragment prune {}: indexed={steps} baseline={baseline} VM steps",
            if keys.is_none() { "SELECT" } else { "DELETE" }
        );
    }
    let started = std::time::Instant::now();
    conn.execute_batch("CREATE INDEX analysis_requests_result_target_force ON analysis_requests(result_cache_key,target_node_id,force_rebuild)").expect("populated upgrade index build");
    eprintln!(
        "fragment request index build over 4000 rows: {:?}",
        started.elapsed()
    );
    conn.execute_batch("ROLLBACK")
        .expect("discard workload and baseline DDL");
}
