//! Hiqlite bridge. All mutations share the SQLite backend's exact SQL.

use async_trait::async_trait;
use hiqlite::macros::params;

use super::background_jobs::{QueueSql, SCHEMA};
use super::hiqlite::{database_error, timeout_store, validate_sql, HiqliteAuthStore};
use crate::error::StoreError;

struct JsonRow(String);

struct ProducerPayloadShape {
    columns: i64,
    current_columns: i64,
    table_sql: String,
}

impl From<&mut hiqlite::Row<'_>> for ProducerPayloadShape {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self {
            columns: row.get("columns"),
            current_columns: row.get("current_columns"),
            table_sql: row.get("table_sql"),
        }
    }
}

fn integrity_schema_for_shape(shape: &ProducerPayloadShape) -> Result<&'static str, StoreError> {
    let schema = super::background_jobs_integrity::SCHEMA;
    let (alter, remainder) = schema.split_once("-- next statement\n").ok_or_else(|| {
        StoreError::Migration("producer payload migration has no statement boundary".into())
    })?;
    // Let SQLite generate the exact owned table definition. Text in a comment,
    // string, or another identifier can never substitute for the real CHECK.
    let expected = rusqlite::Connection::open_in_memory()?;
    let base = super::background_jobs_transcode::SCHEMA
        .split_once("-- next statement\n")
        .ok_or_else(|| StoreError::Migration("artifact table has no statement boundary".into()))?
        .0;
    expected.execute_batch(base)?;
    let table_sql = || {
        expected.query_row(
            "SELECT sql FROM sqlite_master WHERE name='background_transcode_artifacts'",
            [],
            |row| row.get::<_, String>(0),
        )
    };
    if shape.columns == 0 && shape.current_columns == 0 && shape.table_sql == table_sql()? {
        return Ok(schema);
    }
    expected.execute_batch(alter)?;
    if shape.columns == 1 && shape.current_columns == 1 && shape.table_sql == table_sql()? {
        return Ok(remainder);
    }
    Err(StoreError::Migration(
        "existing producer payload column has incompatible shape".into(),
    ))
}

impl From<&mut hiqlite::Row<'_>> for JsonRow {
    fn from(row: &mut hiqlite::Row<'_>) -> Self {
        Self(row.get("result_json"))
    }
}

// Read and validate before touching the managed extension. A marker alone is
// never evidence of a complete installation; both canonical SQL and its row
// are required. This is also the strict read-back after a lost/stale proposal.
async fn managed_bootstrap_layout(
    client: &hiqlite::Client,
) -> Result<(Option<i64>, String), StoreError> {
    let shape = {
        let mut rows = timeout_store(
            // authority: committed schema SQL decides whether bootstrap may replace the legacy view or must preserve the installed managed extension.
            client.query_consistent(super::subtitle_managed_schema::SHAPE_SQL, params!()),
        )
        .await?;
        rows.iter_mut()
            .map(|row| (row.get::<String>("name"), row.get::<String>("sql")))
            .collect::<Vec<_>>()
    };
    if shape.is_empty() {
        return Ok((None, String::new()));
    }
    let version = super::subtitle_managed_schema::bootstrap_version(&shape)?;
    if let Some(version) = version {
        // authority: canonical DDL cannot substitute for the committed singleton version row when deciding that another installation already won.
        let mut marker = timeout_store(client.query_consistent(
            "SELECT count(*) AS count FROM subtitle_managed_schema WHERE singleton=1 AND version=$1",
            params!(version),
        ))
        .await?;
        if marker.len() != 1 || marker[0].get::<i64>("count") != 1 {
            return Err(StoreError::Migration(
                "managed subtitle schema marker missing".into(),
            ));
        }
    }
    let view = shape
        .iter()
        .find(|(name, _)| name == "background_job_required_resources")
        .ok_or_else(|| StoreError::Migration("managed subtitle resource view missing".into()))?
        .1
        .clone();
    Ok((version, view))
}

async fn install_probe_and_managed_schema(client: &hiqlite::Client) -> Result<(), StoreError> {
    let (version, observed_view) = managed_bootstrap_layout(client).await?;
    // The layout reader already verified a known canonical shape and its
    // marker. Keep version recognition there, rather than duplicating its range.
    if version.is_some() {
        // Reinstall only idempotent probe objects; never replace a managed view.
        let prefix = super::background_jobs_probe::SCHEMA
            .split_once("-- next statement\nDROP VIEW")
            .ok_or_else(|| StoreError::Migration("probe view boundary missing".into()))?
            .0;
        for result in timeout_store(client.batch(prefix)).await? {
            result.map_err(database_error)?;
        }
        return Ok(());
    }
    let mut statements = vec![(
        super::subtitle_managed_schema::BOOTSTRAP_GUARD.to_owned(),
        params!(observed_view),
    )];
    statements.extend(
        super::background_jobs_probe::SCHEMA
            .split("-- next statement")
            .map(str::trim)
            .filter(|sql| !sql.is_empty())
            .map(|sql| (sql.to_owned(), params!())),
    );
    statements.extend(
        super::subtitle_managed_schema::statements()
            .into_iter()
            .map(|sql| (sql, params!())),
    );
    // One guarded schema transaction owns both replacements. A stale legacy
    // observer cannot drop the view after a concurrent managed install commits.
    let attempt = timeout_store(client.txn(statements))
        .await
        .and_then(|results| {
            results
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .map_err(database_error)
        });
    let (settled, _) = managed_bootstrap_layout(client).await?;
    // The read-back applies the same strict shape and marker validation.
    if settled.is_some() {
        return Ok(());
    }
    attempt?;
    Err(StoreError::Migration(
        "managed subtitle bootstrap did not settle".into(),
    ))
}

