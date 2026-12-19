//! Independently recognized progressive translation extension.
use crate::error::StoreError;
use std::sync::LazyLock;

pub(crate) const SCHEMA_V1: &str = include_str!("subtitle_translation.sql");
pub(crate) const RETARGET_MIGRATION: &str = include_str!("subtitle_translation_retarget.sql");
pub(crate) const CONTINUITY_MIGRATION: &str = include_str!("subtitle_translation_continuity.sql");
/// AI subtitles: continuity capture follows the `subtitles.ai.v1` user rule.
pub(crate) const AUTHORITY_MIGRATION: &str = include_str!("subtitle_translation_authority.sql");
pub(crate) const SQLITE_FINISH_SCHEMA: i64 = 147;
pub(crate) const FINISH_MIGRATION: &str = include_str!("subtitle_translation_finish.sql");
/// Provisional source proof: node-local revision keys and later promotion.
pub(crate) const SQLITE_PROVISIONAL_SCHEMA: i64 = 157;
pub(crate) const PROVISIONAL_MIGRATION: &str = include_str!("subtitle_translation_provisional.sql");
/// Unconfirmed bindings: a resumed digest-holding asset binds this boot's
/// local attestation before the background re-proof of its digest.
pub(crate) const SQLITE_UNCONFIRMED_SCHEMA: i64 = 163;
pub(crate) const UNCONFIRMED_MIGRATION: &str = include_str!("subtitle_translation_unconfirmed.sql");
pub(crate) const SUPERSEDE_LEGACY_JOBS: &str = r#"UPDATE background_jobs
 SET state=CASE WHEN state='queued' THEN 'cancelled' ELSE 'cancelling' END,
     last_error_code='superseded',revision=revision+1
 WHERE kind IN ('subtitle_transcribe','subtitle_transcribe_managed')
 AND state IN ('queued','running') AND revision<9223372036854775807"#;
pub(crate) const SCHEMA_PRE_AUTHORITY: &str = concat!(
    include_str!("subtitle_translation.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_retarget.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_continuity.sql")
);
pub(crate) const SCHEMA_PRE_CONTINUITY: &str = concat!(
    include_str!("subtitle_translation.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_retarget.sql")
);
const SCHEMA_PRE_FINISH: &str = concat!(
    include_str!("subtitle_translation.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_retarget.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_continuity.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_authority.sql")
);
const SCHEMA_PRE_PROVISIONAL: &str = concat!(
    include_str!("subtitle_translation.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_retarget.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_continuity.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_authority.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_finish.sql")
);
const SCHEMA_PRE_UNCONFIRMED: &str = concat!(
    include_str!("subtitle_translation.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_retarget.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_continuity.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_authority.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_finish.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_provisional.sql")
);
pub(crate) const SCHEMA: &str = concat!(
    include_str!("subtitle_translation.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_retarget.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_continuity.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_authority.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_finish.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_provisional.sql"),
    "\n-- next statement\n",
    include_str!("subtitle_translation_unconfirmed.sql")
);
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'subtitle_translation_*' AND sql IS NOT NULL ORDER BY name";
#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> Vec<String> {
    SCHEMA
        .split("-- next statement")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}
