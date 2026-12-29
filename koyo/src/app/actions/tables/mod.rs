use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::InputState;
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::SessionManager;
use koyo_core::database;
use koyo_core::models::{
    ColumnCatalogEntry, Engine, GridChange, SchemaObjectKind, TableFilter, TableSort, TableSortKey,
};
use uuid::Uuid;

use super::notifications::ToastCategory;
use crate::app::*;

mod diagram;
mod editing;
mod export;
mod open;
mod page;

/// A dead TCP session can otherwise leave a page load spinning forever.
pub(super) const TABLE_IO_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) fn table_tab_to_focus(
    candidates: &[(u64, Pane, Option<uuid::Uuid>, &str, &str)],
    pane: Pane,
    profile_id: uuid::Uuid,
    schema: &str,
    table: &str,
) -> Option<u64> {
    candidates
        .iter()
        .find(
            |(_, candidate_pane, profile, candidate_schema, candidate_table)| {
                *candidate_pane == pane
                    && *profile == Some(profile_id)
                    && *candidate_schema == schema
                    && *candidate_table == table
            },
        )
        .map(|(id, _, _, _, _)| *id)
}

pub(super) fn stage_row_delete_change(
    staged: &mut Vec<StagedChange>,
    key: Vec<Option<String>>,
    version: String,
    original: Vec<Option<String>>,
    truncated: Vec<bool>,
) -> bool {
    if staged
        .iter()
        .any(|change| matches!(change, StagedChange::Delete { key: staged_key, .. } if staged_key == &key))
    {
        return false;
    }
    staged.push(StagedChange::Delete {
        key,
        version,
        original,
        truncated,
    });
    true
}

pub(super) fn stage_row_delete(
    staged: &mut Vec<StagedChange>,
    key: Vec<Option<String>>,
    version: String,
    original: Vec<Option<String>>,
    truncated: Vec<bool>,
) -> bool {
    if let Some(index) = staged
        .iter()
        .position(|change| matches!(change, StagedChange::Delete { key: staged_key, .. } if staged_key == &key))
    {
        staged.remove(index);
        return false;
    }
    stage_row_delete_change(staged, key, version, original, truncated);
    true
}

/// Removes the temporary export file if the export future is dropped before
/// finishing (for example when the user aborts it).
struct ExportCleanup {
    temporary_path: Option<PathBuf>,
}

impl ExportCleanup {
    fn new(path: PathBuf) -> Self {
        Self {
            temporary_path: Some(path),
        }
    }

    fn defuse(&mut self) {
        self.temporary_path = None;
    }
}

