use super::super::planning::parked_to_close;

use super::*;

impl KoyoApp {
    pub(crate) fn spawn_task<T, F>(
        &self,
        cx: &mut Context<Self>,
        tab_id: u64,
        task: impl Future<Output = T> + Send + 'static,
        done: F,
    ) -> tokio::task::AbortHandle
    where
        T: Send + 'static,
        F: FnOnce(&mut Self, &mut Context<Self>, T) + 'static,
    {
        let handle = self.runtime.spawn(task);
        let abort = handle.abort_handle();
        cx.spawn(async move |this, cx| match handle.await {
            Ok(value) => {
                let _ = this.update(cx, |this, cx| done(this, cx, value));
            }
            Err(error) if error.is_cancelled() => {
                // The owner deliberately aborted this task, usually because a
                // connection attempt was cancelled from its dialog.
            }
            Err(error) => {
                let message = format!("Background task failed unexpectedly: {error}");
                let _ = this.update(cx, |this, cx| this.fail_task(tab_id, message, cx));
            }
        })
        .detach();
        abort
    }

    pub(crate) fn fail_task(&mut self, tab_id: u64, error: String, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            if let Some(dialog) = self.workspace.dialog.as_mut() {
                dialog.busy = false;
                dialog.error = error.clone();
            }
            self.workspace.status = error;
            cx.notify();
            return;
        };
        self.workspace.tabs[index].connecting = false;
        self.workspace.tabs[index].connection_attempt = None;
        self.workspace.tabs[index].notice = error.clone();
        match &mut self.workspace.tabs[index].body {
            TabBody::Query(query) => {
                query.running = false;
                query.cancelling = false;
                query.operation_id = None;
                query.pending_run = false;
                query.error = error.clone();
            }
            TabBody::Table(table) => {
                table.loading = false;
                table.cancelling = false;
                table.operation_id = None;
                table.foreign_keys_loading = false;
                table.exporting = false;
                table.export_abort = None;
                table.export_generation = table.export_generation.wrapping_add(1);
            }
            TabBody::Erd(erd) => {
                erd.loading = false;
            }
        }
        if let Some(dialog) = self.workspace.dialog.as_mut() {
            dialog.busy = false;
            dialog.error = error.clone();
        }
        self.workspace.status = error;
        cx.notify();
    }

    pub(crate) fn disconnect_session(&mut self, session_id: Uuid) {
        self.workspace.catalog_generations.remove(&session_id);
        self.workspace.session_transactions.remove(&session_id);
        if self
            .workspace
            .sql_runner
            .as_ref()
            .is_some_and(|dialog| dialog.session_id == session_id)
        {
            self.workspace.sql_runner = None;
        }
        if self
            .workspace
            .dump
            .as_ref()
            .is_some_and(|dialog| dialog.session_id == session_id)
        {
            self.workspace.dump = None;
        }
        let manager = self.manager.clone();
        self.runtime.spawn(async move {
            if let Err(error) = database::disconnect(&manager, session_id).await {
                log::warn!("session {session_id} did not close cleanly: {error}");
            }
        });
    }

    /// Split panes share one live session. Only the last tab holding a
    /// session may tear it down.
    pub(super) fn session_is_used(
        connections: impl IntoIterator<Item = (u64, Option<Uuid>)>,
        session_id: Uuid,
        except_tab: Option<u64>,
    ) -> bool {
        connections.into_iter().any(|(tab_id, connection)| {
            Some(tab_id) != except_tab && connection == Some(session_id)
        })
    }

    pub(super) fn session_in_use(&self, session_id: Uuid, except_tab: Option<u64>) -> bool {
        Self::session_is_used(
            self.workspace.tabs.iter().map(|tab| {
                (
                    tab.id,
                    tab.connection
                        .as_ref()
                        .map(|connection| connection.session_id),
                )
            }),
            session_id,
            except_tab,
        )
    }

    pub(crate) fn disconnect_session_if_unused(
        &mut self,
        session_id: Uuid,
        except_tab: Option<u64>,
    ) {
        if !self.session_in_use(session_id, except_tab) {
            self.disconnect_session(session_id);
        }
    }

    /// Enforce the idle pool's TTL and cap. Expired entries and the oldest
    /// survivors beyond `idle_pool_size` are closed.
    pub(crate) fn prune_parked_connections(&mut self, cx: &mut Context<Self>) {
        let now = std::time::Instant::now();
        let ttl = std::time::Duration::from_secs(self.settings.idle_pool_ttl_secs);
        let cap = self.settings.idle_pool_size;

        let parked = std::mem::take(&mut self.workspace.parked_connections);
        let ages: Vec<std::time::Duration> = parked
            .iter()
            .map(|entry| now.saturating_duration_since(entry.parked_at))
            .collect();
        let close = parked_to_close(&ages, ttl, cap);

        let mut kept = Vec::with_capacity(parked.len());
        let mut closed = Vec::new();
        for (index, entry) in parked.into_iter().enumerate() {
            if close.contains(&index) {
                closed.push(entry.connection.session_id);
            } else {
                kept.push(entry);
            }
        }
        self.workspace.parked_connections = kept;

        if !closed.is_empty() {
            let count = closed.len();
            for session_id in closed {
                self.disconnect_session(session_id);
            }
            self.workspace.status = format!(
                "Closed {count} unused connection{}.",
                if count == 1 { "" } else { "s" }
            );
            cx.notify();
        }
    }

    pub(super) fn tab_catalog(&self, index: usize) -> Arc<CatalogSnapshot> {
        Arc::clone(&self.workspace.tabs[index].catalog)
    }

    /// One live session per profile is reused across panes. A reconnect from
    /// any tab should attach the same connection to every disconnected tab for
    /// that profile, including the explorer's source tab.
    pub(crate) fn connection_for_profile(
        &mut self,
        profile: &ConnectionProfile,
    ) -> Option<(ConnectionInfo, Arc<CatalogSnapshot>)> {
        if let Some((index, tab)) = self.workspace.tabs.iter().enumerate().find(|(_, tab)| {
            tab.connection.as_ref().is_some_and(|connection| {
                connection.profile.id == profile.id
                    && same_connection_target(&connection.profile, profile)
            })
        }) {
            let connection = tab.connection.clone()?;
            return Some((connection, self.tab_catalog(index)));
        }
        let parked = self
            .workspace
            .parked_connections
            .iter()
            .position(|parked| {
                parked.profile.id == profile.id && same_connection_target(&parked.profile, profile)
            })?;
        let parked = self.workspace.parked_connections.remove(parked);
        Some((parked.connection, parked.catalog))
    }

    pub(crate) fn profile_tab_ids(&self, profile_id: Uuid) -> Vec<u64> {
        self.workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.profile
                    .as_ref()
                    .is_some_and(|profile| profile.id == profile_id)
                    || tab
                        .connection
                        .as_ref()
                        .is_some_and(|connection| connection.profile.id == profile_id)
            })
            .map(|tab| tab.id)
            .collect()
    }

    pub(crate) fn profile_session_ids(&self, profile_id: Uuid) -> Vec<Uuid> {
        let mut sessions = self
            .workspace
            .tabs
            .iter()
            .filter_map(|tab| {
                tab.connection
                    .as_ref()
                    .filter(|connection| connection.profile.id == profile_id)
                    .map(|connection| connection.session_id)
            })
            .chain(
                self.workspace
                    .parked_connections
                    .iter()
                    .filter(|parked| parked.profile.id == profile_id)
                    .map(|parked| parked.connection.session_id),
            )
            .collect::<Vec<_>>();
        sessions.sort_unstable();
        sessions.dedup();
        sessions
    }

    pub(crate) fn profile_needs_disconnect_confirm(&self, profile_id: Uuid) -> bool {
        self.workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.profile
                    .as_ref()
                    .is_some_and(|profile| profile.id == profile_id)
                    || tab
                        .connection
                        .as_ref()
                        .is_some_and(|connection| connection.profile.id == profile_id)
            })
            .any(|tab| match &tab.body {
                TabBody::Query(query) => query.running,
                TabBody::Table(table) => !table.staged.is_empty() || table.exporting,
                TabBody::Erd(_) => false,
            })
            || self
                .profile_session_ids(profile_id)
                .into_iter()
                .any(|session_id| self.session_transaction_open(session_id))
            || self.workspace.sql_runner.as_ref().is_some_and(|dialog| {
                dialog.running
                    && self
                        .profile_session_ids(profile_id)
                        .contains(&dialog.session_id)
            })
    }

    pub(crate) fn disconnect_profile_for_target_change(
        &mut self,
        profile_id: Uuid,
        cx: &mut Context<Self>,
    ) {
        self.disconnect_profile(
            profile_id,
            "Connection target changed. Reconnecting...",
            DisconnectReason::Manual,
            false,
            cx,
        );
    }

    fn disconnect_profile(
        &mut self,
        profile_id: Uuid,
        notice: &str,
        reason: DisconnectReason,
        keep_staged: bool,
        cx: &mut Context<Self>,
    ) {
        let ids = self.profile_tab_ids(profile_id);
        let sessions = self.profile_session_ids(profile_id);
        let had_parked = self
            .workspace
            .parked_connections
            .iter()
            .any(|parked| parked.profile.id == profile_id);
        if ids.is_empty() && !had_parked && sessions.is_empty() {
            return;
        }
        let filter_inputs = if keep_staged {
            Vec::new()
        } else {
            ids.iter()
                .filter_map(|tab_id| self.tab_index(*tab_id))
                .filter_map(|index| match &self.workspace.tabs[index].body {
                    TabBody::Table(table) => Some(table.filter_input.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        self.workspace
            .parked_connections
            .retain(|parked| parked.profile.id != profile_id);
        if self
            .workspace
            .cell_edit
            .as_ref()
            .is_some_and(|edit| ids.contains(&edit.tab_id))
        {
            self.workspace.cell_edit = None;
        }
        if self
            .workspace
            .export
            .as_ref()
            .is_some_and(|dialog| ids.contains(&dialog.tab_id))
        {
            self.workspace.export = None;
        }
        if self
            .workspace
            .dump
            .as_ref()
            .is_some_and(|dialog| ids.contains(&dialog.tab_id))
        {
            self.workspace.dump = None;
        }
        let dialog_target_in_group = self
            .workspace
            .dialog
            .as_ref()
            .and_then(|dialog| dialog.target_tab)
            .is_some_and(|tab_id| ids.contains(&tab_id));
        for tab_id in &ids {
            let Some(index) = self.tab_index(*tab_id) else {
                continue;
            };
            let had_staged = self.workspace.tabs[index]
                .body
                .table()
                .is_some_and(|table| !table.staged.is_empty());
            self.workspace.tabs[index].connection = None;
            self.workspace.tabs[index].connecting = false;
            self.workspace.tabs[index].connection_attempt = None;
            self.workspace.tabs[index].joined_connect_previous = None;
            self.workspace.tabs[index].catalog_loading = false;
            // The catalog belongs to the session that just closed. Keeping it
            // would leave the explorer showing another server's objects.
            self.workspace.tabs[index].set_catalog(Arc::default());
            self.workspace.tabs[index].notice = if had_staged && !keep_staged {
                format!("{notice} Staged edits in this tab were discarded.")
            } else {
                notice.to_string()
            };
            match &mut self.workspace.tabs[index].body {
                TabBody::Query(query) => {
                    query.running = false;
                    query.cancelling = false;
                    query.operation_id = None;
                    query.pending_run = false;
                    query.clear_diagnosis();
                    if !keep_staged {
                        query.output = None;
                        query.cached_json_result.borrow_mut().take();
                        query.last_sql = None;
                        query.error.clear();
                        query.duration_ms = None;
                        query.memory_bytes = None;
                        query.active_result = 0;
                    }
                }
                TabBody::Erd(erd) => {
                    erd.clear_graph();
                }
                TabBody::Table(table) => {
                    if let Some(abort) = table.export_abort.take() {
                        abort.abort();
                    }
                    table.loading = false;
                    table.cancelling = false;
                    table.operation_id = None;
                    table.foreign_keys_loading = false;
                    table.exporting = false;
                    table.export_generation = table.export_generation.wrapping_add(1);
                    if !keep_staged {
                        table.page = None;
                        table.page_cursor = None;
                        table.page_cursor_history.clear();
                        table.total_rows_cache = None;
                        table.filters.clear();
                        table.sort = None;
                        table.staged.clear();
                        table.foreign_keys.clear();
                        table.foreign_keys_revision = table.foreign_keys_revision.wrapping_add(1);
                        table.indexes.clear();
                        table.diagram_metadata_loaded = false;
                    }
                    table.selected_keys.clear();
                }
            }
        }
        // Background tabs exist only to keep a connection browsable. Once the
        // session is gone they are dead weight.
        self.workspace.tabs.retain(|tab| {
            self.workspace.primary_tabs.contains(&tab.id)
                || self.workspace.secondary_tabs.contains(&tab.id)
                || tab.connection.is_some()
                || tab.connecting
        });
        if self
            .workspace
            .sidebar_tab
            .is_some_and(|tab_id| ids.contains(&tab_id))
        {
            // The explorer owner just disconnected. Follow a live connection
            // so the sidebar does not show stale objects.
            let focused = self.pane_active_id(self.workspace.focus).filter(|tab_id| {
                self.tab_index(*tab_id)
                    .is_some_and(|index| self.workspace.tabs[index].connection.is_some())
            });
            self.workspace.sidebar_tab = focused
                .or_else(|| {
                    self.workspace
                        .tabs
                        .iter()
                        .find(|tab| tab.connection.is_some())
                        .map(|tab| tab.id)
                })
                .or_else(|| self.workspace.tabs.first().map(|tab| tab.id));
        }
        for session_id in &sessions {
            self.workspace.catalog_generations.remove(session_id);
            self.workspace.session_transactions.remove(session_id);
            self.disconnect_session(*session_id);
        }
        if dialog_target_in_group && let Some(dialog) = self.workspace.dialog.as_mut() {
            dialog.busy = false;
            dialog.error = notice.to_string();
        }
        if !filter_inputs.is_empty() {
            let window_handle = self.window_handle;
            cx.defer(move |cx| {
                let _ = cx.update_window(window_handle, |_, window, cx| {
                    for input in filter_inputs {
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                    }
                });
            });
        }
        if !ids.is_empty() {
            self.workspace.status = notice.to_string();
            let toast = match reason {
                DisconnectReason::Manual => {
                    Notification::info(notice.to_string()).title("Disconnected")
                }
                DisconnectReason::Lost => Notification::error(notice.to_string())
                    .title("Connection lost")
                    .autohide(false),
                DisconnectReason::SessionClosed => Notification::warning(notice.to_string())
                    .title("Session closed")
                    .autohide(false),
            };
            self.push_toast(
                ToastCategory::Connections,
                profile_id.to_string(),
                toast,
                cx,
            );
        }
        cx.notify();
    }

    /// Whether a profile already owns a live session, either in a tab or in
    /// the idle pool. The connection dialog uses this to show the row as
    /// connected instead of offering a duplicate Connect action.
    pub(crate) fn profile_is_connected(&self, target: &ConnectionProfile) -> bool {
        self.workspace.tabs.iter().any(|tab| {
            tab.connection.as_ref().is_some_and(|connection| {
                connection.profile.id == target.id
                    && same_connection_target(&connection.profile, target)
            })
        }) || self.workspace.parked_connections.iter().any(|parked| {
            parked.profile.id == target.id && same_connection_target(&parked.profile, target)
        })
    }

    pub(crate) fn profile_is_connecting(&self, target: &ConnectionProfile) -> bool {
        self.workspace.tabs.iter().any(|tab| {
            tab.connecting
                && tab.profile.as_ref().is_some_and(|profile| {
                    profile.id == target.id && same_connection_target(profile, target)
                })
        })
    }

    pub(crate) fn attach_connection_to_tab(
        &mut self,
        tab_id: u64,
        connection: ConnectionInfo,
        catalog: Arc<CatalogSnapshot>,
        _cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        if self.workspace.tabs[index].connection.is_some() {
            return false;
        }
        let preserve_staged = self.workspace.tabs[index]
            .profile
            .as_ref()
            .is_some_and(|profile| same_connection_target(profile, &connection.profile));
        let had_staged = self.workspace.tabs[index]
            .body
            .table()
            .is_some_and(|table| !table.staged.is_empty());
        let profile = connection.profile.clone();
        self.workspace.tabs[index].connection = Some(connection);
        self.workspace.tabs[index].connecting = false;
        self.workspace.tabs[index].connection_attempt = None;
        self.workspace.tabs[index].joined_connect_previous = None;
        self.workspace.tabs[index].profile = Some(profile);
        self.workspace.tabs[index].notice.clear();
        self.workspace.tabs[index].set_catalog(Arc::clone(&catalog));
        match &mut self.workspace.tabs[index].body {
            TabBody::Query(query) => {
                query.error.clear();
                query.output = None;
                query.last_sql = None;
                query.clear_diagnosis();
                query.cached_json_result.borrow_mut().take();
                query.duration_ms = None;
                query.memory_bytes = None;
                query.running = false;
                query.cancelling = false;
                query.operation_id = None;
                query.pending_run = false;
                query.definition_kind = None;
                query.active_result = 0;
            }
            TabBody::Table(table) => {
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
                table.foreign_keys_revision = table.foreign_keys_revision.wrapping_add(1);
                table.foreign_keys_loading = false;
                table.indexes.clear();
                table.diagram_metadata_loaded = false;
            }
            TabBody::Erd(erd) => {
                erd.clear_graph();
            }
        }
        if had_staged {
            self.workspace.tabs[index].notice = if preserve_staged {
                "Reconnected. Staged edits kept; review before applying.".into()
            } else {
                "Reconnected. Staged edits discarded because the connection target changed.".into()
            };
        }
        if self
            .workspace
            .cell_edit
            .as_ref()
            .is_some_and(|edit| edit.tab_id == tab_id)
        {
            self.workspace.cell_edit = None;
        }
        if self
            .workspace
            .export
            .as_ref()
            .is_some_and(|dialog| dialog.tab_id == tab_id)
        {
            self.workspace.export = None;
        }
        if self
            .workspace
            .dump
            .as_ref()
            .is_some_and(|dialog| dialog.tab_id == tab_id)
        {
            self.workspace.dump = None;
        }
        if self
            .workspace
            .dialog
            .as_ref()
            .and_then(|dialog| dialog.attempt_tab)
            == Some(tab_id)
        {
            self.workspace.dialog = None;
        }
        true
    }

    pub(crate) fn session_transaction_open(&self, session_id: Uuid) -> bool {
        self.workspace
            .session_transactions
            .get(&session_id)
            .copied()
            .unwrap_or(false)
    }

    pub(crate) fn set_session_transaction(
        &mut self,
        session_id: Uuid,
        open: bool,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.session_transactions.insert(session_id, open) != Some(open) {
            cx.notify();
        }
    }

    pub(crate) fn session_is_busy(&self, session_id: Uuid) -> bool {
        self.workspace
            .sql_runner
            .as_ref()
            .is_some_and(|dialog| dialog.running && dialog.session_id == session_id)
            || self.workspace.tabs.iter().any(|tab| {
                tab.connection
                    .as_ref()
                    .is_some_and(|connection| connection.session_id == session_id)
                    && (tab.catalog_loading
                        || tab
                            .body
                            .table()
                            .is_some_and(|table| table.foreign_keys_loading)
                        || match &tab.body {
                            TabBody::Query(query) => query.running || query.cancelling,
                            TabBody::Table(table) => {
                                table.loading || table.cancelling || table.exporting
                            }
                            TabBody::Erd(erd) => erd.loading,
                        })
            })
    }

    fn session_is_tracked(&self, session_id: Uuid) -> bool {
        self.workspace.tabs.iter().any(|tab| {
            tab.connection
                .as_ref()
                .is_some_and(|connection| connection.session_id == session_id)
        }) || self
            .workspace
            .parked_connections
            .iter()
            .any(|parked| parked.connection.session_id == session_id)
    }

    fn probe_connections(&mut self, cx: &mut Context<Self>) {
        let mut sessions = Vec::new();
        for tab in &self.workspace.tabs {
            if let Some(connection) = &tab.connection
                && !self.session_is_busy(connection.session_id)
                && !self.session_transaction_open(connection.session_id)
                && !sessions.contains(&connection.session_id)
            {
                sessions.push(connection.session_id);
            }
        }
        for parked in &self.workspace.parked_connections {
            if !sessions.contains(&parked.connection.session_id) {
                sessions.push(parked.connection.session_id);
            }
        }
        for session_id in sessions {
            let manager = self.manager.clone();
            let runtime = self.runtime.clone();
            cx.spawn(async move |this, cx| {
                let ping = |manager: std::sync::Arc<koyo_core::SessionManager>| {
                    let runtime = runtime.clone();
                    async move {
                        runtime
                            .spawn(
                                async move { database::ping(&manager, session_id).await.is_ok() },
                            )
                            .await
                            .unwrap_or(false)
                    }
                };
                if ping(manager.clone()).await {
                    return;
                }
                log::info!("refocus ping failed for session {session_id}; retrying once");
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if ping(manager).await {
                    return;
                }
                log::warn!("session {session_id} failed two refocus pings");
                let _ = this.update(cx, |this, cx| {
                    if !this.session_is_tracked(session_id)
                        || this.session_is_busy(session_id)
                        || this.session_transaction_open(session_id)
                    {
                        return;
                    }
                    this.mark_connection_lost(
                        session_id,
                        "Connection lost while Koyo was in the background. Reconnect to continue.",
                        cx,
                    );
                });
            })
            .detach();
        }
    }

    pub(super) fn handle_window_activation(&mut self, active: bool, cx: &mut Context<Self>) {
        if !active {
            self.workspace
                .inactive_since
                .get_or_insert_with(std::time::Instant::now);
            return;
        }
        let Some(inactive_since) = self.workspace.inactive_since.take() else {
            return;
        };
        if inactive_since.elapsed() >= INACTIVE_CONNECTION_RECHECK {
            self.probe_connections(cx);
        }
        self.refresh_idle_catalogs(cx);
    }

    /// An engine-reported dead session. A lost session takes its whole
    /// profile group down so no pane keeps using a half-dead connection.
    /// Staged edits stay available for a same-target reconnect.
    pub(crate) fn mark_connection_lost(
        &mut self,
        session_id: Uuid,
        notice: &str,
        cx: &mut Context<Self>,
    ) {
        let profile_id = self
            .workspace
            .tabs
            .iter()
            .find(|tab| {
                tab.connection
                    .as_ref()
                    .is_some_and(|connection| connection.session_id == session_id)
            })
            .and_then(|tab| tab.profile.as_ref().map(|profile| profile.id));
        if let Some(profile_id) = profile_id {
            self.disconnect_profile(profile_id, notice, DisconnectReason::Lost, true, cx);
            return;
        }
        self.workspace
            .parked_connections
            .retain(|parked| parked.connection.session_id != session_id);
        self.workspace.catalog_generations.remove(&session_id);
        self.disconnect_session(session_id);
        self.workspace.status = notice.to_string();
        cx.notify();
    }

    /// Disconnect a closed engine session. If its profile has other tabs,
    /// take the whole profile group down so the UI cannot show a live pane and
    /// a disconnected explorer for the same profile.
    pub(crate) fn disconnect_tabs_for_session(
        &mut self,
        session_id: Uuid,
        notice: &str,
        warning: bool,
        cx: &mut Context<Self>,
    ) {
        let profile_id = self
            .workspace
            .tabs
            .iter()
            .find(|tab| {
                tab.connection
                    .as_ref()
                    .is_some_and(|connection| connection.session_id == session_id)
            })
            .and_then(|tab| tab.profile.as_ref().map(|profile| profile.id));
        if let Some(profile_id) = profile_id {
            self.disconnect_profile(
                profile_id,
                notice,
                if warning {
                    DisconnectReason::SessionClosed
                } else {
                    DisconnectReason::Manual
                },
                warning,
                cx,
            );
            return;
        }
        self.workspace
            .parked_connections
            .retain(|parked| parked.connection.session_id != session_id);
        self.workspace.catalog_generations.remove(&session_id);
        self.disconnect_session(session_id);
        self.workspace.status = notice.to_string();
        cx.notify();
    }

    /// Disconnect a saved profile on behalf of the MCP Agent Bridge. The bridge
    /// cannot answer a UI confirmation, so busy connections are refused and
    /// idle connections close immediately.
    pub(crate) fn disconnect_profile_for_bridge(
        &mut self,
        profile_id: Uuid,
        cx: &mut Context<Self>,
    ) -> Result<bool, String> {
        if self.workspace.tabs.iter().any(|tab| {
            tab.connecting
                && tab
                    .profile
                    .as_ref()
                    .is_some_and(|profile| profile.id == profile_id)
        }) {
            return Err(
                "Connection is still starting. Wait for it to finish before disconnecting.".into(),
            );
        }
        if self.profile_session_ids(profile_id).is_empty() {
            return Ok(false);
        }
        if self.profile_needs_disconnect_confirm(profile_id)
            || self
                .profile_session_ids(profile_id)
                .into_iter()
                .any(|session_id| self.session_is_busy(session_id))
        {
            return Err("Connection has running work, staged edits, an export, or an open transaction. Finish or cancel it in Koyo before disconnecting.".into());
        }
        self.disconnect_profile(
            profile_id,
            "Disconnected by agent.",
            DisconnectReason::Manual,
            false,
            cx,
        );
        Ok(true)
    }

    /// Disconnect every tab and parked session for a profile.
    pub(crate) fn request_disconnect_profile(
        &mut self,
        profile_id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(profile) = self
            .profiles
            .iter()
            .find(|profile| profile.id == profile_id)
            .cloned()
            .or_else(|| {
                self.workspace.tabs.iter().find_map(|tab| {
                    tab.connection
                        .as_ref()
                        .map(|connection| connection.profile.clone())
                        .filter(|profile| profile.id == profile_id)
                })
            })
            .or_else(|| {
                self.workspace
                    .parked_connections
                    .iter()
                    .find(|parked| parked.profile.id == profile_id)
                    .map(|parked| parked.profile.clone())
            })
        else {
            return;
        };
        let needs_confirm = self.profile_needs_disconnect_confirm(profile.id);
        let notice = format!(
            "Disconnected from {}. Reconnect from any tab.",
            profile.name
        );
        if needs_confirm {
            let confirm_notice = notice.clone();
            let tab_count = self.profile_tab_ids(profile.id).len();
            self.confirm(
                window,
                cx,
                "Disconnect?",
                format!(
                    "A query or export is running, a transaction is open, or edits are staged in one of {tab_count} tabs on this profile. Disconnecting all of them discards those edits."
                ),
                move |this, cx| {
                    this.disconnect_profile(
                        profile.id,
                        &confirm_notice,
                        DisconnectReason::Manual,
                        false,
                        cx,
                    );
                },
            );
        } else {
            self.disconnect_profile(profile.id, &notice, DisconnectReason::Manual, false, cx);
        }
    }
}
