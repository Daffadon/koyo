use crate::{
    common::{
        MAX_AFFECTED_ROWS, MAX_RESULT_SETS, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT,
        ensure_one_row, ensure_untruncated_primary_keys,
    },
    models::{
        ApplySummary, ColumnCatalogEntry, ConnectionInfo, ConnectionProfile, Engine,
        ForeignKeyInfo, GridChange, GridRow, MetadataGroup, QueryOutput, QueryResultSet,
        SchemaObject, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
    },
    mssql, mysql, oracle, postgres,
    sqlite::{self, SqliteSession},
};
use futures_util::TryStreamExt;
use rustls_tokio_postgres::{MakeRustlsConnect, config_platform_verifier};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;
use tokio_postgres::{CancelToken, Client, SimpleQueryMessage, config::SslMode};
use uuid::Uuid;

const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct SessionManager {
    sessions: Mutex<HashMap<Uuid, Arc<SessionEntry>>>,
}

#[derive(Default)]
struct OperationState {
    active: Option<Uuid>,
    cancelled: HashSet<Uuid>,
}

struct SessionEntry {
    session: Mutex<Option<DbSession>>,
    cancel: Mutex<Option<CancelState>>,
    operations: std::sync::Mutex<OperationState>,
    connection_task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl SessionEntry {
    fn new(
        session: DbSession,
        cancel: CancelState,
        connection_task: Option<tokio::task::JoinHandle<()>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            session: Mutex::new(Some(session)),
            cancel: Mutex::new(Some(cancel)),
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(connection_task),
        })
    }
}

#[derive(Clone)]
enum CancelState {
    Postgres {
        token: CancelToken,
        ssl_mode: crate::models::SslMode,
    },
    Sqlite {
        interrupt: Arc<rusqlite::InterruptHandle>,
    },
    Mysql {
        opts: mysql_async::Opts,
        connection_id: u32,
    },
    Mssql {
        config: tiberius::Config,
        spid: i16,
    },
    Oracle,
}

enum DbSession {
    Postgres(Client),
    Sqlite(SqliteSession),
    Mysql(mysql::MysqlSession),
    Mssql(mssql::MssqlSession),
    Oracle(oracle::OracleSession),
}

struct QueryGuard<'a> {
    operations: &'a std::sync::Mutex<OperationState>,
    operation_id: Uuid,
}

impl<'a> QueryGuard<'a> {
    fn try_begin(
        operations: &'a std::sync::Mutex<OperationState>,
        operation_id: Uuid,
    ) -> Result<Self, String> {
        let mut state = operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.cancelled.remove(&operation_id) {
            return Err("Operation was cancelled before it started.".into());
        }
        state.active = Some(operation_id);
        Ok(Self {
            operations,
            operation_id,
        })
    }
}

impl Drop for QueryGuard<'_> {
    fn drop(&mut self) {
        let mut state = self
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active == Some(self.operation_id) {
            state.active = None;
        }
    }
}

async fn get_session(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Arc<SessionEntry>, String> {
    manager
        .sessions
        .lock()
        .await
        .get(&session_id)
        .cloned()
        .ok_or_else(|| "Session is no longer connected.".to_string())
}

pub async fn connect(
    manager: &SessionManager,
    profile: &ConnectionProfile,
    password: &str,
) -> Result<ConnectionInfo, String> {
    let profile = profile.clone();
    let session_id = Uuid::new_v4();

    match profile.engine {
        Engine::Sqlite => {
            let (session, server_version) = sqlite::connect(&profile.sqlite_path).await?;
            let cancel = CancelState::Sqlite {
                interrupt: session.interrupt.clone(),
            };
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(DbSession::Sqlite(session), cancel, None),
            );
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user: "local".to_string(),
            });
        }
        Engine::Mysql | Engine::Mariadb => {
            let (session, server_version, current_user, opts) =
                mysql::connect(&profile, password).await?;
            let cancel = CancelState::Mysql {
                opts,
                connection_id: session.connection_id,
            };
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(DbSession::Mysql(session), cancel, None),
            );
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user,
            });
        }
        Engine::SqlServer => {
            let (session, server_version, current_user, config) =
                mssql::connect(&profile, password).await?;
            let cancel = CancelState::Mssql {
                config,
                spid: session.spid,
            };
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(DbSession::Mssql(session), cancel, None),
            );
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user,
            });
        }
        Engine::Oracle => {
            let (session, server_version, current_user) =
                oracle::connect(&profile, password).await?;
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(DbSession::Oracle(session), CancelState::Oracle, None),
            );
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user,
            });
        }
        Engine::Postgres => {}
    }

    let mut config = tokio_postgres::Config::new();
    config
        .host(&profile.host)
        .port(profile.port)
        .user(&profile.username)
        .password(password)
        .dbname(&profile.database)
        .application_name("Koyo");
    config.ssl_mode(match profile.ssl_mode {
        crate::models::SslMode::VerifyFull => SslMode::Require,
        crate::models::SslMode::Disable => SslMode::Disable,
    });

    let (client, connection_task) = match profile.ssl_mode {
        crate::models::SslMode::VerifyFull => {
            let tls = config_platform_verifier().map_err(|error| {
                format!("Could not initialize system TLS verification: {error}")
            })?;
            let (client, connection) = config
                .connect(MakeRustlsConnect::new(tls))
                .await
                .map_err(|error| format!("PostgreSQL connection failed: {error}"))?;
            let task = tokio::spawn(async move {
                if let Err(error) = connection.await {
                    log::warn!("PostgreSQL connection closed: {error}");
                }
            });
            (client, Some(task))
        }
        crate::models::SslMode::Disable => {
            let (client, connection) = config
                .connect(tokio_postgres::NoTls)
                .await
                .map_err(|error| format!("PostgreSQL connection failed: {error}"))?;
            let task = tokio::spawn(async move {
                if let Err(error) = connection.await {
                    log::warn!("PostgreSQL connection closed: {error}");
                }
            });
            (client, Some(task))
        }
    };

    let row = client
        .query_one(
            "SELECT current_user, current_setting('server_version')",
            &[],
        )
        .await
        .map_err(|error| format!("Could not read PostgreSQL server details: {error}"))?;
    let current_user: String = row
        .try_get(0)
        .map_err(|error| format!("Could not read current PostgreSQL user: {error}"))?;
    let server_version: String = row
        .try_get(1)
        .map_err(|error| format!("Could not read PostgreSQL server version: {error}"))?;

    let cancel = CancelState::Postgres {
        token: client.cancel_token(),
        ssl_mode: profile.ssl_mode,
    };
    manager.sessions.lock().await.insert(
        session_id,
        SessionEntry::new(DbSession::Postgres(client), cancel, connection_task),
    );
    Ok(ConnectionInfo {
        session_id,
        profile,
        server_version,
        current_user,
    })
}

