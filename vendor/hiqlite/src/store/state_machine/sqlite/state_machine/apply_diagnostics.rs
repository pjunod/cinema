//! Per-entry evidence for slow applies. The fast path borrows the entry before
//! the writer takes it and copies at most 512 SQL bytes. Parameters stay with
//! the writer. Only the slow warning normalizes or hashes the private sample.
use super::{Query, QueryWrite, TypeConfigSqlite};
use openraft::EntryPayload;
use sha2::{Digest, Sha256};

const SAMPLE_BYTES: usize = 512;
const SAMPLE_STATEMENTS: usize = 4;

pub(super) struct ApplyDiagnostic {
    pub class: &'static str,
    pub statement_count: Option<usize>,
    pub partial: bool,
    bytes: [u8; SAMPLE_BYTES],
    ends: [Option<usize>; SAMPLE_STATEMENTS],
}

impl ApplyDiagnostic {
    pub fn capture(payload: &EntryPayload<TypeConfigSqlite>) -> Self {
        let mut result = Self {
            class: "",
            statement_count: None,
            partial: false,
            bytes: [0; SAMPLE_BYTES],
            ends: [None; SAMPLE_STATEMENTS],
        };
        result.class = match payload {
            EntryPayload::Blank => "blank",
            EntryPayload::Membership(_) => "membership",
            EntryPayload::Normal(QueryWrite::Execute(q) | QueryWrite::ExecuteReturning(q)) => {
                result.sample(std::iter::once(q.sql.as_ref()));
                if is_renewal(&q.sql) {
                    "background_job_lease_renewal"
                } else if is_prune(&q.sql) {
                    "fragment_index_prune"
                } else {
                    "execute"
                }
            }
            EntryPayload::Normal(QueryWrite::Transaction(queries)) => {
                result.sample(queries.iter().map(|q| q.sql.as_ref()));
                if is_analysis_enqueue(queries) {
                    "analysis_request_enqueue"
                } else if queries.last().is_some_and(|q| is_prune(&q.sql)) {
                    "fragment_index_prune"
                } else {
                    "transaction"
                }
            }
            EntryPayload::Normal(QueryWrite::Batch(sql)) => {
                // A batch is one SQL script, with no separate statement vector.
                result.sample(std::iter::once(sql.as_ref()));
                result.statement_count = None;
                "batch"
            }
            EntryPayload::Normal(QueryWrite::Migration(_)) => "migration",
            EntryPayload::Normal(QueryWrite::Backup(_)) => "backup",
            EntryPayload::Normal(QueryWrite::RTT) => "rtt",
        };
        result
    }

    fn sample<'a>(&mut self, statements: impl ExactSizeIterator<Item = &'a str>) {
        self.statement_count = Some(statements.len());
        self.partial = statements.len() > SAMPLE_STATEMENTS;
        let count = statements.len().clamp(1, SAMPLE_STATEMENTS);
        let mut start = 0;
        for (i, sql) in statements.take(SAMPLE_STATEMENTS).enumerate() {
            let length = sql.len().min(SAMPLE_BYTES / count);
            self.partial |= length < sql.len();
            let end = start + length;
            self.bytes[start..end].copy_from_slice(&sql.as_bytes()[..length]);
            self.ends[i] = Some(end);
            start = end;
        }
    }

    pub fn sql_evidence(&self) -> Option<(String, Option<&'static str>)> {
        self.ends[0]?;
        let mut digest = Sha256::new();
        let mut schema_token = None;
        let mut start = 0;
        for end in self.ends.into_iter().flatten() {
            digest.update([0xff]); // statement boundary
            hash_structure(&self.bytes[start..end], &mut digest, &mut schema_token);
            start = end;
        }
        Some((hex::encode(digest.finalize()), schema_token))
    }
}

