use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_postgres::{CancelToken, Client};
use uuid::Uuid;

use crate::models::{
    ApplySummary, ColumnCatalogEntry, ConnectionProfile, ForeignKeyInfo, GridChange, MetadataGroup,
    QueryOutput, SchemaObject, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
};
use crate::{mssql, mysql, oracle};
use rustls_tokio_postgres::{MakeRustlsConnect, config_platform_verifier};

use super::session::{OperationState, QueryGuard};

pub(super) const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const POSTGRES_POOL_MAX: usize = 8;
const POSTGRES_IDLE_MAX: usize = 4;
pub(super) type PostgresFuture<'a, T> =
    Pin<Box<dyn Future<Output = Result<T, String>> + Send + 'a>>;

pub(super) struct PostgresConnection {
    pub(super) client: Client,
    pub(super) cancel: CancelState,
    pub(super) connection_task: tokio::task::JoinHandle<()>,
    pub(super) _permit: Option<OwnedSemaphorePermit>,
}

impl Drop for PostgresConnection {
    fn drop(&mut self) {
        self.connection_task.abort();
    }
}

pub(super) struct PostgresPool {
    pub(super) config: tokio_postgres::Config,
    pub(super) ssl_mode: crate::models::SslMode,
    pub(super) idle: Mutex<Vec<PostgresConnection>>,
    pub(super) transaction: Mutex<Option<PostgresConnection>>,
    /// Serializes transaction-control statements so two BEGINs cannot race for
    /// the single pinned connection.
    pub(super) transaction_gate: Mutex<()>,
    pub(super) permits: Arc<Semaphore>,
}

#[derive(Clone)]
pub(super) enum CancelState {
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
    D1,
    ClickHouse,
}

pub(super) fn should_pin(transaction: Option<(bool, bool)>, failed: bool, closed: bool) -> bool {
    if closed {
        return false;
    }
    match transaction {
        Some((_, true)) => true,
        Some((true, false)) if failed => true,
        _ => false,
    }
}

pub(super) fn should_release_pinned(
    transaction: Option<(bool, bool)>,
    succeeded: bool,
    closed: bool,
) -> bool {
    closed || (succeeded && transaction.is_some_and(|(before, after)| before && !after))
}

impl PostgresPool {
    pub(super) async fn acquire(&self) -> Result<PostgresConnection, String> {
        let permit = self
            .permits
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| "PostgreSQL pool was closed.".to_string())?;
        {
            let mut idle = self.idle.lock().await;
            while let Some(mut connection) = idle.pop() {
                if !connection.client.is_closed() {
                    connection._permit = Some(permit);
                    return Ok(connection);
                }
            }
        }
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
            _permit: Some(permit),
        })
    }

    pub(super) async fn release(&self, mut connection: PostgresConnection) {
        connection._permit.take();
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

    pub(super) async fn close(&self) {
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
    pub(super) async fn run<T, F>(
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
type TransactionOpen<C> = for<'a> fn(&'a mut C) -> PoolFuture<'a, Result<bool, String>>;

pub(super) struct Pooled<C> {
    pub(super) session: C,
    pub(super) cancel: CancelState,
}

pub(super) struct GenericPool<C> {
    profile: ConnectionProfile,
    password: String,
    idle: Mutex<Vec<Pooled<C>>>,
    transaction: Mutex<Option<Pooled<C>>>,
    transaction_gate: Mutex<()>,
    permits: Arc<Semaphore>,
    open: OpenConnection<C>,
    reset: ResetConnection<C>,
    transaction_state: Option<TransactionOpen<C>>,
}

impl<C: Send> GenericPool<C> {
    fn new(
        profile: ConnectionProfile,
        password: String,
        open: OpenConnection<C>,
        reset: ResetConnection<C>,
        transaction_open: Option<TransactionOpen<C>>,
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
            transaction_state: transaction_open,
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
            let open = if transaction.is_some() && !lost {
                match self.transaction_state {
                    Some(check) => {
                        tokio::time::timeout(DISCONNECT_TIMEOUT, check(&mut connection.session))
                            .await
                            .ok()
                            .and_then(|result| result.ok())
                    }
                    None => None,
                }
            } else {
                None
            };
            drop(guard);
            let release = lost
                || open
                    .map(|open| !open)
                    .unwrap_or_else(|| should_release_pinned(transaction, result.is_ok(), false));
            let released = if release { pinned.take() } else { None };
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
        let open = if transaction.is_some() && !lost {
            match self.transaction_state {
                Some(check) => {
                    tokio::time::timeout(DISCONNECT_TIMEOUT, check(&mut connection.session))
                        .await
                        .ok()
                        .and_then(|result| result.ok())
                }
                None => None,
            }
        } else {
            None
        };
        drop(guard);

        let pin = !lost && open.unwrap_or_else(|| should_pin(transaction, result.is_err(), false));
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
    // SQL Server exposes no complete session reset, so drop the connection
    // after SQL rather than leaking USE/NOCOUNT/session settings.
    Box::pin(async { Err("SQL Server connections are not reused after SQL.".into()) })
}

fn reset_oracle(_session: &mut OraclePoolConnection) -> PoolFuture<'_, Result<(), String>> {
    // Oracle session settings such as NLS parameters cannot be fully reset.
    // Drop the connection after SQL instead of leaking them to another query.
    Box::pin(async { Err("Oracle connections are not reused after SQL.".into()) })
}

fn transaction_state_mssql(
    session: &mut MssqlPoolConnection,
) -> PoolFuture<'_, Result<bool, String>> {
    Box::pin(async move { mssql::has_open_transaction(session).await })
}

fn transaction_state_oracle(
    session: &mut OraclePoolConnection,
) -> PoolFuture<'_, Result<bool, String>> {
    Box::pin(async move { oracle::has_open_transaction(session).await })
}

