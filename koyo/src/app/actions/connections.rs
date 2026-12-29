use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::database;
use koyo_core::models::Engine;
use uuid::Uuid;

use super::notifications::ToastCategory;
use super::planning::{ConnectPlan, ConnectTab, ConnectTargetTab, plan_connect_target};
use super::workspace::same_connection_target;
use crate::app::*;

const CONNECTION_TIMEOUT: Duration = Duration::from_secs(30);
const BRIDGE_CONNECTION_SEARCH_LIMIT: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectOrigin {
    Direct,
    Dialog,
    Bridge,
}

impl ConnectOrigin {
    fn is_dialog(self) -> bool {
        self == Self::Dialog
    }

    fn adopts_sidebar(self) -> bool {
        matches!(self, Self::Dialog | Self::Bridge)
    }

    fn opens_background_tab(self) -> bool {
        matches!(self, Self::Dialog | Self::Bridge)
    }
}

type ConnectCompletion =
    tokio::sync::oneshot::Sender<Result<koyo_core::models::ConnectionInfo, String>>;

fn complete_connect(
    completion: &mut Option<ConnectCompletion>,
    result: Result<koyo_core::models::ConnectionInfo, String>,
) {
    if let Some(sender) = completion.take() {
        let _ = sender.send(result);
    }
}

pub(crate) fn connection_matches_query(
    profile: &koyo_core::models::ConnectionProfile,
    query: &str,
) -> bool {
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    profile.name.to_lowercase().contains(&query)
        || profile.group.to_lowercase().contains(&query)
        || engine_name(profile.engine).to_lowercase().contains(&query)
        || profile.database.to_lowercase().contains(&query)
}

pub(crate) fn resolve_saved_connection<'a>(
    profiles: &'a [koyo_core::models::ConnectionProfile],
    profile_id: Option<&str>,
    name: Option<&str>,
) -> Result<&'a koyo_core::models::ConnectionProfile, String> {
    let profile_id = profile_id.map(str::trim).filter(|value| !value.is_empty());
    let name = name.map(str::trim).filter(|value| !value.is_empty());
    match (profile_id, name) {
        (Some(_), Some(_)) => Err("Provide either `profile_id` or `name`, not both.".into()),
        (None, None) => {
            Err("Provide `profile_id` or `name`. Call search_connections first.".into())
        }
        (Some(raw_id), None) => {
            let id = Uuid::parse_str(raw_id).map_err(|_| {
                "`profile_id` must be a saved connection id from search_connections.".to_string()
            })?;
            profiles
                .iter()
                .find(|profile| profile.id == id)
                .ok_or_else(|| {
                    "No saved connection has that `profile_id`. Call search_connections first."
                        .into()
                })
        }
        (None, Some(name)) => {
            let matches = profiles
                .iter()
                .filter(|profile| profile.name.eq_ignore_ascii_case(name))
                .collect::<Vec<_>>();
            match matches.len() {
                0 => Err(format!(
                    "No saved connection named `{name}`. Call search_connections."
                )),
                1 => Ok(matches[0]),
                _ => Err(format!(
                    "Multiple saved connections are named `{name}`. Call search_connections and pass `profile_id`."
                )),
            }
        }
    }
}

pub(crate) async fn connect_with_timeout(
    manager: &koyo_core::SessionManager,
    profile: &koyo_core::models::ConnectionProfile,
    password: &str,
) -> Result<koyo_core::models::ConnectionInfo, String> {
    match tokio::time::timeout(
        CONNECTION_TIMEOUT,
        database::connect(manager, profile, password),
    )
    .await
    {
        Ok(result) => result,
        Err(_) => Err("Connection timed out after 30 seconds.".into()),
    }
}

