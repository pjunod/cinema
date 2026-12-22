//! Capacity authority carried by the SAME successful planning statement as the
//! source and raw settings. Catalog presence or parser-valid intent alone is not
//! proof of an installed settings protocol. No cache survives a failed read.
use std::collections::BTreeMap;

use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::error::StoreError;
use crate::resource_settings::{ReadState, ResourceSettings, StoredLimit};

use super::{keys, resource_settings_schema::OBJECTS};

#[cfg(test)]
mod tests;

pub(super) const CAPACITY_KEYS: [&str; 4] = [
    keys::MAX_HW_SESSIONS,
    keys::SW_POOL_THREADS,
    keys::MAX_HW_SESSIONS_PROVENANCE,
    keys::SW_POOL_THREADS_PROVENANCE,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum CapacityInstallation {
    Ready {
        revision: i64,
    },
    Absent,
    Unrecognized,
    InvalidMarker,
    /// The successful fallback cannot inspect the optional marker, even when
    /// its catalog happens to match after a concurrent installation/restore.
    UnverifiedMarker,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PlanningCapacity {
    pub installation: CapacityInstallation,
    pub saved_modes: ResourceSettings,
    pub verified_modes: ResourceSettings,
    /// Versioned admission identity, not recipe-content identity. Includes raw
    /// presence/bytes, shape and marker, so equal generation after restore does
    /// not alias another resource authority.
    pub binding: [u8; 32],
}

impl PlanningCapacity {
    /// Conservative construction for synthetic/unverified snapshots. This
    /// cannot turn a companion record into installation authority.
    pub fn unverified(values: &BTreeMap<String, String>) -> Self {
        Self::from_statement(values, "[]", None)
    }

    pub(super) fn from_statement(
        values: &BTreeMap<String, String>,
        catalog: &str,
        marker: Option<&str>,
    ) -> Self {
        let shape = serde_json::from_str::<Vec<(String, String, String, Option<String>)>>(catalog);
        let shape_matches = shape.as_ref().is_ok_and(|rows| {
            rows.len() == OBJECTS.len()
                && OBJECTS.iter().all(|(name, sql)| {
                    rows.iter().any(|(n, kind, table, body)| {
                        n == name
                            && kind
                                == if *name == "resource_settings_schema" {
                                    "table"
                                } else {
                                    "trigger"
                                }
                            && table
                                == if *name == "resource_settings_schema" {
                                    "resource_settings_schema"
                                } else {
                                    "settings"
                                }
                            && body
                                .as_deref()
                                .is_some_and(|body| body.trim_end_matches(';') == *sql)
                    })
                })
        });
        // JSON emitted by fixed SQL preserves integer types and row cardinality;
        // invalid storage classes become null, never a lossy integer cast.
        let revision = marker
            .and_then(|raw| serde_json::from_str::<Vec<(i64, i64, i64, bool)>>(raw).ok())
            .filter(|rows| rows.len() == 1)
            .and_then(|rows| {
                let (singleton, version, revision, unclaimed) = rows[0];
                (singleton == 1 && version == 1 && revision >= 0 && unclaimed).then_some(revision)
            });
        let installation = if shape.as_ref().is_ok_and(Vec::is_empty) {
            CapacityInstallation::Absent
        } else if !shape_matches {
            CapacityInstallation::Unrecognized
        } else if let Some(revision) = revision {
            CapacityInstallation::Ready { revision }
        } else if marker.is_some() {
            CapacityInstallation::InvalidMarker
        } else {
            CapacityInstallation::UnverifiedMarker
        };
        let saved_modes = ResourceSettings::from_snapshot(values);
        let verified_modes = if matches!(installation, CapacityInstallation::Ready { .. }) {
            saved_modes.clone()
        } else {
            let numeric_only = CAPACITY_KEYS[..2]
                .iter()
                .filter_map(|key| {
                    values
                        .get(*key)
                        .map(|value| ((*key).to_owned(), value.clone()))
                })
                .collect();
            ResourceSettings::from_snapshot(&numeric_only)
        };
        let raw: Vec<_> = CAPACITY_KEYS
            .iter()
            .map(|key| (*key, values.get(*key)))
            .collect();
        let encoded = serde_json::to_vec(&(
            "plurx:planning-capacity:v1",
            raw,
            &installation,
            catalog,
            marker,
        ))
        .expect("capacity read identity serializes");
        Self {
            installation,
            saved_modes,
            verified_modes,
            binding: Sha256::digest(encoded).into(),
        }
    }

    /// Uses ONLY verified Automatic to ignore the rollback cache. Unknown
    /// installation retains legacy numeric/zero semantics; this is not a grant
    /// of learned expansion, even when the stored mode is Automatic.
    pub fn admission_value<'a>(
        &self,
        values: &'a BTreeMap<String, String>,
        key: &str,
    ) -> Option<&'a str> {
        let limit: Option<&StoredLimit> = match key {
            keys::MAX_HW_SESSIONS => Some(&self.verified_modes.hardware_sessions),
            keys::SW_POOL_THREADS => Some(&self.verified_modes.software_pool_threads),
            _ => None,
        };
        if limit.is_some_and(|limit| limit.state == ReadState::Automatic) {
            None
        } else {
            values.get(key).map(String::as_str)
        }
    }
}

