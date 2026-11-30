use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::ProfileInput;
use koyo_core::models::{Engine, SslMode};
use uuid::Uuid;

use crate::app::*;

impl ConnectionDialog {
    pub(crate) fn new(
        target_tab: Option<u64>,
        engine: Engine,
        window: &mut Window,
        cx: &mut Context<KoyoApp>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Local development"));
        let host = cx.new(|cx| InputState::new(window, cx).placeholder("localhost"));
        let port = cx.new(|cx| InputState::new(window, cx).placeholder("5432"));
        let database = cx.new(|cx| InputState::new(window, cx).placeholder("postgres"));
        let username = cx.new(|cx| InputState::new(window, cx).placeholder("postgres"));
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("Password")
        });
        let sqlite_path =
            cx.new(|cx| InputState::new(window, cx).placeholder("/path/to/database.db"));
        let mut dialog = Self {
            engine,
            editing: None,
            target_tab,
            name,
            host,
            port,
            database,
            username,
            password,
            sqlite_path,
            ssl_disable: engine.is_sqlite(),
            busy: false,
            attempt_tab: None,
            attempt_abort: None,
            error: String::new(),
        };
        apply_defaults(&mut dialog, engine, window, cx);
        dialog
    }
}

impl KoyoApp {
    pub(crate) fn open_connection_dialog(
        &mut self,
        target_tab: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let engine = target_tab
            .and_then(|id| self.tab_index(id))
            .and_then(|index| self.workspace.tabs[index].profile.as_ref())
            .map(|profile| profile.engine)
            .unwrap_or(Engine::Postgres);
        let dialog = ConnectionDialog::new(target_tab, engine, window, cx);
        let focus = dialog.name.read(cx).focus_handle(cx);
        self.workspace.dialog = Some(dialog);
        self.workspace.profile_filter.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_connection_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dialog.take() else {
            return;
        };
        if dialog.busy {
            // Closing the dialog is the user's cancel control. Abort the task
            // immediately; the wrapper ignores its cancellation result and the
            // attempt check protects against a result that was already queued.
            if let Some(abort) = dialog.attempt_abort {
                abort.abort();
            }
            if let Some(tab_id) = dialog.attempt_tab.or(dialog.target_tab)
                && let Some(index) = self.tab_index(tab_id)
            {
                self.workspace.tabs[index].connecting = false;
                self.workspace.tabs[index].connection_attempt = None;
                self.workspace.tabs[index].notice = "Connection cancelled.".into();
                if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
                    query.pending_run = false;
                    query.definition_kind = None;
                }
            }
            self.workspace.status = "Connection cancelled.".into();
        }
        self.root_focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn choose_engine(
        &mut self,
        engine: Engine,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        if dialog.engine == engine {
            return;
        }
        dialog.engine = engine;
        dialog.error.clear();
        // Keep the edit target when the engine changes; saving updates the
        // profile and requires a new password for the new target.
        apply_defaults(dialog, engine, window, cx);
        cx.notify();
    }

    pub(crate) fn edit_profile_in_dialog(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
        else {
            return;
        };
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        dialog.engine = profile.engine;
        dialog.editing = Some(profile.id);
        dialog.error.clear();
        set_input(&dialog.name, &profile.name, window, cx);
        set_input(&dialog.host, &profile.host, window, cx);
        set_input(&dialog.port, &profile.port.to_string(), window, cx);
        set_input(&dialog.database, &profile.database, window, cx);
        set_input(&dialog.username, &profile.username, window, cx);
        set_input(&dialog.sqlite_path, &profile.sqlite_path, window, cx);
        set_input(&dialog.password, "", window, cx);
        dialog.ssl_disable = profile.ssl_mode == SslMode::Disable;
        cx.notify();
    }

