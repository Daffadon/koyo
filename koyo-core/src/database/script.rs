//! Run uploaded SQL scripts against a session, with optional transaction
//! wrapping and per-statement progress reports.

use std::sync::Arc;

use uuid::Uuid;

use crate::models::Engine;
use crate::sql_script::{
    self, ScriptStatement, supports_transactional_script, transaction_state_after,
};

use super::pool::is_connection_lost;
use super::query::run_sql;
use super::session::{SessionManager, transaction_open};

/// One uploaded script file.
#[derive(Clone, Debug)]
pub struct ScriptFile {
    pub name: String,
    pub sql: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptFileStatus {
    Done,
    Failed,
    Skipped,
}

#[derive(Clone, Debug)]
pub struct ScriptFileReport {
    pub name: String,
    pub statements: usize,
    pub statements_run: usize,
    pub affected_rows: u64,
    pub status: ScriptFileStatus,
    pub error: Option<String>,
    pub error_line: Option<usize>,
}

/// A statement or finalization failure. `file_index` is `None` for failures
/// outside an individual statement, such as COMMIT or a dangling transaction.
#[derive(Clone, Debug)]
pub struct ScriptFailure {
    pub file_index: Option<usize>,
    pub file_name: String,
    pub statement_index: Option<usize>,
    pub line: Option<usize>,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct ScriptRunReport {
    pub files: Vec<ScriptFileReport>,
    pub statements_run: usize,
    pub affected_rows: u64,
    pub transaction_requested: bool,
    pub transaction_used: bool,
    pub rolled_back: bool,
    /// Changes before the failure may already be applied, or rollback failed.
    pub partial: bool,
    pub transaction_open: bool,
    pub failure: Option<ScriptFailure>,
}

/// Live progress emitted while [`run_script`] executes.
#[derive(Clone, Debug)]
pub enum ScriptEvent {
    FileStarted {
        file_index: usize,
        name: String,
        statements: usize,
    },
    StatementFinished {
        file_index: usize,
        statement_index: usize,
        line: usize,
        affected_rows: u64,
    },
    FileFinished {
        file_index: usize,
    },
    FileFailed {
        file_index: usize,
        statement_index: usize,
        line: usize,
        error: String,
    },
}

pub type ScriptProgress = Arc<dyn Fn(ScriptEvent) + Send + Sync>;

/// Whether a statement opens, commits, or rolls back a transaction. Such
/// statements would break out of the wrapper transaction owned by the script
/// runner, so they are refused when transaction wrapping is active.
fn is_transaction_control(sql: &str, engine: Engine) -> bool {
    let cleaned = sql_script::strip_comments_and_literals(sql, engine);
    let mut words = cleaned
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
        .filter(|word| !word.is_empty())
        .map(str::to_ascii_lowercase);
    let Some(first) = words.next() else {
        return false;
    };
    match first.as_str() {
        "commit" | "abort" => true,
        "rollback" => words.next().as_deref() != Some("to"),
        "start" => words.next().as_deref() == Some("transaction"),
        "end" if engine != Engine::SqlServer => true,
        "begin" => match engine {
            Engine::SqlServer => matches!(words.next().as_deref(), Some("transaction" | "tran")),
            _ => true,
        },
        _ => false,
    }
}

fn emit(progress: &Option<ScriptProgress>, event: ScriptEvent) {
    if let Some(callback) = progress {
        callback(event);
    }
}

/// Execute `files` in order on the session.
///
/// Statements are split per engine before execution. With `use_transaction`
/// and an engine that supports transactional DDL, every statement runs inside
/// one transaction and any failure rolls it back. On engines without
/// transactional DDL (MySQL, MariaDB, Oracle, D1) the option is ignored and a
/// failure may leave earlier statements applied.
pub async fn run_script(
    manager: &SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    engine: Engine,
    files: Vec<ScriptFile>,
    use_transaction: bool,
    progress: Option<ScriptProgress>,
) -> Result<ScriptRunReport, String> {
    if files.is_empty() {
        return Err("Choose at least one SQL file to run.".into());
    }
    if transaction_open(manager, session_id).await? {
        return Err("Commit or roll back the open transaction before running SQL files.".into());
    }
    if files
        .iter()
        .any(|file| sql_script::has_mode_dependent_quotes(&file.sql, engine))
    {
        return Err(
            "A file contains MySQL backslash-quote escapes that parse differently depending on the server SQL mode. Rewrite the string or set the session sql_mode before running it as a script."
                .into(),
        );
    }

    let split: Vec<Vec<ScriptStatement>> = files
        .iter()
        .map(|file| sql_script::split_statements(&file.sql, engine))
        .collect();
    let mut report = ScriptRunReport {
        files: files
            .iter()
            .enumerate()
            .map(|(index, file)| ScriptFileReport {
                name: file.name.clone(),
                statements: split[index].len(),
                statements_run: 0,
                affected_rows: 0,
                status: ScriptFileStatus::Skipped,
                error: None,
                error_line: None,
            })
            .collect(),
        transaction_requested: use_transaction,
        ..ScriptRunReport::default()
    };

    let transactional = use_transaction && supports_transactional_script(engine);
    let mut transaction_used = false;
    let mut open = false;
    let mut rolled_back = false;
    let mut partial = false;
    let mut committed_any = false;

    if transactional {
        let begin_sql = match engine {
            Engine::Postgres | Engine::CockroachDb | Engine::Sqlite => "BEGIN",
            Engine::SqlServer => "BEGIN TRANSACTION",
            _ => unreachable!("checked by supports_transactional_script"),
        };
        run_sql(
            manager,
            session_id,
            operation_id,
            begin_sql.to_string(),
            false,
            true,
        )
        .await
        .map_err(|error| format!("Could not start transaction: {error}"))?;
        transaction_used = true;
        open = true;
    }

    'files: for (file_index, file) in files.iter().enumerate() {
        let statements = &split[file_index];
        emit(
            &progress,
            ScriptEvent::FileStarted {
                file_index,
                name: file.name.clone(),
                statements: statements.len(),
            },
        );
        if statements.is_empty() {
            report.files[file_index].status = ScriptFileStatus::Done;
            emit(&progress, ScriptEvent::FileFinished { file_index });
            continue;
        }

        for (offset, statement) in statements.iter().enumerate() {
            let statement_index = offset + 1;
            let before = if transaction_used { true } else { open };
            let after = if transaction_used {
                true
            } else {
                transaction_state_after(before, &statement.sql, engine)
            };
            let outcome = if transaction_used && is_transaction_control(&statement.sql, engine) {
                Err(
                    "Transaction control statements cannot run inside a transaction-wrapped script."
                        .to_string(),
                )
            } else {
                run_sql(
                    manager,
                    session_id,
                    operation_id,
                    statement.sql.clone(),
                    before,
                    after,
                )
                .await
            };
            match outcome {
                Ok(output) => {
                    let rows = output.affected_rows.iter().copied().sum::<u64>();
                    let file_report = &mut report.files[file_index];
                    file_report.statements_run += 1;
                    file_report.affected_rows += rows;
                    report.statements_run += 1;
                    report.affected_rows += rows;

                    if !transaction_used {
                        open = if matches!(engine, Engine::SqlServer | Engine::Oracle) {
                            transaction_open(manager, session_id).await.unwrap_or(after)
                        } else {
                            after
                        };
                        if !after {
                            committed_any = true;
                        }
                    }
                    emit(
                        &progress,
                        ScriptEvent::StatementFinished {
                            file_index,
                            statement_index,
                            line: statement.line,
                            affected_rows: rows,
                        },
                    );
                }
                Err(error) => {
                    let lost = is_connection_lost(&error);
                    let file_report = &mut report.files[file_index];
                    file_report.status = ScriptFileStatus::Failed;
                    file_report.error = Some(error.clone());
                    file_report.error_line = Some(statement.line);
                    report.failure = Some(ScriptFailure {
                        file_index: Some(file_index),
                        file_name: file.name.clone(),
                        statement_index: Some(statement_index),
                        line: Some(statement.line),
                        message: error.clone(),
                    });
                    emit(
                        &progress,
                        ScriptEvent::FileFailed {
                            file_index,
                            statement_index,
                            line: statement.line,
                            error: error.clone(),
                        },
                    );

                    if transaction_used {
                        if lost {
                            partial = true;
                            open = false;
                        } else {
                            match run_sql(
                                manager,
                                session_id,
                                operation_id,
                                "ROLLBACK".to_string(),
                                true,
                                false,
                            )
                            .await
                            {
                                Ok(_) => {
                                    rolled_back = true;
                                    open = false;
                                    partial = committed_any;
                                }
                                Err(rollback_error) => {
                                    partial = true;
                                    open =
                                        transaction_open(manager, session_id).await.unwrap_or(true);
                                    if let Some(failure) = report.failure.as_mut() {
                                        failure.message =
                                            format!("{error}\nRollback failed: {rollback_error}");
                                    }
                                }
                            }
                        }
                    } else {
                        let txn_open =
                            if matches!(engine, Engine::SqlServer | Engine::Oracle) && !lost {
                                transaction_open(manager, session_id)
                                    .await
                                    .unwrap_or(open || after)
                            } else {
                                open || after
                            };
                        if txn_open && !lost {
                            match run_sql(
                                manager,
                                session_id,
                                operation_id,
                                "ROLLBACK".to_string(),
                                true,
                                false,
                            )
                            .await
                            {
                                Ok(_) => {
                                    rolled_back = true;
                                    open = false;
                                    partial = committed_any;
                                }
                                Err(rollback_error) => {
                                    partial = true;
                                    open =
                                        transaction_open(manager, session_id).await.unwrap_or(true);
                                    if let Some(failure) = report.failure.as_mut() {
                                        failure.message =
                                            format!("{error}\nRollback failed: {rollback_error}");
                                    }
                                }
                            }
                        } else {
                            open = if lost { false } else { txn_open };
                            partial = committed_any || txn_open;
                        }
                    }
                    break 'files;
                }
            }
        }
        report.files[file_index].status = ScriptFileStatus::Done;
        emit(&progress, ScriptEvent::FileFinished { file_index });
    }