pub async fn disconnect(manager: &SessionManager, session_id: Uuid) -> Result<(), String> {
    let entry = get_session(manager, session_id).await?;
    let connection_task = entry
        .connection_task
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    let has_active = entry
        .operations
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .active
        .is_some();
    if has_active && let Some(cancel) = entry.cancel.lock().await.clone() {
        let _ = tokio::time::timeout(DISCONNECT_TIMEOUT, send_cancel(&cancel)).await;
    }
    if let Some(task) = connection_task {
        task.abort();
        log::info!("aborted PostgreSQL connection task for session {session_id}");
    }
    let mut session = match tokio::time::timeout(DISCONNECT_TIMEOUT, entry.session.lock()).await {
        Ok(session) => session,
        Err(_) => {
            // The operation still holds the session. Drop the map entry and
            // credentials now. The running task owns the last Arc, so the
            // session closes when that task releases it; a detached waiter
            // would keep the connection alive forever if the task never ends.
            *entry.cancel.lock().await = None;
            {
                let mut ops = entry
                    .operations
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                ops.active = None;
                ops.cancelled.clear();
            }
            manager.sessions.lock().await.remove(&session_id);
            return Err(
                "Session was detached while a database operation was still finishing.".to_string(),
            );
        }
    };
    *session = None;
    *entry.cancel.lock().await = None;
    {
        let mut ops = entry
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ops.active = None;
        ops.cancelled.clear();
    }
    manager.sessions.lock().await.remove(&session_id);
    Ok(())
}

pub async fn ping(manager: &SessionManager, session_id: Uuid) -> Result<(), String> {
    let entry = get_session(manager, session_id).await?;
    let ping = async {
        let Ok(mut session_guard) = entry.session.try_lock() else {
            return Ok(());
        };
        let session = session_guard
            .as_mut()
            .ok_or_else(|| "Session is no longer connected.".to_string())?;
        match session {
            DbSession::Postgres(client) => client
                .simple_query("SELECT 1")
                .await
                .map(|_| ())
                .map_err(|error| postgres::format_pg_error(&error)),
            DbSession::Sqlite(sqlite_session) => sqlite::ping(sqlite_session).await,
            DbSession::Mysql(mysql_session) => mysql::ping(mysql_session).await,
            DbSession::Mssql(mssql_session) => mssql::ping(mssql_session).await,
            DbSession::Oracle(oracle_session) => oracle::ping(oracle_session).await,
        }
    };
    tokio::time::timeout(Duration::from_secs(2), ping)
        .await
        .map_err(|_| "Database ping timed out.".to_string())?
}

pub async fn cancel_query(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
) -> Result<bool, String> {
    let entry = get_session(manager, session_id).await?;
    {
        let mut ops = entry
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if ops.active != Some(operation_id) {
            if ops.cancelled.len() >= 64 {
                ops.cancelled.clear();
            }
            ops.cancelled.insert(operation_id);
            return Ok(false);
        }
    }
    let cancel = entry
        .cancel
        .lock()
        .await
        .clone()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    tokio::time::timeout(DISCONNECT_TIMEOUT, send_cancel(&cancel))
        .await
        .map_err(|_| "Cancellation timed out.".to_string())??;
    Ok(true)
}

async fn send_cancel(cancel: &CancelState) -> Result<(), String> {
    match cancel {
        CancelState::Postgres { token, ssl_mode } => match ssl_mode {
            crate::models::SslMode::VerifyFull => {
                let tls = config_platform_verifier().map_err(|error| {
                    format!("Could not initialize system TLS verification: {error}")
                })?;
                token
                    .cancel_query(MakeRustlsConnect::new(tls))
                    .await
                    .map_err(|error| error.to_string())
            }
            crate::models::SslMode::Disable => token
                .cancel_query(tokio_postgres::NoTls)
                .await
                .map_err(|error| error.to_string()),
        },
        CancelState::Sqlite { interrupt } => {
            interrupt.interrupt();
            Ok(())
        }
        CancelState::Mysql {
            opts,
            connection_id,
        } => mysql::cancel_query(opts, *connection_id).await,
        CancelState::Mssql { config, spid } => mssql::cancel_query(config, *spid).await,
        CancelState::Oracle => oracle::cancel_query(),
    }
}

