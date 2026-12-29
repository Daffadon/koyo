use std::collections::BTreeSet;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::ProfileInput;
use koyo_core::models::{ConnectionInfo, ConnectionProfile, Engine, SslMode};
use uuid::Uuid;

use crate::app::actions::connections::connect_with_timeout;
use crate::app::*;

impl ConnectionDialog {
    pub(crate) fn new(
        target_tab: Option<u64>,
        engine: Engine,
        window: &mut Window,
        cx: &mut Context<KoyoApp>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Local development"));
        let group = cx.new(|cx| InputState::new(window, cx).placeholder("e.g. Project A"));
        let url = cx.new(|cx| {
            InputState::new(window, cx).placeholder("postgres://user:password@host:5432/database")
        });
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
            group,
            collapsed_groups: BTreeSet::new(),
            url,
            host,
            port,
            database,
            username,
            password,
            sqlite_path,
            ssl_disable: engine.is_sqlite() || engine.is_clickhouse(),
            color: String::new(),
            read_only: false,
            busy: false,
            attempt_tab: None,
            attempt_abort: None,
            test_result: None,
            test_abort: None,
            test_attempt: None,
            _field_subscriptions: Vec::new(),
            error: String::new(),
            error_field: None,
        };
        let url_subscription = subscribe_url_autofill(&dialog.url, cx);
        dialog._field_subscriptions = vec![
            clear_test_on_change(&dialog.name, cx),
            clear_test_on_change(&dialog.group, cx),
            url_subscription,
            clear_test_on_change(&dialog.host, cx),
            clear_test_on_change(&dialog.port, cx),
            clear_test_on_change(&dialog.database, cx),
            clear_test_on_change(&dialog.username, cx),
            clear_test_on_change(&dialog.password, cx),
            clear_test_on_change(&dialog.sqlite_path, cx),
        ];
        apply_defaults(&mut dialog, engine, window, cx);
        dialog
    }
}

fn clear_test_on_change(
    input: &Entity<InputState>,
    cx: &mut Context<KoyoApp>,
) -> gpui_kit::Subscription {
    cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
        InputEvent::Change => {
            if let Some(dialog) = this.workspace.dialog.as_mut() {
                let had_state = dialog.test_result.take().is_some() || !dialog.error.is_empty();
                dialog.error.clear();
                dialog.error_field = None;
                if had_state {
                    cx.notify();
                }
            }
        }
        InputEvent::PressEnter { .. } => this.save_dialog_deferred(cx),
        _ => {}
    })
}

fn subscribe_url_autofill(
    input: &Entity<InputState>,
    cx: &mut Context<KoyoApp>,
) -> gpui_kit::Subscription {
    cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
        InputEvent::Change => {
            if let Some(dialog) = this.workspace.dialog.as_mut() {
                dialog.test_result = None;
                dialog.error.clear();
                dialog.error_field = None;
            }
            let window_handle = this.window_handle;
            let weak = cx.entity().downgrade();
            cx.defer(move |cx| {
                let weak = weak.clone();
                let _ = cx.update_window(window_handle, |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        let Some(dialog) = this.workspace.dialog.as_mut() else {
                            return;
                        };
                        let text = dialog.url.read(cx).value().trim().to_string();
                        if text.is_empty() {
                            return;
                        }
                        let Ok(parsed) = parse_connection_url(&text) else {
                            return;
                        };
                        dialog.engine = parsed.engine;
                        set_input(&dialog.host, &parsed.host, window, cx);
                        set_input(&dialog.port, &parsed.port.to_string(), window, cx);
                        set_input(&dialog.database, &parsed.database, window, cx);
                        set_input(&dialog.username, &parsed.username, window, cx);
                        set_input(&dialog.password, &parsed.password, window, cx);
                        dialog.ssl_disable = parsed.ssl_disable;
                        cx.notify();
                    });
                });
            });
        }
        InputEvent::PressEnter { .. } => this.save_dialog_deferred(cx),
        _ => {}
    })
}

