use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, Semaphore};
use tokio_postgres::{Client, config::SslMode};
use uuid::Uuid;

use crate::models::{ConnectionInfo, ConnectionProfile, Engine};
use crate::sqlite::{self, SqliteSession};
use crate::{clickhouse, d1, mssql, mysql, oracle, postgres};
use rustls_tokio_postgres::{MakeRustlsConnect, config_platform_verifier};

use super::pool::{
    CancelState, DISCONNECT_TIMEOUT, EnginePool, POSTGRES_POOL_MAX, Pooled, PostgresConnection,
    PostgresFuture, PostgresPool, open_postgres_connection,
};

#[derive(Default)]
pub struct SessionManager {
    pub(super) sessions: Mutex<HashMap<Uuid, Arc<SessionEntry>>>,
}

#[derive(Default)]
pub(super) struct OperationState {
    pub(super) active: HashMap<Uuid, CancelState>,
    pub(super) cancelled: HashSet<Uuid>,
}

pub(super) struct SessionEntry {
    pub(super) engine: Engine,
    pub(super) session: Mutex<Option<DbSession>>,
    pub(super) cancel: Mutex<Option<CancelState>>,
    pub(super) postgres: Option<PostgresPool>,
    pub(super) engine_pool: Option<EnginePool>,
    pub(super) operations: std::sync::Mutex<OperationState>,
    pub(super) connection_task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}
impl SessionEntry {
    fn new(
        engine: Engine,
        session: DbSession,
        cancel: CancelState,
        connection_task: Option<tokio::task::JoinHandle<()>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            engine,
            session: Mutex::new(Some(session)),
            cancel: Mutex::new(Some(cancel)),
            postgres: None,
            engine_pool: None,
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(connection_task),
        })
    }

    fn new_postgres(engine: Engine, pool: PostgresPool) -> Arc<Self> {
        Arc::new(Self {
            engine,
            session: Mutex::new(None),
            cancel: Mutex::new(None),
            postgres: Some(pool),
            engine_pool: None,
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(None),
        })
    }

    fn new_pool(engine: Engine, pool: EnginePool) -> Arc<Self> {
        Arc::new(Self {
            engine,
            session: Mutex::new(None),
            cancel: Mutex::new(None),
            postgres: None,
            engine_pool: Some(pool),
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(None),
        })
    }

    pub(super) fn postgres_transaction_open(&self) -> bool {
        let Some(pool) = &self.postgres else {
            return false;
        };
        match pool.transaction.try_lock() {
            Ok(transaction) => transaction.is_some(),
            // A transaction operation holds the lock; treat it as open.
            Err(_) => true,
        }
    }

    pub(super) async fn postgres_run<T, F>(
        &self,
        operation_id: Uuid,
        transaction: Option<(bool, bool)>,
        f: F,
    ) -> Result<T, String>
    where
        F: for<'a> FnOnce(&'a mut Client, CancelState) -> PostgresFuture<'a, T>,
    {
        let pool = self
            .postgres
            .as_ref()
            .ok_or_else(|| "Session is no longer connected.".to_string())?;
        pool.run(&self.operations, operation_id, transaction, f)
            .await
    }
}
pub(super) enum DbSession {
    Sqlite(SqliteSession),
    D1(d1::D1Session),
    ClickHouse(clickhouse::ClickHouseSession),
}

pub(super) struct QueryGuard<'a> {
    operations: &'a std::sync::Mutex<OperationState>,
    operation_id: Uuid,
}

impl<'a> QueryGuard<'a> {
    pub(super) fn try_begin(
        operations: &'a std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        cancel: CancelState,
    ) -> Result<Self, String> {
        let mut state = operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.cancelled.remove(&operation_id) {
            return Err("Operation was cancelled before it started.".into());
        }
        state.active.insert(operation_id, cancel);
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
        state.active.remove(&self.operation_id);
    }
}

