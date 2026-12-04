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
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_postgres::{CancelToken, Client, SimpleQueryMessage, config::SslMode};
use uuid::Uuid;

const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const POSTGRES_POOL_MAX: usize = 8;
const POSTGRES_IDLE_MAX: usize = 4;

#[derive(Default)]
pub struct SessionManager {
    sessions: Mutex<HashMap<Uuid, Arc<SessionEntry>>>,
}

#[derive(Default)]
struct OperationState {
    active: HashMap<Uuid, CancelState>,
    cancelled: HashSet<Uuid>,
}

struct SessionEntry {
    session: Mutex<Option<DbSession>>,
    cancel: Mutex<Option<CancelState>>,
    postgres: Option<PostgresPool>,
    engine_pool: Option<EnginePool>,
    operations: std::sync::Mutex<OperationState>,
    connection_task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

type PostgresFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

struct PostgresConnection {
    client: Client,
    cancel: CancelState,
    connection_task: tokio::task::JoinHandle<()>,
    _permit: OwnedSemaphorePermit,
}

impl Drop for PostgresConnection {
    fn drop(&mut self) {
        self.connection_task.abort();
    }
}

struct PostgresPool {
    config: tokio_postgres::Config,
    ssl_mode: crate::models::SslMode,
    idle: Mutex<Vec<PostgresConnection>>,
    transaction: Mutex<Option<PostgresConnection>>,
    /// Serializes transaction-control statements so two BEGINs cannot race for
    /// the single pinned connection.
    transaction_gate: Mutex<()>,
    permits: Arc<Semaphore>,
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
            postgres: None,
            engine_pool: None,
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(connection_task),
        })
    }

    fn new_postgres(pool: PostgresPool) -> Arc<Self> {
        Arc::new(Self {
            session: Mutex::new(None),
            cancel: Mutex::new(None),
            postgres: Some(pool),
            engine_pool: None,
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(None),
        })
    }

    fn new_pool(pool: EnginePool) -> Arc<Self> {
        Arc::new(Self {
            session: Mutex::new(None),
            cancel: Mutex::new(None),
            postgres: None,
            engine_pool: Some(pool),
            operations: std::sync::Mutex::new(OperationState::default()),
            connection_task: std::sync::Mutex::new(None),
        })
    }

    fn postgres_transaction_open(&self) -> bool {
        let Some(pool) = &self.postgres else {
            return false;
        };
        match pool.transaction.try_lock() {
            Ok(transaction) => transaction.is_some(),
            // A transaction operation holds the lock; treat it as open.
            Err(_) => true,
        }
    }

    async fn postgres_run<T, F>(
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

fn should_pin(transaction: Option<(bool, bool)>, failed: bool, closed: bool) -> bool {
    if closed {
        return false;
    }
    match transaction {
        Some((_, true)) => true,
        Some((true, false)) if failed => true,
        _ => false,
    }
}

fn should_release_pinned(transaction: Option<(bool, bool)>, succeeded: bool, closed: bool) -> bool {
    closed || (succeeded && transaction.is_some_and(|(before, after)| before && !after))
}

impl PostgresPool {
    async fn acquire(&self) -> Result<PostgresConnection, String> {
        loop {
            let idle = self.idle.lock().await.pop();
            let Some(connection) = idle else {
                break;
            };
            if !connection.client.is_closed() {
                return Ok(connection);
            }
        }
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "PostgreSQL pool was closed.".to_string())?;
        let (client, connection_task) =
            open_postgres_connection(&self.config, self.ssl_mode).await?;
        let cancel = CancelState::Postgres {
            token: client.cancel_token(),
            ssl_mode: self.ssl_mode,
        };
        Ok(PostgresConnection {
            client,
            cancel,
            connection_task,
            _permit: permit,
        })
    }

    async fn release(&self, connection: PostgresConnection) {
        let mut idle = self.idle.lock().await;
        if idle.len() < POSTGRES_IDLE_MAX {
            idle.push(connection);
        }
    }

    /// Return a connection used by SQL to the pool after clearing session
    /// state. Without this, `SET`, temp tables, or prepared statements could
    /// leak into an unrelated query that borrows the same connection.
    async fn release_after_sql(&self, connection: PostgresConnection) {
        if connection.client.is_closed() {
            return;
        }
        let cleaned = tokio::time::timeout(
            DISCONNECT_TIMEOUT,
            connection.client.batch_execute("DISCARD ALL"),
        )
        .await
        .is_ok_and(|result| result.is_ok());
        if cleaned {
            self.release(connection).await;
        }
    }

    async fn close(&self) {
        if let Ok(mut transaction) =
            tokio::time::timeout(DISCONNECT_TIMEOUT, self.transaction.lock()).await
        {
            transaction.take();
        }
        if let Ok(mut idle) = tokio::time::timeout(DISCONNECT_TIMEOUT, self.idle.lock()).await {
            idle.clear();
        }
    }

    /// Run one operation. A pinned transaction connection serializes every
    /// operation on this logical session; otherwise the connection comes from
    /// the autocommit pool. `transaction` is `(before, after)` for SQL that can
    /// move the transaction boundary.
    async fn run<T, F>(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        transaction: Option<(bool, bool)>,
        f: F,
    ) -> Result<T, String>
    where
        F: for<'a> FnOnce(&'a mut Client, CancelState) -> PostgresFuture<'a, T>,
    {
        let _gate = match transaction {
            Some((before, after)) if before || after => Some(self.transaction_gate.lock().await),
            _ => None,
        };

        let mut pinned = self.transaction.lock().await;
        if let Some(connection) = pinned.as_mut() {
            let guard = QueryGuard::try_begin(operations, operation_id, connection.cancel.clone())?;
            let result = f(&mut connection.client, connection.cancel.clone()).await;
            let closed = connection.client.is_closed();
            drop(guard);
            let released = if should_release_pinned(transaction, result.is_ok(), closed) {
                pinned.take()
            } else {
                None
            };
            drop(pinned);
            if let Some(connection) = released {
                if transaction.is_some() {
                    self.release_after_sql(connection).await;
                } else {
                    self.release(connection).await;
                }
            }
            return result;
        }
        drop(pinned);
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "Connection pool was closed.".to_string())?;
        let mut connection = self.acquire().await?;
        let guard = QueryGuard::try_begin(operations, operation_id, connection.cancel.clone())?;
        let result = f(&mut connection.client, connection.cancel.clone()).await;
        let closed = connection.client.is_closed();
        drop(guard);

        let pin = should_pin(transaction, result.is_err(), closed);
        if pin {
            let mut pinned = self.transaction.lock().await;
            if pinned.is_some() {
                drop(connection);
                return Err(
                    "Another transaction was opened on this session at the same time. Wait for it to finish, then retry."
                        .to_string(),
                );
            }
            *pinned = Some(connection);
        } else if transaction.is_some() {
            self.release_after_sql(connection).await;
        } else {
            self.release(connection).await;
        }
        result
    }
}

type PoolFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
type OpenConnection<C> =
    fn(ConnectionProfile, String) -> PoolFuture<'static, Result<(C, CancelState), String>>;
type ResetConnection<C> = for<'a> fn(&'a mut C) -> PoolFuture<'a, Result<(), String>>;

struct Pooled<C> {
    session: C,
    cancel: CancelState,
}

struct GenericPool<C> {
    profile: ConnectionProfile,
    password: String,
    idle: Mutex<Vec<Pooled<C>>>,
    transaction: Mutex<Option<Pooled<C>>>,
    transaction_gate: Mutex<()>,
    permits: Arc<Semaphore>,
    open: OpenConnection<C>,
    reset: ResetConnection<C>,
}

impl<C: Send> GenericPool<C> {
    fn new(
        profile: ConnectionProfile,
        password: String,
        open: OpenConnection<C>,
        reset: ResetConnection<C>,
        first: Pooled<C>,
    ) -> Self {
        Self {
            profile,
            password,
            idle: Mutex::new(vec![first]),
            transaction: Mutex::new(None),
            transaction_gate: Mutex::new(()),
            permits: Arc::new(Semaphore::new(POSTGRES_POOL_MAX)),
            open,
            reset,
        }
    }

    async fn acquire(&self) -> Result<Pooled<C>, String> {
        if let Some(connection) = self.idle.lock().await.pop() {
            return Ok(connection);
        }
        let (session, cancel) = (self.open)(self.profile.clone(), self.password.clone()).await?;
        Ok(Pooled { session, cancel })
    }

    async fn release(&self, connection: Pooled<C>) {
        let mut idle = self.idle.lock().await;
        if idle.len() < POSTGRES_IDLE_MAX {
            idle.push(connection);
        }
    }

    async fn release_after_sql(&self, mut connection: Pooled<C>) {
        if (self.reset)(&mut connection.session).await.is_ok() {
            self.release(connection).await;
        }
    }