/// Read the form into the same profile/password pair used for saving and
/// testing, so a pasted URL resolves identically in both paths.
fn dialog_connection(
    dialog: &ConnectionDialog,
    cx: &App,
) -> Result<(ProfileInput, String), (ConnectionField, String)> {
    let mut engine = dialog.engine;
    let mut host = dialog.host.read(cx).value().to_string();
    let port_text = dialog.port.read(cx).value().to_string();
    let mut database = dialog.database.read(cx).value().to_string();
    let mut username = dialog.username.read(cx).value().to_string();
    let mut password = dialog.password.read(cx).value().to_string();
    let sqlite_path = dialog.sqlite_path.read(cx).value().to_string();
    let mut ssl_disable = dialog.ssl_disable;
    let url_text = dialog.url.read(cx).value().trim().to_string();

    let port = if !url_text.is_empty() {
        let parsed =
            parse_connection_url(&url_text).map_err(|error| (ConnectionField::Url, error))?;
        engine = parsed.engine;
        host = parsed.host;
        database = parsed.database;
        username = parsed.username;
        password = parsed.password;
        ssl_disable = parsed.ssl_disable;
        parsed.port
    } else if !engine.uses_port() {
        0
    } else {
        match port_text.trim().parse::<u16>() {
            Ok(port) if port > 0 => port,
            _ => {
                return Err((
                    ConnectionField::Port,
                    "Port must be between 1 and 65535.".into(),
                ));
            }
        }
    };

    let input = ProfileInput {
        id: dialog.editing,
        name: dialog.name.read(cx).value().to_string(),
        group: dialog.group.read(cx).value().to_string(),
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
        color: dialog.color.clone(),
        read_only: dialog.read_only,
    };
    let name = input.name.trim();
    if name.is_empty() {
        return Err((ConnectionField::Name, "Connection name is required.".into()));
    }
    if input.engine.is_sqlite() {
        if input.sqlite_path.trim().is_empty() {
            return Err((
                ConnectionField::SqlitePath,
                "SQLite database file is required.".into(),
            ));
        }
    } else if input.engine.is_d1() {
        if input.host.trim().is_empty() {
            return Err((ConnectionField::Host, "Account ID is required.".into()));
        }
        if input.database.trim().is_empty() {
            return Err((ConnectionField::Database, "Database ID is required.".into()));
        }
    } else {
        if input.host.trim().is_empty() {
            return Err((ConnectionField::Host, "Host is required.".into()));
        }
        if input.database.trim().is_empty() {
            return Err((
                ConnectionField::Database,
                if input.engine == Engine::Oracle {
                    "Service name is required.".into()
                } else {
                    "Database is required.".to_string()
                },
            ));
        }
        if input.username.trim().is_empty() {
            return Err((ConnectionField::Username, "Username is required.".into()));
        }
        if input.port == 0 {
            return Err((
                ConnectionField::Port,
                "Port must be between 1 and 65535.".into(),
            ));
        }
    }
    Ok((input, password))
}

impl ConnectionDialog {
    pub(crate) fn field_error(&self, field: ConnectionField) -> Option<&str> {
        (self.error_field == Some(field))
            .then_some(self.error.as_str())
            .filter(|error| !error.is_empty())
    }

    fn focus_field(&self, field: ConnectionField, window: &mut Window, cx: &mut Context<KoyoApp>) {
        let input = match field {
            ConnectionField::Name => &self.name,
            ConnectionField::Url => &self.url,
            ConnectionField::Host => &self.host,
            ConnectionField::Port => &self.port,
            ConnectionField::Database => &self.database,
            ConnectionField::Username => &self.username,
            ConnectionField::Password => &self.password,
            ConnectionField::SqlitePath => &self.sqlite_path,
        };
        input.read(cx).focus_handle(cx).focus(window, cx);
    }
}