pub(super) async fn get_session(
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
        Engine::D1 => {
            let (session, server_version) =
                d1::connect(&profile.host, &profile.database, password).await?;
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(Engine::D1, DbSession::D1(session), CancelState::D1, None),
            );
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user: "d1".to_string(),
            });
        }
        Engine::ClickHouse => {
            let (session, server_version, current_user) =
                clickhouse::connect(&profile, password).await?;
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(
                    Engine::ClickHouse,
                    DbSession::ClickHouse(session),
                    CancelState::ClickHouse,
                    None,
                ),
            );
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user,
            });
        }
        Engine::Sqlite => {
            let (session, server_version) = sqlite::connect(&profile.sqlite_path).await?;
            let cancel = CancelState::Sqlite {
                interrupt: session.interrupt.clone(),
            };
            manager.sessions.lock().await.insert(
                session_id,
                SessionEntry::new(Engine::Sqlite, DbSession::Sqlite(session), cancel, None),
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
            let pool = EnginePool::mysql(
                profile.clone(),
                password.to_string(),
                Pooled { session, cancel },
            );
            manager
                .sessions
                .lock()
                .await
                .insert(session_id, SessionEntry::new_pool(profile.engine, pool));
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
            let pool = EnginePool::mssql(
                profile.clone(),
                password.to_string(),
                Pooled { session, cancel },
            );
            manager
                .sessions
                .lock()
                .await
                .insert(session_id, SessionEntry::new_pool(Engine::SqlServer, pool));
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
            let pool = EnginePool::oracle(
                profile.clone(),
                password.to_string(),
                Pooled {
                    session,
                    cancel: CancelState::Oracle,
                },
            );
            manager
                .sessions
                .lock()
                .await
                .insert(session_id, SessionEntry::new_pool(Engine::Oracle, pool));
            return Ok(ConnectionInfo {
                session_id,
                profile,
                server_version,
                current_user,
            });
        }
        Engine::Postgres | Engine::CockroachDb => {}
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

    let (client, connection_task) = open_postgres_connection(&config, profile.ssl_mode).await?;

    let details_sql = if profile.engine.is_cockroach() {
        "SELECT current_user, version()"
    } else {
        "SELECT current_user, current_setting('server_version')"
    };
    let row = client
        .query_one(details_sql, &[])
        .await
        .map_err(|error| format!("Could not read server details: {error}"))?;
    let current_user: String = row
        .try_get(0)
        .map_err(|error| format!("Could not read current user: {error}"))?;
    let server_version: String = row
        .try_get(1)
        .map_err(|error| format!("Could not read server version: {error}"))?;

    let permits = Arc::new(Semaphore::new(POSTGRES_POOL_MAX));
    let cancel = CancelState::Postgres {
        token: client.cancel_token(),
        ssl_mode: profile.ssl_mode,
    };
    let pool = PostgresPool {
        config,
        ssl_mode: profile.ssl_mode,
        idle: Mutex::new(vec![PostgresConnection {
            client,
            cancel,
            connection_task,
            _permit: None,
        }]),
        transaction: Mutex::new(None),
        transaction_gate: Mutex::new(()),
        permits,
    };
    manager
        .sessions
        .lock()
        .await
        .insert(session_id, SessionEntry::new_postgres(profile.engine, pool));
    Ok(ConnectionInfo {
        session_id,
        profile,
        server_version,
        current_user,
    })
}

pub async fn disconnect(manager: &SessionManager, session_id: Uuid) -> Result<(), String> {
    let entry = get_session(manager, session_id).await?;
    let cancels = {
        let ops = entry
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        ops.active.values().cloned().collect::<Vec<_>>()
    };
    if let Some(cancel) = cancels.first() {
        let _ = tokio::time::timeout(DISCONNECT_TIMEOUT, send_cancel(cancel)).await;
    }

    if let Some(pool) = &entry.postgres {
        pool.close().await;
        {
            let mut ops = entry
                .operations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            ops.active.clear();
            ops.cancelled.clear();
        }
        manager.sessions.lock().await.remove(&session_id);
        return Ok(());
    }

    if let Some(pool) = &entry.engine_pool {
        pool.close().await;
        {
            let mut ops = entry
                .operations
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            ops.active.clear();
            ops.cancelled.clear();
        }
        manager.sessions.lock().await.remove(&session_id);
        return Ok(());
    }

    let connection_task = entry
        .connection_task
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take();
    if let Some(task) = connection_task {
        task.abort();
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
                ops.active.clear();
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
        ops.active.clear();
        ops.cancelled.clear();
    }
    manager.sessions.lock().await.remove(&session_id);
    Ok(())
}