fn is_prune(sql: &str) -> bool {
    // The boundaries of the retention statement. A node still on the previous
    // release proposes it without the index hint and with one bind fewer.
    let body = sql
        .strip_prefix("DELETE FROM cluster_fragment_index_jobs\n")
        .and_then(|rest| rest.strip_suffix("\n              )"));
    let Some(body) = body else {
        return false;
    };
    let selection = body
        .strip_prefix("              INDEXED BY sqlite_autoindex_cluster_fragment_index_jobs_1\n")
        .unwrap_or(body);
    selection.starts_with("              WHERE (cache_key, target_node_id) IN (\n                SELECT terminal_job.cache_key, terminal_job.target_node_id")
        && ["$2", "$3"].iter().any(|limit| {
            selection.strip_suffix(limit).is_some_and(|rest| {
                rest.ends_with("ORDER BY terminal_job.updated_at_ms, terminal_job.cache_key,\n                          terminal_job.target_node_id\n                 LIMIT ")
            })
        })
}

fn is_renewal(sql: &str) -> bool {
    const PREFIX: &str = "WITH inputs AS (\n  SELECT token.value AS token, json_extract($1, '$.now_ms') AS now_ms\n  FROM json_each($1, '$.tokens') token";
    const RECEIPT: &str = " (id, operation, request_json, result_json)\nSELECT json_extract($1, '$.tokens[0].claim_id'), 'renew', $1,\n  COALESCE(json_group_array(json(result)), '[]') FROM outcomes\nRETURNING result_json";
    sql.strip_prefix('\n').unwrap_or(sql).starts_with(PREFIX)
        && sql
            .strip_suffix('\n')
            .unwrap_or(sql)
            .strip_suffix(RECEIPT)
            .is_some_and(|statement| {
                statement.ends_with("\nINSERT INTO background_job_commands")
                    || statement.ends_with("\nINSERT INTO background_job_lifecycle_commands")
            })
}

fn is_analysis_enqueue(queries: &[Query]) -> bool {
    let [
        fresh,
        insert,
        result,
        admission,
        attempts,
        requests,
        fragments,
    ] = queries
    else {
        return false;
    };
    fresh.sql == "SELECT NOT EXISTS (SELECT 1 FROM analysis_requests WHERE request_id = $1) AS fresh"
        && insert.sql.starts_with("INSERT INTO analysis_requests\n")
        && result.sql.starts_with("WITH result AS (SELECT $1 AND EXISTS (SELECT 1 FROM analysis_requests WHERE request_id = $2) AS inserted)")
        && admission
            .sql
            .strip_prefix("SELECT 1 FROM (VALUES (1),(2),(3),(4),(5)")
            .is_some_and(|tail| tail.starts_with(") LIMIT (") || tail.starts_with(",(6)) LIMIT ("))
        && attempts.sql.starts_with("UPDATE analysis_attempts\n")
        && requests.sql.starts_with("UPDATE analysis_requests\n")
        && fragments.sql.starts_with("UPDATE cluster_fragment_index_jobs\n")
}

// A shape identifies SQL structure, including common application tables.
// Only this fixed vocabulary and structural punctuation enter the digest.
// Other identifiers (including non-ASCII), constants, and binds are opaque.
// This prevents guessing private literal text from a digest, even for SQL
// that interpolates values instead of binding them.
const SQL_KEYWORDS: &str =
    "select from where as join on in and or with update set insert into values delete returning
     conflict do nothing exists case when then else end is not order by limit group create table
     alter drop index replace ignore left inner distinct";
const APPLICATION_TABLES: &str =
    "analysis_requests analysis_attempts background_jobs background_job_commands
     background_job_reservations source_leases cluster_nodes settings
     cluster_fragment_index_jobs media_sessions files";

