//! Generated HDR10+ per file: the per-shot ST 2094-40 messages a Dolby
//! Vision title's scan wrote, replicated so any node serves them.
//!
//! An additive extension in the `playback_device_caps` pattern: its own
//! marker, revision-tagged object names, no schema version bump on either
//! store. Rows are fenced to the file identity (`size`, `mtime`) and scan
//! version they were made from; readers join the current `files` row and the
//! current version, so nothing stale is served.
use serde::{Deserialize, Serialize};

use crate::error::StoreError;
use crate::transcode::hdr10plus_scan::GeneratedShot;

pub(crate) const SCHEMA: &str = include_str!("hdr10plus_generated.sql");

/// Every object revision 1 owns, sorted.
pub(crate) const OBJECT_NAMES: [&str; 2] = ["hdr10plus_generated_r1", "hdr10plus_generated_schema"];

/// Largest encoded shot list a row keeps. A three-hour title pooled to at
/// least 24 pictures a shot has under 11 000 shots at about 110 bytes each.
pub const MAX_SHOTS_BYTES: usize = 8 * 1024 * 1024;

/// Titles worth scanning: Dolby Vision with an HDR10 base (Profile 7, or 8
/// with compatibility 1 or 6), not already HDR10+ (those carry their own),
/// observed to carry no authored HDR10+ for their current identity
/// ([`super::hdr10plus_authored`]: a title not yet observed waits, so a
/// hybrid's own metadata is never replaced), and with no row for their
/// current identity and this scan version.
pub(crate) const CANDIDATES: &str =
    "SELECT f.id, f.path, f.size, f.mtime, COALESCE(f.probe_json, '') AS probe_json FROM files f \
     WHERE f.dv_profile IN (7, 8) AND f.dv_bl_compat_id IN (1, 6) \
       AND COALESCE(f.hdr_format, '') <> 'HDR10+' AND f.id > $1 \
       AND COALESCE(instr(f.probe_json, 'plurx_dv_layers_v1'), 0) = 0 \
       AND EXISTS (SELECT 1 FROM hdr10plus_authored_r1 a WHERE a.file_id = f.id \
           AND a.size = f.size AND a.mtime = f.mtime AND a.authored = 0) \
       AND NOT EXISTS (SELECT 1 FROM hdr10plus_generated_r1 g WHERE g.file_id = f.id \
           AND g.size = f.size AND g.mtime = f.mtime AND g.version = $2) \
     ORDER BY f.id LIMIT $3";

/// Record a scan, fenced to the file identity it read: a file replaced since
/// writes nothing.
pub(crate) const UPSERT: &str = "INSERT INTO hdr10plus_generated_r1(file_id, size, mtime, version, digest, time_base, shots, failure, updated_at) \
     SELECT f.id, f.size, f.mtime, $1, $2, $3, $4, $5, $6 FROM files f \
     WHERE f.id = $7 AND f.size = $8 AND f.mtime = $9 \
     ON CONFLICT(file_id) DO UPDATE SET size = excluded.size, mtime = excluded.mtime, \
       version = excluded.version, digest = excluded.digest, time_base = excluded.time_base, \
       shots = excluded.shots, failure = excluded.failure, updated_at = excluded.updated_at";

/// The current, successful scan of one file at one scan version.
pub(crate) const CURRENT: &str = "SELECT g.file_id, g.size, g.mtime, g.version, g.digest, g.time_base, g.shots, g.failure \
     FROM hdr10plus_generated_r1 g JOIN files f ON f.id = g.file_id AND f.size = g.size AND f.mtime = g.mtime \
     WHERE g.file_id = $1 AND g.version = $2 AND g.failure IS NULL";

/// One file's scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hdr10PlusGeneration {
    pub file_id: i64,
    pub size: i64,
    pub mtime: i64,
    /// [`crate::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION`].
    pub version: String,
    /// SHA-256 over the shots, hex; empty for a failed scan.
    pub digest: String,
    /// Seconds per tick of the shots' presentation times.
    pub time_base: (u32, u32),
    pub shots: Vec<GeneratedShot>,
    /// Why the scan produced nothing, for a failed one.
    pub failure: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct StoredShot(i64, i64, String);

impl Hdr10PlusGeneration {
    /// The message for the source picture presenting at `pts` (the scan's
    /// time base): its shot's, `[first_pts, end_pts)`, or none past every
    /// shot.
    pub fn payload_at(&self, pts: i64) -> Option<std::sync::Arc<[u8]>> {
        let index = self
            .shots
            .partition_point(|shot| shot.first_pts <= pts)
            .checked_sub(1)?;
        let shot = &self.shots[index];
        (pts < shot.end_pts).then(|| std::sync::Arc::from(shot.payload.as_slice()))
    }

    /// A successful scan, with its digest computed over the shots.
    pub fn succeeded(
        file_id: i64,
        size: i64,
        mtime: i64,
        version: &str,
        time_base: (u32, u32),
        shots: Vec<GeneratedShot>,
    ) -> Self {
        let mut generation = Self {
            file_id,
            size,
            mtime,
            version: version.to_owned(),
            digest: String::new(),
            time_base,
            shots,
            failure: None,
        };
        generation.digest = generation.shots_digest();
        generation
    }

