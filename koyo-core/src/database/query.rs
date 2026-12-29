use crate::{
    clickhouse, cockroach,
    common::{
        MAX_AFFECTED_ROWS, MAX_RESULT_SETS, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT,
        ensure_one_row, ensure_untruncated_primary_keys,
    },
    d1,
    models::{
        ApplySummary, ColumnCatalogEntry, ForeignKeyInfo, GridChange, MetadataGroup, QueryOutput,
        QueryResultSet, SchemaObject, TableFilter, TableIndexInfo, TablePage, TableSort,
        TableSummary,
    },
    postgres, sqlite,
};
use futures_util::TryStreamExt;
use tokio_postgres::{Client, SimpleQueryMessage};
use uuid::Uuid;

use super::pool::{CancelState, DISCONNECT_TIMEOUT};
use super::session::{DbSession, QueryGuard, SessionManager, get_session, send_cancel};
pub async fn list_tables(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<TableSummary>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_tables(client).await
                    } else {
                        postgres::list_tables_pg(client).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool.list_tables(&entry.operations).await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::list_tables(sqlite_session).await,
        DbSession::D1(d1_session) => d1::list_tables(d1_session).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_tables(clickhouse_session).await
        }
    }
}

pub async fn list_schema_objects(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<SchemaObject>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_schema_objects(client).await
                    } else {
                        postgres::list_schema_objects_pg(client).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool.list_schema_objects(&entry.operations).await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::list_schema_objects(sqlite_session).await,
        DbSession::D1(d1_session) => d1::list_schema_objects(d1_session).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_schema_objects(clickhouse_session).await
        }
    }
}

pub async fn list_column_catalog(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<ColumnCatalogEntry>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_columns(client).await
                    } else {
                        postgres::list_columns_pg(client).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool.list_columns(&entry.operations).await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::list_columns(sqlite_session).await,
        DbSession::D1(d1_session) => d1::list_columns(d1_session).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_columns(clickhouse_session).await
        }
    }
}

pub async fn list_foreign_keys(
    manager: &SessionManager,
    session_id: Uuid,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                let schema = schema.to_string();
                let table = table.to_string();
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_foreign_keys(client, &schema, &table).await
                    } else {
                        postgres::list_foreign_keys_pg(client, &schema, &table).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool
            .list_foreign_keys(&entry.operations, schema.to_string(), table.to_string())
            .await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => {
            sqlite::list_foreign_keys(sqlite_session, schema, table).await
        }
        DbSession::D1(d1_session) => d1::list_foreign_keys(d1_session, schema, table).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_foreign_keys(clickhouse_session, schema, table).await
        }
    }
}

pub async fn list_all_foreign_keys(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_all_foreign_keys(client).await
                    } else {
                        postgres::list_all_foreign_keys_pg(client).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool.list_all_foreign_keys(&entry.operations).await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::list_all_foreign_keys(sqlite_session).await,
        DbSession::D1(d1_session) => d1::list_all_foreign_keys(d1_session).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_all_foreign_keys(clickhouse_session).await
        }
    }
}

pub async fn list_indexes(
    manager: &SessionManager,
    session_id: Uuid,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                let schema = schema.to_string();
                let table = table.to_string();
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_indexes(client, &schema, &table).await
                    } else {
                        postgres::list_indexes_pg(client, &schema, &table).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool
            .list_indexes(&entry.operations, schema.to_string(), table.to_string())
            .await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => {
            sqlite::list_indexes(sqlite_session, schema, table).await
        }
        DbSession::D1(d1_session) => d1::list_indexes(d1_session, schema, table).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_indexes(clickhouse_session, schema, table).await
        }
    }
}

pub async fn list_database_metadata(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<MetadataGroup>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move {
                    if cockroach {
                        cockroach::list_database_metadata(client).await
                    } else {
                        postgres::list_database_metadata_pg(client).await
                    }
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool.list_database_metadata(&entry.operations).await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::list_database_metadata(sqlite_session).await,
        DbSession::D1(d1_session) => d1::list_database_metadata(d1_session).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::list_database_metadata(clickhouse_session).await
        }
    }
}