pub(super) fn selected_keys(keys: &[&str]) -> Result<String, StoreError> {
    let mut all = keys.to_vec();
    all.extend(CAPACITY_KEYS);
    all.sort_unstable();
    all.dedup();
    super::selected_planning_keys_json(&all)
}

pub(super) fn bounded_key_sizes_fit(keys: &[&str]) -> bool {
    keys.len() <= super::PLANNING_SNAPSHOT_KEYS_MAX && keys.iter().all(|key| key.len() <= 256)
}

// SQLite's byte count includes NUL and measures UTF-8 rather than characters.
// These bound the projected payload, before Store-owned JSON decode. SQLite and
// replication may also allocate for execution and transport.
const SOURCE_BYTES_MAX: usize = 2 * 1024 * 1024;
const STREAM_JSON_BYTES_MAX: usize = 256 * 1024;
const DOWNLOADED_BYTES_MAX: usize = 1024 * 1024;
const SHORT_FIELD_BYTES_MAX: usize = 16 * 1024;
const STORED_TRACKS_MAX: usize = 32;
const STORED_TRACK_BYTES_MAX: usize = 64 * 1024;
const SETTING_VALUE_BYTES_MAX: usize = 32 * 1024;
const SETTINGS_JSON_BYTES_MAX: usize = 512 * 1024;

const SELECTED_SETTINGS: &str =
    "settings WHERE key IN (SELECT value FROM json_each((SELECT keys FROM input)))";
const ITEM_TITLE: &str = "(SELECT title FROM items WHERE items.id=files.item_id)";

/// The fallback mentions no optional table, including inside CASE expressions
/// that SQLite still resolves at prepare time.
pub(super) fn statement(file_cols: &str, fallback: bool) -> String {
    planning_statement(file_cols, fallback, false)
}

pub(super) fn bounded_statement(file_cols: &str, fallback: bool) -> String {
    planning_statement(file_cols, fallback, true)
}

fn planning_statement(file_cols: &str, fallback: bool, bounded: bool) -> String {
    let (checks, source, accepted) = if bounded {
        (
            bounded_checks(),
            "checked LEFT JOIN files ON files.id=checked.source_id AND checked.capacity_ok=1",
            "checked.capacity_ok",
        )
    } else {
        (
            String::new(),
            "files WHERE id=(SELECT file_id FROM input)",
            "1",
        )
    };
    // Refused rows carry the discriminator, with the guarded LEFT JOIN and
    // lazy CASE arms suppressing all large fields and aggregates.
    let guarded = |expression: &str| {
        if bounded {
            format!("CASE WHEN {accepted}=1 THEN {expression} END")
        } else {
            expression.to_owned()
        }
    };
    let evidence = evidence_projection_guarded(fallback, bounded, guarded);
    let settings = guarded(&format!(
        "(SELECT json_group_object(key,value) FROM {SELECTED_SETTINGS})"
    ));
    format!(
        "WITH input AS (SELECT $1 AS file_id,$2 AS keys){checks}
         SELECT {file_cols}, probe_json AS planning_probe,
         (SELECT generation FROM playback_input_generation WHERE singleton=1) AS planning_generation,
         {settings} AS planning_settings,
         {ITEM_TITLE} AS planning_item_title,
         {evidence},
         {accepted} AS planning_capacity_ok
         FROM {source}"
    )
}