type MysqlPoolConnection = mysql::MysqlSession;
type MssqlPoolConnection = mssql::MssqlSession;
type OraclePoolConnection = oracle::OracleSession;

pub(super) enum EnginePool {
    Mysql(GenericPool<MysqlPoolConnection>),
    Mssql(GenericPool<MssqlPoolConnection>),
    Oracle(GenericPool<OraclePoolConnection>),
}

/// Run one engine call on the selected pool. `$setup` is an optional block
/// evaluated in the closure before the future is boxed, used to clone borrowed
/// arguments; `$call` is the engine module function (`mysql::*`, `mssql::*`,
/// `oracle::*`).
macro_rules! engine_dispatch {
    (
        $self:expr,
        $operations:expr,
        $operation_id:expr,
        $transaction:expr,
        { $($setup:tt)* },
        $call:ident($($arg:expr),* $(,)?) $(,)?
    ) => {
        match $self {
            Self::Mysql(pool) => {
                pool.run($operations, $operation_id, $transaction, |session, _| {
                    $($setup)*
                    Box::pin(async move { mysql::$call(session, $($arg),*).await })
                })
                .await
            }
            Self::Mssql(pool) => {
                pool.run($operations, $operation_id, $transaction, |session, _| {
                    $($setup)*
                    Box::pin(async move { mssql::$call(session, $($arg),*).await })
                })
                .await
            }
            Self::Oracle(pool) => {
                pool.run($operations, $operation_id, $transaction, |session, _| {
                    $($setup)*
                    Box::pin(async move { oracle::$call(session, $($arg),*).await })
                })
                .await
            }
        }
    };
    (
        $self:expr,
        $operations:expr,
        $operation_id:expr,
        $transaction:expr,
        $call:ident($($arg:expr),* $(,)?) $(,)?
    ) => {
        engine_dispatch!(
            $self,
            $operations,
            $operation_id,
            $transaction,
            {},
            $call($($arg),*)
        )
    };
}

impl EnginePool {
    pub(super) fn mysql(
        profile: ConnectionProfile,
        password: String,
        first: Pooled<MysqlPoolConnection>,
    ) -> Self {
        Self::Mysql(GenericPool::new(
            profile,
            password,
            open_mysql,
            reset_mysql,
            None,
            first,
        ))
    }

    pub(super) fn mssql(
        profile: ConnectionProfile,
        password: String,
        first: Pooled<MssqlPoolConnection>,
    ) -> Self {
        Self::Mssql(GenericPool::new(
            profile,
            password,
            open_mssql,
            reset_mssql,
            Some(transaction_state_mssql),
            first,
        ))
    }