pub async fn list_tables(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<TableSummary>, String> {
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    let client = match session {
        DbSession::Postgres(client) => client,
        DbSession::Sqlite(sqlite_session) => return sqlite::list_tables(sqlite_session).await,
        DbSession::Mysql(mysql_session) => return mysql::list_tables(mysql_session).await,
        DbSession::Mssql(mssql_session) => return mssql::list_tables(mssql_session).await,
        DbSession::Oracle(oracle_session) => return oracle::list_tables(oracle_session).await,
    };
    postgres::list_tables_pg(client).await
}

pub async fn list_schema_objects(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<SchemaObject>, String> {
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Postgres(client) => postgres::list_schema_objects_pg(client).await,
        DbSession::Sqlite(sqlite_session) => sqlite::list_schema_objects(sqlite_session).await,
        DbSession::Mysql(mysql_session) => mysql::list_schema_objects(mysql_session).await,
        DbSession::Mssql(mssql_session) => mssql::list_schema_objects(mssql_session).await,
        DbSession::Oracle(oracle_session) => oracle::list_schema_objects(oracle_session).await,
    }
}

pub async fn list_column_catalog(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<ColumnCatalogEntry>, String> {
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Postgres(client) => postgres::list_columns_pg(client).await,
        DbSession::Sqlite(sqlite_session) => sqlite::list_columns(sqlite_session).await,
        DbSession::Mysql(mysql_session) => mysql::list_columns(mysql_session).await,
        DbSession::Mssql(mssql_session) => mssql::list_columns(mssql_session).await,
        DbSession::Oracle(oracle_session) => oracle::list_columns(oracle_session).await,
    }
}

pub async fn list_foreign_keys(
    manager: &SessionManager,
    session_id: Uuid,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Postgres(client) => postgres::list_foreign_keys_pg(client, schema, table).await,
        DbSession::Sqlite(sqlite_session) => {
            sqlite::list_foreign_keys(sqlite_session, schema, table).await
        }
        DbSession::Mysql(mysql_session) => {
            mysql::list_foreign_keys(mysql_session, schema, table).await
        }
        DbSession::Mssql(mssql_session) => {
            mssql::list_foreign_keys(mssql_session, schema, table).await
        }
        DbSession::Oracle(oracle_session) => {
            oracle::list_foreign_keys(oracle_session, schema, table).await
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
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Postgres(client) => postgres::list_indexes_pg(client, schema, table).await,
        DbSession::Sqlite(sqlite_session) => {
            sqlite::list_indexes(sqlite_session, schema, table).await
        }
        DbSession::Mysql(mysql_session) => mysql::list_indexes(mysql_session, schema, table).await,
        DbSession::Mssql(mssql_session) => mssql::list_indexes(mssql_session, schema, table).await,
        DbSession::Oracle(oracle_session) => {
            oracle::list_indexes(oracle_session, schema, table).await
        }
    }
}

pub async fn list_database_metadata(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<MetadataGroup>, String> {
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Postgres(client) => postgres::list_database_metadata_pg(client).await,
        DbSession::Sqlite(sqlite_session) => sqlite::list_database_metadata(sqlite_session).await,
        DbSession::Mysql(mysql_session) => mysql::list_database_metadata(mysql_session).await,
        DbSession::Mssql(mssql_session) => mssql::list_database_metadata(mssql_session).await,
        DbSession::Oracle(oracle_session) => oracle::list_database_metadata(oracle_session).await,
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
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.try_lock().map_err(|_| {
        "The session is busy with another statement. Wait for it to finish or cancel it."
            .to_string()
    })?;
    let _active = QueryGuard::try_begin(&entry.operations, operation_id)?;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    let client = match session {
        DbSession::Postgres(client) => client,
        DbSession::Sqlite(sqlite_session) => {
            return sqlite::load_page(
                sqlite_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
            )
            .await;
        }
        DbSession::Mysql(mysql_session) => {
            return mysql::load_page(
                mysql_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
            )
            .await;
        }
        DbSession::Mssql(mssql_session) => {
            return mssql::load_page(
                mssql_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
            )
            .await;
        }
        DbSession::Oracle(oracle_session) => {
            return oracle::load_page(
                oracle_session,
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
            )
            .await;
        }
    };
    let meta = postgres::load_table_meta(client, &schema, &table).await?;
    if meta.columns.is_empty() {
        return Err("Relation has no visible columns.".into());
    }
    let is_view = matches!(meta.relation_kind.as_deref(), Some("v" | "m"));

    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let fetch_limit = limit + 1;
    let (sql, params) = postgres::build_table_page_query(
        &schema,
        &table,
        &meta,
        offset,
        fetch_limit,
        &filters,
        sort.as_ref(),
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
        let key: Vec<Option<String>> = meta
            .columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.primary_key)
            .map(|(index, _)| values[index].clone())
            .collect();
        budget.charge_bytes(key.iter().flatten().map(String::len).sum());
        page_rows.push(GridRow {
            version,
            key,
            values,
            truncated,
        });
    }

    let has_more = page_rows.len() > limit as usize;
    page_rows.truncate(limit as usize);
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
    })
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
    let mut session_guard = entry.session.lock().await;
    let _active = QueryGuard::try_begin(&entry.operations, operation_id)?;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    let client = match session {
        DbSession::Postgres(client) => client,
        DbSession::Sqlite(sqlite_session) => {
            return sqlite::apply_changes(sqlite_session, &schema, &table, changes).await;
        }
        DbSession::Mysql(mysql_session) => {
            return mysql::apply_changes(mysql_session, &schema, &table, changes).await;
        }
        DbSession::Mssql(mssql_session) => {
            return mssql::apply_changes(mssql_session, &schema, &table, changes).await;
        }
        DbSession::Oracle(oracle_session) => {
            return oracle::apply_changes(oracle_session, &schema, &table, changes).await;
        }
    };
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

