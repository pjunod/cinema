//! SQLite bridge for the common queue's authoritative SQL transitions.

use async_trait::async_trait;
use rusqlite::OptionalExtension;

use super::SqliteStore;
use crate::error::StoreError;
use crate::store::background_jobs::{
    QueueSql, ENHANCEMENT_ADMIN_PRIORITY_CATALOG, ENHANCEMENT_ADMIN_PRIORITY_SCHEMA,
};

pub(super) fn install_enhancement_admin_priority_schema(
    connection: &rusqlite::Connection,
) -> Result<(), StoreError> {
    let tx = connection.unchecked_transaction()?;
    let existing: Option<String> = tx
        .query_row(ENHANCEMENT_ADMIN_PRIORITY_CATALOG, [], |row| row.get(1))
        .optional()?;
    match existing.as_deref() {
        None => tx.execute_batch(ENHANCEMENT_ADMIN_PRIORITY_SCHEMA)?,
        Some(ENHANCEMENT_ADMIN_PRIORITY_SCHEMA) => {}
        Some(_) => {
            return Err(StoreError::Migration(
                "enhancement admin priority table is incompatible".into(),
            ))
        }
    }
    tx.commit()?;
    Ok(())
}

#[async_trait]
impl QueueSql for SqliteStore {
    async fn queue_transaction(&self, statements: Vec<(String, String)>) -> Result<(), StoreError> {
        self.with_conn(move |connection| {
            let transaction = connection.unchecked_transaction()?;
            for (sql, request) in statements {
                // Legacy import pages reuse the same SQL with different payloads.
                let mut statement = transaction.prepare_cached(&sql)?;
                let mut rows = statement.query([request])?;
                while rows.next()?.is_some() {}
            }
            transaction.commit().map_err(StoreError::from)
        })
        .await
    }

    async fn queue_sql(
        &self,
        sql: String,
        request: String,
        _mutation: bool,
        _authoritative: bool,
    ) -> Result<Vec<String>, StoreError> {
        self.with_conn(move |connection| {
            let mut statement = connection.prepare(&sql)?;
            let rows = statement.query_map([request], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(StoreError::from)
        })
        .await
    }
}