pub async fn ping(manager: &SessionManager, session_id: Uuid) -> Result<(), String> {
    let entry = get_session(manager, session_id).await?;
    if let Some(pool) = &entry.engine_pool {
        let ping = pool.ping(&entry.operations, Uuid::new_v4());
        return tokio::time::timeout(Duration::from_secs(2), ping)
            .await
            .map_err(|_| "Database ping timed out.".to_string())?;
    }
    if let Some(pool) = &entry.postgres {
        let ping = async {
            let connection = pool.acquire().await?;
            let result = connection
                .client
                .simple_query("SELECT 1")
                .await
                .map(|_| ())
                .map_err(|error| postgres::format_pg_error(&error));
            pool.release(connection).await;
            result
        };
        return tokio::time::timeout(Duration::from_secs(2), ping)
            .await
            .map_err(|_| "Database ping timed out.".to_string())?;
    }
    let ping = async {
        let Ok(mut session_guard) = entry.session.try_lock() else {
            return Ok(());
        };
        let session = session_guard
            .as_mut()
            .ok_or_else(|| "Session is no longer connected.".to_string())?;
        match session {
            DbSession::Sqlite(sqlite_session) => sqlite::ping(sqlite_session).await,
            DbSession::D1(d1_session) => d1::ping(d1_session).await,
            DbSession::ClickHouse(clickhouse_session) => clickhouse::ping(clickhouse_session).await,
        }
    };
    tokio::time::timeout(Duration::from_secs(2), ping)
        .await
        .map_err(|_| "Database ping timed out.".to_string())?
}

/// Whether the session currently has an active database operation or an open
/// transaction. Used to refuse disconnects that would interrupt agent or UI work.
pub async fn is_session_busy(manager: &SessionManager, session_id: Uuid) -> Result<bool, String> {
    let entry = match get_session(manager, session_id).await {
        Ok(entry) => entry,
        Err(_) => return Ok(false),
    };
    {
        let ops = entry
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !ops.active.is_empty() {
            return Ok(true);
        }
    }
    if let Some(pool) = &entry.postgres {
        return match pool.transaction.try_lock() {
            Ok(transaction) => Ok(transaction.is_some()),
            Err(_) => Ok(true),
        };
    }
    if let Some(pool) = &entry.engine_pool {
        return match pool.transaction_state(&entry.operations).await {
            Ok(open) => Ok(open),
            Err(_) => Ok(true),
        };
    }
    let Ok(session_guard) = entry.session.try_lock() else {
        return Ok(true);
    };
    let Some(session) = session_guard.as_ref() else {
        return Ok(false);
    };
    match session {
        DbSession::Sqlite(sqlite_session) => Ok(sqlite::has_open_transaction(sqlite_session)
            .await
            .unwrap_or(true)),
        DbSession::D1(_) | DbSession::ClickHouse(_) => Ok(false),
    }
}

/// Ask the engine whether a transaction is open on this session. SQL Server
/// and Oracle use this after a run because their block syntax cannot be told
/// apart from transaction control by scanning the text.
pub async fn transaction_open(manager: &SessionManager, session_id: Uuid) -> Result<bool, String> {
    let entry = get_session(manager, session_id).await?;
    if let Some(pool) = &entry.postgres {
        if entry.engine.is_cockroach() {
            return Ok(entry.postgres_transaction_open());
        }
        return pool
            .run(&entry.operations, Uuid::new_v4(), None, |client, _| {
                Box::pin(async move { postgres::postgres_transaction_assigned(client).await })
            })
            .await;
    }
    if let Some(pool) = &entry.engine_pool {
        return pool.transaction_state(&entry.operations).await;
    }
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => sqlite::has_open_transaction(sqlite_session).await,
        DbSession::D1(_) | DbSession::ClickHouse(_) => Ok(false),
    }
}

pub async fn cancel_query(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
) -> Result<bool, String> {
    let entry = get_session(manager, session_id).await?;
    let cancel = {
        let mut ops = entry
            .operations
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match ops.active.get(&operation_id).cloned() {
            Some(cancel) => cancel,
            None => {
                if ops.cancelled.len() >= 64 {
                    ops.cancelled.clear();
                }
                ops.cancelled.insert(operation_id);
                return Ok(false);
            }
        }
    };
    tokio::time::timeout(DISCONNECT_TIMEOUT, send_cancel(&cancel))
        .await
        .map_err(|_| "Cancellation timed out.".to_string())??;
    Ok(true)
}

pub(super) async fn send_cancel(cancel: &CancelState) -> Result<(), String> {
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
        // Dropping the HTTPS future is the cancellation for D1.
        CancelState::D1 => Ok(()),
        CancelState::ClickHouse => Err("ClickHouse cannot cancel a running statement.".into()),
    }
}
