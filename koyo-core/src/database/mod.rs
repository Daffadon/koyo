//! Database sessions, connection pools, and query dispatch.

mod dump;
mod pool;
mod query;
mod script;
mod session;

pub use dump::dump_sqlite;
pub use pool::is_connection_lost;
pub use query::{
    apply_grid_changes, list_all_foreign_keys, list_column_catalog, list_database_metadata,
    list_foreign_keys, list_indexes, list_schema_objects, list_tables, load_table_page,
    load_table_page_with_cursor, run_sql,
};
pub use script::{
    ScriptEvent, ScriptFailure, ScriptFile, ScriptFileReport, ScriptFileStatus, ScriptProgress,
    ScriptRunReport, run_script,
};
pub use session::{
    SessionManager, cancel_query, connect, disconnect, is_session_busy, ping, transaction_open,
};

pub use crate::sql_script::supports_transactional_script;

#[cfg(test)]
use pool::{CancelState, should_pin, should_release_pinned};
#[cfg(test)]
use query::collect_query;
#[cfg(test)]
use session::{OperationState, QueryGuard};

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "connection_loss.rs"]
mod connection_loss_tests;

#[cfg(test)]
#[path = "session_cleanup.rs"]
mod session_cleanup_tests;