fn hash_structure(mut sql: &[u8], digest: &mut Sha256, schema_token: &mut Option<&'static str>) {
    let word = |c: u8| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$') || !c.is_ascii();
    while let Some((&c, rest)) = sql.split_first() {
        match c {
            c if c.is_ascii_whitespace() => sql = rest,
            b'-' if rest.starts_with(b"-") => {
                sql = rest
                    .iter()
                    .position(|b| *b == b'\n')
                    .map_or(&[], |i| &rest[i + 1..]);
            }
            b'/' if rest.starts_with(b"*") => {
                sql = rest[1..]
                    .windows(2)
                    .position(|w| w == b"*/")
                    .map_or(&[], |i| &rest[i + 3..]);
            }
            b'\'' | b'"' | b'`' | b'[' => {
                let close = if c == b'[' { b']' } else { c };
                let mut quoted = rest;
                sql = &[];
                while let Some(i) = quoted.iter().position(|b| *b == close) {
                    quoted = &quoted[i + 1..];
                    if c == b'[' || !quoted.starts_with(&[close]) {
                        sql = quoted;
                        break;
                    }
                    quoted = &quoted[1..];
                }
                digest.update([0]); // opaque operand
            }
            b'$' | b':' | b'@' | b'#' | b'?' => {
                let mut end = rest.iter().take_while(|b| word(**b) || **b == b':').count();
                if c != b'?' && rest.get(end) == Some(&b'(') {
                    end = rest[end..]
                        .iter()
                        .position(|b| *b == b')')
                        .map_or(rest.len(), |i| end + i + 1);
                }
                sql = &rest[end..];
                digest.update([0]);
            }
            c if c.is_ascii_digit()
                || (c == b'.' && rest.first().is_some_and(u8::is_ascii_digit)) =>
            {
                let mut end = 1;
                while end < sql.len() {
                    let next = sql[end];
                    if !(word(next)
                        || next == b'.'
                        || (matches!(next, b'+' | b'-') && matches!(sql[end - 1], b'e' | b'E')))
                    {
                        break;
                    }
                    end += 1;
                }
                sql = &sql[end..];
                digest.update([0]);
            }
            c if word(c) => {
                let end = 1 + rest.iter().take_while(|b| word(**b)).count();
                let token = &sql[..end];
                sql = &sql[end..];
                if token.eq_ignore_ascii_case(b"x") && sql.starts_with(b"'") {
                    continue; // BLOB literal, consumed by the quoted branch
                }
                let matches = |word: &&str| word.as_bytes().eq_ignore_ascii_case(token);
                let table = APPLICATION_TABLES.split_ascii_whitespace().find(matches);
                if schema_token.is_none() {
                    // First allowlisted schema word anywhere in the sample, including aliases.
                    *schema_token = table;
                }
                if let Some(known) =
                    table.or_else(|| SQL_KEYWORDS.split_ascii_whitespace().find(matches))
                {
                    digest.update([1]);
                    digest.update(known.as_bytes());
                    digest.update([0]);
                    continue;
                }
                digest.update([0]);
            }
            _ => {
                if b"(),;.=<>!+-*/%|&~".contains(&c) {
                    digest.update([2, c]);
                }
                sql = rest;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;

    fn query(sql: &str) -> Query {
        Query {
            sql: Cow::Owned(sql.to_owned()),
            params: vec![],
        }
    }

    fn execute(sql: &str) -> ApplyDiagnostic {
        ApplyDiagnostic::capture(&EntryPayload::Normal(QueryWrite::ExecuteReturning(query(
            sql,
        ))))
    }

    #[test]
    fn slow_apply_recognizes_the_deployed_renewal_and_analysis_enqueue_sql() {
        // Take the templates from their producers, so a changed producer cannot
        // silently leave a stale hand-written example passing in this test.
        let jobs = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/plurx-core/src/store/background_jobs.rs"
        ));
        let renewal = jobs
            .split_once("const RENEW_SQL: &str = r#\"")
            .expect("renewal SQL")
            .1
            .split_once("\"#;")
            .expect("end of renewal SQL")
            .0;
        let legacy_renewal = renewal.replace(
            "INSERT INTO background_job_lifecycle_commands (",
            "INSERT INTO background_job_commands (",
        );
        assert_ne!(legacy_renewal, renewal, "fixture uses the current table");
        for statement in [renewal, &legacy_renewal] {
            assert_eq!(execute(statement).class, "background_job_lease_renewal");
            assert_eq!(
                execute(&statement.replace("'renew', $1,", "'finish', $1,")).class,
                "execute"
            );
        }
        let unrelated = renewal.replace(
            "INSERT INTO background_job_lifecycle_commands (",
            "INSERT INTO unrelated_commands (",
        );
        assert_eq!(execute(&unrelated).class, "execute");

        let store = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/plurx-core/src/store/hiqlite_fragment_index_cluster.rs"
        ));
        let method = store
            .split_once("async fn enqueue_analysis_request_with(")
            .expect("enqueue")
            .1;
        let tx = method
            .split_once("\"enqueue_analysis_request_with\",")
            .expect("enqueue transaction")
            .1
            .split_once("],\n            )")
            .expect("end of statements")
            .0;
        // Generated predicates are substituted within SQL templates. None
        // of the identifying boundaries are inside a substitution.
        let mut queries: Vec<_> = tx.split('"').skip(1).step_by(2).map(query).collect();
        let capture = |queries| {
            ApplyDiagnostic::capture(&EntryPayload::Normal(QueryWrite::Transaction(queries)))
        };
        assert_eq!(queries.len(), 7);
        let known = capture(queries.clone());
        assert_eq!(known.class, "analysis_request_enqueue");
        assert_eq!(known.statement_count, Some(7));
        assert!(known.partial);
        let mut previous = queries.clone();
        previous[3] = query(&previous[3].sql.replace("(5),(6)) LIMIT (", "(5)) LIMIT ("));
        assert_eq!(capture(previous).class, "analysis_request_enqueue");
        queries.swap(4, 5);
        assert_eq!(capture(queries).class, "transaction");
        let retention = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../crates/plurx-core/src/store/fragment_index_cluster.rs"
        ));
        let prune = retention
            .split_once("const FRAGMENT_PRUNE_TERMINAL_JOBS: &str = \"")
            .expect("retention statement")
            .1
            .split_once("\";")
            .expect("end of retention statement")
            .0;
        let previous_prune = prune
            .replace(
                "\n              INDEXED BY sqlite_autoindex_cluster_fragment_index_jobs_1\n              WHERE",
                "\n              WHERE",
            )
            .replace("LIMIT $3", "LIMIT $2");
        assert_ne!(previous_prune, prune, "fixture uses the current statement");
        for statement in [prune, &previous_prune] {
            assert_eq!(
                capture(vec![query("SELECT 1"), query(statement)]).class,
                "fragment_index_prune"
            );
        }
        assert_eq!(
            execute("DELETE FROM cluster_fragment_index_jobs").class,
            "execute"
        );
        assert_eq!(
            capture(vec![query("DELETE FROM cluster_fragment_index_jobs")]).class,
            "transaction"
        );
    }

    #[test]
    fn slow_apply_warning_preserves_attribution_at_the_threshold() {
        use openraft::{CommittedLeaderId, LogId};
        use std::{
            io,
            sync::{Arc, Mutex},
            time::Duration,
        };

        #[derive(Clone, Default)]
        struct Buffer(Arc<Mutex<Vec<u8>>>);
        impl io::Write for Buffer {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                self.0
                    .lock()
                    .expect("capture lock")
                    .extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let capture = Buffer::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        let mut q = query("UPDATE settings SET value = 'literal-secret' WHERE key = $1");
        q.params.push(crate::Param::Text("bound-secret".into()));
        let diagnostic = ApplyDiagnostic::capture(&EntryPayload::Normal(QueryWrite::Execute(q)));
        let log_id = LogId::new(CommittedLeaderId::new(8, 1), 921);
        let stages = crate::store::state_machine::sqlite::apply_stages::ApplyStages::default();
        tracing::subscriber::with_default(subscriber, || {
            super::super::warn_slow_apply(
                &diagnostic,
                &log_id,
                Duration::from_micros(99_999),
                &stages,
            );
            assert!(capture.0.lock().expect("capture lock").is_empty());
            super::super::warn_slow_apply(
                &diagnostic,
                &log_id,
                Duration::from_millis(100),
                &stages,
            );
        });
        let log = String::from_utf8(capture.0.lock().expect("capture lock").clone())
            .expect("UTF-8 event");
        for field in [
            "slow database state-machine apply",
            "raft_index=921",
            "term=8",
            "elapsed_ms=100",
            "prepare_ms=0",
            "execute_ms=0",
            "vm_steps=0",
            "recompiles=0",
            "operation_class=\"execute\"",
            "sql_statements=1",
            "sql_shape_partial=false",
            "sampled_schema_token=\"settings\"",
        ] {
            assert!(log.contains(field), "missing {field} in {log}");
        }
        let shape = diagnostic.sql_evidence().expect("execute shape").0;
        assert!(log.contains(&shape));
        for private in ["UPDATE settings", "literal-secret", "bound-secret"] {
            assert!(!log.contains(private));
        }
    }

    #[test]
    fn slow_apply_fingerprints_redacted_shapes_and_marks_partial_samples() {
        let first = execute(
            "UPDATE settings SET value = 'private''SELECT WHERE' /* hidden */ WHERE key = 1.2e-4",
        );
        let second = execute(
            "update SETTINGS set value = 'another value' -- other comment\n WHERE key = 0x4012",
        );
        assert_eq!(first.sql_evidence(), second.sql_evidence());
        assert!(!first.partial);
        assert_eq!(
            execute("SELECT files FROM settings")
                .sql_evidence()
                .expect("SQL evidence")
                .1,
            Some("files")
        );
        assert_eq!(
            first.sql_evidence().expect("SQL evidence").1,
            Some("settings")
        );
        assert_ne!(
            first.sql_evidence(),
            execute("DELETE FROM settings WHERE key = ?").sql_evidence()
        );
        assert_ne!(
            first.sql_evidence(),
            execute("UPDATE background_jobs SET value = $1 WHERE key = ?").sql_evidence()
        );
        for (a, b) in [
            ("SELECT X'FE12'", "SELECT X'0400'"),
            ("SELECT \"SELECT SQL FROM\"", "SELECT \"foo\"\"WHERE\""),
            ("SELECT [UPDATE settings]", "SELECT [JOIN files]"),
            ("SELECT `SELECT where`", "SELECT `UPDATE``files`"),
            (
                "SELECT $a::b(data FROM files)",
                "SELECT $anything::else(hidden)",
            ),
            ("SELECT :secret", "SELECT @private"),
            ("SELECT @p(SET)", "SELECT #q(UPDATE)"),
            ("SELECT 'escaped'' SELECT settings", "SELECT 'different"),
            ("SELECT /* unterminated WHERE files", "SELECT /* secret"),
        ] {
            assert_eq!(execute(a).sql_evidence(), execute(b).sql_evidence());
        }
        let long = format!("SELECT '{}' FROM settings", "s".repeat(SAMPLE_BYTES));
        assert!(execute(&long).partial);
        assert_eq!(
            execute(&long).sql_evidence(),
            execute("SELECT 'redacted'").sql_evidence()
        );
        let txn = |queries| {
            ApplyDiagnostic::capture(&EntryPayload::Normal(QueryWrite::Transaction(queries)))
        };
        assert_ne!(
            txn(vec![query("SELECT"), query("UPDATE")]).sql_evidence(),
            txn(vec![query("UPDATE"), query("SELECT")]).sql_evidence()
        );
        assert!(
            ApplyDiagnostic::capture(&EntryPayload::Blank)
                .sql_evidence()
                .is_none()
        );
    }
}
