//! One-release bridge for writers which still use the legacy subtitle switches.
//! Both Store backends install it before switching the first live-work predicate.
use crate::error::StoreError;

const KEYS: &str = "('subtitles.automatic','subtitles.text_translation.config.v1','subtitles.translation.config.v1','subtitles.transcription.managed.v1','subtitles.transcription.config')";
pub(super) const SHAPE_SQL: &str =
    "SELECT name,sql FROM sqlite_master WHERE name GLOB 'ai_subtitle_compat_*' ORDER BY name";
pub(super) const BEGIN_MIRROR: &str =
    "UPDATE ai_subtitle_compat_state SET mirroring=1 WHERE singleton=1";
pub(super) const END_MIRROR: &str =
    "UPDATE ai_subtitle_compat_state SET mirroring=0 WHERE singleton=1";

const INPUTS: &str = concat!(
    r#"CREATE VIEW ai_subtitle_compat_inputs AS
WITH legacy AS (SELECT
 coalesce((SELECT value='true' FROM settings WHERE key='subtitles.automatic'),1) AS download,
 EXISTS(SELECT 1 FROM settings WHERE key='subtitles.text_translation.config.v1'
    AND CASE WHEN json_valid(value) THEN json_extract(value,'$.version')=1 AND json_type(value,'$.enabled')='true' ELSE 0 END) AS text_on,
 EXISTS(SELECT 1 FROM settings WHERE key='subtitles.translation.config.v1'
    AND CASE WHEN json_valid(value) THEN json_extract(value,'$.version')=1 AND json_type(value,'$.enabled')='true' ELSE 0 END) AS speech,
 "#,
    super::background_jobs::subtitle_managed_admission!(),
    r#" AS managed)
SELECT download,text_on,speech,managed,managed AND EXISTS(SELECT 1 FROM settings
 WHERE key='subtitles.transcription.managed.v1' AND CASE WHEN json_valid(value)
 THEN json_type(value,'$.interval_mins')='integer' AND json_extract(value,'$.interval_mins')>0 ELSE 0 END) AS scheduled
FROM legacy"#
);

const STATE: &str = "CREATE TABLE ai_subtitle_compat_state (
 singleton INTEGER PRIMARY KEY CHECK(singleton=1), mirroring INTEGER NOT NULL CHECK(mirroring IN(0,1)),
 download INTEGER NOT NULL,text_on INTEGER NOT NULL,speech INTEGER NOT NULL,managed INTEGER NOT NULL,scheduled INTEGER NOT NULL) STRICT";

const INITIALIZE: &str = "INSERT INTO ai_subtitle_compat_state
 SELECT 1,0,download,text_on,speech,managed,scheduled FROM ai_subtitle_compat_inputs";

const DOCUMENT: &str = "CREATE VIEW ai_subtitle_compat_document AS SELECT json_object('version',1,
 'download_match',json(iif(download,'true','false')),'translate_text',json(iif(text_on,'true','false')),
 'from_audio',json(iif(speech OR managed,'true','false')),'ahead_of_time',json(iif(scheduled,'true','false')),
 'who','everyone','quality','balanced') AS value FROM ai_subtitle_compat_state WHERE singleton=1";

// A pristine cluster has no policy to fold. It stays empty for the backup
// importer, which folds a legacy-only source after proving exact row parity.
pub(super) fn seed() -> String {
    format!(
        "INSERT INTO settings(key,value,updated_at)
 SELECT 'subtitles.ai.v1',value,(SELECT max(updated_at) FROM settings WHERE key IN {KEYS})
 FROM ai_subtitle_compat_document WHERE EXISTS(SELECT 1 FROM settings WHERE key IN {KEYS})
 ON CONFLICT(key) DO NOTHING"
    )
}