// A retention marker is not installation proof: preserve an existing owner
// only after its complete canonical shape and singleton row both validate.
async fn retention_bootstrap_layout(client: &hiqlite::Client) -> Result<bool, StoreError> {
    let shape = {
        let mut rows = timeout_store(
            // authority: validate retention ownership before bootstrap can recreate any base object.
            client.query_consistent(super::custody_retention::SHAPE_SQL, params!()),
        )
        .await?;
        rows.iter_mut()
            .map(|row| (row.get::<String>("name"), row.get::<String>("sql")))
            .collect::<Vec<_>>()
    };
    if super::custody_retention::version(&shape)?.is_none() {
        return Ok(false);
    }
    let mut marker = timeout_store(
        // authority: canonical DDL and the committed marker must agree on the retention owner.
        client.query_consistent(super::custody_retention::MARKER_SQL, params!()),
    )
    .await?;
    if marker.len() != 1 || marker[0].get::<i64>("count") != 1 {
        return Err(StoreError::Migration(
            "custody retention schema marker missing".into(),
        ));
    }
    Ok(true)
}

async fn install_retention_base_schema(
    client: &hiqlite::Client,
    installed: bool,
) -> Result<(), StoreError> {
    if installed {
        return Ok(());
    }
    // A concurrent extension install/expand must win before either destructive
    // legacy trigger replacement. Both replacements share this one transaction.
    let mut statements = vec![(
        "SELECT CASE WHEN NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name='background_custody_retention_schema') THEN 1 ELSE json('retention bootstrap ownership changed') END".to_owned(),
        params!(),
    )];
    for schema in [
        super::background_jobs::RETENTION_SCHEMA,
        super::background_jobs::RECEIPT_PRESSURE_SCHEMA,
    ] {
        validate_sql(schema)?;
        statements.extend(
            schema
                .split("-- next statement")
                .map(str::trim)
                .filter(|sql| !sql.is_empty())
                .map(|sql| (sql.to_owned(), params!())),
        );
    }
    let attempt = timeout_store(client.txn(statements))
        .await
        .and_then(|results| {
            results
                .into_iter()
                .collect::<Result<Vec<_>, _>>()
                .map(|_| ())
                .map_err(database_error)
        });
    // A lost/stale proposal succeeds only when a complete known owner won;
    // a marker by itself or a partial catalogue still refuses without repair.
    if retention_bootstrap_layout(client).await? {
        return Ok(());
    }
    attempt
}