impl Drop for ExportCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.temporary_path.take() {
            discard_private_export(&path);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn export_table_csv(
    manager: Arc<SessionManager>,
    session_id: Uuid,
    engine: Engine,
    schema: String,
    table: String,
    first_page: u32,
    last_page: Option<u32>,
    page_limit: u32,
    filters: Vec<TableFilter>,
    sort: Option<TableSort>,
    start_cursor: Option<Vec<Option<String>>>,
    path: PathBuf,
) -> Result<(usize, bool), String> {
    let (file, temporary_path) = create_private_temp(&path)?;
    let mut cleanup = ExportCleanup::new(temporary_path.clone());
    let destination = path.clone();
    let result = async move {
        let mut file = file;
        let mut page_number = first_page;
        let mut offset = first_page
            .saturating_sub(1)
            .checked_mul(page_limit)
            .ok_or_else(|| "Page range is too large.".to_string())?;
        let mut cursor = start_cursor;
        let mut rows = 0usize;
        let mut first_chunk = true;
        loop {
            if last_page.is_some_and(|last| page_number > last) {
                break;
            }
            let operation_id = Uuid::new_v4();
            let page_manager = manager.clone();
            let page_schema = schema.clone();
            let page_table = table.clone();
            let page_filters = filters.clone();
            let page_sort = sort.clone();
            let page_cursor = cursor.clone();
            let page = super::connections::run_with_cancel(
                TABLE_IO_TIMEOUT,
                "CSV export timed out. Cancel was requested.",
                &manager,
                session_id,
                operation_id,
                engine,
                async move {
                    database::load_table_page_with_cursor(
                        &page_manager,
                        session_id,
                        operation_id,
                        page_schema,
                        page_table,
                        offset,
                        page_limit,
                        page_filters,
                        page_sort,
                        false,
                        page_cursor,
                    )
                    .await
                },
            )
            .await?;
            let clipped = page.rows.iter().any(|row| {
                row.truncated.iter().any(|value| *value)
                    || row
                        .values
                        .iter()
                        .flatten()
                        .any(|value| value.ends_with(" [truncated]"))
            });
            if clipped {
                return Err(
                    "CSV export stopped because a cell was truncated by Koyo's limits. Use SQL to export that value or narrow the rows."
                        .into(),
                );
            }
            let chunk = table_page_as_csv(&page, first_chunk);
            if !chunk.is_empty() {
                file.write_all(chunk.as_bytes())
                    .map_err(|error| format!("Could not write file: {error}"))?;
            }
            first_chunk = false;
            rows += page.rows.len();
            if !page.has_more || page.rows.is_empty() {
                break;
            }
            page_number = page_number
                .checked_add(1)
                .ok_or_else(|| "Page range is too large.".to_string())?;
            offset = offset
                .checked_add(page_limit)
                .ok_or_else(|| "Page range is too large.".to_string())?;
            cursor = page.next_cursor;
        }
        finish_private_export(file, &temporary_path, &destination)?;
        Ok((rows, false))
    }
    .await;
    if result.is_ok() {
        cleanup.defuse();
    }
    result
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::Arc;

    use koyo_core::SessionManager;
    use koyo_core::database;
    use koyo_core::models::{ConnectionProfile, Engine, SslMode};
    use uuid::Uuid;

    use super::{export_table_csv, stage_row_delete, stage_row_delete_change, table_tab_to_focus};
    use crate::app::{Pane, StagedChange};
    use std::collections::BTreeMap;

    #[test]
    fn table_focus_is_scoped_to_one_pane() {
        let profile = Uuid::new_v4();
        let other = Uuid::new_v4();
        let candidates = [
            (1, Pane::Primary, Some(profile), "main", "users"),
            (2, Pane::Secondary, Some(profile), "main", "users"),
            (3, Pane::Primary, Some(profile), "main", "orders"),
            (4, Pane::Primary, Some(other), "main", "users"),
        ];

        assert_eq!(
            table_tab_to_focus(&candidates, Pane::Primary, profile, "main", "users"),
            Some(1)
        );
        assert_eq!(
            table_tab_to_focus(&candidates, Pane::Secondary, profile, "main", "users"),
            Some(2)
        );
        assert_eq!(
            table_tab_to_focus(&candidates, Pane::Primary, profile, "main", "missing"),
            None
        );
        assert_eq!(
            table_tab_to_focus(&candidates, Pane::Primary, other, "main", "missing"),
            None
        );
    }

    #[tokio::test]
    async fn exports_every_page_with_one_header() {
        let database_path = std::env::temp_dir().join(format!("koyo-export-{}.db", Uuid::new_v4()));
        let csv_path = std::env::temp_dir().join(format!("koyo-export-{}.csv", Uuid::new_v4()));
        let manager = Arc::new(SessionManager::default());
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "export test".into(),
            group: String::new(),
            engine: Engine::Sqlite,
            host: String::new(),
            port: 0,
            database: String::new(),
            username: String::new(),
            ssl_mode: SslMode::Disable,
            sqlite_path: database_path.display().to_string(),
            color: String::new(),
            read_only: false,
        };
        let connection = database::connect(&manager, &profile, "")
            .await
            .expect("connect sqlite");
        database::run_sql(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            "CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT)".into(),
            false,
            false,
        )
        .await
        .expect("create sqlite table");
        database::run_sql(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM seq WHERE n < 250) \
             INSERT INTO people(name) SELECT 'Person ' || n FROM seq"
                .into(),
            false,
            false,
        )
        .await
        .expect("seed sqlite");