    pub(crate) fn browse_sqlite(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.workspace.dialog.is_none() {
            return;
        }
        let Some(path) = rfd::FileDialog::new()
            .add_filter("SQLite database", &["db", "sqlite", "sqlite3"])
            .pick_file()
        else {
            return;
        };
        let path = path.display().to_string();
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        dialog.sqlite_path.update(cx, |input, cx| {
            input.set_value(path, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn set_ssl_disable(&mut self, disabled: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.dialog.as_mut() {
            dialog.ssl_disable = disabled;
        }
        cx.notify();
    }

    pub(crate) fn save_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dialog.as_ref() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let name = dialog.name.read(cx).value().to_string();
        let host = dialog.host.read(cx).value().to_string();
        let port_text = dialog.port.read(cx).value().to_string();
        let database = dialog.database.read(cx).value().to_string();
        let username = dialog.username.read(cx).value().to_string();
        let password = dialog.password.read(cx).value().to_string();
        let sqlite_path = dialog.sqlite_path.read(cx).value().to_string();
        let engine = dialog.engine;
        let editing = dialog.editing;
        let ssl_disable = dialog.ssl_disable;

        let port = if engine.is_sqlite() {
            0
        } else {
            match port_text.trim().parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => {
                    if let Some(dialog) = self.workspace.dialog.as_mut() {
                        dialog.error = "Port must be between 1 and 65535.".into();
                    }
                    cx.notify();
                    return;
                }
            }
        };

        let input = ProfileInput {
            id: editing,
            name,
            engine,
            host,
            port,
            database,
            username,
            ssl_mode: if ssl_disable {
                SslMode::Disable
            } else {
                SslMode::VerifyFull
            },
            sqlite_path,
        };
        let target_changed = editing
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .is_some_and(|previous| {
                previous.engine != input.engine
                    || (!input.engine.is_sqlite()
                        && (previous.host != input.host
                            || previous.port != input.port
                            || previous.database != input.database
                            || previous.username != input.username
                            || previous.ssl_mode != input.ssl_mode))
                    || (input.engine.is_sqlite() && previous.sqlite_path != input.sqlite_path)
            });
        if engine.needs_password() && password.is_empty() && target_changed {
            if let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.error = "Re-enter the password when changing the connection target.".into();
            }
            cx.notify();
            return;
        }
        let password = if engine.needs_password() && !password.is_empty() {
            Some(password)
        } else {
            None
        };
        let store = self.store.clone();
        match store.save_profile(input, password) {
            Ok(saved) => {
                match store.load_profiles() {
                    Ok(profiles) => self.profiles = profiles,
                    Err(error) => {
                        log::error!("could not reload connection profiles: {error}");
                        self.workspace.status = error;
                        self.profiles.retain(|profile| profile.id != saved.id);
                        self.profiles.push(saved.clone());
                    }
                }
                if target_changed {
                    self.disconnect_profile_for_target_change(saved.id, cx);
                }
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.editing = Some(saved.id);
                    dialog.error.clear();
                }
                self.connect_from_dialog(saved.id, window, cx);
            }
            Err(error) => {
                log::error!("could not save connection profile: {error}");
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.error = error;
                }
                cx.notify();
            }
        }
    }

    pub(crate) fn connect_from_dialog(
        &mut self,
        profile_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let target = dialog.target_tab;
        dialog.busy = true;
        dialog.error.clear();
        self.connect_profile(profile_id, target, true, window, cx);
    }

    pub(crate) fn delete_profile(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm(
            window,
            cx,
            "Remove connection?",
            "Tabs using it will close; running queries are cancelled, SQL editor contents are discarded, and staged edits are discarded.",
            move |this, cx| {
                let store = this.store.clone();
                match store.delete_profile(id) {
                    Ok(()) => {
                        match store.load_profiles() {
                            Ok(profiles) => this.profiles = profiles,
                            Err(error) => {
                                log::error!("could not reload connection profiles: {error}");
                                this.workspace.status = error;
                                this.profiles.retain(|profile| profile.id != id);
                            }
                        }
                        this.close_tabs_for_profile(id, cx);
                        if let Some(dialog) = this.workspace.dialog.as_mut() {
                            if dialog.editing == Some(id) {
                                dialog.editing = None;
                                dialog.error.clear();
                            }
                        }
                    }
                    Err(error) => {
                        log::error!("could not delete connection profile {id}: {error}");
                        if let Some(dialog) = this.workspace.dialog.as_mut() {
                            dialog.error = error;
                        }
                    }
                }
                cx.notify();
            },
        );
    }
}