pub async fn run_sql(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    sql: String,
) -> Result<QueryOutput, String> {
    if sql.trim().is_empty() {
        return Err("Enter SQL to run.".into());
    }
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let _active = QueryGuard::try_begin(&entry.operations, operation_id)?;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    let client = match session {
        DbSession::Postgres(client) => client,
        DbSession::Sqlite(sqlite_session) => {
            return sqlite::run_sql(sqlite_session, &sql).await;
        }
        DbSession::Mysql(mysql_session) => {
            return mysql::run_sql(mysql_session, &sql).await;
        }
        DbSession::Mssql(mssql_session) => {
            return mssql::run_sql(mssql_session, &sql).await;
        }
        DbSession::Oracle(oracle_session) => {
            return oracle::run_sql(oracle_session, &sql).await;
        }
    };
    let cancel = entry.cancel.lock().await.clone();
    collect_query(client, &sql, cancel.as_ref()).await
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

async fn collect_query(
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
                if affected_rows.len() < MAX_AFFECTED_ROWS {
                    affected_rows.push(count);
                } else {
                    truncated = true;
                    cancel_oversized_query(cancel, &mut cancel_sent, &mut read_deadline).await?;
                }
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

/// Whether an engine error means the session itself is gone, rather than the
/// statement failing on a live connection. Kept as string matching because
/// the engine adapters return user-facing `String` errors.
pub fn is_connection_lost(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();

    // PostgreSQL server errors are formatted with their SQLSTATE. Only the
    // connection/administrative classes are transport failures; a statement
    // error must never tear down the whole profile just because a value in
    // its text happens to contain words like "socket error".
    if let Some(state) = lower.strip_prefix("sqlstate ") {
        return state.starts_with("08") || state.starts_with("57p");
    }
    // MySQL reports server errors as "ERROR <code> ...". Only known
    // connection/transport codes are fatal; syntax and constraint errors are
    // statement failures.
    if let Some(rest) = lower.strip_prefix("error ")
        && let Some(code) = rest.split_whitespace().next()
    {
        return matches!(
            code,
            "1053" | "1077" | "2002" | "2003" | "2006" | "2013" | "2055"
        );
    }

    const PATTERNS: &[&str] = &[
        "connection closed",
        "connection is closed",
        "connection was closed",
        "connection reset",
        "connection terminated",
        "terminating connection",
        "server closed the connection",
        "lost connection",
        "broken pipe",
        "error communicating with the server",
        "unexpected end of file",
        "unexpected eof",
        "could not receive data from server",
        "tcp provider error",
        "socket error",
        "session is no longer connected",
        "ora-03113",
        "ora-03114",
        "ora-03135",
        "did not stop after cancellation",
        "cancellation failed",
        "cancellation timed out",
        "session is in the kill state",
        "severe error occurred on the current command",
    ];
    PATTERNS.iter().any(|pattern| lower.contains(pattern))
}

#[cfg(test)]
mod tests {
    use super::{OperationState, QueryGuard};
    use crate::common::{TableMeta, quote_identifier};
    use crate::models::{ColumnInfo, FilterKind, FilterOperator, TableFilter, TableSort};
    use crate::postgres::{
        build_delete, build_insert, build_table_page_query, build_update, cast_placeholder,
        page_column_expression, valid_type_name,
    };

    #[test]
    fn query_guard_tracks_and_respects_pre_start_cancellation() {
        let state = std::sync::Mutex::new(OperationState::default());
        let id = uuid::Uuid::new_v4();

        let guard = QueryGuard::try_begin(&state, id).expect("begin");
        assert_eq!(state.lock().expect("lock").active, Some(id));
        drop(guard);
        assert_eq!(state.lock().expect("lock").active, None);

        let cancelled_id = uuid::Uuid::new_v4();
        state.lock().expect("lock").cancelled.insert(cancelled_id);
        assert!(QueryGuard::try_begin(&state, cancelled_id).is_err());
        assert_eq!(state.lock().expect("lock").active, None);
    }

    fn column(
        name: &str,
        data_type: &str,
        filter_kind: FilterKind,
        primary_key: bool,
    ) -> ColumnInfo {
        ColumnInfo {
            name: name.to_string(),
            data_type: data_type.to_string(),
            filter_type: data_type.to_string(),
            filter_kind,
            sortable: true,
            nullable: true,
            primary_key,
            generated: false,
            identity: false,
        }
    }

    fn table_meta(columns: Vec<ColumnInfo>, relation_kind: &str) -> TableMeta {
        TableMeta::new(columns, Some(relation_kind.to_string()))
    }

    #[test]
    fn quotes_embedded_identifier_quotes() {
        assert_eq!(quote_identifier("odd\"table"), "\"odd\"\"table\"");
    }

    #[test]
    fn validates_catalog_type_names() {
        assert!(valid_type_name("timestamp with time zone"));
        assert!(valid_type_name("character varying"));
        assert!(valid_type_name("public.\"odd type\"[]"));
        assert!(valid_type_name("public.\"order-status\""));
        assert!(valid_type_name("public.\"price$\""));
        assert!(!valid_type_name("character varying(32)"));
        assert!(!valid_type_name("text OR pg_sleep(10) IS NULL"));
        assert!(!valid_type_name("text UNION SELECT current_user"));
        assert!(!valid_type_name("integer) AND EXISTS(SELECT 1"));
        assert!(!valid_type_name("text); SELECT pg_sleep(1); --"));
        assert!(!valid_type_name("\"unterminated"));
        assert!(!valid_type_name(""));
    }

    #[test]
    fn casts_unbounded_bpchar_and_bit_and_prefixes_bytea_hex() {
        let mut char_col = column("code", "character(10)", FilterKind::Text, true);
        char_col.filter_type = "character".into();
        assert_eq!(cast_placeholder(1, &char_col), "$1::text::bpchar");

        let mut bit_col = column("flags", "bit(8)", FilterKind::Other, false);
        bit_col.filter_type = "bit".into();
        assert_eq!(cast_placeholder(2, &bit_col), "$2::text::bit varying");

        let bytea_col = column("payload", "bytea", FilterKind::Other, true);
        let expr = page_column_expression(&bytea_col);
        assert!(expr.contains("E'\\x' || encode("));
        assert!(expr.contains("32767"));
    }

    #[test]
    fn views_skip_unsortable_first_column_in_order_by() {
        let mut payload = column("payload", "json", FilterKind::Other, false);
        payload.sortable = false;
        let label = column("label", "text", FilterKind::Text, false);
        let meta = table_meta(vec![payload, label], "v");
        let (sql, _) =
            build_table_page_query("public", "v", &meta, 0, 10, &[], None).expect("view order by");
        assert!(sql.contains("ORDER BY \"v\".\"label\" ASC"));
        assert!(!sql.contains("ORDER BY \"v\".\"payload\""));
    }

    #[test]
    fn insert_update_delete_builders_validate_keys_and_columns() {
        use std::collections::BTreeMap;
        let meta = table_meta(
            vec![
                column("id", "integer", FilterKind::Number, true),
                column("name", "text", FilterKind::Text, false),
            ],
            "r",
        );
        let (ins, params) =
            build_insert("public", "items", &meta, BTreeMap::new()).expect("default insert");
        assert_eq!(ins, "INSERT INTO \"public\".\"items\" DEFAULT VALUES");
        assert!(params.is_empty());

        let (del, del_params) =
            build_delete("public", "items", &meta, vec![Some("1".into())], "9".into())
                .expect("delete");
        assert!(del.contains("DELETE FROM \"public\".\"items\" WHERE \"id\" = $1::text::integer AND xmin::text = $2::text"));
        assert_eq!(del_params, vec![Some("1".into()), Some("9".into())]);

        assert!(
            build_update(
                "public",
                "items",
                &meta,
                vec![None],
                "9".into(),
                BTreeMap::from([("name".into(), Some("a".into()))])
            )
            .is_err()
        );
    }

    #[test]
    fn builds_parameterized_filters_and_sorted_order() {
        let meta = table_meta(
            vec![
                column("id", "integer", FilterKind::Number, true),
                column("name", "text", FilterKind::Text, false),
                column("active", "boolean", FilterKind::Boolean, false),
            ],
            "r",
        );
        let filters = vec![
            TableFilter {
                column: "name".into(),
                operator: FilterOperator::Contains,
                value: Some("a_b%".into()),
            },
            TableFilter {
                column: "id".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("2".into()),
            },
            TableFilter {
                column: "active".into(),
                operator: FilterOperator::IsTrue,
                value: None,
            },
        ];
        let sort = TableSort {
            column: "name".into(),
            descending: true,
        };
        let (sql, params) =
            build_table_page_query("public", "items", &meta, 10, 101, &filters, Some(&sort))
                .expect("build page query");

        assert!(sql.contains("strpos(lower(\"name\"::text), lower($1)) > 0"));
        assert!(sql.contains("\"id\" > $2::text::integer"));
        assert!(sql.contains("\"active\" IS TRUE"));
        assert!(sql.contains("ORDER BY \"items\".\"name\" DESC, \"items\".\"id\" ASC"));
        assert!(sql.contains("LIMIT 101 OFFSET 10"));
        assert_eq!(params, vec![Some("a_b%".into()), Some("2".into())]);
    }

    #[test]
    fn casts_use_type_without_typmod() {
        use crate::postgres::build_update;
        use std::collections::BTreeMap;

        let mut code = column("code", "character varying(3)", FilterKind::Text, true);
        code.filter_type = "character varying".into();
        let meta = table_meta(vec![code], "r");
        let filter = TableFilter {
            column: "code".into(),
            operator: FilterOperator::Equals,
            value: Some("abcdef".into()),
        };
        let (sql, _) = build_table_page_query("public", "items", &meta, 0, 101, &[filter], None)
            .expect("build filter query");
        assert!(sql.contains("\"code\" = $1::text::character varying"));
        assert!(!sql.contains("character varying(3)"));

        let values = BTreeMap::from([("code".to_string(), Some("abcdef".to_string()))]);
        let (update_sql, _) = build_update(
            "public",
            "items",
            &meta,
            vec![Some("a".into())],
            "7".into(),
            values,
        )
        .expect("build update");
        assert!(update_sql.contains("\"code\" = $1::text::character varying"));
        assert!(!update_sql.contains("character varying(3)"));
    }

    #[test]
    fn rejects_sort_on_column_without_btree_order() {
        let mut payload = column("payload", "json", FilterKind::Other, false);
        payload.sortable = false;
        let meta = table_meta(vec![payload], "r");
        let sort = TableSort {
            column: "payload".into(),
            descending: false,
        };
        assert!(
            build_table_page_query("public", "items", &meta, 0, 101, &[], Some(&sort)).is_err()
        );
    }

    #[test]
    fn views_use_no_xmin_or_ctid() {
        let meta = table_meta(vec![column("label", "text", FilterKind::Text, false)], "v");
        let (sql, _) = build_table_page_query("public", "item_view", &meta, 0, 101, &[], None)
            .expect("build view query");
        assert!(!sql.contains("xmin"));
        assert!(!sql.contains("ctid"));
        assert!(sql.contains("ORDER BY \"item_view\".\"label\" ASC"));
    }

    #[test]
    fn keyless_tables_use_ctid_for_stable_paging() {
        let meta = table_meta(vec![column("label", "text", FilterKind::Text, false)], "r");
        let (default_sql, _) = build_table_page_query("public", "items", &meta, 0, 101, &[], None)
            .expect("build default query");
        assert!(default_sql.contains("ORDER BY ctid"));

        let sort = TableSort {
            column: "label".into(),
            descending: false,
        };
        let (sorted_sql, _) =
            build_table_page_query("public", "items", &meta, 0, 101, &[], Some(&sort))
                .expect("build sorted query");
        assert!(sorted_sql.contains("ORDER BY \"items\".\"label\" ASC, ctid"));

        let partitioned = table_meta(vec![column("label", "text", FilterKind::Text, false)], "p");
        let (partitioned_sql, _) =
            build_table_page_query("public", "items", &partitioned, 0, 101, &[], None)
                .expect("build partitioned query");
        assert!(partitioned_sql.contains("ORDER BY tableoid, ctid"));
    }

    #[test]
    fn rejects_operator_that_does_not_fit_column_type() {
        let meta = table_meta(vec![column("id", "integer", FilterKind::Number, true)], "r");
        let filter = TableFilter {
            column: "id".into(),
            operator: FilterOperator::Contains,
            value: Some("1".into()),
        };
        assert!(build_table_page_query("public", "items", &meta, 0, 101, &[filter], None).is_err());
    }

    #[test]
    fn rejects_missing_values_and_unknown_columns() {
        let meta = table_meta(vec![column("name", "text", FilterKind::Text, false)], "r");
        let missing_value = TableFilter {
            column: "name".into(),
            operator: FilterOperator::Equals,
            value: Some(String::new()),
        };
        assert!(
            build_table_page_query("public", "items", &meta, 0, 101, &[missing_value], None)
                .is_err()
        );

        let unknown_column = TableFilter {
            column: "missing".into(),
            operator: FilterOperator::IsNull,
            value: None,
        };
        assert!(
            build_table_page_query("public", "items", &meta, 0, 101, &[unknown_column], None)
                .is_err()
        );

        let unknown_sort = TableSort {
            column: "missing".into(),
            descending: false,
        };
        assert!(
            build_table_page_query("public", "items", &meta, 0, 101, &[], Some(&unknown_sort))
                .is_err()
        );
    }

    #[test]
    fn other_columns_only_accept_null_filters() {
        let meta = table_meta(
            vec![column("payload", "jsonb", FilterKind::Other, false)],
            "r",
        );
        let null_filter = TableFilter {
            column: "payload".into(),
            operator: FilterOperator::IsNull,
            value: None,
        };
        assert!(
            build_table_page_query("public", "items", &meta, 0, 101, &[null_filter], None).is_ok()
        );

        let equals_filter = TableFilter {
            column: "payload".into(),
            operator: FilterOperator::Equals,
            value: Some("{}".into()),
        };
        assert!(
            build_table_page_query("public", "items", &meta, 0, 101, &[equals_filter], None)
                .is_err()
        );
    }

    #[tokio::test]
    #[ignore = "requires KOYO_TEST_DATABASE_URL"]
    async fn applies_staged_grid_changes_and_rejects_stale_rows() {
        use crate::common::ensure_one_row;
        use crate::models::SchemaObjectKind;
        use crate::postgres::{
            build_delete, build_insert, build_update, list_database_metadata_pg,
            list_foreign_keys_pg, list_indexes_pg, list_schema_objects_pg, load_table_meta,
            sql_params,
        };
        use std::collections::BTreeMap;
        use tokio_postgres::NoTls;

        let url = std::env::var("KOYO_TEST_DATABASE_URL")
            .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
        let (mut client, connection) = tokio_postgres::connect(&url, NoTls)
            .await
            .expect("connect to test database");
        let connection_task = tokio::spawn(connection);
        let suffix = uuid::Uuid::new_v4().simple().to_string();
        let table = format!("koyo_grid_test_{suffix}");
        let keyless = format!("koyo_keyless_test_{suffix}");
        let child = format!("koyo_child_test_{suffix}");

        client
            .batch_execute(&format!(
                "CREATE TABLE public.{table} (
                     id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
                     name text NOT NULL,
                     note text,
                     code varchar(3)
                 );
                 CREATE TABLE public.{keyless} (label text);
                 CREATE TABLE public.{child} (
                     id bigint PRIMARY KEY,
                     parent_id bigint REFERENCES public.{table}(id)
                 );
                 INSERT INTO public.{table} (name, note, code) VALUES ('seed', 'old', 'abc');"
            ))
            .await
            .expect("create fixture tables");

        let objects = list_schema_objects_pg(&client)
            .await
            .expect("list schema objects");
        assert!(objects.iter().any(|object| object.schema == "public"
            && object.name == table
            && object.kind == SchemaObjectKind::Table));

        let keys = list_foreign_keys_pg(&client, "public", &child)
            .await
            .expect("list foreign keys");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].table, child);
        assert_eq!(keys[0].column, "parent_id");
        assert_eq!(keys[0].referenced_schema, "public");
        assert_eq!(keys[0].referenced_table, table);
        assert_eq!(keys[0].referenced_column, "id");
        assert!(!keys[0].constraint_name.is_empty());

        let inbound = list_foreign_keys_pg(&client, "public", &table)
            .await
            .expect("list foreign keys by target");
        assert!(
            inbound
                .iter()
                .any(|key| key.table == child && key.referenced_table == table)
        );
        let indexes = list_indexes_pg(&client, "public", &table)
            .await
            .expect("list indexes");
        assert!(indexes.iter().any(|index| index.primary));

        let groups = list_database_metadata_pg(&client)
            .await
            .expect("list database metadata");
        assert!(groups.iter().any(|group| group.name == "System Info"));
        assert!(groups.iter().any(|group| group.name == "Roles"));
        assert!(!groups.iter().any(|group| group.name == "Schemas"));
        assert!(groups.iter().all(|group| !group.items.is_empty()));
        assert!(
            groups
                .iter()
                .flat_map(|group| group.items.iter())
                .all(|item| !item.name.is_empty())
        );

        let meta = load_table_meta(&client, "public", &table)
            .await
            .expect("read table metadata");
        assert!(meta.editable());
        assert_eq!(meta.columns[0].filter_kind, FilterKind::Number);
        assert_eq!(meta.columns[1].filter_kind, FilterKind::Text);
        assert!(
            !load_table_meta(&client, "public", &keyless)
                .await
                .expect("read keyless metadata")
                .editable()
        );

        let filters = vec![TableFilter {
            column: "name".into(),
            operator: FilterOperator::Contains,
            value: Some("see".into()),
        }];
        let sort = TableSort {
            column: "name".into(),
            descending: true,
        };
        let (page_sql, page_params) =
            build_table_page_query("public", &table, &meta, 0, 10, &filters, Some(&sort))
                .expect("build filtered page query");
        let page_rows = client
            .query(&page_sql, &sql_params(&page_params))
            .await
            .expect("execute filtered page query");
        assert_eq!(page_rows.len(), 1);
        assert_eq!(
            page_rows[0]
                .try_get::<_, String>(2)
                .expect("read filtered name"),
            "seed"
        );

        let over_length = TableFilter {
            column: "code".into(),
            operator: FilterOperator::Equals,
            value: Some("abcdef".into()),
        };
        let (code_sql, code_params) =
            build_table_page_query("public", &table, &meta, 0, 10, &[over_length], None)
                .expect("build over-length filter query");
        let code_rows = client
            .query(&code_sql, &sql_params(&code_params))
            .await
            .expect("execute over-length filter query");
        assert!(code_rows.is_empty());

        client
            .batch_execute("BEGIN")
            .await
            .expect("begin user transaction");
        client
            .execute(
                &format!("UPDATE public.{table} SET note = note WHERE false"),
                &[],
            )
            .await
            .expect("assign transaction id");
        assert!(
            crate::postgres::postgres_transaction_assigned(&client)
                .await
                .expect("read transaction state")
        );
        client
            .batch_execute("ROLLBACK")
            .await
            .expect("roll back user transaction");
        assert!(
            !crate::postgres::postgres_transaction_assigned(&client)
                .await
                .expect("read transaction state")
        );

        let row = client
            .query_one(
                &format!("SELECT xmin::text, id::text FROM public.{table}"),
                &[],
            )
            .await
            .expect("read original row");
        let version: String = row.get(0);
        let id: String = row.get(1);
        let key = vec![Some(id)];

        let mut update_values = BTreeMap::new();
        update_values.insert("name".to_string(), Some("changed".to_string()));
        let (sql, params) = build_update(
            "public",
            &table,
            &meta,
            key.clone(),
            version.clone(),
            update_values,
        )
        .expect("build update");
        let transaction = client
            .transaction()
            .await
            .expect("begin update transaction");
        let count = transaction
            .execute(&sql, &sql_params(&params))
            .await
            .expect("execute update");
        ensure_one_row(count).expect("single row updated");
        transaction.commit().await.expect("commit update");

        let updated: String = client
            .query_one(&format!("SELECT name FROM public.{table}"), &[])
            .await
            .expect("read updated row")
            .get(0);
        assert_eq!(updated, "changed");

        let mut stale_values = BTreeMap::new();
        stale_values.insert("name".to_string(), Some("stale".to_string()));
        let (stale_sql, stale_params) = build_update(
            "public",
            &table,
            &meta,
            key.clone(),
            version.clone(),
            stale_values,
        )
        .expect("build stale update");
        let transaction = client.transaction().await.expect("begin stale transaction");
        let count = transaction
            .execute(&stale_sql, &sql_params(&stale_params))
            .await
            .expect("execute stale update");
        assert!(ensure_one_row(count).is_err());
        transaction
            .rollback()
            .await
            .expect("roll back stale update");

        let (delete_sql, delete_params) =
            build_delete("public", &table, &meta, key, version).expect("build stale delete");
        let transaction = client
            .transaction()
            .await
            .expect("begin delete transaction");
        let count = transaction
            .execute(&delete_sql, &sql_params(&delete_params))
            .await
            .expect("execute stale delete");
        assert!(ensure_one_row(count).is_err());
        transaction.rollback().await.expect("roll back delete");

        let mut insert_values = BTreeMap::new();
        insert_values.insert("name".to_string(), Some("new".to_string()));
        insert_values.insert("note".to_string(), None);
        let (insert_sql, insert_params) =
            build_insert("public", &table, &meta, insert_values).expect("build insert");
        let count = client
            .execute(&insert_sql, &sql_params(&insert_params))
            .await
            .expect("execute insert");
        ensure_one_row(count).expect("single row inserted");

        client
            .batch_execute(&format!(
                "DROP TABLE public.{child}; DROP TABLE public.{table}; DROP TABLE public.{keyless};"
            ))
            .await
            .expect("drop fixture tables");
        connection_task.abort();
    }

    #[tokio::test]
    #[ignore = "requires KOYO_TEST_DATABASE_URL"]
    async fn cancels_a_running_statement() {
        use super::collect_query;
        use tokio_postgres::NoTls;

        let url = std::env::var("KOYO_TEST_DATABASE_URL")
            .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
        let (client, connection) = tokio_postgres::connect(&url, NoTls)
            .await
            .expect("connect to test database");
        let connection_task = tokio::spawn(connection);
        let cancel = client.cancel_token();
        let query =
            tokio::spawn(async move { collect_query(&client, "SELECT pg_sleep(10)", None).await });

        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        cancel.cancel_query(NoTls).await.expect("send cancellation");
        let result = tokio::time::timeout(std::time::Duration::from_secs(5), query)
            .await
            .expect("cancelled query returns promptly")
            .expect("query task completes");
        assert!(result.is_err(), "cancelled query should fail");
        connection_task.abort();
    }

    #[tokio::test]
    #[ignore = "requires KOYO_TEST_DATABASE_URL"]
    async fn caps_result_bytes_and_stops_after_row_cap() {
        use super::{CancelState, collect_query};
        use crate::models::SslMode;
        use tokio_postgres::NoTls;

        let url = std::env::var("KOYO_TEST_DATABASE_URL")
            .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
        let (client, connection) = tokio_postgres::connect(&url, NoTls)
            .await
            .expect("connect to test database");
        let connection_task = tokio::spawn(connection);
        let cancel = CancelState::Postgres {
            token: client.cancel_token(),
            ssl_mode: SslMode::Disable,
        };

        let output = collect_query(&client, "SELECT repeat('x', 1000000)", Some(&cancel))
            .await
            .expect("large select");
        assert!(output.truncated);
        let cell = output.result_sets[0].rows[0][0].as_deref().expect("cell");
        assert!(cell.ends_with(" [truncated]"));
        assert!(cell.len() <= crate::common::MAX_CELL_CHARS + " [truncated]".len());

        let started = std::time::Instant::now();
        let output = collect_query(&client, "SELECT generate_series(1, 5000)", Some(&cancel))
            .await
            .expect("row-capped select");
        assert!(output.truncated);
        assert!(output.result_sets[0].rows.len() <= crate::common::QUERY_ROW_LIMIT);
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "cancellation should stop the oversized result promptly"
        );
        connection_task.abort();
    }
}