    async fn close(&self) {
        if let Ok(mut transaction) =
            tokio::time::timeout(DISCONNECT_TIMEOUT, self.transaction.lock()).await
        {
            transaction.take();
        }
        if let Ok(mut idle) = tokio::time::timeout(DISCONNECT_TIMEOUT, self.idle.lock()).await {
            idle.clear();
        }
    }

    async fn run<T, F>(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        transaction: Option<(bool, bool)>,
        f: F,
    ) -> Result<T, String>
    where
        F: for<'a> FnOnce(&'a mut C, CancelState) -> PoolFuture<'a, Result<T, String>>,
    {
        let _gate = match transaction {
            Some((before, after)) if before || after => Some(self.transaction_gate.lock().await),
            _ => None,
        };

        let mut pinned = self.transaction.lock().await;
        if let Some(connection) = pinned.as_mut() {
            let guard = QueryGuard::try_begin(operations, operation_id, connection.cancel.clone())?;
            let result = f(&mut connection.session, connection.cancel.clone()).await;
            let lost = result
                .as_ref()
                .err()
                .is_some_and(|error| is_connection_lost(error));
            drop(guard);
            let released = if lost || should_release_pinned(transaction, result.is_ok(), false) {
                pinned.take()
            } else {
                None
            };
            drop(pinned);
            if let Some(connection) = released {
                if lost {
                    drop(connection);
                } else if transaction.is_some() {
                    self.release_after_sql(connection).await;
                } else {
                    self.release(connection).await;
                }
            }
            return result;
        }
        drop(pinned);
        let _permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "Connection pool was closed.".to_string())?;
        let mut connection = self.acquire().await?;
        let guard = QueryGuard::try_begin(operations, operation_id, connection.cancel.clone())?;
        let result = f(&mut connection.session, connection.cancel.clone()).await;
        let lost = result
            .as_ref()
            .err()
            .is_some_and(|error| is_connection_lost(error));
        drop(guard);

        let pin = !lost && should_pin(transaction, result.is_err(), false);
        if pin {
            let mut pinned = self.transaction.lock().await;
            if pinned.is_some() {
                drop(connection);
                return Err(
                    "Another transaction was opened on this session at the same time. Wait for it to finish, then retry."
                        .to_string(),
                );
            }
            *pinned = Some(connection);
        } else if lost {
            drop(connection);
        } else if transaction.is_some() {
            self.release_after_sql(connection).await;
        } else {
            self.release(connection).await;
        }
        result
    }

    fn transaction_open(&self) -> bool {
        match self.transaction.try_lock() {
            Ok(transaction) => transaction.is_some(),
            Err(_) => true,
        }
    }
}

fn open_mysql(
    profile: ConnectionProfile,
    password: String,
) -> PoolFuture<'static, Result<(MysqlPoolConnection, CancelState), String>> {
    Box::pin(async move {
        let (session, _, _, opts) = mysql::connect(&profile, &password).await?;
        let cancel = CancelState::Mysql {
            opts,
            connection_id: session.connection_id,
        };
        Ok((session, cancel))
    })
}

fn open_mssql(
    profile: ConnectionProfile,
    password: String,
) -> PoolFuture<'static, Result<(MssqlPoolConnection, CancelState), String>> {
    Box::pin(async move {
        let (session, _, _, config) = mssql::connect(&profile, &password).await?;
        let cancel = CancelState::Mssql {
            config,
            spid: session.spid,
        };
        Ok((session, cancel))
    })
}

fn open_oracle(
    profile: ConnectionProfile,
    password: String,
) -> PoolFuture<'static, Result<(OraclePoolConnection, CancelState), String>> {
    Box::pin(async move {
        let (session, _, _) = oracle::connect(&profile, &password).await?;
        Ok((session, CancelState::Oracle))
    })
}

fn reset_mysql(session: &mut MysqlPoolConnection) -> PoolFuture<'_, Result<(), String>> {
    Box::pin(async move {
        session
            .conn
            .reset()
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
}

fn reset_mssql(_session: &mut MssqlPoolConnection) -> PoolFuture<'_, Result<(), String>> {
    // SQL Server has no SQL-level equivalent to DISCARD ALL; sp_reset_connection
    // is a TDS pool handshake and cannot be executed directly.
    Box::pin(async { Ok(()) })
}

