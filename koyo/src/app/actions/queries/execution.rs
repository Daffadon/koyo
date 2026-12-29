use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::component::input::InputState;
use gpui_kit::component::notification::Notification;
use gpui_kit::{Focusable, Window};
use koyo_core::database;
use koyo_core::models::Engine;
use uuid::Uuid;

use super::super::notifications::ToastCategory;
use super::*;

impl KoyoApp {
    pub(crate) fn run_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .focused_index()
            .and_then(|index| self.workspace.tabs.get(index))
        else {
            return;
        };
        if !matches!(tab.body, TabBody::Query(_)) {
            return;
        }
        let tab_id = tab.id;
        self.run_query(tab_id, window, cx);
    }

    pub(crate) fn format_active_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self
            .focused_index()
            .and_then(|index| self.workspace.tabs.get(index))
        else {
            return;
        };
        if !matches!(tab.body, TabBody::Query(_)) {
            return;
        }
        let tab_id = tab.id;
        self.format_query(tab_id, window, cx);
    }

    pub(crate) fn format_query(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let engine = self.workspace.tabs[index]
            .engine()
            .unwrap_or(koyo_core::models::Engine::Sqlite);
        let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let (value, range, cursor) = {
            let editor = query.editor.read(cx);
            (
                editor.value().to_string(),
                editor.selected_range(),
                editor.cursor(),
            )
        };
        if value.trim().is_empty() {
            return;
        }
        let (source, selected) = if range.is_empty() {
            (value.as_str(), false)
        } else {
            (&value[range.clone()], true)
        };
        if source.trim().is_empty() {
            return;
        }
        let formatted = format_sql(engine, source);
        if formatted == source {
            return;
        }
        let (next, selection) = if selected {
            let start = range.start;
            let end = range.end;
            let mut next = String::with_capacity(value.len() + formatted.len());
            next.push_str(&value[..start]);
            next.push_str(&formatted);
            next.push_str(&value[end..]);
            let end = start + formatted.len();
            (next, start..end)
        } else {
            let cursor = formatted.floor_char_boundary(cursor.min(formatted.len()));
            let next = formatted;
            let selection = cursor..cursor;
            (next, selection)
        };
        query.editor.update(cx, |editor, cx| {
            // Formatting is a normal edit, not a document reset: keep one
            // undo step so Ctrl/Cmd+Z restores the pre-format SQL.
            editor.replace_all(next, window, cx);
            editor.set_selected_range(selection, cx);
        });
        query.editor.read(cx).focus_handle(cx).focus(window, cx);
    }

    pub(crate) fn run_query(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            return;
        };
        if query.running {
            return;
        }
        if let Some(connection) = self.workspace.tabs[index].connection.clone() {
            let engine = connection.profile.engine;
            let sql = {
                let editor = query.editor.read(cx);
                runnable_sql(editor, engine)
            };
            if connection.profile.read_only
                && !sql_is_read_only(&sql, engine)
                && !sql_is_transaction_control(&sql, engine)
            {
                self.workspace.tabs[index].notice =
                    "This connection is read-only. Only read-only SELECT queries can run.".into();
                cx.notify();
                return;
            }
            if let Some(risk) = sql_risk(&sql, engine) {
                let (title, description) = sql_risk_copy(risk);
                self.confirm_deferred(
                    title,
                    description,
                    move |this, cx| this.run_query_sql_deferred(tab_id, cx),
                    cx,
                );
                return;
            }
        }
        self.run_query_sql(tab_id, window, cx);
    }

    pub(crate) fn run_query_deferred(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.run_query(tab_id, window, cx));
            });
        });
    }

    pub(crate) fn run_query_sql_deferred(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.run_query_sql(tab_id, window, cx));
            });
        });
    }

    pub(crate) fn open_query_parameters(
        &mut self,
        tab_id: u64,
        sql: String,
        placeholders: Vec<Placeholder>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let fields = unique_keys(&placeholders)
            .into_iter()
            .map(|key| {
                let input = cx.new(|cx| InputState::new(window, cx).placeholder("Value"));
                QueryParameterField {
                    key,
                    input,
                    raw: false,
                }
            })
            .collect::<Vec<_>>();
        let focus = self.workspace.parameters_focus.clone();
        self.workspace.parameters = Some(QueryParametersDialog {
            tab_id,
            sql,
            placeholders,
            fields,
            focus,
        });
        if let Some(field) = self
            .workspace
            .parameters
            .as_ref()
            .and_then(|dialog| dialog.fields.first())
        {
            field.input.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.workspace.parameters_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn submit_query_parameters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.parameters.take() else {
            return;
        };
        let Some(index) = self.tab_index(dialog.tab_id) else {
            cx.notify();
            return;
        };
        let engine = self.workspace.tabs[index]
            .engine()
            .unwrap_or(Engine::Sqlite);
        let mut values = HashMap::with_capacity(dialog.fields.len());
        let mut raw = HashMap::with_capacity(dialog.fields.len());
        for field in &dialog.fields {
            values.insert(field.key.clone(), field.input.read(cx).value().to_string());
            raw.insert(field.key.clone(), field.raw);
        }
        let sql = substitute(&dialog.sql, &dialog.placeholders, &values, &raw, engine);
        if let TabBody::Query(query) = &self.workspace.tabs[index].body {
            query.editor.read(cx).focus_handle(cx).focus(window, cx);
        }
        // Raw values are inserted as SQL text, so check the final statement
        // again. Quoted values cannot add a new statement.
        if raw.values().any(|raw| *raw)
            && let Some(risk) = sql_risk(&sql, engine)
        {
            let (title, description) = sql_risk_copy(risk);
            let tab_id = dialog.tab_id;
            self.confirm_deferred(
                title,
                description,
                move |this, cx| this.execute_query_sql(tab_id, sql.clone(), cx),
                cx,
            );
            cx.notify();
            return;
        }
        self.execute_query_sql(dialog.tab_id, sql, cx);
        cx.notify();
    }

    pub(crate) fn cancel_query_parameters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.parameters.take() else {
            return;
        };
        if let Some(index) = self.tab_index(dialog.tab_id)
            && let TabBody::Query(query) = &self.workspace.tabs[index].body
        {
            query.editor.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn run_query_sql(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if self.workspace.tabs[index].connection.is_none() {
            self.workspace.tabs[index].notice = "Connect a database to run SQL.".into();
            cx.notify();
            return;
        }
        let engine = self.workspace.tabs[index]
            .engine()
            .unwrap_or(Engine::Sqlite);
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            return;
        };
        if query.running {
            return;
        }
        let sql = {
            let editor = query.editor.read(cx);
            runnable_sql(editor, engine)
        };
        if sql.trim().is_empty() {
            self.workspace.tabs[index].notice = "Enter SQL to run.".into();
            cx.notify();
            return;
        }
        let placeholders = find_placeholders(&sql, engine);
        if !placeholders.is_empty() {
            self.open_query_parameters(tab_id, sql, placeholders, window, cx);
            return;
        }
        self.execute_query_sql(tab_id, sql, cx);
    }

    pub(crate) fn execute_query_sql(&mut self, tab_id: u64, sql: String, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            self.workspace.tabs[index].notice = "Connect a database to run SQL.".into();
            cx.notify();
            return;
        };
        if connection.profile.read_only
            && !sql_is_read_only(&sql, connection.profile.engine)
            && !sql_is_transaction_control(&sql, connection.profile.engine)
        {
            self.workspace.tabs[index].notice =
                "This connection is read-only. Only read-only SELECT queries can run.".into();
            cx.notify();
            return;
        }
        self.execute_query_statements(tab_id, sql.clone(), sql.clone(), vec![sql], true, cx);
    }

    pub(crate) fn explain_query(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            self.workspace.tabs[index].notice = "Connect a database to explain SQL.".into();
            cx.notify();
            return;
        };
        let engine = connection.profile.engine;
        let sql = {
            let TabBody::Query(query) = &self.workspace.tabs[index].body else {
                return;
            };
            if query.running {
                return;
            }
            let editor = query.editor.read(cx);
            runnable_sql(editor, engine)
        };
        let sql = sql.trim().trim_end_matches(';').trim().to_string();
        if sql.is_empty() {
            self.workspace.tabs[index].notice = "Enter SQL to explain.".into();
            cx.notify();
            return;
        }
        if !find_placeholders(&sql, engine).is_empty() {
            self.workspace.tabs[index].notice =
                "Resolve query parameters before explaining a query.".into();
            cx.notify();
            return;
        }
        if engine == Engine::Oracle {
            self.workspace.tabs[index].notice =
                "Explain is not supported for Oracle beta yet.".into();
            cx.notify();
            return;
        }
        if engine == Engine::SqlServer && !sql_is_read_only(&sql, engine) {
            self.workspace.tabs[index].notice =
                "SQL Server Explain only supports read-only statements.".into();
            cx.notify();
            return;
        }
        let statements = explain_statements(&sql, engine);
        self.execute_query_statements(tab_id, sql.clone(), sql, statements, false, cx);
    }

    pub(crate) fn begin_transaction(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.run_transaction_control(tab_id, TransactionControl::Begin, cx);
    }

    pub(crate) fn commit_transaction(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.run_transaction_control(tab_id, TransactionControl::Commit, cx);
    }

    pub(crate) fn rollback_transaction(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.run_transaction_control(tab_id, TransactionControl::Rollback, cx);
    }

    fn run_transaction_control(
        &mut self,
        tab_id: u64,
        action: TransactionControl,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            self.workspace.tabs[index].notice = "Connect a database to use transactions.".into();
            cx.notify();
            return;
        };
        if connection.profile.read_only && matches!(action, TransactionControl::Begin) {
            self.workspace.tabs[index].notice =
                "This connection is read-only. New transactions are disabled.".into();
            cx.notify();
            return;
        }
        let open = self.session_transaction_open(connection.session_id);
        if matches!(action, TransactionControl::Begin) && open {
            return;
        }
        if matches!(
            action,
            TransactionControl::Commit | TransactionControl::Rollback
        ) && !open
        {
            return;
        }
        let sql = match (action, connection.profile.engine) {
            (TransactionControl::Begin, Engine::Oracle | Engine::D1) => return,
            (
                TransactionControl::Begin
                | TransactionControl::Commit
                | TransactionControl::Rollback,
                Engine::ClickHouse,
            ) => return,
            (TransactionControl::Begin, Engine::SqlServer) => "BEGIN TRANSACTION",
            (TransactionControl::Begin, _) => "BEGIN",
            (TransactionControl::Commit, _) => "COMMIT",
            (TransactionControl::Rollback, _) => "ROLLBACK",
        };
        self.execute_query_sql(tab_id, sql.to_string(), cx);
    }

    pub(crate) fn execute_query_statements(
        &mut self,
        tab_id: u64,
        history_sql: String,
        executed_sql: String,
        statements: Vec<String>,
        record_history: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            self.workspace.tabs[index].notice = "Connect a database to run SQL.".into();
            cx.notify();
            return;
        };
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            return;
        };
        if query.running
            || statements.is_empty()
            || statements.iter().any(|sql| sql.trim().is_empty())
        {
            return;
        }
        let transaction_sql = statements.join(";\n");
        let transaction_before = self.session_transaction_open(connection.session_id);
        let transaction_after = transaction_state_after(
            transaction_before,
            &transaction_sql,
            connection.profile.engine,
        );
        let history_profile = self.workspace.tabs[index].profile.clone();
        let operation_id = Uuid::new_v4();
        let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
            return;
        };
        query.running = true;
        query.cancelling = false;
        query.operation_id = Some(operation_id);
        query.error.clear();
        query.clear_diagnosis();
        // Keep the previous result visible while the next statement runs.
        // Replacing it with an empty state made every Run collapse the grid.
        query.duration_ms = None;
        query.memory_bytes = None;
        query.result_resize_pointer_x = None;
        query.result_resize_column = None;
        self.workspace.tabs[index].notice.clear();
        cx.notify();

        let started = Instant::now();
        let manager = self.manager.clone();
        let session_id = connection.session_id;
        let engine = connection.profile.engine;
        let schema_may_change = sql_may_change_schema(&executed_sql, engine);
        let query_timeout = Duration::from_secs(self.settings.query_timeout_secs);
        self.spawn_task(
            cx,
            tab_id,
            {
                let cancel_manager = manager.clone();
                let transaction_manager = manager.clone();
                async move {
                    let mut result = Err("No SQL statement to run.".to_string());
                    for statement in statements {
                        let statement_manager = manager.clone();
                        result = super::super::connections::run_with_cancel(
                            query_timeout,
                            "Query timed out. Cancel was requested.",
                            &cancel_manager,
                            session_id,
                            operation_id,
                            engine,
                            async move {
                                database::run_sql(
                                    &statement_manager,
                                    session_id,
                                    operation_id,
                                    statement,
                                    transaction_before,
                                    transaction_after,
                                )
                                .await
                            },
                        )
                        .await;
                        if result.is_err() {
                            break;
                        }
                    }
                    // SQL Server and Oracle blocks cannot be classified from
                    // text alone, so ask the engine after the run.
                    let server_transaction = if matches!(engine, Engine::SqlServer | Engine::Oracle)
                    {
                        tokio::time::timeout(
                            Duration::from_secs(2),
                            database::transaction_open(&transaction_manager, session_id),
                        )
                        .await
                        .ok()
                        .and_then(|result| result.ok())
                    } else {
                        None
                    };
                    (result, server_transaction)
                }
            },
            move |this, cx, (result, server_transaction)| {
                let Some(index) = this.tab_index(tab_id) else {
                    // The tab may close while its query runs; session-level
                    // state, history, and connection-lost handling still have
                    // to follow the result.
                    let duration_ms = started.elapsed().as_millis();
                    let success = result.is_ok();
                    let lost = result
                        .as_ref()
                        .err()
                        .filter(|error| database::is_connection_lost(error))
                        .cloned();
                    if record_history {
                        this.record_query_history(
                            history_sql,
                            history_profile,
                            success,
                            duration_ms,
                            cx,
                        );
                    }
                    if let Some(error) = lost {
                        this.mark_connection_lost(
                            session_id,
                            &format!("Connection lost: {error}"),
                            cx,
                        );
                    } else if success || server_transaction.is_some() {
                        let open = this.session_transaction_open(session_id);
                        let next = server_transaction.unwrap_or_else(|| {
                            transaction_state_after(open, &transaction_sql, engine)
                        });
                        this.set_session_transaction(session_id, next, cx);
                    }
                    this.resume_diagram_metadata(session_id, cx);
                    return;
                };
                let engine = this.workspace.tabs[index].engine().unwrap_or(engine);
                let TabBody::Query(query) = &mut this.workspace.tabs[index].body else {
                    return;
                };
                if query.operation_id != Some(operation_id) {
                    return;
                }
                query.operation_id = None;
                query.running = false;
                let cancelled = query.cancelling;
                query.cancelling = false;
                // Surface the outcome even when the results pane was collapsed.
                query.results_collapsed = false;
                let duration_ms = started.elapsed().as_millis();
                query.duration_ms = Some(duration_ms);
                let success = result.is_ok();
                let definition_kind = query.definition_kind;
                let is_definition = definition_kind.is_some();
                let toast = if is_definition {
                    None
                } else {
                    match &result {
                        Ok(output) => {
                            let returned = output
                                .result_sets
                                .iter()
                                .map(|result| result.rows.len())
                                .sum::<usize>();
                            let affected = output.affected_rows.iter().copied().sum::<u64>();
                            let detail = if returned > 0 {
                                format!(
                                    "{returned} {} in {duration_ms} ms",
                                    if returned == 1 { "row" } else { "rows" }
                                )
                            } else if affected > 0 {
                                format!(
                                    "{affected} {} affected in {duration_ms} ms",
                                    if affected == 1 { "row" } else { "rows" }
                                )
                            } else {
                                format!("Statement finished in {duration_ms} ms")
                            };
                            Some(Notification::success(detail).title("Query complete"))
                        }
                        Err(error) if !cancelled && !database::is_connection_lost(error) => Some(
                            Notification::error("See the tab for details.")
                                .title("Query failed")
                                .autohide(false),
                        ),
                        Err(_) => None,
                    }
                };
                let mut pending_definition = None;
                let lost = match result {
                    Ok(output) => {
                        pending_definition = definition_kind
                            .and_then(|kind| definition_from_output(engine, kind, &output));
                        query.definition_kind = None;
                        query.cached_json_result.borrow_mut().take();
                        query.memory_bytes = Some(result_memory_bytes(&output));
                        query.output = Some(output);
                        query.last_sql = Some(executed_sql);
                        query.active_result = 0;
                        query.error.clear();
                        if pending_definition.is_some() {
                            query.results_collapsed = true;
                        }
                        None
                    }
                    Err(error) => {
                        query.definition_kind = None;
                        if !cancelled {
                            log::error!("query failed on session {session_id}: {error}");
                        }
                        if database::is_connection_lost(&error) {
                            Some(error)
                        } else {
                            query.error = error;
                            None
                        }
                    }
                };
                if let Some(definition) = pending_definition {
                    this.workspace.tabs[index].pending_starter = Some(definition.into());
                }
                if record_history && !is_definition {
                    this.record_query_history(
                        history_sql,
                        history_profile,
                        success,
                        duration_ms,
                        cx,
                    );
                }
                if let Some(error) = lost {
                    this.mark_connection_lost(session_id, &format!("Connection lost: {error}"), cx);
                } else {
                    if success || server_transaction.is_some() {
                        let open = this.session_transaction_open(session_id);
                        let next = server_transaction.unwrap_or_else(|| {
                            transaction_state_after(open, &transaction_sql, engine)
                        });
                        this.set_session_transaction(session_id, next, cx);
                    }
                    if let Some(toast) = toast {
                        this.push_toast(ToastCategory::Queries, tab_id.to_string(), toast, cx);
                    }
                }
                if success && schema_may_change {
                    this.refresh_tables(tab_id, cx);
                }
                this.resume_diagram_metadata(session_id, cx);
                cx.notify();
            },
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TransactionControl {
    Begin,
    Commit,
    Rollback,
}

fn explain_statements(sql: &str, engine: Engine) -> Vec<String> {
    match engine {
        Engine::Postgres | Engine::CockroachDb | Engine::Mysql | Engine::Mariadb => {
            vec![format!("EXPLAIN {sql}")]
        }
        Engine::Sqlite | Engine::D1 => vec![format!("EXPLAIN QUERY PLAN {sql}")],
        Engine::ClickHouse => vec![format!("EXPLAIN {sql}")],
        Engine::SqlServer => vec![format!(
            "SET STATISTICS XML ON;\n{sql};\nSET STATISTICS XML OFF;"
        )],
        Engine::Oracle => vec![format!("EXPLAIN PLAN FOR {sql}")],
    }
}

#[cfg(test)]
mod tests {
    use super::explain_statements;
    use koyo_core::models::Engine;

    #[test]
    fn explain_uses_engine_specific_plan_syntax() {
        assert_eq!(
            explain_statements("SELECT 1", Engine::Postgres),
            vec!["EXPLAIN SELECT 1"]
        );
        assert_eq!(
            explain_statements("SELECT 1", Engine::Mysql),
            vec!["EXPLAIN SELECT 1"]
        );
        assert_eq!(
            explain_statements("SELECT 1", Engine::Sqlite),
            vec!["EXPLAIN QUERY PLAN SELECT 1"]
        );
        assert_eq!(
            explain_statements("SELECT 1", Engine::SqlServer),
            vec!["SET STATISTICS XML ON;\nSELECT 1;\nSET STATISTICS XML OFF;"]
        );
    }
}