pub(super) async fn install_schema(client: &hiqlite::Client) -> Result<(), StoreError> {
    // Refuse a pre-existing partial extension before any base CREATE IF NOT
    // EXISTS could recreate its missing view. Empty fresh bootstrap is allowed;
    // the guarded installer re-observes the exact predecessor after base DDL.
    managed_bootstrap_layout(client).await?;
    let retention_installed = retention_bootstrap_layout(client).await?;
    validate_sql(SCHEMA)?;
    for result in timeout_store(client.batch(SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_domain::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_domain::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_library::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_library::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_resources::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_resources::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_subtitle::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_subtitle::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_subtitle::RECONCILE_SCHEMA)?;
    for result in
        timeout_store(client.batch(super::background_jobs_subtitle::RECONCILE_SCHEMA)).await?
    {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_provider::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_provider::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_artwork::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_artwork::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_transcode::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_transcode::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_embeddings::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_embeddings::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_probe::SCHEMA)?;
    install_probe_and_managed_schema(client).await?;
    validate_sql(super::background_jobs_integrity::SCHEMA)?;
    // authority: committed column constraints decide whether bootstrap ALTER still applies.
    let shape = timeout_store(client.query_consistent_map::<ProducerPayloadShape, _>(
        "SELECT (SELECT count(*) FROM pragma_table_xinfo('background_transcode_artifacts') WHERE name='producer_payload') AS columns, \
         (SELECT count(*) FROM pragma_table_xinfo('background_transcode_artifacts') WHERE name='producer_payload' AND type='TEXT' AND \"notnull\"=0 AND dflt_value IS NULL AND pk=0 AND hidden=0) AS current_columns, \
         COALESCE((SELECT sql FROM sqlite_master WHERE type='table' AND name='background_transcode_artifacts'),'') AS table_sql",
        params!(),
    )).await?;
    let [shape] = shape.as_slice() else {
        return Err(StoreError::Migration(
            "producer payload shape returned no unique row".into(),
        ));
    };
    for result in timeout_store(client.batch(integrity_schema_for_shape(shape)?)).await? {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs_predictions::SCHEMA)?;
    for result in timeout_store(client.batch(super::background_jobs_predictions::SCHEMA)).await? {
        result.map_err(database_error)?;
    }
    // Fresh bootstrap follows v63 then v64 in one guarded transaction. A
    // canonical later retention owner keeps both of its trigger definitions.
    install_retention_base_schema(client, retention_installed).await?;
    // v65 follows v64 on both fresh and upgraded clusters.
    validate_sql(super::background_jobs::VIEWER_ANALYSIS_SCHEMA)?;
    for result in
        timeout_store(client.batch(super::background_jobs::VIEWER_ANALYSIS_SCHEMA)).await?
    {
        result.map_err(database_error)?;
    }
    validate_sql(super::background_jobs::PREPARATION_INDEX_SCHEMA)?;
    timeout_store(client.execute(super::background_jobs::PREPARATION_INDEX_SCHEMA, params!()))
        .await?;
    // The fresh schema receives the same replaced source guards as the upgrade chain.
    validate_sql(super::background_jobs::COPY_OUTPUT_SCHEMA)?;
    let statements: Vec<(String, hiqlite::Params)> = super::background_jobs::COPY_OUTPUT_SCHEMA
        .split("-- next statement\n")
        .map(|sql| (sql.to_owned(), params!()))
        .collect();
    for result in timeout_store(client.txn(statements)).await? {
        result.map_err(database_error)?;
    }
    // Match encoded preparation routing and source guards on fresh clusters.
    validate_sql(super::background_jobs::ENCODED_OUTPUT_SCHEMA)?;
    let statements: Vec<(String, hiqlite::Params)> = super::background_jobs::ENCODED_OUTPUT_SCHEMA
        .split("-- next statement\n")
        .map(|sql| (sql.to_owned(), params!()))
        .collect();
    for result in timeout_store(client.txn(statements)).await? {
        result.map_err(database_error)?;
    }
    Ok(())
}

pub(super) async fn seal_legacy(client: &super::hiqlite::TimedClient) -> Result<(), StoreError> {
    let statements: Vec<(String, hiqlite::Params)> = SCHEMA
        .split("-- next statement\n")
        .filter(|sql| {
            sql.trim_start()
                .starts_with("INSERT INTO background_job_legacy")
                || sql
                    .trim_start()
                    .starts_with("INSERT INTO background_job_migration")
                || sql
                    .trim_start()
                    .starts_with("DELETE FROM background_job_legacy WHERE kind")
        })
        .map(|sql| (sql.to_owned(), params!()))
        .collect();
    for result in client.txn("seal_legacy", statements).await? {
        result.map_err(database_error)?;
    }
    Ok(())
}

#[async_trait]
impl QueueSql for HiqliteAuthStore {
    async fn enhancement_admin_priority_schema_ready(&self) -> Result<bool, StoreError> {
        self.enhancement_admin_priority_available().await
    }

    async fn source_service_command_table(&self) -> Result<&'static str, StoreError> {
        if self.source_service_uses_family_commands().await? {
            return Ok("background_job_source_commands");
        }
        Ok("background_job_commands")
    }

    async fn queue_transaction(&self, statements: Vec<(String, String)>) -> Result<(), StoreError> {
        let statements: Vec<(String, hiqlite::Params)> = statements
            .into_iter()
            .map(|(sql, request)| (sql, params!(request)))
            .collect();
        for result in self.client().txn("queue_transaction", statements).await? {
            result.map_err(database_error)?;
        }
        Ok(())
    }

    async fn queue_sql(
        &self,
        sql: String,
        request: String,
        mutation: bool,
        authoritative: bool,
    ) -> Result<Vec<String>, StoreError> {
        let method = super::background_jobs::queue_label();
        if mutation {
            self.client()
                .execute_returning_map::<_, JsonRow>(method, sql, params!(request))
                .await?
                .into_iter()
                .map(|row| row.map(|row| row.0).map_err(database_error))
                .collect()
        } else {
            let rows = if authoritative {
                self.client()
                    // authority: claim reconciliation must observe committed ownership.
                    .query_consistent_map::<JsonRow, _>(method, sql, params!(request))
                    .await?
            } else {
                self.client()
                    .query_map::<JsonRow, _>(method, sql, params!(request))
                    .await?
            };
            Ok(rows.into_iter().map(|row| row.0).collect())
        }
    }

    async fn local_replica_sql(
        &self,
        sql: String,
        request: String,
    ) -> Result<Option<Vec<String>>, StoreError> {
        if !self.client().has_local_replica() {
            return Ok(None);
        }
        let method = super::background_jobs::queue_label();
        let rows = self
            .client()
            .query_map::<JsonRow, _>(method, sql, params!(request))
            .await?;
        Ok(Some(rows.into_iter().map(|row| row.0).collect()))
    }
}