fn duplicate_profile_name(base: &str, profiles: &[ConnectionProfile]) -> String {
    let base = base.trim_end();
    let taken = |candidate: &str| {
        profiles
            .iter()
            .any(|profile| profile.name.eq_ignore_ascii_case(candidate))
    };
    let first = format!("{base} copy");
    if !taken(&first) {
        return first;
    }
    let mut suffix = 2;
    loop {
        let candidate = format!("{base} copy {suffix}");
        if !taken(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

fn target_changed(previous: &ConnectionProfile, input: &ProfileInput) -> bool {
    previous.engine != input.engine
        || (!input.engine.is_sqlite()
            && (previous.host != input.host
                || previous.port != input.port
                || previous.database != input.database
                || previous.username != input.username
                || previous.ssl_mode != input.ssl_mode))
        || (input.engine.is_sqlite() && previous.sqlite_path != input.sqlite_path)
}

fn fill_dialog_from_profile(
    dialog: &mut ConnectionDialog,
    profile: &ConnectionProfile,
    name: &str,
    password: &str,
    window: &mut Window,
    cx: &mut Context<KoyoApp>,
) {
    dialog.engine = profile.engine;
    apply_defaults(dialog, profile.engine, window, cx);
    set_input(&dialog.name, name, window, cx);
    set_input(&dialog.group, &profile.group, window, cx);
    set_input(&dialog.host, &profile.host, window, cx);
    set_input(&dialog.port, &profile.port.to_string(), window, cx);
    set_input(&dialog.database, &profile.database, window, cx);
    set_input(&dialog.username, &profile.username, window, cx);
    set_input(&dialog.sqlite_path, &profile.sqlite_path, window, cx);
    set_input(&dialog.password, password, window, cx);
    dialog.ssl_disable = profile.ssl_mode == SslMode::Disable;
    dialog.color = profile.color.clone();
    dialog.read_only = profile.read_only;
    dialog.error.clear();
    dialog.error_field = None;
    dialog.test_result = None;
}

impl KoyoApp {
    pub(crate) fn open_connection_dialog(
        &mut self,
        target_tab: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.dialog.is_some() {
            self.close_connection_dialog(window, cx);
        }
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
        if let Some(abort) = dialog.test_abort {
            abort.abort();
        }
        if dialog.busy && (dialog.attempt_abort.is_some() || dialog.attempt_tab.is_some()) {
            // Closing the dialog is the user's cancel control. Abort the task
            // immediately; the wrapper ignores its cancellation result and the
            // attempt check protects against a result that was already queued.
            if let Some(abort) = dialog.attempt_abort {
                abort.abort();
            }
            if let Some(tab_id) = dialog.attempt_tab.or(dialog.target_tab) {
                if let Some(index) = self.tab_index(tab_id) {
                    self.workspace.tabs[index].fail_connection_attempt("Connection cancelled.");
                }
                // A dialog connect with no target owns a background tab; remove
                // it on cancel instead of leaving a dead hidden session behind.
                let attached_to_pane = self.workspace.primary_tabs.contains(&tab_id)
                    || self.workspace.secondary_tabs.contains(&tab_id);
                if dialog.target_tab.is_none()
                    && !attached_to_pane
                    && let Some(index) = self.tab_index(tab_id)
                    && self.workspace.tabs[index].connection.is_none()
                {
                    self.workspace.tabs.remove(index);
                    if self.workspace.sidebar_tab == Some(tab_id) {
                        self.workspace.sidebar_tab = self
                            .pane_active_id(self.workspace.focus)
                            .filter(|active| {
                                self.tab_index(*active).is_some_and(|index| {
                                    self.workspace.tabs[index].connection.is_some()
                                })
                            })
                            .or_else(|| {
                                self.workspace
                                    .tabs
                                    .iter()
                                    .find(|tab| tab.connection.is_some())
                                    .map(|tab| tab.id)
                            })
                            .or_else(|| self.workspace.tabs.first().map(|tab| tab.id));
                    }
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
        dialog.error_field = None;
        dialog.test_result = None;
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
        dialog.editing = Some(profile.id);
        fill_dialog_from_profile(dialog, &profile, &profile.name, "", window, cx);
        cx.notify();
    }

    pub(crate) fn duplicate_profile_in_dialog(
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
        if !matches!(self.workspace.dialog.as_ref(), Some(dialog) if !dialog.busy) {
            return;
        }
        let name = duplicate_profile_name(&profile.name, &self.profiles);
        let password = if profile.engine.needs_password() {
            self.store.load_password(id).unwrap_or_default()
        } else {
            String::new()
        };
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        dialog.editing = None;
        fill_dialog_from_profile(dialog, &profile, &name, &password, window, cx);
        let focus = dialog.name.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn new_profile_in_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let engine = dialog.engine;
        dialog.editing = None;
        dialog.error.clear();
        dialog.error_field = None;
        dialog.test_result = None;
        apply_defaults(dialog, engine, window, cx);
        set_input(&dialog.group, "", window, cx);
        dialog.color.clear();
        dialog.read_only = false;
        let focus = dialog.name.read(cx).focus_handle(cx);
        focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_group_collapsed(&mut self, group: String, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dialog.as_mut() else {
            return;
        };
        if !dialog.collapsed_groups.remove(&group) {
            dialog.collapsed_groups.insert(group);
        }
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
            dialog.test_result = None;
        }
        cx.notify();
    }

    pub(crate) fn set_dialog_color(&mut self, color: &str, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.dialog.as_mut() {
            dialog.color = color.to_string();
        }
        cx.notify();
    }

    pub(crate) fn set_dialog_read_only(&mut self, read_only: bool, cx: &mut Context<Self>) {
        if let Some(dialog) = self.workspace.dialog.as_mut() {
            dialog.read_only = read_only;
        }
        cx.notify();
    }

    /// Reuse the saved secret when the password field is blank, and refuse a
    /// target change that leaves the connection without any password.
    /// Returns the resolved password and whether the connection target moved.
    fn dialog_credentials(
        &self,
        input: &ProfileInput,
        mut password: String,
        reuse_unchanged: bool,
    ) -> Result<(String, bool), String> {
        let target_changed = input
            .id
            .and_then(|id| self.profiles.iter().find(|profile| profile.id == id))
            .is_some_and(|previous| target_changed(previous, input));
        if input.engine.needs_password()
            && password.is_empty()
            && !target_changed
            && reuse_unchanged
            && let Some(id) = input.id
        {
            password = self.store.load_password(id).unwrap_or_default();
        }
        if input.engine.needs_password() && password.is_empty() && target_changed {
            return Err("Re-enter the password when changing the connection target.".into());
        }
        Ok((password, target_changed))
    }

    fn save_dialog_deferred(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.save_dialog(window, cx));
            });
        });
    }

    pub(crate) fn save_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dialog.as_ref() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let (input, password) = match dialog_connection(dialog, cx) {
            Ok(values) => values,
            Err((field, error)) => {
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.error = error;
                    dialog.error_field = Some(field);
                    dialog.focus_field(field, window, cx);
                }
                cx.notify();
                return;
            }
        };
        let engine = input.engine;
        let (password, target_changed) = match self.dialog_credentials(&input, password, false) {
            Ok(values) => values,
            Err(error) => {
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.error = error;
                    dialog.error_field = Some(ConnectionField::Password);
                    dialog.focus_field(ConnectionField::Password, window, cx);
                }
                cx.notify();
                return;
            }
        };
        let password = if engine.needs_password() && !password.is_empty() {
            Some(password)
        } else {
            None
        };
        if target_changed
            && input
                .id
                .is_some_and(|id| self.profile_needs_disconnect_confirm(id))
        {
            let input_for_confirm = input.clone();
            let password_for_confirm = password.clone();
            let window_handle = self.window_handle;
            self.confirm(
                window,
                cx,
                "Change connection target?",
                "Changing the connection target closes this profile's sessions and discards staged table edits.",
                move |_this, cx| {
                    let input = input_for_confirm.clone();
                    let password = password_for_confirm.clone();
                    let weak = cx.entity().downgrade();
                    cx.defer(move |cx| {
                        let _ = cx.update_window(window_handle, |_, window, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.finish_save_dialog(
                                    input,
                                    password,
                                    target_changed,
                                    window,
                                    cx,
                                );
                            });
                        });
                    });
                },
            );
            return;
        }
        self.finish_save_dialog(input, password, target_changed, window, cx);
    }

    fn finish_save_dialog(
        &mut self,
        input: ProfileInput,
        password: Option<String>,
        target_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                self.sync_updated_profile(&saved);
                if target_changed {
                    self.disconnect_profile_for_target_change(saved.id, cx);
                }
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.engine = saved.engine;
                    dialog.editing = Some(saved.id);
                    dialog.error.clear();
                    dialog.error_field = None;
                }
                self.connect_from_dialog(saved.id, window, cx);
            }
            Err(error) => {
                log::error!("could not save connection profile: {error}");
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.error = error;
                    dialog.error_field = None;
                }
                cx.notify();
            }
        }
    }

    /// Keep live tabs, connections, and parked sessions on the saved profile
    /// snapshot after an edit, so the sidebar does not show a stale name or
    /// target.
    fn sync_updated_profile(&mut self, profile: &ConnectionProfile) {
        for tab in &mut self.workspace.tabs {
            if tab
                .profile
                .as_ref()
                .is_some_and(|current| current.id == profile.id)
            {
                tab.profile = Some(profile.clone());
            }
            if let Some(connection) = tab.connection.as_mut()
                && connection.profile.id == profile.id
            {
                connection.profile = profile.clone();
            }
            tab.refresh_title();
        }
        for parked in &mut self.workspace.parked_connections {
            if parked.profile.id == profile.id {
                parked.profile = profile.clone();
            }
            if parked.connection.profile.id == profile.id {
                parked.connection.profile = profile.clone();
            }
        }
    }

    /// Connect once, then close the session. Never saves the profile, never
    /// opens a tab.
    pub(crate) fn test_dialog_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.workspace.dialog.as_ref() else {
            return;
        };
        if dialog.busy {
            return;
        }
        let (input, password) = match dialog_connection(dialog, cx) {
            Ok(values) => values,
            Err((field, error)) => {
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.error = error;
                    dialog.error_field = Some(field);
                    dialog.test_result = None;
                    dialog.focus_field(field, window, cx);
                }
                cx.notify();
                return;
            }
        };
        let (password, _) = match self.dialog_credentials(&input, password, true) {
            Ok(values) => values,
            Err(error) => {
                if let Some(dialog) = self.workspace.dialog.as_mut() {
                    dialog.error = error;
                    dialog.error_field = Some(ConnectionField::Password);
                    dialog.test_result = None;
                    dialog.focus_field(ConnectionField::Password, window, cx);
                }
                cx.notify();
                return;
            }
        };
        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: input.name.trim().to_string(),
            group: input.group.trim().to_string(),
            engine: input.engine,
            host: input.host.trim().to_string(),
            port: input.port,
            database: input.database.trim().to_string(),
            username: input.username.trim().to_string(),
            ssl_mode: input.ssl_mode,
            sqlite_path: input.sqlite_path.trim().to_string(),
            color: input.color.clone(),
            read_only: input.read_only,
        };

        let attempt_id = Uuid::new_v4();
        if let Some(dialog) = self.workspace.dialog.as_mut() {
            if let Some(abort) = dialog.test_abort.take() {
                abort.abort();
            }
            dialog.busy = true;
            dialog.error.clear();
            dialog.error_field = None;
            dialog.test_result = None;
            dialog.test_attempt = Some(attempt_id);
        }
        cx.notify();

        let manager = self.manager.clone();
        let handle = self
            .runtime
            .spawn(async move { connect_with_timeout(&manager, &profile, &password).await });
        let abort = handle.abort_handle();
        if let Some(dialog) = self.workspace.dialog.as_mut()
            && dialog.test_attempt == Some(attempt_id)
        {
            dialog.test_abort = Some(abort);
        }
        cx.spawn(async move |this, cx| {
            let result = match handle.await {
                Ok(result) => result,
                Err(error) if error.is_cancelled() => return,
                Err(error) => Err(format!("Test connection task failed: {error}")),
            };
            let _ = this.update(cx, |this, cx| {
                this.finish_dialog_test(attempt_id, result, cx)
            });
        })
        .detach();
    }

    fn finish_dialog_test(
        &mut self,
        attempt_id: Uuid,
        result: Result<ConnectionInfo, String>,
        cx: &mut Context<Self>,
    ) {
        let (success, message) = match result {
            Ok(info) => {
                self.disconnect_session(info.session_id);
                (
                    true,
                    format!(
                        "Connection succeeded. Server {}, user {}.",
                        info.server_version, info.current_user
                    ),
                )
            }
            Err(error) => (false, error),
        };
        if let Some(dialog) = self.workspace.dialog.as_mut()
            && dialog.test_attempt == Some(attempt_id)
        {
            dialog.busy = false;
            dialog.test_abort = None;
            dialog.test_attempt = None;
            dialog.test_result = Some((success, message));
        }
        cx.notify();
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
        dialog.error_field = None;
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
                                dialog.error_field = None;
                            }
                        }
                    }
                    Err(error) => {
                        log::error!("could not delete connection profile {id}: {error}");
                        if let Some(dialog) = this.workspace.dialog.as_mut() {
                            dialog.error = error;
                            dialog.error_field = None;
                        }
                    }
                }
                cx.notify();
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::duplicate_profile_name;
    use koyo_core::models::{ConnectionProfile, Engine, SslMode};
    use uuid::Uuid;

    fn profile(name: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            group: String::new(),
            engine: Engine::Postgres,
            host: "localhost".into(),
            port: 5432,
            database: "postgres".into(),
            username: "postgres".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        }
    }

    #[test]
    fn duplicate_names_avoid_existing_profiles() {
        assert_eq!(
            duplicate_profile_name("Local", &[profile("Local")]),
            "Local copy"
        );
        assert_eq!(
            duplicate_profile_name("Local", &[profile("local COPY")]),
            "Local copy 2"
        );
        assert_eq!(
            duplicate_profile_name("Local", &[profile("Local copy"), profile("Local copy 2")]),
            "Local copy 3"
        );
    }
}
