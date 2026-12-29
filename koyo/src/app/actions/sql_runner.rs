use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::database::{self, ScriptEvent, ScriptProgress};
use koyo_core::models::Engine;
use uuid::Uuid;

use super::notifications::ToastCategory;
use super::queries::sql_risk_copy;
use crate::app::*;

impl KoyoApp {
    pub(crate) fn open_sql_runner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.sidebar_index() else {
            return;
        };
        let (tab_id, profile_name, connection) = {
            let tab = &self.workspace.tabs[index];
            let profile = tab.profile.as_ref().or_else(|| {
                tab.connection
                    .as_ref()
                    .map(|connection| &connection.profile)
            });
            let Some(profile) = profile else {
                self.workspace.status = "Open a connection before running SQL files.".into();
                cx.notify();
                return;
            };
            let Some(connection) = tab.connection.clone() else {
                self.workspace.status = "Connect a database before running SQL files.".into();
                cx.notify();
                return;
            };
            (tab.id, profile.name.clone(), connection)
        };

        if let Some(existing) = self.workspace.sql_runner.as_ref() {
            if existing.running || existing.session_id == connection.session_id {
                self.workspace.sql_runner_focus.focus(window, cx);
                cx.notify();
                return;
            }
        }

        let focus = self.workspace.sql_runner_focus.clone();
        self.workspace.sql_runner = Some(SqlRunnerDialog::new(
            tab_id,
            connection.session_id,
            profile_name,
            connection.profile.engine,
            focus,
        ));
        self.workspace.sql_runner_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_sql_runner(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .workspace
            .sql_runner
            .as_ref()
            .is_some_and(|dialog| dialog.running)
        {
            return;
        }
        self.workspace.sql_runner = None;
        self.root_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn sql_runner_browse(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(paths) = rfd::FileDialog::new()
            .add_filter("SQL files and zip archives", &["sql", "zip"])
            .pick_files()
        else {
            return;
        };
        self.sql_runner_add_paths(&paths, cx);
        if self.workspace.sql_runner.is_some() {
            self.workspace.sql_runner_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn sql_runner_add_paths(&mut self, paths: &[PathBuf], cx: &mut Context<Self>) {
        if paths.is_empty() || self.workspace.confirm.is_some() {
            return;
        }
        let Some(dialog) = self.workspace.sql_runner.as_ref() else {
            return;
        };
        if dialog.running {
            return;
        }
        let engine = dialog.engine;
        let result = load_paths(paths, engine);
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        match result {
            Ok((loaded, mut warnings)) => {
                let selected_path = dialog
                    .selected
                    .and_then(|index| dialog.files.get(index))
                    .map(|file| file.relative_path.clone());
                let mut existing = dialog
                    .files
                    .iter()
                    .map(|file| file.relative_path.clone())
                    .collect::<BTreeSet<_>>();
                let mut added_paths = Vec::new();
                for script in loaded {
                    if !existing.insert(script.relative_path.clone()) {
                        warnings.push(format!("Skipped duplicate {}.", script.relative_path));
                        continue;
                    }
                    added_paths.push(script.relative_path.clone());
                    dialog.files.push(script);
                }
                if added_paths.is_empty() {
                    if warnings.is_empty() {
                        warnings.push("No SQL files were added.".into());
                    }
                    dialog.error.clear();
                    dialog.notice = warnings.join(" ");
                    cx.notify();
                    return;
                }
                for file in &mut dialog.files {
                    file.reset_run_state();
                }
                dialog.summary = None;
                dialog.run_map.clear();
                dialog.run_action = None;
                dialog.error.clear();
                dialog.notice = warnings.join(" ");
                sort_script_files(&mut dialog.files);
                validate_script_files(&mut dialog.files);
                dialog.selected = selected_path
                    .and_then(|path| {
                        dialog
                            .files
                            .iter()
                            .position(|file| file.relative_path == path)
                    })
                    .or_else(|| {
                        added_paths.first().and_then(|path| {
                            dialog
                                .files
                                .iter()
                                .position(|file| &file.relative_path == path)
                        })
                    })
                    .or_else(|| (!dialog.files.is_empty()).then_some(0));
                cx.notify();
            }
            Err(error) => {
                dialog.error = error;
                cx.notify();
            }
        }
    }

    pub(crate) fn sql_runner_select_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.sql_runner.as_mut()
            && index < dialog.files.len()
        {
            dialog.selected = Some(index);
            cx.notify();
        }
    }

    pub(crate) fn sql_runner_remove_file(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.workspace.confirm.is_some() {
            return;
        }
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        if dialog.running || index >= dialog.files.len() {
            return;
        }
        dialog.files.remove(index);
        dialog.selected = match dialog.selected {
            Some(selected) if selected == index => {
                (!dialog.files.is_empty()).then(|| index.min(dialog.files.len() - 1))
            }
            Some(selected) if selected > index => Some(selected - 1),
            other => other,
        };
        dialog.selected = dialog
            .selected
            .or_else(|| (!dialog.files.is_empty()).then_some(0));
        for file in &mut dialog.files {
            file.reset_run_state();
        }
        dialog.summary = None;
        dialog.run_map.clear();
        dialog.run_action = None;
        dialog.error.clear();
        dialog.notice.clear();
        validate_script_files(&mut dialog.files);
        cx.notify();
    }

    pub(crate) fn sql_runner_clear_files(&mut self, cx: &mut Context<Self>) {
        if self.workspace.confirm.is_some() {
            return;
        }
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        if dialog.running {
            return;
        }
        dialog.files.clear();
        dialog.selected = None;
        dialog.run_map.clear();
        dialog.run_action = None;
        dialog.summary = None;
        dialog.error.clear();
        dialog.notice.clear();
        cx.notify();
    }

    pub(crate) fn sql_runner_set_transaction(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.workspace.confirm.is_some() {
            return;
        }
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        if dialog.running || (enabled && !transaction_available(dialog.engine, &dialog.files)) {
            return;
        }
        if dialog.transaction_enabled != enabled {
            dialog.transaction_enabled = enabled;
            cx.notify();
        }
    }

    pub(crate) fn request_sql_run(&mut self, action: SqlRunAction, cx: &mut Context<Self>) {
        if self.workspace.confirm.is_some() {
            return;
        }
        let Some(dialog) = self.workspace.sql_runner.as_ref() else {
            return;
        };
        if dialog.running {
            return;
        }
        let indices = runnable_indices(&dialog.files, action);
        if indices.is_empty() {
            return;
        }
        let risky = indices
            .iter()
            .filter_map(|index| {
                let file = dialog.files.get(*index)?;
                file.risk.map(|risk| (file.relative_path.clone(), risk))
            })
            .collect::<Vec<_>>();
        if let Some((file_name, risk)) = risky.first().cloned() {
            let (_, detail) = sql_risk_copy(risk);
            let extra = if risky.len() > 1 {
                format!(
                    " {} of {} selected files have risky statements.",
                    risky.len(),
                    indices.len()
                )
            } else {
                String::new()
            };
            let description = format!(
                "{detail} Risky file: {file_name}.{extra} The run stops at the first error."
            );
            let title = format!("Run {} with risky SQL?", action.target());
            let return_focus = Some(self.workspace.sql_runner_focus.clone());
            self.confirm_deferred_returning(
                title,
                description,
                return_focus,
                move |this, cx| this.start_sql_run(action, cx),
                cx,
            );
            return;
        }
        self.start_sql_run(action, cx);
    }

    pub(crate) fn start_sql_run(&mut self, action: SqlRunAction, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.sql_runner.as_ref() else {
            return;
        };
        if dialog.running {
            return;
        }
        let engine = dialog.engine;
        let session_id = dialog.session_id;
        let tab_id = dialog.tab_id;
        let indices = runnable_indices(&dialog.files, action);
        if indices.is_empty() {
            return;
        }
        let live = self
            .tab_index(tab_id)
            .and_then(|index| self.workspace.tabs.get(index))
            .and_then(|tab| tab.connection.as_ref())
            .is_some_and(|connection| connection.session_id == session_id);
        if !live {
            if let Some(dialog) = self.workspace.sql_runner.as_mut() {
                dialog.error =
                    "The connection changed. Close this dialog and reopen SQL files.".into();
            }
            cx.notify();
            return;
        }
        let read_only = self
            .tab_index(tab_id)
            .and_then(|index| self.workspace.tabs.get(index))
            .and_then(|tab| tab.connection.as_ref())
            .is_some_and(|connection| connection.profile.read_only);
        if read_only {
            if let Some(dialog) = self.workspace.sql_runner.as_mut() {
                dialog.error = "This connection is read-only. SQL scripts cannot run.".into();
            }
            cx.notify();
            return;
        }
        if self.session_transaction_open(session_id) {
            if let Some(dialog) = self.workspace.sql_runner.as_mut() {
                dialog.error =
                    "Commit or roll back the open transaction before running SQL files.".into();
            }
            cx.notify();
            return;
        }

        let run_files = indices
            .iter()
            .filter_map(|index| {
                let file = dialog.files.get(*index)?;
                Some(koyo_core::database::ScriptFile {
                    name: file.relative_path.clone(),
                    sql: file.sql.clone(),
                })
            })
            .collect::<Vec<_>>();
        let use_transaction =
            dialog.transaction_enabled && transaction_available(engine, &dialog.files);
        let operation_id = Uuid::new_v4();
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        for file in &mut dialog.files {
            file.reset_run_state();
        }
        for index in &indices {
            if let Some(file) = dialog.files.get_mut(*index) {
                file.status = SqlRunStatus::Queued;
            }
        }
        dialog.running = true;
        dialog.cancelling = false;
        dialog.operation_id = Some(operation_id);
        dialog.run_action = Some(action);
        dialog.run_map = indices;
        dialog.run_generation = dialog.run_generation.wrapping_add(1);
        let generation = dialog.run_generation;
        dialog.summary = None;
        dialog.error.clear();
        dialog.notice.clear();

        let started = Instant::now();
        let (event_tx, mut event_rx) = tokio::sync::mpsc::unbounded_channel::<ScriptEvent>();
        let (result_tx, mut result_rx) = tokio::sync::oneshot::channel();
        let query_timeout = Duration::from_secs(self.settings.query_timeout_secs);
        let cancel_manager = Arc::clone(&self.manager);
        let manager_run = Arc::clone(&self.manager);
        self.runtime.spawn(async move {
            let progress: ScriptProgress = Arc::new(move |event| {
                let _ = event_tx.send(event);
            });
            let result = super::connections::run_with_cancel(
                query_timeout,
                "SQL run timed out. Cancel was requested.",
                cancel_manager.as_ref(),
                session_id,
                operation_id,
                engine,
                async move {
                    database::run_script(
                        manager_run.as_ref(),
                        session_id,
                        operation_id,
                        engine,
                        run_files,
                        use_transaction,
                        Some(progress),
                    )
                    .await
                },
            )
            .await;
            let _ = result_tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let mut final_result: Option<Result<database::ScriptRunReport, String>> = None;
            loop {
                tokio::select! {
                    event = event_rx.recv() => match event {
                        Some(event) => {
                            let _ = this.update(cx, |app, cx| {
                                app.handle_sql_runner_event(generation, event, cx);
                            });
                        }
                        None => {
                            if final_result.is_none() {
                                final_result = Some(result_rx.await.unwrap_or_else(|_| {
                                    Err("The SQL run task stopped unexpectedly.".into())
                                }));
                            }
                            if let Some(result) = final_result.take() {
                                let _ = this.update(cx, |app, cx| {
                                    app.finish_sql_run(
                                        generation,
                                        action,
                                        tab_id,
                                        session_id,
                                        started,
                                        result,
                                        cx,
                                    );
                                });
                            }
                            break;
                        }
                    },
                    result = &mut result_rx, if final_result.is_none() => {
                        final_result = Some(result.unwrap_or_else(|_| {
                            Err("The SQL run task stopped unexpectedly.".into())
                        }));
                    }
                }
            }
        })
        .detach();
        cx.notify();
    }

    fn handle_sql_runner_event(
        &mut self,
        generation: u64,
        event: ScriptEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        if !dialog.running || dialog.run_generation != generation {
            return;
        }
        let file_index = match &event {
            ScriptEvent::FileStarted { file_index, .. }
            | ScriptEvent::StatementFinished { file_index, .. }
            | ScriptEvent::FileFinished { file_index }
            | ScriptEvent::FileFailed { file_index, .. } => *file_index,
        };
        let Some(&dialog_index) = dialog.run_map.get(file_index) else {
            return;
        };
        let Some(file) = dialog.files.get_mut(dialog_index) else {
            return;
        };
        match event {
            ScriptEvent::FileStarted { statements, .. } => {
                file.status = SqlRunStatus::Running;
                file.progress_statements = 0;
                file.statements = statements;
                file.error = None;
                file.error_line = None;
            }
            ScriptEvent::StatementFinished { .. } => {
                file.progress_statements = file.progress_statements.saturating_add(1);
            }
            ScriptEvent::FileFinished { .. } => {
                file.status = SqlRunStatus::Done;
                file.progress_statements = file.statements;
            }
            ScriptEvent::FileFailed { line, error, .. } => {
                file.status = SqlRunStatus::Failed;
                file.error = Some(error);
                file.error_line = Some(line);
            }
        }
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_sql_run(
        &mut self,
        generation: u64,
        action: SqlRunAction,
        tab_id: u64,
        session_id: Uuid,
        started: Instant,
        result: Result<database::ScriptRunReport, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.workspace.sql_runner.as_ref() else {
            return;
        };
        if !dialog.running || dialog.run_generation != generation {
            return;
        }
        let cancelled = dialog.cancelling;
        let duration_ms = started.elapsed().as_millis();
        let mut transaction_update = None;
        let mut lost_message = None;
        let mut refresh_catalog = false;
        let mut status_message = String::new();
        let mut toast = None;
        {
            let Some(dialog) = self.workspace.sql_runner.as_mut() else {
                return;
            };
            dialog.running = false;
            dialog.cancelling = false;
            dialog.operation_id = None;
            dialog.run_action = None;
            match result {
                Ok(report) => {
                    let run_map = dialog.run_map.clone();
                    for (run_position, dialog_index) in run_map.iter().enumerate() {
                        let Some(file) = dialog.files.get_mut(*dialog_index) else {
                            continue;
                        };
                        let Some(file_report) = report.files.get(run_position) else {
                            continue;
                        };
                        file.status = match file_report.status {
                            database::ScriptFileStatus::Done => SqlRunStatus::Done,
                            database::ScriptFileStatus::Failed => SqlRunStatus::Failed,
                            database::ScriptFileStatus::Skipped => SqlRunStatus::Skipped,
                        };
                        file.progress_statements = file_report.statements_run;
                        file.error = file_report.error.clone();
                        file.error_line = file_report.error_line;
                    }
                    let failure = report.failure.as_ref();
                    let failure_message = failure.map(|failure| failure.message.clone());
                    let lost = failure_message
                        .as_deref()
                        .is_some_and(database::is_connection_lost);
                    if lost {
                        lost_message = Some(
                            "Connection lost while running SQL files. Reconnect to continue."
                                .to_string(),
                        );
                    } else {
                        transaction_update = Some(report.transaction_open);
                    }
                    refresh_catalog = report.statements_run > 0
                        && run_map.iter().any(|index| {
                            dialog
                                .files
                                .get(*index)
                                .is_some_and(|file| file.may_change_schema)
                        });
                    dialog.summary = Some(SqlRunSummary {
                        action,
                        duration_ms,
                        statements: report.statements_run,
                        affected_rows: report.affected_rows,
                        transaction_used: report.transaction_used,
                        rolled_back: report.rolled_back,
                        partial: report.partial,
                        transaction_open: report.transaction_open,
                        failure_file: failure.map(|failure| failure.file_name.clone()),
                        failure_statement: failure.and_then(|failure| failure.statement_index),
                        failure_line: failure.and_then(|failure| failure.line),
                        failure_message,
                        cancelled,
                    });
                    dialog.error.clear();
                    if failure.is_some() {
                        status_message = format!("{} failed.", action.noun());
                        if !lost {
                            toast = Some(
                                Notification::error(
                                    "Review the result dialog for the failing file and statement.",
                                )
                                .title(format!("{} failed", action.noun()))
                                .autohide(false),
                            );
                        }
                    } else if cancelled {
                        status_message = format!("{} cancelled.", action.noun());
                        toast = Some(
                            Notification::warning("The run stopped before finishing.")
                                .title(format!("{} cancelled", action.noun())),
                        );
                    } else {
                        status_message = format!(
                            "{} complete: {} {} in {duration_ms} ms.",
                            action.noun(),
                            report.statements_run,
                            if report.statements_run == 1 {
                                "statement"
                            } else {
                                "statements"
                            }
                        );
                        toast = Some(
                            Notification::success(format!(
                                "{} {} in {duration_ms} ms.",
                                report.statements_run,
                                if report.statements_run == 1 {
                                    "statement"
                                } else {
                                    "statements"
                                }
                            ))
                            .title(format!("{} complete", action.noun())),
                        );
                    }
                }
                Err(error) => {
                    for file in &mut dialog.files {
                        if file.status == SqlRunStatus::Queued
                            || file.status == SqlRunStatus::Running
                        {
                            file.reset_run_state();
                        }
                    }
                    dialog.summary = None;
                    dialog.run_map.clear();
                    if database::is_connection_lost(&error) {
                        lost_message = Some(format!("Connection lost: {error}"));
                    } else {
                        dialog.error = error.clone();
                        status_message = format!("{} could not run.", action.noun());
                        toast = Some(
                            Notification::error("See the dialog for details.")
                                .title(format!("{} failed", action.noun()))
                                .autohide(false),
                        );
                    }
                }
            }
        }

        if let Some(open) = transaction_update {
            self.set_session_transaction(session_id, open, cx);
        }
        if let Some(message) = lost_message {
            self.mark_connection_lost(session_id, &message, cx);
        } else if !status_message.is_empty() {
            self.workspace.status = status_message;
        }
        if let Some(toast) = toast {
            self.push_toast(
                ToastCategory::Data,
                format!("sql-runner-{generation}"),
                toast,
                cx,
            );
        }
        if refresh_catalog && self.tab_index(tab_id).is_some() {
            self.load_tables(tab_id, cx);
        }
        cx.notify();
    }

    pub(crate) fn cancel_sql_run(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.sql_runner.as_mut() else {
            return;
        };
        if !dialog.running || dialog.cancelling {
            return;
        }
        if matches!(
            dialog.engine,
            Engine::Oracle | Engine::D1 | Engine::ClickHouse
        ) {
            dialog.error = match dialog.engine {
                Engine::Oracle => "Oracle beta cannot cancel a running statement.".into(),
                Engine::D1 => "D1 cannot cancel a running statement.".into(),
                _ => "ClickHouse cannot cancel a running statement.".into(),
            };
            cx.notify();
            return;
        }
        let Some(operation_id) = dialog.operation_id else {
            return;
        };
        let session_id = dialog.session_id;
        let generation = dialog.run_generation;
        dialog.cancelling = true;
        dialog.error.clear();
        let manager = Arc::clone(&self.manager);
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = database::cancel_query(&manager, session_id, operation_id).await;
            let _ = result_tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            let result = result_rx
                .await
                .unwrap_or_else(|_| Err("Cancellation task stopped unexpectedly.".into()));
            if let Err(error) = result {
                let _ = this.update(cx, |app, cx| {
                    if let Some(dialog) = app.workspace.sql_runner.as_mut()
                        && dialog.run_generation == generation
                    {
                        dialog.cancelling = false;
                        dialog.error = format!("Cancel failed: {error}");
                        cx.notify();
                    }
                });
            }
        })
        .detach();
        cx.notify();
    }
}
