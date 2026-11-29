//! Source-domain authority projected from the original adaptive attempt.
use super::{invalid, schema::quote, AdaptiveSourceScope};
use crate::error::StoreError;

pub(crate) const CATALOG_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name GLOB 'adaptive_source_scope_*' AND sql IS NOT NULL ORDER BY name";

pub(crate) fn objects() -> Vec<(String, String)> {
    let mut objects = include_str!("source_scope.sql")
        .split("-- next statement")
        .map(|sql| sql.trim().trim_end_matches(';'))
        .map(|sql| {
            let name = sql.split_whitespace().nth(2).expect("static SQL object");
            (name.to_owned(), sql.to_owned())
        })
        .collect::<Vec<_>>();
    objects.sort_by(|left, right| left.0.cmp(&right.0));
    objects
}

pub(crate) fn catalog_is_exact(rows: &[(String, String)]) -> bool {
    rows == objects()
}

pub(crate) fn ready_guard() -> String {
    let objects = objects();
    let count = objects.len();
    let exact = objects
        .into_iter()
        .map(|(name, sql)| {
            format!(
                "EXISTS(SELECT 1 FROM sqlite_master WHERE name={} AND sql={})",
                quote(&name),
                quote(&sql)
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    format!("(SELECT count(*) FROM ({CATALOG_SQL}))={count} AND {exact}")
}

pub(crate) fn install_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let tx = conn.unchecked_transaction()?;
    let rows = {
        let mut stmt = tx.prepare(CATALOG_SQL)?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if rows.is_empty() {
        for (_, sql) in objects() {
            tx.execute_batch(&sql)?;
        }
    } else if !catalog_is_exact(&rows) {
        return Err(StoreError::Migration(
            "adaptive source authority catalogue is partial or incompatible".into(),
        ));
    }
    tx.commit()?;
    Ok(())
}

/// The same longest matching root, optional mapped domain and bare fallback
/// used by foreground source leases for this file.
fn projection(file_id: i64, size: i64, mtime: i64, generation: i64) -> String {
    format!(
        r#"SELECT json_object(
 'file_id',file.id,'source_size',file.size,'source_mtime',file.mtime,'source_path',file.path,
 'library_id',library.id,'mapping_revision',COALESCE((
   SELECT revision FROM background_storage_domain_pending WHERE singleton=1),0),
 'resource_keys',json((SELECT json_group_array(resource_key) FROM (
   SELECT DISTINCT resource_key FROM source_lease_file_resources
   WHERE file_id=file.id
   ORDER BY resource_key
 )))) AS payload
FROM files file JOIN items item ON item.id=file.item_id
JOIN libraries library ON library.id=item.library_id
WHERE file.id={file_id} AND file.size={size} AND file.mtime={mtime}
  AND EXISTS(SELECT 1 FROM playback_input_generation WHERE singleton=1 AND generation={generation})"#
    )
}

pub(crate) async fn read<B: super::transactions::Backend>(
    store: &B,
    file_id: i64,
    size: i64,
    mtime: i64,
    generation: i64,
) -> Result<Option<AdaptiveSourceScope>, StoreError> {
    if file_id <= 0 || size < 0 || mtime < 0 || generation < 0 {
        return Err(invalid());
    }
    let rows = store
        .attempt_read(format!(
            "{} AND ({})",
            projection(file_id, size, mtime, generation),
            ready_guard()
        ))
        .await?;
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    if row.len() > 8192 {
        return Ok(None);
    }
    let scope: AdaptiveSourceScope = serde_json::from_str(row).map_err(|_| invalid())?;
    scope.validate()?;
    Ok(Some(scope))
}

pub(super) fn claim_guard(
    scope: &AdaptiveSourceScope,
    generation: i64,
) -> Result<String, StoreError> {
    let projection = projection(
        scope.file_id,
        scope.source_size,
        scope.source_mtime,
        generation,
    );
    let scope_json = quote(&serde_json::to_string(scope).map_err(|_| invalid())?);
    Ok(format!(
        "({}) AND EXISTS(SELECT 1 FROM ({projection}) current WHERE current.payload={scope_json})",
        ready_guard()
    ))
}

pub(super) fn prepared_guard(
    scope: &AdaptiveSourceScope,
    generation: i64,
) -> Result<String, StoreError> {
    let projection = projection(
        scope.file_id,
        scope.source_size,
        scope.source_mtime,
        generation,
    );
    let scope = quote(&serde_json::to_string(scope).map_err(|_| invalid())?);
    // An unrelated save can advance the pending revision while this original
    // attempt holds its mapping. Relevant transitions cannot commit.
    Ok(format!(
        "({}) AND EXISTS(SELECT 1 FROM ({projection}) current WHERE json_remove(current.payload,'$.mapping_revision')=json_remove({scope},'$.mapping_revision'))",
        ready_guard()
    ))
}

/// Strong root identity from the lease catalogue: a canonical positive
/// library ID and uppercase hex of the configured root path.
pub(super) fn root_key(key: &str) -> Option<(i64, &str)> {
    let (library, path) = key.strip_prefix("source_io:root/")?.split_once('/')?;
    if library.starts_with('0')
        || !library.bytes().all(|byte| byte.is_ascii_digit())
        || path.is_empty()
        || path.len() > 2 * 4096
        || path.len() % 2 != 0
        || !path
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'A'..=b'F').contains(&byte))
    {
        return None;
    }
    let library = library.parse::<i64>().ok()?;
    (library > 0).then_some((library, path))
}