        let (rows, truncated) = export_table_csv(
            manager,
            connection.session_id,
            Engine::Sqlite,
            "main".into(),
            "people".into(),
            1,
            None,
            50,
            Vec::new(),
            None,
            None,
            csv_path.clone(),
        )
        .await
        .expect("export csv");

        assert_eq!(rows, 250);
        assert!(!truncated);
        let csv = fs::read_to_string(&csv_path).expect("read csv");
        assert_eq!(csv.lines().count(), 251);
        assert_eq!(csv.lines().next(), Some("id,name"));
        assert!(csv.contains("Person 250"));

        let _ = fs::remove_file(database_path);
        let _ = fs::remove_file(csv_path);
    }

    #[tokio::test]
    async fn export_refuses_truncated_cells() {
        let database_path = std::env::temp_dir().join(format!("koyo-export-{}.db", Uuid::new_v4()));
        let csv_path = std::env::temp_dir().join(format!("koyo-export-{}.csv", Uuid::new_v4()));
        let manager = Arc::new(SessionManager::default());
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "export big test".into(),
            group: String::new(),
            engine: Engine::Sqlite,
            host: String::new(),
            port: 0,
            database: String::new(),
            username: String::new(),
            ssl_mode: SslMode::Disable,
            sqlite_path: database_path.display().to_string(),
            color: String::new(),
            read_only: false,
        };
        let connection = database::connect(&manager, &profile, "")
            .await
            .expect("connect sqlite");
        database::run_sql(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            "CREATE TABLE big (id INTEGER PRIMARY KEY, body TEXT)".into(),
            false,
            false,
        )
        .await
        .expect("create sqlite table");
        database::run_sql(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            "INSERT INTO big(body) VALUES (replace(hex(zeroblob(35000)), '0', 'x'))".into(),
            false,
            false,
        )
        .await
        .expect("seed sqlite");
        let error = export_table_csv(
            manager,
            connection.session_id,
            Engine::Sqlite,
            "main".into(),
            "big".into(),
            1,
            None,
            50,
            Vec::new(),
            None,
            None,
            csv_path.clone(),
        )
        .await
        .expect_err("clipped cell must fail export");
        assert!(error.contains("truncated"));
        assert!(!csv_path.exists());
        let _ = fs::remove_file(database_path);
    }

    #[test]
    fn delete_keeps_update_and_restore_recovers_it() {
        let key = vec![Some("7".to_string())];
        let mut staged = vec![StagedChange::Update {
            key: key.clone(),
            version: "v1".into(),
            values: BTreeMap::from([("name".to_string(), Some("changed".to_string()))]),
            original: vec![Some("7".to_string()), Some("old".to_string())],
            truncated: vec![false, false],
        }];

        assert!(stage_row_delete(
            &mut staged,
            key.clone(),
            "v1".into(),
            vec![Some("7".to_string()), Some("old".to_string())],
            vec![false, false],
        ));
        assert!(matches!(
            staged.as_slice(),
            [StagedChange::Update { .. }, StagedChange::Delete { .. }]
        ));

        assert!(!stage_row_delete(
            &mut staged,
            key.clone(),
            "v1".into(),
            vec![Some("7".to_string()), Some("old".to_string())],
            vec![false, false],
        ));
        assert!(matches!(staged.as_slice(), [StagedChange::Update { .. }]));

        assert!(stage_row_delete_change(
            &mut staged,
            key.clone(),
            "v1".into(),
            vec![Some("7".to_string()), Some("old".to_string())],
            vec![false, false],
        ));
        assert!(!stage_row_delete_change(
            &mut staged,
            key,
            "v1".into(),
            vec![Some("7".to_string()), Some("old".to_string())],
            vec![false, false],
        ));
        assert!(matches!(
            staged.as_slice(),
            [StagedChange::Update { .. }, StagedChange::Delete { .. }]
        ));
    }
}