#[cfg(test)]
mod connection_loss_tests {
    use super::is_connection_lost;

    #[test]
    fn distinguishes_lost_connections_from_sql_errors() {
        assert!(is_connection_lost("connection closed"));
        assert!(is_connection_lost(
            "SQLSTATE 08006: server closed the connection unexpectedly"
        ));
        assert!(is_connection_lost(
            "ORA-03113: end-of-file on communication channel"
        ));
        assert!(is_connection_lost("Session is no longer connected."));
        assert!(!is_connection_lost(
            "SQLSTATE 42P01: relation \"missing\" does not exist"
        ));
        assert!(!is_connection_lost("database is locked"));
        assert!(!is_connection_lost(
            "SQLSTATE 22P02: invalid input syntax for type integer: \"socket error\""
        ));
        assert!(!is_connection_lost(
            "ERROR 1064 (42000): You have an error near 'connection closed'"
        ));
        assert!(is_connection_lost(
            "ERROR 2006 (HY000): MySQL server has gone away"
        ));
        assert!(is_connection_lost(
            "Query exceeded 1,000 rows and did not stop after cancellation."
        ));
        assert!(is_connection_lost(
            "Query exceeded 1,000 rows and cancellation timed out."
        ));
    }
}

#[cfg(test)]
mod session_cleanup_tests {
    use super::{SessionManager, connect, disconnect, ping, run_sql};
    use crate::models::{ConnectionProfile, Engine, SslMode};
    use uuid::Uuid;