#[cfg(feature = "hiqlite-store")]
pub(crate) fn retarget_statements() -> Vec<String> {
    RETARGET_MIGRATION
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(str::to_owned)
        .collect()
}
#[cfg(feature = "hiqlite-store")]
pub(crate) fn continuity_statements() -> Vec<String> {
    CONTINUITY_MIGRATION
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(str::to_owned)
        .collect()
}
#[cfg(feature = "hiqlite-store")]
pub(crate) fn authority_statements() -> Vec<String> {
    AUTHORITY_MIGRATION
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(str::to_owned)
        .collect()
}
#[cfg(feature = "hiqlite-store")]
pub(crate) fn finish_statements() -> impl Iterator<Item = String> {
    FINISH_MIGRATION
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(str::to_owned)
}
#[cfg(feature = "hiqlite-store")]
pub(crate) fn provisional_statements() -> impl Iterator<Item = String> {
    PROVISIONAL_MIGRATION
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(str::to_owned)
}
#[cfg(feature = "hiqlite-store")]
pub(crate) fn unconfirmed_statements() -> impl Iterator<Item = String> {
    UNCONFIRMED_MIGRATION
        .split("-- next statement")
        .map(str::trim)
        .filter(|sql| !sql.is_empty())
        .map(str::to_owned)
}
fn rows(conn: &rusqlite::Connection) -> Result<Vec<(String, String)>, StoreError> {
    let mut query = conn.prepare(SHAPE_SQL)?;
    let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StoreError::from)
}
static SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("translation schema fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("translation schema dependencies");
    conn.execute_batch(SCHEMA).expect("translation schema");
    rows(&conn).expect("translation schema shape")
});
static LEGACY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("legacy translation schema fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("legacy translation dependencies");
    conn.execute_batch(SCHEMA_V1)
        .expect("legacy translation schema");
    rows(&conn).expect("legacy translation shape")
});
static PRE_CONTINUITY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("pre-continuity fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
    conn.execute_batch(SCHEMA_PRE_CONTINUITY)
        .expect("pre-continuity schema");
    rows(&conn).expect("pre-continuity shape")
});
static PRE_AUTHORITY_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("pre-authority fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
    conn.execute_batch(SCHEMA_PRE_AUTHORITY)
        .expect("pre-authority schema");
    rows(&conn).expect("pre-authority shape")
});
static PRE_FINISH_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("pre-finish fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
    conn.execute_batch(SCHEMA_PRE_FINISH)
        .expect("pre-finish schema");
    rows(&conn).expect("pre-finish shape")
});
static PRE_UNCONFIRMED_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("pre-unconfirmed fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
    conn.execute_batch(SCHEMA_PRE_UNCONFIRMED)
        .expect("pre-unconfirmed schema");
    rows(&conn).expect("pre-unconfirmed shape")
});
static PRE_PROVISIONAL_SHAPE: LazyLock<Vec<(String, String)>> = LazyLock::new(|| {
    let conn = rusqlite::Connection::open_in_memory().expect("pre-provisional fixture");
    conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
    conn.execute_batch(SCHEMA_PRE_PROVISIONAL)
        .expect("pre-provisional schema");
    rows(&conn).expect("pre-provisional shape")
});
/// Exact shapes: original=0, producer-retarget=1, claim-continuity=2,
/// AI subtitles authority=3, finish demand=4, provisional source proof=5,
/// unconfirmed bindings=6. Partial/unknown shapes are refused.
pub(crate) fn version(shape: &[(String, String)]) -> Result<Option<i64>, StoreError> {
    let canonical = |rows: &[(String, String)]| {
        rows.iter()
            .map(|(name, sql)| {
                (
                    name.clone(),
                    sql.split_whitespace().collect::<Vec<_>>().join(" "),
                )
            })
            .collect::<Vec<_>>()
    };
    if shape.is_empty() {
        Ok(None)
    } else if canonical(shape) == canonical(&SHAPE) {
        Ok(Some(6))
    } else if canonical(shape) == canonical(&PRE_UNCONFIRMED_SHAPE) {
        Ok(Some(5))
    } else if canonical(shape) == canonical(&PRE_PROVISIONAL_SHAPE) {
        Ok(Some(4))
    } else if canonical(shape) == canonical(&PRE_FINISH_SHAPE) {
        Ok(Some(3))
    } else if canonical(shape) == canonical(&PRE_AUTHORITY_SHAPE) {
        Ok(Some(2))
    } else if canonical(shape) == canonical(&PRE_CONTINUITY_SHAPE) {
        Ok(Some(1))
    } else if canonical(shape) == canonical(&LEGACY_SHAPE) {
        Ok(Some(0))
    } else {
        Err(StoreError::Migration(
            "progressive translation schema is partial or incompatible".into(),
        ))
    }
}