    let failed = report.failure.is_some();
    if !failed && transaction_used {
        match run_sql(
            manager,
            session_id,
            operation_id,
            "COMMIT".to_string(),
            true,
            false,
        )
        .await
        {
            Ok(_) => {
                open = false;
                rolled_back = false;
                partial = false;
            }
            Err(error) => {
                report.failure = Some(ScriptFailure {
                    file_index: None,
                    file_name: "COMMIT".into(),
                    statement_index: None,
                    line: None,
                    message: format!("COMMIT failed: {error}"),
                });
                if is_connection_lost(&error) {
                    open = false;
                    partial = true;
                } else if transaction_open(manager, session_id).await.unwrap_or(true) {
                    match run_sql(
                        manager,
                        session_id,
                        operation_id,
                        "ROLLBACK".to_string(),
                        true,
                        false,
                    )
                    .await
                    {
                        Ok(_) => {
                            rolled_back = true;
                            open = false;
                            partial = false;
                        }
                        Err(rollback_error) => {
                            partial = true;
                            open = transaction_open(manager, session_id).await.unwrap_or(true);
                            if let Some(failure) = report.failure.as_mut() {
                                failure.message = format!(
                                    "COMMIT failed: {error}\nRollback failed: {rollback_error}"
                                );
                            }
                        }
                    }
                } else {
                    open = false;
                    partial = true;
                }
            }
        }
    } else if !failed && open {
        // The script ended with an explicit transaction still open. Roll it
        // back so uploaded SQL cannot leave an invisible pinned transaction.
        match run_sql(
            manager,
            session_id,
            operation_id,
            "ROLLBACK".to_string(),
            true,
            false,
        )
        .await
        {
            Ok(_) => {
                report.failure = Some(ScriptFailure {
                    file_index: None,
                    file_name: "Transaction".into(),
                    statement_index: None,
                    line: None,
                    message: "The script ended with an open transaction. Koyo rolled it back; add COMMIT, or leave transaction statements out and use the transaction option.".into(),
                });
                rolled_back = true;
                open = false;
                partial = committed_any;
            }
            Err(error) => {
                report.failure = Some(ScriptFailure {
                    file_index: None,
                    file_name: "Transaction".into(),
                    statement_index: None,
                    line: None,
                    message: format!(
                        "The script ended with an open transaction and rollback failed: {error}"
                    ),
                });
                partial = true;
                open = transaction_open(manager, session_id).await.unwrap_or(true);
            }
        }
    }