    #[tokio::test]
    async fn ping_reports_an_open_session() {
        let path = std::env::temp_dir().join(format!("koyo-ping-{}.db", Uuid::new_v4()));
        let manager = SessionManager::default();
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "ping test".into(),
            engine: Engine::Sqlite,
            host: String::new(),
            port: 0,
            database: String::new(),
            username: String::new(),
            ssl_mode: SslMode::Disable,
            sqlite_path: path.display().to_string(),
        };
        let connection = connect(&manager, &profile, "")
            .await
            .expect("connect sqlite");
        ping(&manager, connection.session_id)
            .await
            .expect("ping sqlite session");
        disconnect(&manager, connection.session_id)
            .await
            .expect("disconnect");
        assert!(ping(&manager, connection.session_id).await.is_err());
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn disconnect_removes_the_session_entry() {
        let path = std::env::temp_dir().join(format!("koyo-session-{}.db", Uuid::new_v4()));
        let manager = SessionManager::default();
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "cleanup test".into(),
            engine: Engine::Sqlite,
            host: String::new(),
            port: 0,
            database: String::new(),
            username: String::new(),
            ssl_mode: SslMode::Disable,
            sqlite_path: path.display().to_string(),
        };
        let connection = connect(&manager, &profile, "")
            .await
            .expect("connect sqlite");
        assert!(
            manager
                .sessions
                .lock()
                .await
                .contains_key(&connection.session_id)
        );

        disconnect(&manager, connection.session_id)
            .await
            .expect("disconnect sqlite");

        assert!(
            !manager
                .sessions
                .lock()
                .await
                .contains_key(&connection.session_id)
        );
        let error = run_sql(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            "SELECT 1".into(),
        )
        .await
        .expect_err("closed session");
        assert_eq!(error, "Session is no longer connected.");
        let _ = std::fs::remove_file(path);
    }
}