pub async fn load_table_page(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    schema: String,
    table: String,
    offset: u32,
    limit: u32,
    filters: Vec<TableFilter>,
    sort: Option<TableSort>,
    count_total: bool,
) -> Result<TablePage, String> {
    load_table_page_with_cursor(
        manager,
        session_id,
        operation_id,
        schema,
        table,
        offset,
        limit,
        filters,
        sort,
        count_total,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn load_table_page_with_cursor(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    schema: String,
    table: String,
    offset: u32,
    limit: u32,
    filters: Vec<TableFilter>,
    sort: Option<TableSort>,
    count_total: bool,
    after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let schema_pg = schema.clone();
        let table_pg = table.clone();
        let filters_pg = filters.clone();
        let sort_pg = sort.clone();
        let cockroach = entry.engine.is_cockroach();
        return entry
            .postgres_run(operation_id, None, |client, _cancel| {
                Box::pin(async move {
                    if cockroach {
                        return cockroach::load_page_with_cursor(
                            client,
                            &schema_pg,
                            &table_pg,
                            offset,
                            limit,
                            &filters_pg,
                            sort_pg.as_ref(),
                            count_total,
                            after.as_deref(),
                        )
                        .await;
                    }
                    load_table_page_postgres(
                        client,
                        &schema_pg,
                        &table_pg,
                        offset,
                        limit,
                        filters_pg,
                        sort_pg,
                        count_total,
                        session_id,
                        after,
                    )
                    .await
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool
            .load_page(
                &entry.operations,
                operation_id,
                schema,
                table,
                offset,
                limit,
                filters,
                sort,
                count_total,
                after,
            )
            .await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => {
            return sqlite::load_page_with_cursor(
                sqlite_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
                after,
            )
            .await;
        }
        DbSession::D1(d1_session) => {
            return d1::load_page_with_cursor(
                d1_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
                after,
            )
            .await;
        }
        DbSession::ClickHouse(clickhouse_session) => {
            return clickhouse::load_page_with_cursor(
                clickhouse_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
                after,
            )
            .await;
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn load_table_page_postgres(
    client: &Client,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: Vec<TableFilter>,
    sort: Option<TableSort>,
    count_total: bool,
    session_id: Uuid,
    after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    let meta = postgres::load_table_meta(client, &schema, &table).await?;
    if meta.columns.is_empty() {
        return Err("Relation has no visible columns.".into());
    }
    let is_view = matches!(meta.relation_kind.as_deref(), Some("v" | "m"));

    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let fetch_limit = limit + 1;
    let order_columns =
        crate::common::keyset_order_columns(&meta.columns, &meta.primary_indices, sort.as_ref())?;
    let (sql, params) = postgres::build_table_page_query_with_cursor(
        &schema,
        &table,
        &meta,
        offset,
        fetch_limit,
        &filters,
        sort.as_ref(),
        after.as_deref(),
    )?;

    let total_rows = if count_total {
        let (count_sql, count_params) =
            postgres::build_table_count_query(&schema, &table, &meta, &filters)?;
        let row = client
            .query_one(&count_sql, &postgres::sql_params(&count_params))
            .await
            .map_err(|error| postgres::format_pg_error(&error))?;
        Some(
            row.try_get::<_, i64>(0)
                .map_err(|error| error.to_string())?
                .max(0) as u64,
        )
    } else {
        None
    };
    let rows = client
        .query(&sql, &postgres::sql_params(&params))
        .await
        .map_err(|error| postgres::format_pg_error(&error))?;
    let mut page_rows = Vec::with_capacity(fetch_limit as usize);
    let mut budget = QueryBudget::new();
    for row in rows {
        let version: String = if is_view {
            String::new()
        } else {
            row.try_get(0).map_err(|error| error.to_string())?
        };
        let value_offset = if is_view { 0 } else { 1 };
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for index in 0..meta.columns.len() {
            let value = row
                .try_get::<_, Option<String>>(index + value_offset)
                .map_err(|error| error.to_string())?;
            let (value, clipped) = budget.page_cell_flagged(value);
            values.push(value);
            truncated.push(clipped);
        }
        page_rows.push(crate::common::grid_row(
            &meta,
            values,
            truncated,
            version,
            &mut budget,
        ));
    }

    let has_more = page_rows.len() > limit as usize;
    page_rows.truncate(limit as usize);
    let next_cursor = crate::common::page_next_cursor(order_columns.as_deref(), &page_rows);
    let clipped_cells = page_rows
        .iter()
        .map(|row| row.truncated.iter().filter(|truncated| **truncated).count())
        .sum::<usize>();
    if clipped_cells > 0 {
        log::info!(
            "table page clipped: session={session_id}, rows={}, clipped_cells={}, offset={}, limit={}",
            page_rows.len(),
            clipped_cells,
            offset,
            limit
        );
    }
    let editable = meta.editable();
    Ok(TablePage {
        columns: meta.columns,
        rows: page_rows,
        offset,
        limit,
        total_rows,
        has_more,
        editable,
        next_cursor,
    })
}

async fn apply_grid_changes_postgres(
    client: &mut Client,
    schema: &str,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    let meta = postgres::load_table_meta(client, &schema, &table).await?;
    if !meta.editable() {
        return Err("Grid editing requires a table with a primary key.".into());
    }
    let open_transaction = postgres::postgres_transaction_assigned(client).await?;
    if open_transaction {
        return Err(
            "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
        );
    }

    let transaction = client
        .transaction()
        .await
        .map_err(|error| postgres::format_pg_error(&error))?;
    let mut applied = 0;
    for change in changes {
        match change {
            GridChange::Insert { values } => {
                let (sql, params) = postgres::build_insert(&schema, &table, &meta, values)?;
                let refs = postgres::sql_params(&params);
                let count = transaction
                    .execute(&sql, &refs)
                    .await
                    .map_err(|error| postgres::format_pg_error(&error))?;
                ensure_one_row(count)?;
            }
            GridChange::Update {
                key,
                version,
                values,
                truncated,
                ..
            } => {
                ensure_untruncated_primary_keys(&meta.primary_indices, &truncated)?;
                let (sql, params) =
                    postgres::build_update(&schema, &table, &meta, key, version, values)?;
                let refs = postgres::sql_params(&params);
                let count = transaction
                    .execute(&sql, &refs)
                    .await
                    .map_err(|error| postgres::format_pg_error(&error))?;
                ensure_one_row(count)?;
            }
            GridChange::Delete {
                key,
                version,
                truncated,
                ..
            } => {
                ensure_untruncated_primary_keys(&meta.primary_indices, &truncated)?;
                let (sql, params) = postgres::build_delete(&schema, &table, &meta, key, version)?;
                let refs = postgres::sql_params(&params);
                let count = transaction
                    .execute(&sql, &refs)
                    .await
                    .map_err(|error| postgres::format_pg_error(&error))?;
                ensure_one_row(count)?;
            }
        }
        applied += 1;
    }

    transaction
        .commit()
        .await
        .map_err(|error| format!("COMMIT_OUTCOME_UNKNOWN: {error}"))?;
    Ok(ApplySummary { applied })
}

pub async fn apply_grid_changes(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    schema: String,
    table: String,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    if changes.is_empty() {
        return Ok(ApplySummary { applied: 0 });
    }
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        if entry.engine.is_cockroach() {
            return Err("CockroachDB tables are read-only in Koyo. Use SQL to modify rows.".into());
        }
        if entry.postgres_transaction_open() {
            return Err(
                "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
            );
        }
        let schema_pg = schema.clone();
        let table_pg = table.clone();
        return entry
            .postgres_run(operation_id, None, |client, _cancel| {
                Box::pin(async move {
                    apply_grid_changes_postgres(client, &schema_pg, &table_pg, changes).await
                })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        if pool.transaction_open() {
            return Err(
                "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
            );
        }
        return pool
            .apply_changes(&entry.operations, operation_id, schema, table, changes)
            .await;
    }
    let mut session_guard = entry.session.lock().await;
    let cancel = entry
        .cancel
        .lock()
        .await
        .clone()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    let _active = QueryGuard::try_begin(&entry.operations, operation_id, cancel)?;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => {
            return sqlite::apply_changes(sqlite_session, &schema, &table, changes).await;
        }
        DbSession::D1(d1_session) => {
            return d1::apply_changes(d1_session, &schema, &table, changes).await;
        }
        DbSession::ClickHouse(clickhouse_session) => {
            return clickhouse::apply_changes(clickhouse_session, &schema, &table, changes).await;
        }
    }
}

pub async fn run_sql(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    sql: String,
    transaction_before: bool,
    transaction_after: bool,
) -> Result<QueryOutput, String> {
    if sql.trim().is_empty() {
        return Err("Enter SQL to run.".into());
    }
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        let sql_pg = sql.clone();
        return entry
            .postgres_run(
                operation_id,
                Some((transaction_before, transaction_after)),
                |client, cancel| {
                    Box::pin(async move { collect_query(client, &sql_pg, Some(&cancel)).await })
                },
            )
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool
            .run_sql(
                &entry.operations,
                operation_id,
                sql,
                transaction_before,
                transaction_after,
            )
            .await;
    }
    let mut session_guard = entry.session.lock().await;
    let cancel = entry
        .cancel
        .lock()
        .await
        .clone()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    let _active = QueryGuard::try_begin(&entry.operations, operation_id, cancel)?;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::run_sql(sqlite_session, &sql).await,
        DbSession::D1(d1_session) => d1::run_sql(d1_session, &sql).await,
        DbSession::ClickHouse(clickhouse_session) => {
            clickhouse::run_sql(clickhouse_session, &sql).await
        }
    }
}

async fn cancel_oversized_query(
    cancel: Option<&CancelState>,
    cancel_sent: &mut bool,
    read_deadline: &mut Option<tokio::time::Instant>,
) -> Result<(), String> {
    if *cancel_sent {
        return Ok(());
    }
    let Some(cancel) = cancel else {
        return Err("Query exceeded result limits, but it cannot be cancelled.".into());
    };
    match tokio::time::timeout(DISCONNECT_TIMEOUT, send_cancel(cancel)).await {
        Ok(Ok(())) => {
            *cancel_sent = true;
            *read_deadline = Some(tokio::time::Instant::now() + DISCONNECT_TIMEOUT);
            Ok(())
        }
        Ok(Err(error)) => Err(format!(
            "Query exceeded result limits and cancellation failed: {error}"
        )),
        Err(_) => Err("Query exceeded result limits and cancellation timed out.".into()),
    }
}

pub(super) async fn collect_query(
    client: &Client,
    sql: &str,
    cancel: Option<&CancelState>,
) -> Result<QueryOutput, String> {
    let stream = client
        .simple_query_raw(sql)
        .await
        .map_err(|error| postgres::format_pg_error(&error))?;
    futures_util::pin_mut!(stream);

    let mut result_sets: Vec<QueryResultSet> = Vec::new();
    let mut affected_rows = Vec::new();
    let mut budget = QueryBudget::new();
    let mut truncated = false;
    let mut cancel_sent = false;
    let mut accept_rows = false;
    let mut statement_has_rows = false;
    let mut read_deadline: Option<tokio::time::Instant> = None;
    loop {
        let message = match read_deadline {
            Some(deadline) => match tokio::time::timeout_at(deadline, stream.try_next()).await {
                Ok(result) => result,
                Err(_) => {
                    return Err(
                        "Query exceeded 1,000 rows and did not stop after cancellation.".into(),
                    );
                }
            },
            None => stream.try_next().await,
        };
        let message = match message {
            Ok(Some(message)) => message,
            Ok(None) => break,
            Err(error)
                if cancel_sent
                    && error.code() == Some(&tokio_postgres::error::SqlState::QUERY_CANCELED) =>
            {
                break;
            }
            Err(error) => return Err(postgres::format_pg_error(&error)),
        };
        match message {
            SimpleQueryMessage::RowDescription(columns) => {
                statement_has_rows = true;
                if result_sets.len() >= MAX_RESULT_SETS || budget.exhausted() {
                    truncated = true;
                    accept_rows = false;
                    cancel_oversized_query(cancel, &mut cancel_sent, &mut read_deadline).await?;
                    continue;
                }
                result_sets.push(QueryResultSet {
                    columns: columns
                        .iter()
                        .map(|column| budget.column(column.name().to_owned()))
                        .collect(),
                    rows: Vec::new(),
                });
                accept_rows = true;
            }
            SimpleQueryMessage::Row(row) => {
                let Some(result_set) = result_sets.last_mut() else {
                    continue;
                };
                if accept_rows && result_set.rows.len() < QUERY_ROW_LIMIT && !budget.exhausted() {
                    let mut values = Vec::with_capacity(row.len());
                    for index in 0..row.len() {
                        values.push(budget.cell_str(row.get(index)));
                    }
                    result_set.rows.push(values);
                } else {
                    truncated = true;
                    cancel_oversized_query(cancel, &mut cancel_sent, &mut read_deadline).await?;
                }
            }
            SimpleQueryMessage::CommandComplete(count) => {
                // SELECT also reports its row count here; only statements
                // without a row description (DML/DDL) have affected rows.
                if !statement_has_rows {
                    if affected_rows.len() < MAX_AFFECTED_ROWS {
                        affected_rows.push(count);
                    } else {
                        truncated = true;
                        cancel_oversized_query(cancel, &mut cancel_sent, &mut read_deadline)
                            .await?;
                    }
                }
                statement_has_rows = false;
            }
            _ => {}
        }
    }

    let truncated = truncated || budget.truncated();
    if truncated {
        let rows: usize = result_sets.iter().map(|set| set.rows.len()).sum();
        log::info!(
            "query result truncated: result_sets={}, rows={}, affected_rows={}, budget_exhausted={}",
            result_sets.len(),
            rows,
            affected_rows.len(),
            budget.exhausted()
        );
    }
    Ok(QueryOutput {
        result_sets,
        affected_rows,
        truncated,
    })
}