fn reset_oracle(_session: &mut OraclePoolConnection) -> PoolFuture<'_, Result<(), String>> {
    // Oracle has no session-wide reset equivalent to DISCARD ALL. Keep the
    // connection; transaction state is still released on COMMIT/ROLLBACK.
    Box::pin(async { Ok(()) })
}

type MysqlPoolConnection = mysql::MysqlSession;
type MssqlPoolConnection = mssql::MssqlSession;
type OraclePoolConnection = oracle::OracleSession;

enum EnginePool {
    Mysql(GenericPool<MysqlPoolConnection>),
    Mssql(GenericPool<MssqlPoolConnection>),
    Oracle(GenericPool<OraclePoolConnection>),
}

impl EnginePool {
    fn mysql(
        profile: ConnectionProfile,
        password: String,
        first: Pooled<MysqlPoolConnection>,
    ) -> Self {
        Self::Mysql(GenericPool::new(
            profile,
            password,
            open_mysql,
            reset_mysql,
            first,
        ))
    }

    fn mssql(
        profile: ConnectionProfile,
        password: String,
        first: Pooled<MssqlPoolConnection>,
    ) -> Self {
        Self::Mssql(GenericPool::new(
            profile,
            password,
            open_mssql,
            reset_mssql,
            first,
        ))
    }

    fn oracle(
        profile: ConnectionProfile,
        password: String,
        first: Pooled<OraclePoolConnection>,
    ) -> Self {
        Self::Oracle(GenericPool::new(
            profile,
            password,
            open_oracle,
            reset_oracle,
            first,
        ))
    }

    async fn close(&self) {
        match self {
            Self::Mysql(pool) => pool.close().await,
            Self::Mssql(pool) => pool.close().await,
            Self::Oracle(pool) => pool.close().await,
        }
    }

    fn transaction_open(&self) -> bool {
        match self {
            Self::Mysql(pool) => pool.transaction_open(),
            Self::Mssql(pool) => pool.transaction_open(),
            Self::Oracle(pool) => pool.transaction_open(),
        }
    }

    async fn ping(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
    ) -> Result<(), String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    Box::pin(async move { mysql::ping(session).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    Box::pin(async move { mssql::ping(session).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    Box::pin(async move { oracle::ping(session).await })
                })
                .await
            }
        }
    }

    async fn list_tables(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<TableSummary>, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mysql::list_tables(session).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mssql::list_tables(session).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { oracle::list_tables(session).await })
                })
                .await
            }
        }
    }

    async fn list_schema_objects(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<SchemaObject>, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mysql::list_schema_objects(session).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mssql::list_schema_objects(session).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { oracle::list_schema_objects(session).await })
                })
                .await
            }
        }
    }

    async fn list_columns(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<ColumnCatalogEntry>, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mysql::list_columns(session).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mssql::list_columns(session).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { oracle::list_columns(session).await })
                })
                .await
            }
        }
    }

    async fn list_foreign_keys(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        schema: String,
        table: String,
    ) -> Result<Vec<ForeignKeyInfo>, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(
                        async move { mysql::list_foreign_keys(session, &schema, &table).await },
                    )
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(
                        async move { mssql::list_foreign_keys(session, &schema, &table).await },
                    )
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(
                        async move { oracle::list_foreign_keys(session, &schema, &table).await },
                    )
                })
                .await
            }
        }
    }

    async fn list_indexes(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        schema: String,
        table: String,
    ) -> Result<Vec<TableIndexInfo>, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(async move { mysql::list_indexes(session, &schema, &table).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(async move { mssql::list_indexes(session, &schema, &table).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(async move { oracle::list_indexes(session, &schema, &table).await })
                })
                .await
            }
        }
    }

    async fn list_database_metadata(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<MetadataGroup>, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mysql::list_database_metadata(session).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { mssql::list_database_metadata(session).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, Uuid::new_v4(), None, |session, _| {
                    Box::pin(async move { oracle::list_database_metadata(session).await })
                })
                .await
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn load_page(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        schema: String,
        table: String,
        offset: u32,
        limit: u32,
        filters: Vec<TableFilter>,
        sort: Option<TableSort>,
        count_total: bool,
    ) -> Result<TablePage, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    let filters = filters.clone();
                    let sort = sort.clone();
                    Box::pin(async move {
                        mysql::load_page(
                            session,
                            &schema,
                            &table,
                            offset,
                            limit,
                            &filters,
                            sort.as_ref(),
                            count_total,
                        )
                        .await
                    })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    let filters = filters.clone();
                    let sort = sort.clone();
                    Box::pin(async move {
                        mssql::load_page(
                            session,
                            &schema,
                            &table,
                            offset,
                            limit,
                            &filters,
                            sort.as_ref(),
                            count_total,
                        )
                        .await
                    })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    let filters = filters.clone();
                    let sort = sort.clone();
                    Box::pin(async move {
                        oracle::load_page(
                            session,
                            &schema,
                            &table,
                            offset,
                            limit,
                            &filters,
                            sort.as_ref(),
                            count_total,
                        )
                        .await
                    })
                })
                .await
            }
        }
    }

    async fn apply_changes(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        schema: String,
        table: String,
        changes: Vec<GridChange>,
    ) -> Result<ApplySummary, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(async move {
                        mysql::apply_changes(session, &schema, &table, changes).await
                    })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(async move {
                        mssql::apply_changes(session, &schema, &table, changes).await
                    })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run(operations, operation_id, None, |session, _| {
                    let schema = schema.clone();
                    let table = table.clone();
                    Box::pin(async move {
                        oracle::apply_changes(session, &schema, &table, changes).await
                    })
                })
                .await
            }
        }
    }

    async fn run_sql(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        sql: String,
        transaction_before: bool,
        transaction_after: bool,
    ) -> Result<QueryOutput, String> {
        match self {
            Self::Mysql(pool) => {
                pool.run(
                    operations,
                    operation_id,
                    Some((transaction_before, transaction_after)),
                    |session, _| {
                        let sql = sql.clone();
                        Box::pin(async move { mysql::run_sql(session, &sql).await })
                    },
                )
                .await
            }
            Self::Mssql(pool) => {
                pool.run(
                    operations,
                    operation_id,
                    Some((transaction_before, transaction_after)),
                    |session, _| {
                        let sql = sql.clone();
                        Box::pin(async move { mssql::run_sql(session, &sql).await })
                    },
                )
                .await
            }
            Self::Oracle(pool) => {
                pool.run(
                    operations,
                    operation_id,
                    Some((transaction_before, transaction_after)),
                    |session, _| {
                        let sql = sql.clone();
                        Box::pin(async move { oracle::run_sql(session, &sql).await })
                    },
                )
                .await
            }
        }
    }
}