fn objects() -> Vec<String> {
    let mut sql = vec![STATE.into(), INPUTS.into(), DOCUMENT.into()];
    // A legacy writer may edit one switch while the current admin has independently
    // set another. Propagate only the facets whose legacy inputs changed.
    sql.push(format!(r#"CREATE TRIGGER ai_subtitle_compat_publish
 AFTER UPDATE OF download,text_on,speech,managed,scheduled ON ai_subtitle_compat_state WHEN NEW.mirroring=0 BEGIN
 INSERT INTO settings(key,value,updated_at)
 SELECT 'subtitles.ai.generation.v1','1',updated_at FROM settings
 WHERE key='subtitles.ai.v1' AND CASE WHEN json_valid(value) THEN json_extract(value,'$.version')=1 ELSE 0 END
 ON CONFLICT(key) DO UPDATE SET value=CASE WHEN CAST(CAST(settings.value AS INTEGER) AS TEXT)=settings.value AND CAST(settings.value AS INTEGER) BETWEEN 0 AND 9223372036854775806
 THEN CAST(CAST(settings.value AS INTEGER)+1 AS TEXT) ELSE RAISE(ABORT,'invalid AI subtitle generation') END;
 UPDATE settings SET value=json_patch(json_patch(json_patch(json_patch(value,
  iif(OLD.download!=NEW.download,json_object('download_match',json(iif(NEW.download,'true','false'))),'{{}}')),
  iif(OLD.text_on!=NEW.text_on,json_object('translate_text',json(iif(NEW.text_on,'true','false'))),'{{}}')),
  iif(OLD.speech!=NEW.speech OR OLD.managed!=NEW.managed,json_object('from_audio',json(iif(NEW.speech OR NEW.managed,'true','false'))),'{{}}')),
  iif(OLD.scheduled!=NEW.scheduled,json_object('ahead_of_time',json(iif(NEW.scheduled,'true','false'))),'{{}}')),
  updated_at=max(updated_at,coalesce((SELECT max(updated_at) FROM settings WHERE key IN {KEYS}),0))
 WHERE key='subtitles.ai.v1' AND CASE WHEN json_valid(value) THEN json_extract(value,'$.version')=1 ELSE 0 END
 AND (OLD.download!=NEW.download OR OLD.text_on!=NEW.text_on OR OLD.speech!=NEW.speech OR OLD.managed!=NEW.managed OR OLD.scheduled!=NEW.scheduled);
 {};
 END"#,seed()));
    for (name, event, row) in [
        ("insert", "INSERT", "NEW"),
        ("update", "UPDATE OF value", "NEW"),
        ("delete", "DELETE", "OLD"),
    ] {
        let changed = if name == "update" {
            " AND OLD.value IS NOT NEW.value"
        } else {
            ""
        };
        sql.push(format!("CREATE TRIGGER ai_subtitle_compat_{name} AFTER {event} ON settings WHEN {row}.key IN {KEYS}{changed} BEGIN
 UPDATE ai_subtitle_compat_state SET (download,text_on,speech,managed,scheduled)=(SELECT download,text_on,speech,managed,scheduled FROM ai_subtitle_compat_inputs) WHERE singleton=1;
 END"));
    }
    sql
}

pub(super) fn installed(shape: &[(String, String)]) -> Result<bool, StoreError> {
    if shape.is_empty() {
        return Ok(false);
    }
    let expected = objects();
    if expected.len() == shape.len()
        && expected
            .iter()
            .all(|sql| shape.iter().any(|(_, stored)| stored == sql))
    {
        return Ok(true);
    }
    Err(StoreError::Migration(
        "incompatible AI subtitle legacy settings bridge".into(),
    ))
}

pub(super) fn install_statements() -> Vec<String> {
    let mut sql = objects();
    sql.push(INITIALIZE.into());
    sql.push(seed());
    sql
}

fn sqlite_installed(conn: &rusqlite::Connection) -> Result<bool, StoreError> {
    let shape = conn
        .prepare(SHAPE_SQL)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    installed(&shape)
}

pub(super) fn verify_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if sqlite_installed(conn)? && conn.query_row("SELECT EXISTS(SELECT 1 FROM ai_subtitle_compat_state WHERE singleton=1 AND mirroring=0)",[],|r|r.get::<_,bool>(0))? { return Ok(()) }
    Err(StoreError::Migration(
        "incomplete AI subtitle legacy settings bridge".into(),
    ))
}

pub(super) fn install_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    if !sqlite_installed(conn)? {
        for sql in install_statements() {
            conn.execute_batch(&sql)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{
        ai_subtitles::{SETTINGS_GENERATION_KEY, SETTINGS_KEY},
        SqliteStore,
    };
    use rusqlite::params;
    use serde_json::{json, Value};

    const SPEECH: &str = "subtitles.translation.config.v1";

    fn put(conn: &rusqlite::Connection, key: &str, value: &str) {
        conn.execute("INSERT INTO settings(key,value,updated_at) VALUES(?1,?2,1) ON CONFLICT(key) DO UPDATE SET value=excluded.value",params![key,value]).expect("write fixture setting");
    }
    fn value(conn: &rusqlite::Connection, key: &str) -> String {
        conn.query_row("SELECT value FROM settings WHERE key=?1", [key], |r| {
            r.get(0)
        })
        .expect("read fixture setting")
    }
    fn policy(conn: &rusqlite::Connection) -> Value {
        serde_json::from_str(&value(conn, SETTINGS_KEY)).expect("decode stored AI subtitle policy")
    }

    #[test]
    fn first_ai_authority_switch_folds_legacy_settings_and_accepts_rolling_edits() {
        let conn = SqliteStore::open_migrated_through(144)
            .expect("open SQLite at the last legacy policy migration");
        put(&conn, SPEECH, r#"{"version":1,"enabled":true}"#);
        conn.execute_batch(r#"INSERT INTO users(id,username,password_hash,is_admin) VALUES(1,'admin','hash',1);
 INSERT INTO libraries(id,name,kind,paths) VALUES(1,'movies','movies','["/media"]');
 INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,1,'movie','Movie','Movie');
 INSERT INTO files(id,item_id,path,size,mtime,probe_json) VALUES(1,1,'/media/movie',100,20,'{}');
 INSERT INTO subtitle_translation_operations(id,recipe_key,file_id,source_json,profile_json,audio_index,spoken_language,duration_ms,target_node_id,operation_epoch,view_revision,state,stopped,preparation_job_id,created_at_ms,updated_at_ms)
 VALUES('op','recipe',1,'{"source_size":100,"source_mtime":20}','{}',0,'de',60000,'node',1,1,'checking_source',0,'prep',0,0);
 INSERT INTO subtitle_translation_demands(id,operation_id,operation_epoch,user_id,playback_id,generation,position_ms,playback_rate,paused,expires_at_ms,created_at_ms,updated_at_ms)
 VALUES('d','op',1,1,'viewer',1,0,1,0,60000,0,0);
 INSERT INTO background_jobs(id,kind,payload_version,payload_json,dedupe_key,priority,state,not_before_ms,created_at_ms,updated_at_ms)
 VALUES('prep','subtitle_translation_prepare',1,'{"kind":"subtitle_translation_prepare","operation_id":"op","operation_epoch":1,"file_id":1,"target_node_id":"node"}','prep',0,'queued',0,0,0);
 INSERT INTO dispatch_turn_attempt(singleton,owner,work,keys_json,now_ms,queued_ms,allowed) VALUES(1,'job','prep','[]',10,0,0);"#).expect("seed legacy subtitle demand and its queued job");
        let held = || {
            conn.query_row(
                "SELECT count(*) FROM dispatch_turn_translation_viewer WHERE job_id='prep'",
                [],
                |r| r.get::<_, i64>(0),
            )
            .expect("count admitted viewer jobs")
        };
        assert_eq!(
            held(),
            1,
            "the published policy recognizes this active demand"
        );
        SqliteStore::apply_next_migration_for_test(&conn)
            .expect("apply the first unified subtitle policy migration");
        assert_eq!(
            held(),
            1,
            "the first new authority is active before daemon initialization"
        );
        assert_eq!(policy(&conn)["from_audio"], true);
        let admin = json!({"version":1,"who":"admins","quality":"best","from_audio":true,"download_match":true,"ahead_of_time":true,"translate_text":false});
        put(&conn, SETTINGS_KEY, &admin.to_string());
        put(&conn, SPEECH, r#"{"version":1,"enabled":false}"#);
        assert_eq!(
            held(),
            0,
            "a previous-release writer revokes held-job authority"
        );
        let mut expected = admin.clone();
        expected["from_audio"] = false.into();
        assert_eq!(policy(&conn), expected);
        assert_eq!(value(&conn, SETTINGS_GENERATION_KEY), "1");

        put(
            &conn,
            "subtitles.transcription.managed.v1",
            r#"{"version":1,"mode":"managed","enabled":true,"interval_mins":30,"legacy_snapshot":{}}"#,
        );
        assert_eq!(policy(&conn)["from_audio"], false);
        put(&conn, "subtitles.transcription.config", "{}");
        assert_eq!(policy(&conn)["from_audio"], true);
        assert_eq!(policy(&conn)["ahead_of_time"], true);
        put(
            &conn,
            "subtitles.transcription.config",
            r#"{"enabled":true}"#,
        );
        assert_eq!(policy(&conn)["from_audio"], false);
        assert_eq!(policy(&conn)["ahead_of_time"], false);
        assert_eq!(policy(&conn)["who"], "admins");
    }

    #[test]
    fn forward_ai_authority_repair_preserves_an_existing_operator_choice() {
        // Reproduce a database that had the old v145..149 objects, before the
        // compatibility bridge existed. The repair only needs its settings KV.
        let conn =
            rusqlite::Connection::open_in_memory().expect("open in-memory settings database");
        conn.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY,value TEXT NOT NULL,updated_at INTEGER NOT NULL) STRICT; PRAGMA user_version=149").expect("create the legacy settings table");
        put(&conn, SPEECH, r#"{"version":1,"enabled":true}"#);
        let explicit = json!({"version":1,"who":"admins","quality":"fast","from_audio":false,"download_match":false,"ahead_of_time":false,"translate_text":false});
        put(&conn, SETTINGS_KEY, &explicit.to_string());
        SqliteStore::apply_next_migration_for_test(&conn)
            .expect("apply the forward subtitle policy repair");
        assert_eq!(policy(&conn), explicit);
        put(
            &conn,
            "subtitles.text_translation.config.v1",
            r#"{"version":1,"enabled":true}"#,
        );
        assert_eq!(policy(&conn)["translate_text"], true);
        assert_eq!(policy(&conn)["from_audio"], false);
        assert_eq!(value(&conn, SETTINGS_GENERATION_KEY), "1");
        install_sqlite(&conn).expect("reinstall subtitle policy compatibility SQL");
        assert_eq!(value(&conn, SETTINGS_GENERATION_KEY), "1");
    }

    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn rolling_ai_settings_use_replayable_sql() {
        for sql in install_statements() {
            crate::store::hiqlite::validate_sql(&sql)
                .expect("compatibility SQL must be replayable in Hiqlite");
        }
    }
}
