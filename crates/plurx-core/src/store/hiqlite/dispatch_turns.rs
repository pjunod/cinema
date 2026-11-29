//! Replicated installation of the shared dispatch-turn schema.
use super::{admit_schema_migration, HiqliteAuthStore, RemoteShapeRow, SchemaMigrationAdmission};
use crate::error::StoreError;
use crate::store::background_job_turns::{
    accepts_catalog, migrations_after, CATALOG, CURRENT, LIVE_TITLES, ORIGINAL, SCHEMA,
};
use hiqlite::macros::params;

fn installed_generation(installed: &[(String, String)]) -> Result<Option<u8>, StoreError> {
    if installed.is_empty() {
        return Ok(None);
    }
    for generation in [CURRENT, LIVE_TITLES, ORIGINAL] {
        if accepts_catalog(installed, generation)? {
            return Ok(Some(generation));
        }
    }
    Err(StoreError::Migration(
        "dispatch turn schema has an incompatible or partial shape".into(),
    ))
}

impl HiqliteAuthStore {
    async fn dispatch_turns_catalog(&self) -> Result<Vec<(String, String)>, StoreError> {
        let rows = self
            .client()
            // authority: installation and lost-ack reconciliation require the committed dispatch catalog.
            .query_consistent_map::<RemoteShapeRow, _>(
                "dispatch_turns_installed",
                CATALOG,
                params!(),
            )
            .await?;
        Ok(rows.into_iter().map(|row| (row.name, row.sql)).collect())
    }

    pub(super) async fn install_dispatch_turns(
        &self,
        admission: SchemaMigrationAdmission<'_>,
    ) -> Result<(), StoreError> {
        let installed = self.dispatch_turns_catalog().await?;
        let migrations = match installed_generation(&installed)? {
            Some(CURRENT) => {
                return Ok(());
            }
            Some(generation) => migrations_after(generation),
            None => {
                let mut migrations = vec![SCHEMA];
                migrations.extend(migrations_after(ORIGINAL));
                migrations
            }
        };
        // Compare the whole observed layout again inside the replicated writer.
        // A concurrent winner is recognized only after reading its complete catalog.
        let predecessor = serde_json::to_string(&installed).expect("schema string pairs serialize");
        let mut statements = vec![(
            format!("SELECT CASE WHEN (SELECT json_group_array(json_array(name,sql)) FROM ({CATALOG}))=$1 THEN 1 ELSE json('dispatch turn schema raced') END"),
            params!(predecessor),
        )];
        for migration in migrations {
            statements.extend(
                migration
                    .split("-- next statement\n")
                    .filter(|sql| !sql.trim().is_empty())
                    .map(|sql| (sql.to_owned(), params!())),
            );
        }
        admit_schema_migration(admission)?;
        let attempt = self.schema_migration_transaction(statements).await;
        if installed_generation(&self.dispatch_turns_catalog().await?)
            .ok()
            .flatten()
            == Some(CURRENT)
        {
            return Ok(());
        }
        attempt?;
        Err(StoreError::Migration(
            "dispatch turn schema installation did not settle".into(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::SqliteStore;

    #[test]
    fn dispatch_turn_upgrade_agrees_with_replicated_catalog_and_rejects_partial_shape() {
        let db = rusqlite::Connection::open_in_memory().expect("database");
        SqliteStore::apply_migrations_for_test(&db, 123).expect("predecessor");
        let installed = || crate::store::background_job_turns::catalog(&db).expect("objects");
        assert_eq!(
            installed_generation(&installed()).expect("extension absent"),
            None
        );
        SqliteStore::apply_next_migration_for_test(&db).expect("upgrade predecessor");
        let mut rows = installed();
        assert_eq!(
            installed_generation(&rows).expect("v124 matches the replicated schema"),
            Some(ORIGINAL)
        );
        rows[0].1.push_str(" /* incompatible */");
        assert!(installed_generation(&rows).is_err());
        rows.remove(0);
        assert!(installed_generation(&rows).is_err());
    }

    #[test]
    fn dispatch_turn_ai_upgrade_accepts_the_lease_overlay_before_and_after() {
        let db = rusqlite::Connection::open_in_memory().expect("database");
        SqliteStore::apply_migrations_for_test(&db, 144)
            .expect("lease overlay before AI authority");
        let installed = || crate::store::background_job_turns::catalog(&db).expect("objects");
        assert_eq!(
            installed_generation(&installed()).expect("predecessor"),
            Some(LIVE_TITLES)
        );
        SqliteStore::apply_next_migration_for_test(&db).expect("apply AI viewer authority");
        assert_eq!(
            installed_generation(&installed()).expect("current"),
            Some(CURRENT)
        );
    }
}