fn bounded_checks() -> String {
    // Every variable-width FILE_COLS field except the merged captions is in
    // this list. The remaining fields are fixed-width in the strict schema.
    let fields = [
        ("path", SHORT_FIELD_BYTES_MAX),
        ("container", SHORT_FIELD_BYTES_MAX),
        ("video_codec", SHORT_FIELD_BYTES_MAX),
        ("video_profile", SHORT_FIELD_BYTES_MAX),
        ("hdr", SHORT_FIELD_BYTES_MAX),
        ("audio_streams", STREAM_JSON_BYTES_MAX),
        ("subtitle_streams", STREAM_JSON_BYTES_MAX),
        ("hdr_format", SHORT_FIELD_BYTES_MAX),
        ("video_codec_tag", SHORT_FIELD_BYTES_MAX),
        ("field_order", SHORT_FIELD_BYTES_MAX),
        ("luminance_source", SHORT_FIELD_BYTES_MAX),
        ("probe_json", SOURCE_BYTES_MAX),
    ];
    let mut field_checks = Vec::new();
    let mut source_bytes = Vec::new();
    for (column, limit) in fields {
        let bytes = format!("COALESCE(octet_length(files.{column}),0)");
        field_checks.push(format!("{bytes}<={limit}"));
        source_bytes.push(bytes);
    }
    let title_bytes =
        "COALESCE((SELECT octet_length(title) FROM items WHERE items.id=files.item_id),0)"
            .to_owned();
    field_checks.push(format!("{title_bytes}<={SHORT_FIELD_BYTES_MAX}"));
    source_bytes.push(title_bytes);
    let field_checks = field_checks.join(" AND ");
    let source_bytes = source_bytes.join("+");
    let settings_limit = super::PLANNING_SNAPSHOT_KEYS_MAX + 1;
    let track_limit = STORED_TRACKS_MAX + 1;
    format!(
        ", checked AS MATERIALIZED (
            SELECT files.id AS source_id, CASE WHEN {field_checks}
              AND octet_length(files.downloaded_subtitles)<={DOWNLOADED_BYTES_MAX}
              AND (
                SELECT count(*)<={STORED_TRACKS_MAX}
                  AND COALESCE(max(track_bytes),0)<={STORED_TRACK_BYTES_MAX}
                  AND {source_bytes} + CASE WHEN count(*)=0
                    THEN octet_length(files.downloaded_subtitles)
                    -- json()/json_each() can normalize JSON5 and escape
                    -- characters. Allow six output bytes per raw byte and
                    -- one separator per input byte plus track delimiters.
                    ELSE 7*(octet_length(files.downloaded_subtitles)+COALESCE(sum(track_bytes),0))+2
                    END <= {SOURCE_BYTES_MAX}
                FROM (
                  SELECT octet_length(track.caption_json)+octet_length(track.asset_id)+1 AS track_bytes
                  FROM subtitle_translation_stored_tracks track
                  WHERE track.file_id=files.id AND track.source_size=files.size AND track.source_mtime=files.mtime
                  LIMIT {track_limit}
                )
              )
              AND (
                SELECT count(*)<{settings_limit}
                  AND COALESCE(max(value_bytes),0)<={SETTING_VALUE_BYTES_MAX}
                  -- Each byte could encode as a six-byte escape. Reserve
                  -- object and key/value punctuation separately.
                  AND 2+COALESCE(sum(6*(key_bytes+value_bytes)+6),0)<={SETTINGS_JSON_BYTES_MAX}
                FROM (
                  SELECT octet_length(key) AS key_bytes,octet_length(value) AS value_bytes
                  FROM {SELECTED_SETTINGS} LIMIT {settings_limit}
                )
              )
              THEN 1 ELSE 0 END AS capacity_ok
            FROM files WHERE id=(SELECT file_id FROM input)
        )"
    )
}

/// Settings-only readers/importers need the same atomic proof, not a catalog
/// preflight whose result can race a later settings/marker read.
pub(super) fn settings_statement() -> String {
    let evidence = evidence_projection(false);
    format!("SELECT (SELECT json_group_object(key,value) FROM settings WHERE key IN \
        ('transcode.max_hw_sessions','transcode.software_pool_threads','transcode.max_hw_sessions.provenance','transcode.software_pool_threads.provenance')) AS planning_settings, {evidence}")
}

pub(super) fn verified_snapshot(
    encoded: &str,
    catalog: &str,
    marker: Option<&str>,
) -> Result<Option<crate::resource_settings::CapacitySnapshot>, StoreError> {
    let values =
        serde_json::from_str(encoded).map_err(|error| StoreError::Database(error.to_string()))?;
    let capacity = PlanningCapacity::from_statement(&values, catalog, marker);
    Ok(match capacity.installation {
        CapacityInstallation::Ready { revision } => {
            Some(crate::resource_settings::CapacitySnapshot { revision, values })
        }
        _ => None,
    })
}