    pub(super) fn oracle(
        profile: ConnectionProfile,
        password: String,
        first: Pooled<OraclePoolConnection>,
    ) -> Self {
        Self::Oracle(GenericPool::new(
            profile,
            password,
            open_oracle,
            reset_oracle,
            Some(transaction_state_oracle),
            first,
        ))
    }

    pub(super) async fn close(&self) {
        match self {
            Self::Mysql(pool) => pool.close().await,
            Self::Mssql(pool) => pool.close().await,
            Self::Oracle(pool) => pool.close().await,
        }
    }

    pub(super) fn transaction_open(&self) -> bool {
        match self {
            Self::Mysql(pool) => pool.transaction_open(),
            Self::Mssql(pool) => pool.transaction_open(),
            Self::Oracle(pool) => pool.transaction_open(),
        }
    }

    /// Ask the engine whether a transaction is open on the session. Runs on the
    /// pinned connection when one exists, otherwise on an autocommit connection.
    pub(super) async fn transaction_state(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<bool, String> {
        engine_dispatch!(
            self,
            operations,
            Uuid::new_v4(),
            None,
            has_open_transaction()
        )
    }

    pub(super) async fn ping(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
    ) -> Result<(), String> {
        engine_dispatch!(self, operations, operation_id, None, ping())
    }

    pub(super) async fn list_tables(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<TableSummary>, String> {
        engine_dispatch!(self, operations, Uuid::new_v4(), None, list_tables())
    }

    pub(super) async fn list_schema_objects(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<SchemaObject>, String> {
        engine_dispatch!(
            self,
            operations,
            Uuid::new_v4(),
            None,
            list_schema_objects()
        )
    }

    pub(super) async fn list_columns(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<ColumnCatalogEntry>, String> {
        engine_dispatch!(self, operations, Uuid::new_v4(), None, list_columns())
    }

    pub(super) async fn list_foreign_keys(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        schema: String,
        table: String,
    ) -> Result<Vec<ForeignKeyInfo>, String> {
        engine_dispatch!(
            self,
            operations,
            Uuid::new_v4(),
            None,
            {
                let schema = schema.clone();
                let table = table.clone();
            },
            list_foreign_keys(&schema, &table)
        )
    }

    pub(super) async fn list_all_foreign_keys(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<ForeignKeyInfo>, String> {
        engine_dispatch!(
            self,
            operations,
            Uuid::new_v4(),
            None,
            list_all_foreign_keys()
        )
    }

    pub(super) async fn list_indexes(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        schema: String,
        table: String,
    ) -> Result<Vec<TableIndexInfo>, String> {
        engine_dispatch!(
            self,
            operations,
            Uuid::new_v4(),
            None,
            {
                let schema = schema.clone();
                let table = table.clone();
            },
            list_indexes(&schema, &table)
        )
    }

    pub(super) async fn list_database_metadata(
        &self,
        operations: &std::sync::Mutex<OperationState>,
    ) -> Result<Vec<MetadataGroup>, String> {
        engine_dispatch!(
            self,
            operations,
            Uuid::new_v4(),
            None,
            list_database_metadata()
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn load_page(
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
        after: Option<Vec<Option<String>>>,
    ) -> Result<TablePage, String> {
        engine_dispatch!(
            self,
            operations,
            operation_id,
            None,
            {
                let schema = schema.clone();
                let table = table.clone();
                let filters = filters.clone();
                let sort = sort.clone();
            },
            load_page_with_cursor(
                &schema,
                &table,
                offset,
                limit,
                &filters,
                sort.as_ref(),
                count_total,
                after,
            )
        )
    }

    pub(super) async fn apply_changes(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        schema: String,
        table: String,
        changes: Vec<GridChange>,
    ) -> Result<ApplySummary, String> {
        engine_dispatch!(
            self,
            operations,
            operation_id,
            None,
            {
                let schema = schema.clone();
                let table = table.clone();
            },
            apply_changes(&schema, &table, changes)
        )
    }

    pub(super) async fn run_sql(
        &self,
        operations: &std::sync::Mutex<OperationState>,
        operation_id: Uuid,
        sql: String,
        transaction_before: bool,
        transaction_after: bool,
    ) -> Result<QueryOutput, String> {
        engine_dispatch!(
            self,
            operations,
            operation_id,
            Some((transaction_before, transaction_after)),
            {
                let sql = sql.clone();
            },
            run_sql(&sql)
        )
    }
}

pub(super) async fn open_postgres_connection(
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
