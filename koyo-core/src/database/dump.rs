use std::path::Path;

use uuid::Uuid;

use crate::dump::DumpOptions;
use crate::sqlite;

use super::session::{DbSession, SessionManager, get_session};

/// Write a SQL dump of a live SQLite session. Other engines use their
/// external dump tools through `crate::dump`.
pub async fn dump_sqlite(
    manager: &SessionManager,
    session_id: Uuid,
    output: &Path,
    options: DumpOptions,
) -> Result<(), String> {
    let entry = get_session(manager, session_id).await?;
    let mut session_guard = entry.session.lock().await;
    let session = session_guard
        .as_mut()
        .ok_or_else(|| "Session is no longer connected.".to_string())?;
    match session {
        DbSession::Sqlite(sqlite_session) => {
            sqlite::dump_sql(sqlite_session, output, options).await
        }
        DbSession::D1(_) | DbSession::ClickHouse(_) => {
            Err("SQLite dump is not available for this session.".into())
        }
    }
}