pub(crate) fn retarget_already_applied(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    let generation = version(&rows(conn)?)?;
    let marker: i64 = conn.query_row(
        "SELECT count(*) FROM subtitle_translation_schema WHERE singleton=1 AND version=1",
        [],
        |row| row.get(0),
    )?;
    match (generation, marker) {
        (Some(1..=6), 1) => Ok(true),
        (Some(0), 1) => Ok(false),
        _ => Err(StoreError::Migration(
            "unrecognized progressive translation upgrade source".into(),
        )),
    }
}
pub(crate) fn continuity_already_applied(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    let marker: i64 = conn.query_row(
        "SELECT count(*) FROM subtitle_translation_schema WHERE singleton=1 AND version=1",
        [],
        |row| row.get(0),
    )?;
    if marker != 1 {
        return Err(StoreError::Migration(
            "invalid continuity upgrade marker".into(),
        ));
    }
    match version(&rows(conn)?)? {
        Some(2..=6) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(StoreError::Migration(
            "unrecognized continuity upgrade source".into(),
        )),
    }
}
/// The v146 authority upgrade applies only to the exact continuity shape.
pub(crate) fn verify_authority_predecessor(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if version(&rows(conn)?)? != Some(2) {
        return Err(StoreError::Migration(
            "unrecognized translation authority upgrade source".into(),
        ));
    }
    Ok(())
}
pub(crate) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    verify_sqlite_at(conn, SQLITE_UNCONFIRMED_SCHEMA)
}

/// Verify the exact translation shape a SQLite database at `schema_version`
/// (v157 or later) carries: the provisional proof shape before v163, the
/// unconfirmed-binding shape from v163.
pub(crate) fn verify_sqlite_at(
    conn: &rusqlite::Connection,
    schema_version: i64,
) -> Result<(), StoreError> {
    let expected = if schema_version >= SQLITE_UNCONFIRMED_SCHEMA {
        6
    } else {
        5
    };
    if version(&rows(conn)?)? != Some(expected) {
        return Err(StoreError::Migration(
            "progressive translation schema missing".into(),
        ));
    }
    verify_sqlite_marker(conn)
}

fn verify_sqlite_marker(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM subtitle_translation_schema WHERE singleton=1 AND version=1",
        [],
        |row| row.get(0),
    )?;
    if count != 1 {
        return Err(StoreError::Migration(
            "progressive translation marker missing".into(),
        ));
    }
    Ok(())
}

pub(crate) fn verify_finish_predecessor(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if version(&rows(conn)?)? != Some(3) {
        return Err(StoreError::Migration(
            "unrecognized translation finish upgrade source".into(),
        ));
    }
    Ok(())
}

/// The v157 provisional proof upgrade applies only to the exact finish shape.
pub(crate) fn verify_provisional_predecessor(
    conn: &rusqlite::Connection,
) -> Result<(), StoreError> {
    if !sqlite_has_finish_shape(conn)? {
        return Err(StoreError::Migration(
            "unrecognized translation provisional proof upgrade source".into(),
        ));
    }
    Ok(())
}

/// The v163 unconfirmed-binding upgrade applies only to the exact
/// provisional proof shape.
pub(crate) fn verify_unconfirmed_predecessor(
    conn: &rusqlite::Connection,
) -> Result<(), StoreError> {
    verify_sqlite_at(conn, SQLITE_PROVISIONAL_SCHEMA).map_err(|_| {
        StoreError::Migration("unrecognized translation unconfirmed binding upgrade source".into())
    })
}