fn evidence_projection(fallback: bool) -> String {
    evidence_projection_guarded(fallback, false, str::to_owned)
}

fn evidence_projection_guarded(
    fallback: bool,
    bounded: bool,
    guarded: impl Fn(&str) -> String,
) -> String {
    let catalog_limit = OBJECTS.len() + 1;
    let marker = if fallback {
        "NULL".to_owned()
    } else {
        let recognized = OBJECTS.iter().map(|(name, sql)| {
            let (kind, table) = if *name == "resource_settings_schema" {
                ("table", "resource_settings_schema")
            } else { ("trigger", "settings") };
            format!("(name='{name}' AND type='{kind}' AND tbl_name='{table}' AND rtrim(sql,';')='{}')", sql.replace('\'', "''"))
        }).collect::<Vec<_>>().join(" OR ");
        let shape = format!("(SELECT count(*) FROM sqlite_master WHERE name GLOB 'resource_settings_*')={} AND (SELECT count(*) FROM sqlite_master WHERE {recognized})={}", OBJECTS.len(), OBJECTS.len());
        format!("CASE WHEN {shape} THEN (SELECT json_group_array(json_array(\
            CASE WHEN typeof(capacity_marker.singleton)='integer' THEN capacity_marker.singleton END,\
            CASE WHEN typeof(capacity_marker.version)='integer' THEN capacity_marker.version END,\
            CASE WHEN typeof(capacity_marker.revision)='integer' THEN capacity_marker.revision END,\
            json(CASE WHEN capacity_marker.write_claim IS NULL THEN 'true' ELSE 'false' END))) \
          FROM (SELECT resource_marker.singleton,resource_marker.version,resource_marker.revision,resource_marker.write_claim FROM main.resource_settings_schema AS resource_marker LIMIT 2) AS capacity_marker) ELSE NULL END")
    };
    let length = if bounded { "octet_length" } else { "length" };
    let catalog = format!(
        "(SELECT json_group_array(json_array(
            CASE WHEN {length}(name)<=128 THEN name END,type,
            CASE WHEN {length}(tbl_name)<=128 THEN tbl_name END,
            CASE WHEN {length}(sql)<=4096 THEN sql END)) FROM
          (SELECT name,type,tbl_name,sql FROM sqlite_master WHERE name GLOB 'resource_settings_*' ORDER BY name,type,tbl_name,sql LIMIT {catalog_limit}))"
    );
    let catalog = guarded(&catalog);
    let marker = guarded(&marker);
    format!("{catalog} AS planning_capacity_catalog, {marker} AS planning_capacity_marker")
}

/// Restrict recovery to optional-marker name-resolution failures. In
/// particular busy/corruption/I/O/raft failures never silently become legacy.
const OPTIONAL_NAMES: [&str; 6] = [
    "no such table: resource_settings_schema",
    "no such table: main.resource_settings_schema",
    "no such column: resource_marker.singleton",
    "no such column: resource_marker.version",
    "no such column: resource_marker.revision",
    "no such column: resource_marker.write_claim",
];

pub(super) fn sqlite_missing_optional(error: &rusqlite::Error) -> bool {
    match error {
        rusqlite::Error::SqliteFailure(code, Some(message))
            if code.extended_code == rusqlite::ffi::SQLITE_ERROR =>
        {
            OPTIONAL_NAMES.contains(&message.as_str())
        }
        rusqlite::Error::SqlInputError { error, msg, .. }
            if error.extended_code == rusqlite::ffi::SQLITE_ERROR =>
        {
            OPTIONAL_NAMES.contains(&msg.as_str())
        }
        _ => false,
    }
}

#[cfg(feature = "hiqlite-store")]
pub(super) fn hiqlite_missing_optional(error: &hiqlite::Error, submitted_sql: &str) -> bool {
    let hiqlite::Error::Sqlite(payload) = error else {
        return false;
    };
    OPTIONAL_NAMES.iter().any(|message| {
        // Pinned vendor error.rs serializes SqliteFailure as Display + Debug
        // optional message. Compare the WHOLE payload, not the SQL it contains.
        payload.as_ref()
            == format!(
                "{} {:?}",
                rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_ERROR),
                Some(message)
            )
            || payload
                .strip_prefix(&format!("{message} in {submitted_sql} at offset "))
                .and_then(|offset| offset.parse::<usize>().ok())
                .is_some_and(|offset| offset < submitted_sql.len())
    })
}