async fn open_postgres_connection(
    config: &tokio_postgres::Config,
    ssl_mode: crate::models::SslMode,
) -> Result<(Client, tokio::task::JoinHandle<()>), String> {
    match ssl_mode {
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
            Ok((client, task))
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
            Ok((client, task))
        }
    }
}

enum DbSession {
    Sqlite(SqliteSession),
}

struct QueryGuard<'a> {
    operations: &'a std::sync::Mutex<OperationState>,
    operation_id: Uuid,
}

impl<'a> QueryGuard<'a> {
    fn try_begin(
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
            let pool = EnginePool::mysql(
                profile.clone(),
                password.to_string(),
                Pooled { session, cancel },
            );
            manager
                .sessions
                .lock()
                .await
                .insert(session_id, SessionEntry::new_pool(pool));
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
                .insert(session_id, SessionEntry::new_pool(pool));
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
                .insert(session_id, SessionEntry::new_pool(pool));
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

    let (client, connection_task) = open_postgres_connection(&config, profile.ssl_mode).await?;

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

    let permits = Arc::new(Semaphore::new(POSTGRES_POOL_MAX));
    let permit = permits
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| "PostgreSQL pool was closed.".to_string())?;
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
            _permit: permit,
        }]),
        transaction: Mutex::new(None),
        transaction_gate: Mutex::new(()),
        permits,
    };
    manager
        .sessions
        .lock()
        .await
        .insert(session_id, SessionEntry::new_postgres(pool));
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
    if let Some(pool) = &entry.postgres {
        if let Some(pool) = &entry.engine_pool {
            let ping = pool.ping(&entry.operations, Uuid::new_v4());
            return tokio::time::timeout(Duration::from_secs(2), ping)
                .await
                .map_err(|_| "Database ping timed out.".to_string())?;
        }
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
    if entry.postgres.is_some() {
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move { postgres::list_tables_pg(client).await })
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
    }
}

pub async fn list_schema_objects(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<SchemaObject>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move { postgres::list_schema_objects_pg(client).await })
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
    }
}

pub async fn list_column_catalog(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<ColumnCatalogEntry>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move { postgres::list_columns_pg(client).await })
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
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                let schema = schema.to_string();
                let table = table.to_string();
                Box::pin(
                    async move { postgres::list_foreign_keys_pg(client, &schema, &table).await },
                )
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
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                let schema = schema.to_string();
                let table = table.to_string();
                Box::pin(async move { postgres::list_indexes_pg(client, &schema, &table).await })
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
    }
}