pub(super) fn sqlite_has_finish_shape(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    if version(&rows(conn)?)? != Some(4) {
        return Ok(false);
    }
    verify_sqlite_marker(conn)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn main_v115_handoff_rows_survive_appended_subtitle_migrations() {
        use crate::store::sqlite::SqliteStore;
        let directory = tempfile::tempdir().expect("owned migration fixture");
        let path = directory.path().join("store.db");
        let conn = rusqlite::Connection::open(&path).expect("historical store");
        SqliteStore::apply_migrations_for_test(&conn, 115).expect("published main schema");
        conn.execute_batch("INSERT INTO users(id,username,password_hash,is_admin) VALUES(1,'migration-owner','hash',1); INSERT INTO playback_handoffs(id,code_hash,user_id,file_id,source_token_hash,created_at,expires_at) VALUES('retained-handoff','retained-code',1,17,'source-token',1,9223372036854775806); INSERT INTO playback_handoffs_tokens(token_hash,handoff_id,user_id,file_id,source_token_hash,created_at,expires_at) VALUES('retained-token','retained-handoff',1,17,'source-token',1,9223372036854775806);").expect("published handoff authority");
        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .expect("published version"),
            115
        );
        drop(conn);
        let store = SqliteStore::open(&path).expect("upgrade the actual main database");
        let conn = rusqlite::Connection::open(&path).expect("read upgraded store");
        assert_eq!(
            conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
                .expect("upgraded version"),
            crate::store::SQLITE_SCHEMA_VERSION
        );
        assert_eq!(
            conn.query_row(
                "SELECT code_hash FROM playback_handoffs WHERE id='retained-handoff'",
                [],
                |row| row.get::<_, String>(0)
            )
            .expect("retained code"),
            "retained-code"
        );
        assert_eq!(
            conn.query_row(
                "SELECT handoff_id FROM playback_handoffs_tokens WHERE token_hash='retained-token'",
                [],
                |row| row.get::<_, String>(0)
            )
            .expect("retained token"),
            "retained-handoff"
        );
        super::verify_sqlite(&conn).expect("complete progressive schema");
        crate::store::subtitle_text_translation_schema::verify_sqlite(&conn)
            .expect("text schema appended");
        crate::store::shared_caption_schema::verify_sqlite(&conn).expect("shared schema appended");
        crate::store::subtitle_managed_schema::verify_sqlite(&conn)
            .expect("current managed resources appended");
        crate::store::playback_handoffs::verify_sqlite(&conn).expect("main schema preserved");
        drop(store);
    }
    #[test]
    fn translation_schema_install_is_atomic_and_refuses_partial_shape() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
        assert_eq!(version(&rows(&conn).expect("shape")).expect("absent"), None);
        conn.execute_batch("BEGIN").expect("transaction");
        conn.execute_batch(SCHEMA).expect("install");
        verify_sqlite(&conn).expect("complete");
        conn.execute_batch("ROLLBACK").expect("rollback");
        assert_eq!(version(&rows(&conn).expect("shape")).expect("absent"), None);
        conn.execute_batch(SCHEMA).expect("replay");
        verify_sqlite(&conn).expect("replayed");
        conn.execute_batch("DROP TABLE subtitle_translation_read_leases")
            .expect("corrupt fixture");
        assert!(verify_sqlite(&conn).is_err());
    }
    #[test]
    fn retarget_upgrade_recognizes_only_exact_legacy_shape_and_is_transactional() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
        conn.execute_batch(SCHEMA_V1).expect("published v1");
        assert_eq!(
            version(&rows(&conn).expect("legacy")).expect("recognized"),
            Some(0)
        );
        conn.execute_batch("BEGIN").expect("upgrade transaction");
        conn.execute_batch(RETARGET_MIGRATION)
            .expect("same statements used by replicated backend");
        assert_eq!(
            version(&rows(&conn).expect("retarget shape")).expect("recognized retarget"),
            Some(1)
        );
        conn.execute_batch(CONTINUITY_MIGRATION)
            .expect("continuity upgrade");
        conn.execute_batch(AUTHORITY_MIGRATION)
            .expect("authority upgrade");
        verify_finish_predecessor(&conn).expect("known authority shape");
        conn.execute_batch(FINISH_MIGRATION)
            .expect("finish upgrade");
        verify_provisional_predecessor(&conn).expect("known finish shape");
        conn.execute_batch(PROVISIONAL_MIGRATION)
            .expect("provisional proof upgrade");
        verify_unconfirmed_predecessor(&conn).expect("known provisional shape");
        conn.execute_batch(UNCONFIRMED_MIGRATION)
            .expect("unconfirmed binding upgrade");
        verify_sqlite(&conn).expect("current shape");
        conn.execute_batch("ROLLBACK").expect("crash before commit");
        assert_eq!(
            version(&rows(&conn).expect("rolled back")).expect("legacy retained"),
            Some(0)
        );
        conn.execute_batch(RETARGET_MIGRATION)
            .expect("committed upgrade");
        conn.execute_batch(CONTINUITY_MIGRATION)
            .expect("committed continuity upgrade");
        conn.execute_batch(AUTHORITY_MIGRATION)
            .expect("committed authority upgrade");
        conn.execute_batch(FINISH_MIGRATION)
            .expect("committed finish upgrade");
        conn.execute_batch(PROVISIONAL_MIGRATION)
            .expect("committed provisional proof upgrade");
        conn.execute_batch(UNCONFIRMED_MIGRATION)
            .expect("committed unconfirmed binding upgrade");
        verify_sqlite(&conn).expect("upgraded");
        conn.execute_batch("DROP TRIGGER subtitle_translation_mutate")
            .expect("partial shape");
        assert!(version(&rows(&conn).expect("partial")).is_err());
    }
    #[test]
    fn provisional_upgrade_keeps_finish_assets_as_full_digest_proofs() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
        conn.execute_batch(SCHEMA_PRE_PROVISIONAL)
            .expect("published finish shape");
        conn.execute_batch("INSERT INTO subtitle_translation_operations(id,recipe_key,file_id,source_json,profile_json,audio_index,spoken_language,duration_ms,target_node_id,operation_epoch,view_revision,state,stopped,created_at_ms,updated_at_ms) VALUES('op','key',1,'{}','{}',0,'de',1000,'worker',1,1,'partial',0,1,1); INSERT INTO subtitle_translation_assets(id,operation_id,file_id,source_json,source_sha256,profile_json,profile_id,audio_index,spoken_language,duration_ms,core_count,created_at_ms,last_read_at_ms) VALUES('asset','op',1,'{}',printf('%064d',1),'{}',printf('%064d',2),0,'de',1000,1,1,1); INSERT INTO subtitle_translation_source_bindings(operation_id,operation_epoch,node_id,boot_id,local_identity,source_sha256,verified_at_ms) VALUES('op',1,'worker','boot','held',printf('%064d',1),1);").expect("finish rows");
        verify_provisional_predecessor(&conn).expect("exact finish shape");
        conn.execute_batch("BEGIN").expect("transaction");
        conn.execute_batch(PROVISIONAL_MIGRATION).expect("upgrade");
        verify_sqlite_at(&conn, SQLITE_PROVISIONAL_SCHEMA).expect("provisional shape");
        conn.execute_batch("ROLLBACK").expect("crash rollback");
        assert_eq!(
            version(&rows(&conn).expect("shape")).expect("finish retained"),
            Some(4)
        );
        conn.execute_batch(PROVISIONAL_MIGRATION)
            .expect("committed upgrade");
        verify_sqlite_at(&conn, SQLITE_PROVISIONAL_SCHEMA).expect("provisional shape");
        assert!(verify_provisional_predecessor(&conn).is_err());
        let proof: (String, Option<String>, String) = conn
            .query_row(
                "SELECT a.source_proof_kind,a.promoted_sha256,b.source_proof_kind FROM subtitle_translation_assets a JOIN subtitle_translation_source_bindings b ON b.operation_id=a.operation_id",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("upgraded rows");
        assert_eq!(proof, ("sha256".into(), None, "sha256".into()));
        assert!(conn
            .execute(
                "UPDATE subtitle_translation_assets SET promoted_sha256=printf('%064d',3)",
                []
            )
            .is_err());
        conn.execute(
            "UPDATE subtitle_translation_assets SET source_proof_kind='local',promoted_sha256=printf('%064d',3)",
            [],
        )
        .expect("a provisional key may be promoted");
        let partial = rusqlite::Connection::open_in_memory().expect("partial fixture");
        partial.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
        partial
            .execute_batch(SCHEMA_PRE_PROVISIONAL)
            .expect("finish shape");
        partial
            .execute_batch(
                PROVISIONAL_MIGRATION
                    .split("-- next statement")
                    .next()
                    .expect("first provisional statement"),
            )
            .expect("one column only");
        assert!(version(&rows(&partial).expect("shape")).is_err());
    }
    #[test]
    fn unconfirmed_upgrade_keeps_every_binding_confirmed() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
        conn.execute_batch(SCHEMA_PRE_UNCONFIRMED)
            .expect("published provisional shape");
        conn.execute_batch("INSERT INTO subtitle_translation_operations(id,recipe_key,file_id,source_json,profile_json,audio_index,spoken_language,duration_ms,target_node_id,operation_epoch,view_revision,state,stopped,created_at_ms,updated_at_ms) VALUES('op','key',1,'{}','{}',0,'de',1000,'worker',1,1,'partial',0,1,1); INSERT INTO subtitle_translation_source_bindings(operation_id,operation_epoch,node_id,boot_id,local_identity,source_sha256,source_proof_kind,verified_at_ms) VALUES('op',1,'worker','boot','held',printf('%064d',1),'local',1);").expect("provisional rows");
        verify_unconfirmed_predecessor(&conn).expect("exact provisional shape");
        assert!(verify_sqlite(&conn).is_err(), "not yet the current shape");
        conn.execute_batch("BEGIN").expect("transaction");
        conn.execute_batch(UNCONFIRMED_MIGRATION).expect("upgrade");
        verify_sqlite(&conn).expect("unconfirmed shape");
        conn.execute_batch("ROLLBACK").expect("crash rollback");
        assert_eq!(
            version(&rows(&conn).expect("shape")).expect("provisional retained"),
            Some(5)
        );
        conn.execute_batch(UNCONFIRMED_MIGRATION)
            .expect("committed upgrade");
        verify_sqlite(&conn).expect("current shape");
        assert!(verify_unconfirmed_predecessor(&conn).is_err());
        // An earlier binary's binding, and every existing one, is confirmed:
        // it was bound after a complete hash.
        let state: Option<String> = conn
            .query_row(
                "SELECT unconfirmed FROM subtitle_translation_source_bindings",
                [],
                |row| row.get(0),
            )
            .expect("upgraded binding");
        assert_eq!(state, None);
        conn.execute(
            "INSERT INTO subtitle_translation_source_bindings(operation_id,operation_epoch,node_id,boot_id,local_identity,source_sha256,verified_at_ms) VALUES('op',2,'worker','boot','held',printf('%064d',1),2)",
            [],
        )
        .expect("an earlier binary's insert omits the column");
        assert!(conn
            .execute(
                "UPDATE subtitle_translation_source_bindings SET unconfirmed='maybe'",
                []
            )
            .is_err());
        conn.execute(
            "UPDATE subtitle_translation_source_bindings SET unconfirmed='published' WHERE operation_epoch=1",
            [],
        )
        .expect("a resumed boot's binding may publish unconfirmed");
    }
    #[test]
    fn continuity_upgrade_preserves_pre_continuity_shape_until_atomic_commit() {
        let conn = rusqlite::Connection::open_in_memory().expect("fixture");
        conn.execute_batch("CREATE TABLE files(id INTEGER,size INTEGER,mtime INTEGER); CREATE TABLE background_jobs(kind TEXT,state TEXT,payload_json TEXT,revision INTEGER,last_error_code TEXT);").expect("dependencies");
        conn.execute_batch(SCHEMA_PRE_CONTINUITY)
            .expect("published retarget shape");
        assert_eq!(
            version(&rows(&conn).expect("shape")).expect("recognized"),
            Some(1)
        );
        assert!(!continuity_already_applied(&conn).expect("pending"));
        conn.execute_batch("BEGIN").expect("transaction");
        conn.execute_batch(CONTINUITY_MIGRATION).expect("upgrade");
        assert_eq!(
            version(&rows(&conn).expect("shape")).expect("continuity shape"),
            Some(2)
        );
        conn.execute_batch("ROLLBACK").expect("crash rollback");
        assert_eq!(
            version(&rows(&conn).expect("shape")).expect("recognized old"),
            Some(1)
        );
        conn.execute_batch(CONTINUITY_MIGRATION)
            .expect("commit upgrade");
        assert!(continuity_already_applied(&conn).expect("exact replay"));
        conn.execute_batch("DROP TRIGGER subtitle_translation_capture_continuity")
            .expect("partial fixture");
        assert!(version(&rows(&conn).expect("shape")).is_err());
    }
}