    report.transaction_used = transaction_used;
    report.rolled_back = rolled_back;
    report.partial = partial;
    report.transaction_open = open;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{self, connect};
    use crate::models::{ConnectionProfile, Engine, SslMode};
    use uuid::Uuid;

    fn sqlite_profile(path: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: "test".into(),
            group: String::new(),
            engine: Engine::Sqlite,
            host: String::new(),
            port: 0,
            database: String::new(),
            username: String::new(),
            ssl_mode: SslMode::Disable,
            sqlite_path: path.into(),
            color: String::new(),
            read_only: false,
        }
    }

    fn script(name: &str, sql: &str) -> ScriptFile {
        ScriptFile {
            name: name.into(),
            sql: sql.into(),
        }
    }

    async fn query_value(manager: &SessionManager, session_id: Uuid, sql: &str) -> String {
        let output = database::run_sql(
            manager,
            session_id,
            Uuid::new_v4(),
            sql.to_string(),
            false,
            false,
        )
        .await
        .expect("query");
        output
            .result_sets
            .first()
            .and_then(|result| result.rows.first())
            .and_then(|row| row.first())
            .and_then(|value| value.clone())
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn runs_files_in_order_and_counts_statements() {
        let manager = SessionManager::default();
        let connection = connect(&manager, &sqlite_profile(":memory:"), "")
            .await
            .expect("connect");
        let report = run_script(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            Engine::Sqlite,
            vec![
                script(
                    "0001_init.sql",
                    "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT);",
                ),
                script(
                    "0002_seed.sql",
                    "INSERT INTO t (name) VALUES ('a'); INSERT INTO t (name) VALUES ('b');",
                ),
            ],
            false,
            None,
        )
        .await
        .expect("run");
        assert!(report.failure.is_none());
        assert_eq!(report.statements_run, 3);
        assert_eq!(report.files[0].statements_run, 1);
        assert_eq!(report.files[1].statements_run, 2);
        assert_eq!(report.files[1].status, ScriptFileStatus::Done);
        assert_eq!(
            query_value(&manager, connection.session_id, "SELECT COUNT(*) FROM t").await,
            "2"
        );
    }

    #[tokio::test]
    async fn transaction_rolls_back_all_files_on_failure() {
        let manager = SessionManager::default();
        let connection = connect(&manager, &sqlite_profile(":memory:"), "")
            .await
            .expect("connect");
        let report = run_script(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            Engine::Sqlite,
            vec![
                script("0001_init.sql", "CREATE TABLE t (id INTEGER PRIMARY KEY);"),
                script(
                    "0002_bad.sql",
                    "INSERT INTO t (id) VALUES (1); INSERT INTO missing VALUES (2);",
                ),
                script("0003_later.sql", "INSERT INTO t (id) VALUES (3);"),
            ],
            true,
            None,
        )
        .await
        .expect("run");
        let failure = report.failure.as_ref().expect("failure");
        assert_eq!(failure.file_index, Some(1));
        assert_eq!(failure.statement_index, Some(2));
        assert!(report.transaction_used);
        assert!(report.rolled_back);
        assert!(!report.partial);
        assert!(!report.transaction_open);
        assert_eq!(report.files[1].status, ScriptFileStatus::Failed);
        assert_eq!(report.files[2].status, ScriptFileStatus::Skipped);
        let table_count = query_value(
            &manager,
            connection.session_id,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 't'",
        )
        .await;
        assert_eq!(table_count, "0");
    }

    #[tokio::test]
    async fn stops_on_first_error_without_transaction_and_reports_partial() {
        let manager = SessionManager::default();
        let connection = connect(&manager, &sqlite_profile(":memory:"), "")
            .await
            .expect("connect");
        let report = run_script(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            Engine::Sqlite,
            vec![
                script("0001_init.sql", "CREATE TABLE t (id INTEGER PRIMARY KEY);"),
                script("0002_bad.sql", "INSERT INTO missing VALUES (1);"),
                script("0003_later.sql", "INSERT INTO t (id) VALUES (3);"),
            ],
            false,
            None,
        )
        .await
        .expect("run");
        assert!(report.failure.is_some());
        assert!(report.partial);
        assert!(!report.transaction_used);
        assert_eq!(report.files[0].status, ScriptFileStatus::Done);
        assert_eq!(report.files[1].status, ScriptFileStatus::Failed);
        assert_eq!(report.files[2].status, ScriptFileStatus::Skipped);
        let table_count = query_value(
            &manager,
            connection.session_id,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 't'",
        )
        .await;
        assert_eq!(table_count, "1");
    }

    #[tokio::test]
    async fn refuses_open_transaction() {
        let manager = SessionManager::default();
        let connection = connect(&manager, &sqlite_profile(":memory:"), "")
            .await
            .expect("connect");
        database::run_sql(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            "BEGIN".into(),
            false,
            true,
        )
        .await
        .expect("begin");
        let error = run_script(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            Engine::Sqlite,
            vec![script("0001.sql", "SELECT 1;")],
            false,
            None,
        )
        .await
        .expect_err("open transaction");
        assert!(error.contains("Commit or roll back"));
    }

    #[tokio::test]
    async fn transaction_wrapped_script_rejects_embedded_commit() {
        let manager = SessionManager::default();
        let connection = connect(&manager, &sqlite_profile(":memory:"), "")
            .await
            .expect("connect");
        let report = run_script(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            Engine::Sqlite,
            vec![script(
                "0001.sql",
                "CREATE TABLE t (id INTEGER PRIMARY KEY); INSERT INTO t (id) VALUES (1); COMMIT; INSERT INTO t (id) VALUES (2);",
            )],
            true,
            None,
        )
        .await
        .expect("run");
        let failure = report.failure.as_ref().expect("failure");
        assert!(failure.message.contains("Transaction control"));
        assert!(report.transaction_used);
        assert!(report.rolled_back);
        assert!(!report.partial);
        let table_count = query_value(
            &manager,
            connection.session_id,
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 't'",
        )
        .await;
        assert_eq!(table_count, "0");
    }

    #[test]
    fn classifies_transaction_control_statements() {
        assert!(is_transaction_control("COMMIT;", Engine::Sqlite));
        assert!(is_transaction_control("-- c\n rollback", Engine::Postgres));
        assert!(is_transaction_control(
            "START TRANSACTION",
            Engine::Postgres
        ));
        assert!(is_transaction_control(
            "BEGIN TRANSACTION",
            Engine::SqlServer
        ));
        assert!(!is_transaction_control(
            "ROLLBACK TO SAVEPOINT s",
            Engine::Postgres
        ));
        assert!(!is_transaction_control(
            "BEGIN TRY SELECT 1 END TRY",
            Engine::SqlServer
        ));
        assert!(!is_transaction_control("SELECT 'COMMIT'", Engine::Sqlite));
    }

    #[tokio::test]
    async fn emitted_progress_matches_file_and_statement_order() {
        use std::sync::Mutex;
        let manager = SessionManager::default();
        let connection = connect(&manager, &sqlite_profile(":memory:"), "")
            .await
            .expect("connect");
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&events);
        let progress: ScriptProgress = Arc::new(move |event| {
            captured.lock().expect("events").push(event);
        });
        run_script(
            &manager,
            connection.session_id,
            Uuid::new_v4(),
            Engine::Sqlite,
            vec![script("0001.sql", "CREATE TABLE t (id INTEGER); SELECT 1;")],
            false,
            Some(progress),
        )
        .await
        .expect("run");
        let events = events.lock().expect("events");
        assert!(matches!(events[0], ScriptEvent::FileStarted { .. }));
        assert!(matches!(
            events[1],
            ScriptEvent::StatementFinished {
                statement_index: 1,
                ..
            }
        ));
        assert!(matches!(
            events[2],
            ScriptEvent::StatementFinished {
                statement_index: 2,
                ..
            }
        ));
        assert!(matches!(events[3], ScriptEvent::FileFinished { .. }));
    }
}