pub async fn list_database_metadata(
    manager: &SessionManager,
    session_id: Uuid,
) -> Result<Vec<MetadataGroup>, String> {
    let entry = get_session(manager, session_id).await?;
    if entry.postgres.is_some() {
        return entry
            .postgres_run(Uuid::new_v4(), None, |client, _cancel| {
                Box::pin(async move { postgres::list_database_metadata_pg(client).await })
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
    if entry.postgres.is_some() {
        let schema_pg = schema.clone();
        let table_pg = table.clone();
        let filters_pg = filters.clone();
        let sort_pg = sort.clone();
        return entry
            .postgres_run(operation_id, None, |client, _cancel| {
                Box::pin(async move {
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
            )
            .await;
    }
    let mut session_guard = entry.session.try_lock().map_err(|_| {
        "The session is busy with another statement. Wait for it to finish or cancel it."
            .to_string()
    })?;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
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
) -> Result<TablePage, String> {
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
    use super::{CancelState, OperationState, QueryGuard, should_pin, should_release_pinned};
    use crate::common::{TableMeta, quote_identifier};
    use crate::models::{
        ColumnInfo, ConnectionProfile, Engine, FilterKind, FilterOperator, SslMode, TableFilter,
        TableSort,
    };
    use crate::postgres::{
        build_delete, build_insert, build_table_page_query, build_update, cast_placeholder,
        page_column_expression, valid_type_name,
    };
    use uuid::Uuid;

    #[test]
    fn query_guard_tracks_and_respects_pre_start_cancellation() {
        let state = std::sync::Mutex::new(OperationState::default());
        let id = uuid::Uuid::new_v4();

        let guard = QueryGuard::try_begin(&state, id, CancelState::Oracle).expect("begin");
        assert!(state.lock().expect("lock").active.contains_key(&id));
        drop(guard);
        assert!(state.lock().expect("lock").active.is_empty());

        let cancelled_id = uuid::Uuid::new_v4();
        state.lock().expect("lock").cancelled.insert(cancelled_id);
        assert!(QueryGuard::try_begin(&state, cancelled_id, CancelState::Oracle).is_err());
        assert!(state.lock().expect("lock").active.is_empty());
    }

    #[test]
    fn pool_pins_only_active_transactions() {
        assert!(!should_pin(Some((false, false)), false, false));
        assert!(!should_pin(Some((false, false)), true, false));
        assert!(should_pin(Some((false, true)), false, false));
        assert!(should_pin(Some((false, true)), true, false));
        assert!(should_pin(Some((true, false)), true, false));
        assert!(!should_pin(Some((true, false)), false, false));
        assert!(!should_pin(Some((false, true)), false, true));
    }

    #[test]
    fn pool_releases_only_closed_or_committed_transactions() {
        assert!(should_release_pinned(Some((true, false)), true, false));
        assert!(!should_release_pinned(Some((true, false)), false, false));
        assert!(!should_release_pinned(Some((false, false)), true, false));
        assert!(!should_release_pinned(Some((true, true)), true, false));
        assert!(should_release_pinned(Some((true, true)), false, true));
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

    fn pool_test_profile(
        engine: Engine,
        port: u16,
        database: &str,
        username: &str,
    ) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: format!("pool test {engine:?}"),
            engine,
            host: std::env::var("KOYO_TEST_DB_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port,
            database: database.into(),
            username: username.into(),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
        }
    }

    #[tokio::test]
    #[ignore]
    async fn pools_mysql_autocommit_queries_and_pins_transactions() {
        use super::{SessionManager, connect, disconnect, run_sql};
        use crate::models::Engine;
        use std::time::Instant;

        let port = std::env::var("KOYO_TEST_MYSQL_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(53306);
        let database = std::env::var("KOYO_TEST_MYSQL_DATABASE").unwrap_or_else(|_| "test".into());
        let profile = pool_test_profile(Engine::Mysql, port, &database, "root");
        let password = std::env::var("KOYO_TEST_MYSQL_PASSWORD").unwrap_or_else(|_| "test".into());
        let manager = SessionManager::default();
        let connection = connect(&manager, &profile, &password)
            .await
            .expect("connect mysql");
        let session_id = connection.session_id;

        let started = Instant::now();
        let (first, second) = tokio::join!(
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "SELECT SLEEP(0.4)".into(),
                false,
                false,
            ),
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "SELECT SLEEP(0.4)".into(),
                false,
                false,
            )
        );
        first.expect("first pooled query");
        second.expect("second pooled query");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(750),
            "mysql autocommit queries should not serialize"
        );

        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "BEGIN".into(),
            false,
            true,
        )
        .await
        .expect("begin");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "CREATE TEMPORARY TABLE pool_tx_test (id INT)".into(),
            true,
            true,
        )
        .await
        .expect("create temp table");
        let rows = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT COUNT(*) FROM pool_tx_test".into(),
            true,
            true,
        )
        .await
        .expect("read temp table");
        assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("0"));
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "COMMIT".into(),
            true,
            false,
        )
        .await
        .expect("commit");
        assert!(
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "SELECT COUNT(*) FROM pool_tx_test".into(),
                false,
                false,
            )
            .await
            .is_err(),
            "mysql temp table should not survive pool reuse"
        );
        disconnect(&manager, session_id)
            .await
            .expect("disconnect mysql");
    }

    #[tokio::test]
    #[ignore]
    async fn pools_mssql_autocommit_queries_and_pins_transactions() {
        use super::{SessionManager, connect, disconnect, run_sql};
        use crate::models::Engine;
        use std::time::Instant;

        let port = std::env::var("KOYO_TEST_MSSQL_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(51433);
        let profile = pool_test_profile(Engine::SqlServer, port, "master", "sa");
        let password =
            std::env::var("KOYO_TEST_MSSQL_PASSWORD").unwrap_or_else(|_| "Koyo!Passw0rd".into());
        let manager = SessionManager::default();
        let connection = connect(&manager, &profile, &password)
            .await
            .expect("connect mssql");
        let session_id = connection.session_id;

        let started = Instant::now();
        let (first, second) = tokio::join!(
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "WAITFOR DELAY '00:00:00.400'".into(),
                false,
                false,
            ),
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "WAITFOR DELAY '00:00:00.400'".into(),
                false,
                false,
            )
        );
        first.expect("first pooled query");
        second.expect("second pooled query");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(750),
            "mssql autocommit queries should not serialize"
        );

        let _ = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "DROP TABLE dbo.pool_tx_test".into(),
            false,
            false,
        )
        .await;
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "CREATE TABLE dbo.pool_tx_test (id INT)".into(),
            false,
            false,
        )
        .await
        .expect("create table");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "BEGIN TRANSACTION".into(),
            false,
            true,
        )
        .await
        .expect("begin");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "INSERT INTO dbo.pool_tx_test VALUES (1)".into(),
            true,
            true,
        )
        .await
        .expect("insert");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "ROLLBACK TRANSACTION".into(),
            true,
            false,
        )
        .await
        .expect("rollback");
        let rows = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT COUNT(*) FROM dbo.pool_tx_test".into(),
            false,
            false,
        )
        .await
        .expect("read after rollback");
        assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("0"));
        let _ = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "DROP TABLE dbo.pool_tx_test".into(),
            false,
            false,
        )
        .await;
        disconnect(&manager, session_id)
            .await
            .expect("disconnect mssql");
    }

    #[tokio::test]
    #[ignore]
    async fn pools_oracle_autocommit_queries_and_pins_transactions() {
        use super::{SessionManager, connect, disconnect, run_sql};
        use crate::models::Engine;
        use std::time::Instant;

        let port = std::env::var("KOYO_TEST_ORACLE_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(51521);
        let service =
            std::env::var("KOYO_TEST_ORACLE_SERVICE").unwrap_or_else(|_| "FREEPDB1".into());
        let profile = pool_test_profile(Engine::Oracle, port, &service, "koyo");
        let password = std::env::var("KOYO_TEST_ORACLE_PASSWORD").unwrap_or_else(|_| "test".into());
        let manager = SessionManager::default();
        let connection = connect(&manager, &profile, &password)
            .await
            .expect("connect oracle");
        let session_id = connection.session_id;

        let started = Instant::now();
        let (first, second) = tokio::join!(
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "BEGIN DBMS_SESSION.SLEEP(0.4); END;".into(),
                false,
                false,
            ),
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "BEGIN DBMS_SESSION.SLEEP(0.4); END;".into(),
                false,
                false,
            )
        );
        first.expect("first pooled query");
        second.expect("second pooled query");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(750),
            "oracle autocommit queries should not serialize"
        );

        let _ = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "DROP TABLE pool_tx_test".into(),
            false,
            false,
        )
        .await;
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "CREATE TABLE pool_tx_test (id NUMBER)".into(),
            false,
            false,
        )
        .await
        .expect("create table");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "INSERT INTO pool_tx_test VALUES (1)".into(),
            false,
            true,
        )
        .await
        .expect("insert");
        let rows = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT COUNT(*) FROM pool_tx_test".into(),
            true,
            true,
        )
        .await
        .expect("read transaction");
        assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("1"));
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "ROLLBACK".into(),
            true,
            false,
        )
        .await
        .expect("rollback");
        let rows = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT COUNT(*) FROM pool_tx_test".into(),
            false,
            false,
        )
        .await
        .expect("read after rollback");
        assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("0"));
        let _ = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "DROP TABLE pool_tx_test".into(),
            false,
            false,
        )
        .await;
        disconnect(&manager, session_id)
            .await
            .expect("disconnect oracle");
    }

    #[tokio::test]
    #[ignore = "requires KOYO_TEST_DATABASE_URL"]
    async fn pools_autocommit_queries_and_pins_transactions() {
        use super::{SessionManager, connect, disconnect, run_sql};
        use crate::models::{ConnectionProfile, Engine, SslMode};
        use std::str::FromStr;
        use std::time::Instant;

        let url = std::env::var("KOYO_TEST_DATABASE_URL")
            .expect("set KOYO_TEST_DATABASE_URL to a disposable PostgreSQL database");
        let config = tokio_postgres::Config::from_str(&url).expect("parse test database URL");
        let host = match config.get_hosts().first() {
            Some(tokio_postgres::config::Host::Tcp(host)) => host.clone(),
            _ => panic!("test database URL must use a TCP host"),
        };
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "pool test".into(),
            engine: Engine::Postgres,
            host,
            port: config.get_ports().first().copied().unwrap_or(5432),
            database: config.get_dbname().unwrap_or("postgres").into(),
            username: config.get_user().unwrap_or("postgres").into(),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
        };
        use uuid::Uuid;
        let password = config
            .get_password()
            .map(|password| String::from_utf8_lossy(password).into_owned())
            .unwrap_or_default();
        let manager = SessionManager::default();
        let connection = connect(&manager, &profile, &password)
            .await
            .expect("connect pool test database");
        let session_id = connection.session_id;

        let started = Instant::now();
        let (first, second) = tokio::join!(
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "SELECT pg_sleep(0.4)".into(),
                false,
                false,
            ),
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "SELECT pg_sleep(0.4)".into(),
                false,
                false,
            )
        );
        first.expect("first pooled query");
        second.expect("second pooled query");
        assert!(
            started.elapsed() < std::time::Duration::from_millis(750),
            "autocommit queries should not serialize"
        );

        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SET application_name = 'pool_leak'".into(),
            false,
            false,
        )
        .await
        .expect("set session value");
        let name = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SHOW application_name".into(),
            false,
            false,
        )
        .await
        .expect("read session value");
        assert_ne!(
            name.result_sets[0].rows[0][0].as_deref(),
            Some("pool_leak"),
            "autocommit session state must not leak between pooled queries"
        );

        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "BEGIN".into(),
            false,
            true,
        )
        .await
        .expect("begin");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "CREATE TEMP TABLE pool_tx_test (id int)".into(),
            true,
            true,
        )
        .await
        .expect("create temp table");
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "INSERT INTO pool_tx_test VALUES (1)".into(),
            true,
            true,
        )
        .await
        .expect("insert");
        let rows = run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "SELECT count(*) FROM pool_tx_test".into(),
            true,
            true,
        )
        .await
        .expect("read temp table");
        assert_eq!(rows.result_sets[0].rows[0][0].as_deref(), Some("1"));
        run_sql(
            &manager,
            session_id,
            Uuid::new_v4(),
            "COMMIT".into(),
            true,
            false,
        )
        .await
        .expect("commit");
        assert!(
            run_sql(
                &manager,
                session_id,
                Uuid::new_v4(),
                "SELECT count(*) FROM pool_tx_test".into(),
                false,
                false,
            )
            .await
            .is_err(),
            "committed session should be reset before pooling"
        );

        disconnect(&manager, session_id).await.expect("disconnect");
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
            false,
            false,
        )
        .await
        .expect_err("closed session");
        assert_eq!(error, "Session is no longer connected.");
        let _ = std::fs::remove_file(path);
    }
}
