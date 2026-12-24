use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::Window;
use gpui_kit::component::input::InputState;
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;
use koyo_core::SessionManager;
use koyo_core::dump::{
    DumpBackend, DumpFormat, DumpOptions, DumpScope, MYSQLDUMP_ENV, PG_DUMP_ENV, dump_backend,
    supports_custom_format, supports_database_dump,
};
use koyo_core::models::{ConnectionProfile, Engine};
use uuid::Uuid;

use super::notifications::ToastCategory;
use crate::app::*;

const MAX_DUMP_ERROR_CHARS: usize = 2_000;

impl KoyoApp {
    pub(crate) fn open_dump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.dump.is_some() {
            return;
        }
        let Some(index) = self.sidebar_index() else {
            return;
        };
        let (tab_id, profile, session_id) = {
            let tab = &self.workspace.tabs[index];
            let Some(connection) = tab.connection.as_ref() else {
                self.workspace.status = "Connect a database before dumping.".into();
                cx.notify();
                return;
            };
            if !supports_database_dump(connection.profile.engine) {
                self.workspace.status = format!(
                    "{} connections do not support database dumps yet.",
                    engine_label(connection.profile.engine)
                );
                cx.notify();
                return;
            }
            (tab.id, connection.profile.clone(), connection.session_id)
        };
        let format = DumpFormat::Sql;
        let file_name = dump_file_name(&profile.database, format);
        let path =
            cx.new(|cx| InputState::new(window, cx).placeholder("Choose where to save the dump"));
        set_input(&path, &default_export_path(&file_name), window, cx);
        self.workspace.dump = Some(DumpDialog {
            tab_id,
            session_id,
            profile_name: profile.name.clone(),
            profile,
            format,
            scope: DumpScope::All,
            clean: false,
            path,
            error: String::new(),
        });
        cx.notify();
    }

    pub(crate) fn close_dump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.dump.take().is_some() {
            self.root_focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn set_dump_scope(&mut self, scope: DumpScope, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.dump.as_mut() {
            dialog.scope = scope;
            if scope == DumpScope::DataOnly {
                dialog.clean = false;
            }
            dialog.error.clear();
        }
        cx.notify();
    }

    pub(crate) fn set_dump_format(
        &mut self,
        format: DumpFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.workspace.dump.as_mut() else {
            return;
        };
        if dialog.format == format || !supports_custom_format(dialog.profile.engine) {
            return;
        }
        let old_default =
            default_export_path(&dump_file_name(&dialog.profile.database, dialog.format));
        let current = dialog.path.read(cx).value().trim().to_string();
        dialog.format = format;
        if format == DumpFormat::Custom {
            dialog.clean = false;
        }
        let new_default = default_export_path(&dump_file_name(&dialog.profile.database, format));
        if current.is_empty() || current == old_default {
            set_input(&dialog.path, &new_default, window, cx);
        }
        dialog.error.clear();
        cx.notify();
    }

    pub(crate) fn set_dump_clean(&mut self, clean: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.dump.as_mut() {
            dialog.clean =
                clean && dialog.format == DumpFormat::Sql && dialog.scope != DumpScope::DataOnly;
            dialog.error.clear();
        }
        cx.notify();
    }

    pub(crate) fn browse_dump_path(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dump.as_ref() else {
            return;
        };
        let path_input = dialog.path.clone();
        let file_name = dump_file_name(&dialog.profile.database, dialog.format);
        let (filter_label, extension) = match dialog.format {
            DumpFormat::Sql => ("SQL dump", "sql"),
            DumpFormat::Custom => ("pg_dump archive", "dump"),
        };
        let window_handle = self.window_handle;
        cx.spawn(async move |this, cx| {
            let Some(handle) = rfd::AsyncFileDialog::new()
                .add_filter(filter_label, &[extension])
                .set_file_name(&file_name)
                .save_file()
                .await
            else {
                return;
            };
            let display = handle.path().display().to_string();
            let _ = this.update(cx, |this, cx| {
                if this.workspace.dump.is_none() {
                    return;
                }
                let _ = cx.update_window(window_handle, move |_, window, cx| {
                    set_input(&path_input, &display, window, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn start_dump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dump.as_ref() else {
            return;
        };
        let profile = dialog.profile.clone();
        let format = dialog.format;
        let scope = dialog.scope;
        let clean = dialog.clean;
        let tab_id = dialog.tab_id;
        let session_id = dialog.session_id;
        let path_text = dialog.path.read(cx).value().trim().to_string();
        if profile.database.trim().is_empty() {
            self.set_dump_error("This connection profile has no database to dump.", cx);
            return;
        }
        if path_text.is_empty() {
            self.set_dump_error("Choose where to save the dump.", cx);
            return;
        }
        let path = PathBuf::from(path_text);
        if path.is_dir() {
            self.set_dump_error("Choose a file path, not a folder.", cx);
            return;
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && !parent.is_dir()
        {
            self.set_dump_error("The selected folder does not exist.", cx);
            return;
        }
        let path = if path.extension().is_none() {
            path.with_extension(format.extension())
        } else {
            path
        };
        let password = if profile.engine.needs_password() {
            match self.store.load_password(profile.id) {
                Ok(password) => password,
                Err(error) => {
                    self.set_dump_error(error, cx);
                    return;
                }
            }
        } else {
            String::new()
        };

        let database = profile.database.clone();
        self.workspace.dump = None;
        self.root_focus.focus(window, cx);
        self.workspace.status = format!("Dumping {database}...");
        self.push_toast(
            ToastCategory::Exports,
            dump_toast_key(tab_id),
            Notification::info(format!("Dumping {database} to {}.", path.display()))
                .title("Database dump"),
            cx,
        );
        cx.notify();

        let options = DumpOptions {
            format,
            scope,
            clean,
        };
        let path_for_task = path.clone();
        let database_for_task = database.clone();
        let manager = Arc::clone(&self.manager);
        self.spawn_task(
            cx,
            tab_id,
            async move {
                run_dump(
                    manager,
                    session_id,
                    profile,
                    password,
                    path_for_task,
                    options,
                )
                .await
            },
            move |this, cx, result| {
                let key = dump_toast_key(tab_id);
                match result {
                    Ok(()) => {
                        let message = format!("Dumped {database_for_task} to {}.", path.display());
                        if let Some(index) = this.tab_index(tab_id) {
                            this.workspace.tabs[index].notice = message.clone();
                        }
                        this.workspace.status = message;
                        let file_name = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("dump");
                        this.push_toast(
                            ToastCategory::Exports,
                            key,
                            Notification::success(format!("Saved {file_name}."))
                                .title("Dump ready"),
                            cx,
                        );
                    }
                    Err(error) => {
                        log::error!("database dump failed: {error}");
                        let message = format!("Database dump failed: {error}");
                        if let Some(index) = this.tab_index(tab_id) {
                            this.workspace.tabs[index].notice = message.clone();
                        }
                        this.workspace.status = message;
                        this.push_toast(
                            ToastCategory::Exports,
                            key,
                            Notification::error("Dump failed. See the status bar for details.")
                                .title("Dump failed")
                                .autohide(false),
                            cx,
                        );
                    }
                }
                cx.notify();
            },
        );
    }

    fn set_dump_error(&mut self, error: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.dump.as_mut() {
            dialog.error = error.into();
        }
        cx.notify();
    }
}

fn dump_toast_key(tab_id: u64) -> String {
    format!("db-dump-{tab_id}")
}

async fn run_dump(
    manager: Arc<SessionManager>,
    session_id: Uuid,
    profile: ConnectionProfile,
    password: String,
    destination: PathBuf,
    options: DumpOptions,
) -> Result<(), String> {
    let (file, temporary) = create_private_temp(&destination)?;
    drop(file);
    let result = match dump_backend(profile.engine) {
        Some(DumpBackend::SqliteNative) => {
            koyo_core::database::dump_sqlite(&manager, session_id, &temporary, options).await
        }
        Some(_) => {
            let engine = profile.engine;
            let temporary_for_task = temporary.clone();
            tokio::task::spawn_blocking(move || {
                let mut command = koyo_core::dump::dump_command(
                    &profile,
                    &password,
                    &temporary_for_task,
                    options,
                )?;
                run_dump_command(&mut command, engine)
            })
            .await
            .map_err(|error| format!("Dump worker failed: {error}"))?
        }
        None => Err("Database dump is not supported for this engine.".into()),
    };
    match result {
        Ok(()) => finish_private_export_path(&temporary, &destination).inspect_err(|_| {
            discard_private_export(&temporary);
        }),
        Err(error) => {
            discard_private_export(&temporary);
            Err(error)
        }
    }
}

fn run_dump_command(command: &mut std::process::Command, engine: Engine) -> Result<(), String> {
    match command.output() {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => Err(dump_failure_message(&output)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(missing_dump_tool(engine))
        }
        Err(error) => Err(format!("Could not run the dump tool: {error}")),
    }
}

fn missing_dump_tool(engine: Engine) -> String {
    match engine {
        Engine::Postgres => format!(
            "pg_dump was not found. Install the PostgreSQL client tools or set {PG_DUMP_ENV} to its full path."
        ),
        Engine::Mysql => format!(
            "mysqldump was not found. Install the MySQL client tools or set {MYSQLDUMP_ENV} to its full path."
        ),
        Engine::Mariadb => format!(
            "mariadb-dump or mysqldump was not found. Install the MariaDB client tools or set {MYSQLDUMP_ENV} to its full path."
        ),
        _ => "The dump tool was not found on PATH.".into(),
    }
}

fn dump_failure_message(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if stderr.is_empty() {
        return match output.status.code() {
            Some(code) => format!("The dump tool exited with code {code}."),
            None => "The dump tool was terminated.".into(),
        };
    }
    let truncated = stderr.chars().count() > MAX_DUMP_ERROR_CHARS;
    let mut message = stderr
        .chars()
        .take(MAX_DUMP_ERROR_CHARS)
        .collect::<String>();
    if truncated {
        message.push('…');
    }
    message
}