/// Run a database operation in a task so the timeout can cancel it while it is
/// still active. Dropping a `timeout` future first makes cancellation a no-op.
pub(crate) async fn run_with_cancel<T>(
    timeout: Duration,
    timeout_message: &'static str,
    manager: &koyo_core::SessionManager,
    session_id: Uuid,
    operation_id: Uuid,
    engine: Engine,
    future: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String>
where
    T: Send + 'static,
{
    let mut task = tokio::spawn(future);
    match tokio::time::timeout(timeout, &mut task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(format!("Database task failed unexpectedly: {error}")),
        Err(_) => {
            let cancelled = database::cancel_query(manager, session_id, operation_id)
                .await
                .unwrap_or(false);
            let finished = tokio::time::timeout(Duration::from_secs(5), &mut task).await;
            match finished {
                Ok(Ok(result)) => return result,
                Ok(Err(error)) => {
                    return Err(format!("Database task failed after timeout: {error}"));
                }
                Err(_) => task.abort(),
            }
            if !timeout_message.starts_with("COMMIT_OUTCOME_UNKNOWN:")
                && cancelled
                && engine == Engine::SqlServer
            {
                return Err(
                    "Operation timed out and SQL Server closed the session (connection closed). Reconnect to continue."
                        .into(),
                );
            }
            Err(timeout_message.into())
        }
    }
}

impl KoyoApp {
    /// Decide which tab a connect request uses and whether it takes over the
    /// shared explorer. A live tab pinned to another profile must not be
    /// stolen; empty or disconnected tabs may be retargeted in place.
    fn plan_connect(
        &self,
        profile: &koyo_core::models::ConnectionProfile,
        target: Option<u64>,
        adopt_sidebar: bool,
    ) -> ConnectPlan {
        let target_tab = target
            .and_then(|id| self.tab_index(id))
            .map(|index| ConnectTargetTab {
                id: self.workspace.tabs[index].id,
                profile_id: self.workspace.tabs[index]
                    .profile
                    .as_ref()
                    .map(|profile| profile.id),
                connected: self.workspace.tabs[index].connection.is_some(),
            });
        plan_connect_target(profile.id, target, target_tab, adopt_sidebar)
    }

    pub(crate) fn connect_profile(
        &mut self,
        profile_id: Uuid,
        target: Option<u64>,
        from_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let origin = if from_dialog {
            ConnectOrigin::Dialog
        } else {
            ConnectOrigin::Direct
        };
        self.connect_profile_with_origin(profile_id, target, origin, None, window, cx);
    }

    /// Keep the most recently opened saved connection first in the picker and
    /// sidebar, and persist the order for the next launch.
    pub(crate) fn note_profile_used(&mut self, profile_id: Uuid, cx: &mut Context<Self>) {
        if self.settings.recent_profiles.first() == Some(&profile_id) {
            return;
        }
        self.settings
            .recent_profiles
            .retain(|current| *current != profile_id);
        self.settings.recent_profiles.insert(0, profile_id);
        self.persist_state(cx);
    }

    /// Move a parked session into a background tab so the explorer can browse
    /// it without opening an editor.
    fn promote_parked_connection(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<koyo_core::models::ConnectionInfo> {
        if index >= self.workspace.parked_connections.len() {
            return None;
        }
        let parked = self.workspace.parked_connections.remove(index);
        let catalog = parked.catalog;
        let connection = parked.connection.clone();
        let mut tab = self.make_query_tab(Some(parked.profile), window, cx);
        tab.connection = Some(parked.connection);
        tab.set_catalog(Arc::clone(&catalog));
        let tab_id = tab.id;
        self.workspace.tabs.push(tab);
        self.workspace.sidebar_tab = Some(tab_id);
        self.prune_orphan_background_tabs(cx);
        if catalog.tables.is_empty() {
            self.load_tables(tab_id, cx);
        }
        self.persist_state(cx);
        cx.notify();
        Some(connection)
    }

    /// Attach a freshly opened session to any other idle tabs for this profile
    /// and report the result in the status line and as a toast.
    pub(crate) fn announce_connection(
        &mut self,
        profile_id: Uuid,
        profile_name: &str,
        tab_id: u64,
        cx: &mut Context<Self>,
    ) {
        let attached = self.attach_profile_session(profile_id, tab_id, cx);
        let message = if attached == 0 {
            format!("Connected to {profile_name}.")
        } else {
            format!(
                "Connected to {profile_name}. Reconnected {attached} other {}.",
                if attached == 1 { "tab" } else { "tabs" }
            )
        };
        self.workspace.status = format!("Connected to {profile_name}.");
        self.push_toast(
            ToastCategory::Connections,
            profile_id.to_string(),
            Notification::success(message).title("Connected"),
            cx,
        );
    }

    /// Restore keyboard focus to the active tab after a dialog closes from an
    /// async callback where no `Window` is available.
    pub(crate) fn focus_active_tab_deferred(&mut self, cx: &mut Context<Self>) {
        let weak = cx.entity().downgrade();
        let window_handle = self.window_handle;
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                let _ = weak.update(cx, |this, cx| this.focus_active_tab(window, cx));
            });
        });
    }

    /// Connect on behalf of the MCP Agent Bridge. The connection becomes a
    /// background tab owned by the explorer, and the caller awaits completion.
    pub(crate) fn connect_profile_for_bridge(
        &mut self,
        profile_id: Uuid,
        completion: ConnectCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.connect_profile_with_origin(
            profile_id,
            None,
            ConnectOrigin::Bridge,
            Some(completion),
            window,
            cx,
        );
    }

    fn connect_profile_with_origin(
        &mut self,
        profile_id: Uuid,
        target: Option<u64>,
        origin: ConnectOrigin,
        mut completion: Option<ConnectCompletion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let from_dialog = origin.is_dialog();
        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            if from_dialog && let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.busy = false;
                dialog.error = "Connection profile no longer exists.".into();
            }
            complete_connect(
                &mut completion,
                Err("Connection profile no longer exists.".into()),
            );
            cx.notify();
            return;
        };
        self.note_profile_used(profile.id, cx);

        if origin == ConnectOrigin::Bridge {
            // The bridge may call connect repeatedly. Reuse a live tab or wake
            // a parked session instead of stacking hidden background tabs.
            let live = self.workspace.tabs.iter().find_map(|tab| {
                tab.connection
                    .as_ref()
                    .filter(|connection| {
                        connection.profile.id == profile.id
                            && same_connection_target(&connection.profile, &profile)
                    })
                    .map(|connection| (tab.id, connection.clone()))
            });
            if let Some((tab_id, connection)) = live {
                self.workspace.sidebar_tab = Some(tab_id);
                let loading = self.workspace.tabs.iter().any(|tab| {
                    tab.catalog_loading
                        && tab
                            .connection
                            .as_ref()
                            .is_some_and(|current| current.session_id == connection.session_id)
                });
                let empty = self
                    .tab_index(tab_id)
                    .is_some_and(|index| self.workspace.tabs[index].catalog.tables.is_empty());
                if empty && !loading {
                    self.load_tables(tab_id, cx);
                }
                self.persist_state(cx);
                cx.notify();
                complete_connect(&mut completion, Ok(connection));
                return;
            }
            if self.profile_is_connecting(&profile) {
                complete_connect(
                    &mut completion,
                    Err(
                        "A connection for this profile is already starting. Wait for it to finish."
                            .into(),
                    ),
                );
                return;
            }
            if let Some(index) = self.workspace.parked_connections.iter().position(|parked| {
                parked.profile.id == profile.id && same_connection_target(&parked.profile, &profile)
            }) && let Some(connection) = self.promote_parked_connection(index, window, cx)
            {
                complete_connect(&mut completion, Ok(connection));
                return;
            }
        }

        // Live tabs are pinned to the connection they opened. Empty or
        // disconnected tabs may be retargeted in place. A brand-new connection
        // from the dialog becomes a background tab: the explorer shows it
        // without forcing an editor open.
        let plan = self.plan_connect(&profile, target, origin.adopts_sidebar());
        let adopt_sidebar = plan.adopt_sidebar;
        let background_new_tab = origin.opens_background_tab()
            && target.is_none()
            && matches!(plan.tab, ConnectTab::New);
        let previous_sidebar = self.workspace.sidebar_tab;
        let tab_id = match plan.tab {
            ConnectTab::Existing(id) => id,
            ConnectTab::New => {
                let tab = self.make_query_tab(Some(profile.clone()), window, cx);
                let id = tab.id;
                if origin.opens_background_tab() && target.is_none() {
                    self.workspace.tabs.push(tab);
                    self.workspace.sidebar_tab = Some(id);
                    id
                } else {
                    self.add_tab(tab, self.workspace.focus)
                }
            }
        };
        let Some(index) = self.tab_index(tab_id) else {
            complete_connect(
                &mut completion,
                Err("Connection tab was closed before connecting.".into()),
            );
            return;
        };
        if self.workspace.tabs[index].connecting {
            if from_dialog && let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.busy = false;
                dialog.error = "This tab is already connecting. Wait for it to finish.".into();
            }
            complete_connect(
                &mut completion,
                Err("This connection is already starting. Wait for it to finish.".into()),
            );
            cx.notify();
            return;
        }

        if self.workspace.tabs[index].connection.is_none()
            && let Some((connection, catalog)) = self.connection_for_profile(&profile)
        {
            let previous_profile = self.workspace.tabs[index].profile.clone();
            let run_pending = matches!(
                &self.workspace.tabs[index].body,
                TabBody::Query(query) if query.pending_run
            );
            let empty_catalog = catalog.tables.is_empty();
            self.attach_connection_to_tab(tab_id, connection.clone(), catalog, cx);
            if let Some(index) = self.tab_index(tab_id) {
                self.workspace.tabs[index].refresh_title();
                if previous_profile.is_none() {
                    self.workspace.tabs[index].pending_starter =
                        Some(starter_sql(connection.profile.engine).into());
                }
                if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
                    query.pending_run = false;
                }
            }
            let catalog_loading = self.workspace.tabs.iter().any(|tab| {
                tab.catalog_loading
                    && tab
                        .connection
                        .as_ref()
                        .is_some_and(|current| current.session_id == connection.session_id)
            });
            if empty_catalog && !catalog_loading {
                self.load_tables(tab_id, cx);
            } else {
                self.ensure_table_page(tab_id, cx);
            }
            if adopt_sidebar {
                self.workspace.sidebar_tab = Some(tab_id);
            }
            self.announce_connection(profile.id, &connection.profile.name, tab_id, cx);
            if run_pending {
                self.run_query_deferred(tab_id, cx);
            }
            if from_dialog {
                self.workspace.dialog = None;
                self.focus_active_tab_deferred(cx);
            }
            self.persist_state(cx);
            cx.notify();
            complete_connect(&mut completion, Ok(connection));
            return;
        }

        if self.profile_is_connecting(&profile) {
            let previous = self.workspace.tabs[index].profile.clone();
            let same_target = previous
                .as_ref()
                .is_some_and(|old| old.id == profile.id && same_connection_target(old, &profile));
            if !same_target {
                // Staged edits belong to the tab's old target, never the
                // profile this tab is joining.
                if let TabBody::Table(table) = &mut self.workspace.tabs[index].body {
                    table.staged.clear();
                    table.selected_keys.clear();
                }
                self.workspace.tabs[index].joined_connect_previous = Some(previous);
            } else {
                self.workspace.tabs[index].joined_connect_previous = None;
            }
            self.workspace.tabs[index].profile = Some(profile.clone());
            self.workspace.tabs[index].connecting = false;
            if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
                query.pending_run = false;
                query.definition_kind = None;
            }
            self.workspace.tabs[index].notice =
                "Waiting for the connection to finish. Run the query again when connected.".into();
            self.workspace.status = "Waiting for the connection to finish.".into();
            if from_dialog && let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.busy = false;
                dialog.error =
                    "A connection for this profile is already starting. This tab will join it."
                        .into();
            }
            complete_connect(
                &mut completion,
                Err(
                    "A connection for this profile is already starting. Wait for it to finish."
                        .into(),
                ),
            );
            cx.notify();
            return;
        }

        let previous_profile = self.workspace.tabs[index].profile.clone();
        let attempt_id = Uuid::new_v4();
        // Record the target profile before spawning so concurrent connects to
        // the same profile from blank tabs deduplicate through profile_is_connecting.
        self.workspace.tabs[index].profile = Some(profile.clone());
        self.workspace.tabs[index].connecting = true;
        self.workspace.tabs[index].connection_attempt = Some(attempt_id);
        self.workspace.tabs[index].joined_connect_previous = None;
        self.workspace.tabs[index].notice = if self.workspace.tabs[index].connection.is_some() {
            "Switching connection...".to_string()
        } else {
            "Connecting...".to_string()
        };
        if from_dialog && let Some(dialog) = self.workspace.dialog.as_mut() {
            dialog.busy = true;
            dialog.attempt_tab = Some(tab_id);
            dialog.error.clear();
        }
        self.push_toast(
            ToastCategory::Connections,
            profile.id.to_string(),
            Notification::info(format!("Connecting to {}.", profile.name)).title("Connecting"),
            cx,
        );
        cx.notify();

        let manager = self.manager.clone();
        let store = self.store.clone();
        let profile_for_task = profile.clone();
        let profile_name = profile.name.clone();
        let attempt_abort = self.spawn_task(
            cx,
            tab_id,
            async move {
                let password = if profile_for_task.engine.needs_password() {
                    store.load_password(profile_for_task.id)?
                } else {
                    String::new()
                };
                connect_with_timeout(&manager, &profile_for_task, &password).await
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    if let Ok(info) = &result {
                        this.disconnect_session(info.session_id);
                    }
                    complete_connect(
                        &mut completion,
                        Err("Connection tab was closed before connecting.".into()),
                    );
                    return;
                };
                // A cancelled attempt may finish after the user has started a
                // new one. Never let its result or error touch the new state.
                if this.workspace.tabs[index].connection_attempt != Some(attempt_id) {
                    if let Ok(info) = &result {
                        this.disconnect_session(info.session_id);
                    }
                    complete_connect(
                        &mut completion,
                        Err("Connection attempt was superseded or cancelled.".into()),
                    );
                    return;
                }
                match result {
                    Ok(info) => {
                        log::info!(
                            "connected {} ({:?}) with session {}",
                            info.profile.name,
                            info.profile.engine,
                            info.session_id
                        );
                        if !this.workspace.tabs[index].connecting {
                            this.disconnect_session(info.session_id);
                            complete_connect(
                                &mut completion,
                                Err("Connection attempt was cancelled.".into()),
                            );
                            return;
                        }
                        let previous_connection = this.workspace.tabs[index].connection.replace(info.clone());
                        if let Some(previous) = previous_connection {
                            if previous.session_id != info.session_id {
                                this.disconnect_session_if_unused(
                                    previous.session_id,
                                    Some(tab_id),
                                );
                            }
                        }
                        let preserve_staged = previous_profile
                            .as_ref()
                            .is_some_and(|profile| same_connection_target(profile, &info.profile));
                        let had_staged = this.workspace.tabs[index]
                            .body
                            .table()
                            .is_some_and(|table| !table.staged.is_empty());
                        this.workspace.tabs[index].profile = Some(info.profile.clone());
                        this.workspace.tabs[index].connecting = false;
                        this.workspace.tabs[index].connection_attempt = None;
                        this.workspace.tabs[index].joined_connect_previous = None;
                        this.workspace.tabs[index].notice.clear();
                        this.workspace.tabs[index].refresh_title();
                        let engine = info.profile.engine;
                        if this.workspace.cell_edit
                            .as_ref()
                            .is_some_and(|edit| edit.tab_id == tab_id)
                        {
                            this.workspace.cell_edit = None;
                        }
                        if previous_profile.is_none() {
                            this.workspace.tabs[index].pending_starter = Some(starter_sql(engine).into());
                        }
                        this.workspace.status = format!("Connected to {}.", info.profile.name);
                        if adopt_sidebar {
                            this.workspace.sidebar_tab = Some(tab_id);
                        }
                        this.load_tables(tab_id, cx);
                        let mut run_pending = false;
                        match &mut this.workspace.tabs[index].body {
                            TabBody::Query(query) => {
                                query.completion.clear();
                                query.cached_json_result.borrow_mut().take();
                                query.output = None;
                                query.last_sql = None;
                                query.clear_diagnosis();
                                query.error.clear();
                                query.duration_ms = None;
                                query.memory_bytes = None;
                                query.active_result = 0;
                                query.running = false;
                                query.cancelling = false;
                                query.operation_id = None;
                                if query.pending_run {
                                    query.pending_run = false;
                                    run_pending = true;
                                }
                            }
                            TabBody::Table(table) => {
                                // Row identity and staged values belong to the
                                // previous session. Never let Apply use them
                                // against the newly connected server.
                                table.page = None;
                                table.page_cursor = None;
                                table.page_cursor_history.clear();
                                table.total_rows_cache = None;
                                if !preserve_staged {
                                    table.staged.clear();
                                }
                                table.selected_keys.clear();
                                table.loading = false;
                                table.cancelling = false;
                                table.operation_id = None;
                                table.foreign_keys.clear();
                                table.foreign_keys_revision =
                                    table.foreign_keys_revision.wrapping_add(1);
                                table.foreign_keys_loading = false;
                                table.indexes.clear();
                                table.diagram_metadata_loaded = false;
                                // The catalog task owns the session right now;
                                // its callback starts this page.
                            }
                            TabBody::Erd(erd) => {
                                erd.clear_graph();
                            }
                        }
                        if had_staged {
                            this.workspace.tabs[index].notice = if preserve_staged {
                                "Reconnected. Staged edits kept; review before applying.".into()
                            } else {
                                "Reconnected. Staged edits discarded because the connection target changed."
                                    .into()
                            };
                        }
                        // A restored tab may be visible while the user
                        // reconnects from another tab. Adopt the new session
                        // immediately in every pane instead of waiting for a
                        // click in each one.
                        this.announce_connection(
                            info.profile.id,
                            &info.profile.name,
                            tab_id,
                            cx,
                        );
                        if run_pending {
                            this.run_query_deferred(tab_id, cx);
                        }
                        if from_dialog
                            && this.workspace.dialog
                                .as_ref()
                                .is_some_and(|dialog| dialog.attempt_tab == Some(tab_id))
                        {
                            this.workspace.dialog = None;
                            this.focus_active_tab_deferred(cx);
                        }
                        complete_connect(&mut completion, Ok(info.clone()));
                    }
                    Err(error) => {
                        log::error!("connection to profile {profile_id} failed: {error}");
                        let waiting = this.workspace.tabs
                            .iter()
                            .filter(|tab| {
                                tab.connection.is_none()
                                    && tab
                                        .profile
                                        .as_ref()
                                        .is_some_and(|profile| profile.id == profile_id)
                            })
                            .filter(|tab| {
                                tab.connection_attempt
                                    .is_none_or(|attempt| attempt == attempt_id)
                            })
                            .map(|tab| tab.id)
                            .collect::<Vec<_>>();
                        for waiting_id in waiting {
                            let Some(waiting_index) = this.tab_index(waiting_id) else {
                                continue;
                            };
                            let restored = this.workspace.tabs[waiting_index]
                                .joined_connect_previous
                                .take();
                            this.workspace.tabs[waiting_index].fail_connection_attempt(error.clone());
                            if let Some(previous) = restored {
                                this.workspace.tabs[waiting_index].profile = previous;
                            }
                        }
                        if let Some(index) = this.tab_index(tab_id) {
                            this.workspace.tabs[index].joined_connect_previous = None;
                            this.workspace.tabs[index].fail_connection_attempt(error.clone());
                            if this.workspace.tabs[index].connection.is_none()
                                && this.workspace.tabs[index]
                                    .profile
                                    .as_ref()
                                    .is_some_and(|current| current.id == profile_id)
                            {
                                this.workspace.tabs[index].profile = previous_profile;
                            }
                        }
                        if from_dialog
                            && this.workspace.dialog
                                .as_ref()
                                .is_some_and(|dialog| dialog.attempt_tab == Some(tab_id))
                            && let Some(dialog) = this.workspace.dialog.as_mut()
                        {
                            dialog.busy = false;
                            dialog.attempt_tab = None;
                            dialog.attempt_abort = None;
                            dialog.error = error.clone();
                        }
                        this.workspace.status = error.clone();
                        if background_new_tab
                            && let Some(index) = this.tab_index(tab_id)
                        {
                            let attached_to_pane = this.workspace.primary_tabs.contains(&tab_id)
                                || this.workspace.secondary_tabs.contains(&tab_id);
                            if !attached_to_pane
                                && this.workspace.tabs[index].connection.is_none()
                            {
                                this.workspace.tabs.remove(index);
                                if this.workspace.sidebar_tab == Some(tab_id) {
                                    this.workspace.sidebar_tab = previous_sidebar;
                                }
                            }
                        }
                        if !from_dialog {
                            this.push_toast(
                                ToastCategory::Connections,
                                profile_id.to_string(),
                                Notification::error(format!(
                                    "Could not connect to {profile_name}. Check the profile and try again."
                                ))
                                .title("Connection failed")
                                .autohide(false),
                                cx,
                            );
                        }
                        complete_connect(&mut completion, Err(error));
                    }
                }
                cx.notify();
            },
        );
        if from_dialog
            && let Some(dialog) = self.workspace.dialog.as_mut()
            && dialog.attempt_tab == Some(tab_id)
        {
            dialog.attempt_abort = Some(attempt_abort);
        }
    }

    pub(crate) fn dismiss_notice(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if self.workspace.tabs[index].notice.is_empty() {
            return;
        }
        self.workspace.tabs[index].notice.clear();
        cx.notify();
    }

    /// Select a connection in the sidebar. Reuses an open tab when one exists,
    /// wakes a parked session in a new tab, or connects a profile that has no
    /// session yet.
    pub(crate) fn select_sidebar_profile(
        &mut self,
        profile_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let open_tab = self
            .workspace
            .tabs
            .iter()
            .find(|tab| {
                tab.connection
                    .as_ref()
                    .is_some_and(|connection| connection.profile.id == profile_id)
            })
            .or_else(|| {
                self.workspace.tabs.iter().find(|tab| {
                    tab.profile
                        .as_ref()
                        .is_some_and(|profile| profile.id == profile_id)
                })
            })
            .map(|tab| tab.id);
        if let Some(tab_id) = open_tab {
            // The explorer follows the selected connection; the editor tab
            // stays where the user left it.
            self.workspace.sidebar_tab = Some(tab_id);
            self.prune_orphan_background_tabs(cx);
            cx.notify();
            return;
        }

        if let Some(index) = self
            .workspace
            .parked_connections
            .iter()
            .position(|parked| parked.profile.id == profile_id)
        {
            // Promote the live session into a background tab so the explorer
            // can browse it without opening an editor.
            let _ = self.promote_parked_connection(index, window, cx);
            return;
        }

        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            return;
        };
        let tab = self.make_query_tab(Some(profile), window, cx);
        let tab_id = self.add_tab(tab, self.workspace.focus);
        self.workspace.sidebar_tab = Some(tab_id);
        self.prune_orphan_background_tabs(cx);
        self.connect_profile(profile_id, Some(tab_id), false, window, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn bridge_search_connections(&self, query: &str) -> serde_json::Value {
        let active = self
            .sidebar_index()
            .or_else(|| self.focused_index())
            .and_then(|index| self.workspace.tabs.get(index))
            .and_then(|tab| tab.connection.as_ref())
            .map(|connection| connection.profile.id);
        let matches = self
            .profiles
            .iter()
            .filter(|profile| connection_matches_query(profile, query))
            .collect::<Vec<_>>();
        let truncated = matches.len() > BRIDGE_CONNECTION_SEARCH_LIMIT;
        let connections = matches
            .into_iter()
            .take(BRIDGE_CONNECTION_SEARCH_LIMIT)
            .map(|profile| {
                serde_json::json!({
                    "profile_id": profile.id.to_string(),
                    "name": profile.name,
                    "engine": engine_name(profile.engine),
                    "database": profile.database,
                    "connected": self.profile_is_connected(profile),
                    "connecting": self.profile_is_connecting(profile),
                    "active": active == Some(profile.id),
                })
            })
            .collect::<Vec<_>>();
        serde_json::json!({"connections": connections, "truncated": truncated})
    }

    pub(crate) fn resolve_bridge_profile(
        &self,
        profile_id: Option<&str>,
        name: Option<&str>,
    ) -> Result<koyo_core::models::ConnectionProfile, String> {
        resolve_saved_connection(&self.profiles, profile_id, name).cloned()
    }

    pub(crate) fn close_tabs_for_profile(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let ids = self
            .workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.profile.as_ref().is_some_and(|profile| profile.id == id)
                    || tab
                        .connection
                        .as_ref()
                        .is_some_and(|info| info.profile.id == id)
            })
            .map(|tab| tab.id)
            .collect::<Vec<_>>();
        // Deleting a profile must close its tabs, including the tab backing
        // the explorer. Without clearing the sidebar pointer first, closing
        // that tab would preserve it as a background session.
        let sidebar_was_closed = self
            .workspace
            .sidebar_tab
            .is_some_and(|tab_id| ids.contains(&tab_id));
        if sidebar_was_closed {
            self.workspace.sidebar_tab = None;
        }
        for tab_id in &ids {
            if self.tab_index(*tab_id).is_some() {
                self.close_tab_now(*tab_id, cx);
            }
        }
        if sidebar_was_closed {
            self.workspace.sidebar_tab = self
                .pane_active_id(self.workspace.focus)
                .filter(|tab_id| {
                    self.tab_index(*tab_id)
                        .is_some_and(|index| self.workspace.tabs[index].connection.is_some())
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
        let sessions = self
            .workspace
            .parked_connections
            .iter()
            .filter(|parked| parked.profile.id == id)
            .map(|parked| parked.connection.session_id)
            .collect::<Vec<_>>();
        self.workspace
            .parked_connections
            .retain(|parked| parked.profile.id != id);
        for session_id in sessions {
            self.disconnect_session(session_id);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{ConnectOrigin, connection_matches_query, resolve_saved_connection};
    use koyo_core::models::{ConnectionProfile, Engine, SslMode};
    use uuid::Uuid;

    fn profile(name: &str, engine: Engine, database: &str, host: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            group: String::new(),
            engine,
            host: host.into(),
            port: 5432,
            database: database.into(),
            username: "koyo".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        }
    }

    #[test]
    fn bridge_search_matches_display_fields_only() {
        let local = profile("Local app", Engine::Postgres, "shop", "db.internal");
        assert!(connection_matches_query(&local, ""));
        assert!(connection_matches_query(&local, "LOCAL"));
        assert!(connection_matches_query(&local, "postgres"));
        assert!(connection_matches_query(&local, "shop"));
        assert!(!connection_matches_query(&local, "db.internal"));
        assert!(!connection_matches_query(&local, "koyo"));
    }

    #[test]
    fn bridge_resolve_accepts_id_or_unique_name() {
        let first = profile("Local", Engine::Postgres, "shop", "localhost");
        let second = profile("Analytics", Engine::Sqlite, "", "");
        let profiles = vec![first.clone(), second.clone()];

        let by_id = resolve_saved_connection(&profiles, Some(&first.id.to_string()), None)
            .expect("resolve by id");
        assert_eq!(by_id.id, first.id);
        let by_name =
            resolve_saved_connection(&profiles, None, Some("analytics")).expect("resolve by name");
        assert_eq!(by_name.id, second.id);
    }

    #[test]
    fn bridge_resolve_rejects_ambiguous_or_missing_selectors() {
        let first = profile("Shared", Engine::Postgres, "shop", "localhost");
        let second = profile("shared", Engine::Mysql, "shop", "localhost");
        let profiles = vec![first.clone(), second];

        assert!(
            resolve_saved_connection(&profiles, Some(&first.id.to_string()), Some("Shared"))
                .expect_err("both selectors")
                .contains("not both")
        );
        assert!(
            resolve_saved_connection(&profiles, None, None)
                .expect_err("no selector")
                .contains("search_connections")
        );
        assert!(
            resolve_saved_connection(&profiles, Some("not-a-uuid"), None)
                .expect_err("bad id")
                .contains("profile_id")
        );
        assert!(
            resolve_saved_connection(&profiles, Some(&Uuid::new_v4().to_string()), None)
                .expect_err("unknown id")
                .contains("No saved connection")
        );
        assert!(
            resolve_saved_connection(&profiles, None, Some("Shared"))
                .expect_err("ambiguous name")
                .contains("Multiple")
        );
        assert!(
            resolve_saved_connection(&profiles, None, Some("Missing"))
                .expect_err("unknown name")
                .contains("No saved connection")
        );
    }

    #[test]
    fn bridge_origin_uses_a_background_explorer_tab() {
        assert!(ConnectOrigin::Bridge.adopts_sidebar());
        assert!(ConnectOrigin::Bridge.opens_background_tab());
        assert!(!ConnectOrigin::Bridge.is_dialog());
        assert!(ConnectOrigin::Dialog.adopts_sidebar());
        assert!(!ConnectOrigin::Direct.adopts_sidebar());
    }
}