pub(super) fn valid_resource_keys(scope: &AdaptiveSourceScope) -> bool {
    let mut rooted = false;
    for key in &scope.resource_keys {
        if key == "source_io" {
            continue;
        }
        if let Some((library, root)) = root_key(key) {
            if rooted || library != scope.library_id {
                return false;
            }
            let root_len = root.len() / 2;
            let source = scope.source_path.as_bytes();
            let Some(prefix) = source.get(..root_len) else {
                return false;
            };
            let same_prefix =
                prefix
                    .iter()
                    .zip(root.as_bytes().chunks_exact(2))
                    .all(|(&byte, hex)| {
                        const UPPER_HEX: &[u8] = b"0123456789ABCDEF";
                        hex[0] == UPPER_HEX[usize::from(byte >> 4)]
                            && hex[1] == UPPER_HEX[usize::from(byte & 15)]
                    });
            if !same_prefix
                || (prefix != b"/" && prefix.ends_with(b"/"))
                || (prefix != b"/" && source.len() != root_len && source[root_len] != b'/')
            {
                return false;
            }
            rooted = true;
        } else if key.strip_prefix("source_io:").is_none_or(|domain| {
            domain.len() > 64 || !super::super::background_jobs::identifier(domain)
        }) {
            return false;
        }
    }
    // Domain-only claims from the pre-lease scope remain decodable so
    // their original cleanup can run. The current claim/prepared SQL always
    // compares them with the live rooted catalogue.
    !rooted || !scope.resource_keys.iter().any(|key| key == "source_io")
}

pub(super) fn held_source_matches(
    scope: Option<&AdaptiveSourceScope>,
    version: Option<&str>,
) -> bool {
    let (Some(scope), Some(version)) = (scope, version) else {
        return scope.is_none() && version.is_none();
    };
    if version.len() > super::MAX_HELD_SOURCE_VERSION_BYTES {
        return false;
    }
    let mut fields = version.split(':');
    if fields.next() != Some("s1") {
        return false;
    }
    let [Some(dev), Some(ino), Some(size), Some(mtime), Some(mtime_ns), Some(ctime), Some(ctime_ns)] =
        std::array::from_fn(|_| fields.next())
    else {
        return false;
    };
    if fields.next().is_some() {
        return false;
    }
    let (Ok(dev), Ok(ino), Ok(size), Ok(mtime), Ok(mtime_ns), Ok(ctime), Ok(ctime_ns)) = (
        dev.parse::<u64>(),
        ino.parse::<u64>(),
        size.parse::<u64>(),
        mtime.parse::<i64>(),
        mtime_ns.parse::<i64>(),
        ctime.parse::<i64>(),
        ctime_ns.parse::<i64>(),
    ) else {
        return false;
    };
    size == scope.source_size as u64
        && mtime.max(0) == scope.source_mtime
        && (0..1_000_000_000).contains(&mtime_ns)
        && (0..1_000_000_000).contains(&ctime_ns)
        && crate::source_identity::SourceIdentity::from_fields(
            dev, ino, size, mtime, mtime_ns, ctime, ctime_ns,
        )
        .render_s1()
            == version
}
