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
            task.abort();
            if !timeout_message.starts_with("COMMIT_OUTCOME_UNKNOWN:") {
                if let Ok(Ok(Err(error))) = finished
                    && database::is_connection_lost(&error)
                {
                    return Err(error);
                }
                if cancelled && engine == Engine::SqlServer {
                    return Err(
                        "Operation timed out and SQL Server closed the session (connection closed). Reconnect to continue."
                            .into(),
                    );
                }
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
        from_dialog: bool,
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
        plan_connect_target(profile.id, target, target_tab, from_dialog)
    }

    pub(crate) fn connect_profile(
        &mut self,
        profile_id: Uuid,
        target: Option<u64>,
        from_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
        else {
            if let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.busy = false;
                dialog.error = "Connection profile no longer exists.".into();
            }
            cx.notify();
            return;
        };

        // Live tabs are pinned to the connection they opened. Empty or
        // disconnected tabs may be retargeted in place. A brand-new connection
        // from the dialog becomes a background tab: the explorer shows it
        // without forcing an editor open.
        let plan = self.plan_connect(&profile, target, from_dialog);
        let adopt_sidebar = plan.adopt_sidebar;
        let tab_id = match plan.tab {
            ConnectTab::Existing(id) => id,
            ConnectTab::New => {
                let tab = self.make_query_tab(Some(profile.clone()), window, cx);
                let id = tab.id;
                if from_dialog && target.is_none() {
                    self.workspace.tabs.push(tab);
                    self.workspace.sidebar_tab = Some(id);
                    id
                } else {
                    self.add_tab(tab, self.workspace.focus)
                }
            }
        };
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if self.workspace.tabs[index].connecting {
            if let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.busy = false;
                dialog.error = "This tab is already connecting. Wait for it to finish.".into();
            }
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
                if matches!(self.workspace.tabs[index].body, TabBody::Query(_)) {
                    self.workspace.tabs[index].title = query_tab_title(Some(&connection.profile));
                }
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
            let attached = self.attach_profile_session(profile.id, tab_id, cx);
            let message = if attached == 0 {
                format!("Connected to {}.", connection.profile.name)
            } else {
                format!(
                    "Connected to {}. Reconnected {} other {}.",
                    connection.profile.name,
                    attached,
                    if attached == 1 { "tab" } else { "tabs" }
                )
            };
            self.workspace.status = format!("Connected to {}.", connection.profile.name);
            self.push_toast(
                ToastCategory::Connections,
                profile.id.to_string(),
                Notification::success(message).title("Connected"),
                cx,
            );
            if run_pending {
                self.run_query_deferred(tab_id, cx);
            }
            if from_dialog {
                self.workspace.dialog = None;
            }
            self.persist_state(cx);
            cx.notify();
            return;
        }

        if self.profile_is_connecting(&profile) {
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
        self.workspace.tabs[index].notice = if self.workspace.tabs[index].connection.is_some() {
            "Switching connection...".to_string()
        } else {
            "Connecting...".to_string()
        };
        if let Some(dialog) = self.workspace.dialog.as_mut() {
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
                    return;
                };
                // A cancelled attempt may finish after the user has started a
                // new one. Never let its result or error touch the new state.
                if this.workspace.tabs[index].connection_attempt != Some(attempt_id) {
                    if let Ok(info) = &result {
                        this.disconnect_session(info.session_id);
                    }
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
                        this.workspace.tabs[index].notice.clear();
                        if matches!(this.workspace.tabs[index].body, TabBody::Query(_)) {
                            this.workspace.tabs[index].title = query_tab_title(Some(&info.profile));
                        }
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
                                query.completion.borrow_mut().clear();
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
                        let attached = this.attach_profile_session(info.profile.id, tab_id, cx);
                        let message = if attached == 0 {
                            format!("Connected to {}.", info.profile.name)
                        } else {
                            format!(
                                "Connected to {}. Reconnected {} other {}.",
                                info.profile.name,
                                attached,
                                if attached == 1 { "tab" } else { "tabs" }
                            )
                        };
                        this.push_toast(
                            ToastCategory::Connections,
                            info.profile.id.to_string(),
                            Notification::success(message).title("Connected"),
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
                        }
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
                            this.workspace.tabs[waiting_index].connecting = false;
                            this.workspace.tabs[waiting_index].connection_attempt = None;
                            this.workspace.tabs[waiting_index].notice = error.clone();
                            if let TabBody::Query(query) = &mut this.workspace.tabs[waiting_index].body {
                                query.pending_run = false;
                                query.definition_kind = None;
                            }
                        }
                        if let Some(index) = this.tab_index(tab_id) {
                            this.workspace.tabs[index].connecting = false;
                            this.workspace.tabs[index].connection_attempt = None;
                            this.workspace.tabs[index].notice = error.clone();
                            if this.workspace.tabs[index].connection.is_none()
                                && this.workspace.tabs[index]
                                    .profile
                                    .as_ref()
                                    .is_some_and(|current| current.id == profile_id)
                            {
                                this.workspace.tabs[index].profile = previous_profile;
                            }
                            if let TabBody::Query(query) = &mut this.workspace.tabs[index].body {
                                query.pending_run = false;
                                query.definition_kind = None;
                            }
                        }
                        if this.workspace.dialog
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
                    }
                }
                cx.notify();
            },
        );
        if let Some(dialog) = self.workspace.dialog.as_mut()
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
            let parked = self.workspace.parked_connections.remove(index);
            let catalog = parked.catalog;
            let mut tab = self.make_query_tab(Some(parked.profile.clone()), window, cx);
            tab.connection = Some(parked.connection);
            tab.catalog = Arc::clone(&catalog);
            if let TabBody::Query(query) = &mut tab.body {
                query.completion.borrow_mut().replace(
                    &catalog.tables,
                    &catalog.schema_objects,
                    &catalog.columns,
                );
            }
            let tab_id = tab.id;
            self.workspace.tabs.push(tab);
            self.workspace.sidebar_tab = Some(tab_id);
            if catalog.tables.is_empty() {
                self.load_tables(tab_id, cx);
            }
            self.persist_state(cx);
            cx.notify();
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
        self.connect_profile(profile_id, Some(tab_id), false, window, cx);
        self.persist_state(cx);
        cx.notify();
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
        for tab_id in ids {
            self.close_tab_now(tab_id, cx);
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