    /// A failed scan, kept so it is not retried for this identity.
    pub fn failed(file_id: i64, size: i64, mtime: i64, version: &str, why: &str) -> Self {
        Self {
            file_id,
            size,
            mtime,
            version: version.to_owned(),
            digest: String::new(),
            time_base: (1, 1),
            shots: Vec::new(),
            failure: Some(why.chars().take(1000).collect()),
        }
    }

    /// SHA-256 over every shot's interval and message, in order.
    pub fn shots_digest(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(self.version.as_bytes());
        hash.update(self.time_base.0.to_le_bytes());
        hash.update(self.time_base.1.to_le_bytes());
        for shot in &self.shots {
            hash.update(shot.first_pts.to_le_bytes());
            hash.update(shot.end_pts.to_le_bytes());
            hash.update((shot.payload.len() as u64).to_le_bytes());
            hash.update(&shot.payload);
        }
        hex::encode(hash.finalize())
    }

    pub(crate) fn time_base_text(&self) -> String {
        format!("{}/{}", self.time_base.0, self.time_base.1)
    }

    pub(crate) fn shots_text(&self) -> Result<String, StoreError> {
        let stored: Vec<StoredShot> = self
            .shots
            .iter()
            .map(|shot| StoredShot(shot.first_pts, shot.end_pts, hex::encode(&shot.payload)))
            .collect();
        let text =
            serde_json::to_string(&stored).map_err(|e| StoreError::Database(e.to_string()))?;
        if text.len() > MAX_SHOTS_BYTES {
            return Err(StoreError::Database(
                "generated HDR10+ shot list too large".into(),
            ));
        }
        Ok(text)
    }

    /// Rebuild a row, refusing one that does not hold together (its digest
    /// must match its shots).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn from_row(
        file_id: i64,
        size: i64,
        mtime: i64,
        version: String,
        digest: String,
        time_base: &str,
        shots: &str,
        failure: Option<String>,
    ) -> Result<Self, StoreError> {
        let bad =
            |why: &str| StoreError::Database(format!("generated HDR10+ row {file_id}: {why}"));
        let (num, den) = time_base.split_once('/').ok_or_else(|| bad("time base"))?;
        let time_base = (
            num.parse::<u32>().map_err(|_| bad("time base"))?,
            den.parse::<u32>().map_err(|_| bad("time base"))?,
        );
        let stored: Vec<StoredShot> = serde_json::from_str(shots).map_err(|_| bad("shots"))?;
        let shots = stored
            .into_iter()
            .map(|StoredShot(first_pts, end_pts, payload)| {
                Ok(GeneratedShot {
                    first_pts,
                    end_pts,
                    payload: hex::decode(payload).map_err(|_| bad("payload"))?,
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let generation = Self {
            file_id,
            size,
            mtime,
            version,
            digest,
            time_base,
            shots,
            failure,
        };
        if generation.failure.is_none() && generation.digest != generation.shots_digest() {
            return Err(bad("digest does not match its shots"));
        }
        Ok(generation)
    }
}

/// `'a','b',…` over [`OBJECT_NAMES`], for an exact `IN` list.
pub(crate) fn object_name_list() -> String {
    OBJECT_NAMES
        .iter()
        .map(|name| format!("'{name}'"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The extension's canonical objects, over a stand-in `files` table.
pub(crate) fn schema_objects() -> Result<Vec<(String, String)>, StoreError> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE files(id INTEGER PRIMARY KEY);")?;
    conn.execute_batch(SCHEMA)?;
    let mut query = conn.prepare(&format!(
        "SELECT name,sql FROM sqlite_master WHERE name IN ({}) ORDER BY name",
        object_name_list()
    ))?;
    let rows = query
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// The statements a replicated install runs, in order.
#[cfg(feature = "hiqlite-store")]
pub(crate) fn statements() -> impl Iterator<Item = &'static str> {
    SCHEMA
        .split("-- next statement\n")
        .filter(|sql| !sql.trim().is_empty())
}

/// SQLite: install after `migrate`, idempotently; a partial or mutated shape
/// is refused rather than repaired.
pub(crate) fn install_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let expected = schema_objects()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(SCHEMA)
        .map_err(|e| StoreError::Migration(format!("installing generated HDR10+: {e}")))?;
    tx.commit()?;
    if sqlite_shape(conn, &expected)? {
        return Ok(());
    }
    Err(StoreError::Migration(
        "generated HDR10+ extension did not settle".into(),
    ))
}

fn sqlite_shape(
    conn: &rusqlite::Connection,
    expected: &[(String, String)],
) -> Result<bool, StoreError> {
    let mut query = conn.prepare(&format!(
        "SELECT name,COALESCE(sql,'') FROM sqlite_master WHERE name IN ({}) ORDER BY name",
        object_name_list()
    ))?;
    let installed = query
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    if installed.is_empty() {
        return Ok(false);
    }
    if installed != expected {
        return Err(StoreError::Migration(
            "generated HDR10+ extension has incompatible shape".into(),
        ));
    }
    let marker: i64 = conn.query_row(
        "SELECT count(*) FROM hdr10plus_generated_schema WHERE singleton=1 AND version>=1",
        [],
        |row| row.get(0),
    )?;
    if marker != 1 {
        return Err(StoreError::Migration(
            "generated HDR10+ marker missing".into(),
        ));
    }
    Ok(true)
}
