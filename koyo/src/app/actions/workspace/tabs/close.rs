use super::super::super::planning::{CloseSessionAction, close_session_action};
use super::super::*;

impl KoyoApp {
    pub(crate) fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_id) = self.pane_active_id(self.workspace.focus) else {
            return;
        };
        self.close_tab(tab_id, window, cx);
    }

    pub(crate) fn tab_close_needs_confirm(&self, tab_id: u64, cx: &App) -> bool {
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        let session_id = self.workspace.tabs[index]
            .connection
            .as_ref()
            .map(|connection| connection.session_id);
        let last_session_tab =
            session_id.is_some_and(|session_id| !self.session_in_use(session_id, Some(tab_id)));
        let open_transaction =
            session_id.is_some_and(|session_id| self.session_transaction_open(session_id));
        (open_transaction && last_session_tab)
            || match &self.workspace.tabs[index].body {
                TabBody::Query(query) => query.running || query_has_unsaved_sql(query, cx),
                TabBody::Table(table) => !table.staged.is_empty() || table.exporting,
                TabBody::Erd(_) => false,
            }
    }

    pub(crate) fn close_tab(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        if self.tab_index(tab_id).is_none() {
            return;
        }
        if self.tab_close_needs_confirm(tab_id, cx) {
            self.confirm_then_focus_active_tab(
                window,
                cx,
                "Close tab?",
                "The editor has SQL, a query or export is running, a transaction is open, or edits are staged. Closing loses this tab; its connection stays open.",
                move |this, cx| this.close_tab_now(tab_id, cx),
            );
        } else {
            self.close_tab_now(tab_id, cx);
            self.focus_active_tab(window, cx);
        }
    }

    pub(crate) fn close_tabs(
        &mut self,
        tab_ids: &[u64],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = tab_ids
            .iter()
            .copied()
            .filter(|tab_id| self.tab_index(*tab_id).is_some())
            .collect::<Vec<_>>();
        if targets.is_empty() {
            return;
        }
        let needs_confirm = targets
            .iter()
            .any(|tab_id| self.tab_close_needs_confirm(*tab_id, cx));
        if needs_confirm {
            let count = targets.len();
            self.confirm_then_focus_active_tab(
                window,
                cx,
                if count == 1 {
                    "Close tab?"
                } else {
                    "Close tabs?"
                },
                "One or more tabs have SQL, a query or export is running, a transaction is open, or edits are staged. Closing loses them; connections stay open.",
                move |this, cx| {
                    for tab_id in targets.iter().copied() {
                        if this.tab_index(tab_id).is_some() {
                            this.close_tab_now(tab_id, cx);
                        }
                    }
                },
            );
        } else {
            for tab_id in targets {
                if self.tab_index(tab_id).is_some() {
                    self.close_tab_now(tab_id, cx);
                }
            }
            self.focus_active_tab(window, cx);
        }
    }

    pub(crate) fn close_tab_now(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Table(table) = &mut self.workspace.tabs[index].body
            && let Some(abort) = table.export_abort.take()
        {
            abort.abort();
        }
        let running = match &self.workspace.tabs[index].body {
            TabBody::Query(query) if query.running => query.operation_id,
            TabBody::Table(table) if table.loading => table.operation_id,
            _ => None,
        };
        if let (Some(connection), Some(operation_id)) =
            (self.workspace.tabs[index].connection.clone(), running)
        {
            let manager = self.manager.clone();
            self.runtime.spawn(async move {
                let _ = database::cancel_query(&manager, connection.session_id, operation_id).await;
            });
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
            .sql_runner
            .as_ref()
            .is_some_and(|dialog| dialog.tab_id == tab_id)
        {
            self.workspace.sql_runner = None;
        }
        if self
            .workspace
            .parameters
            .as_ref()
            .is_some_and(|dialog| dialog.tab_id == tab_id)
        {
            self.workspace.parameters = None;
        }

        let pane = self.detach_tab_from_pane(tab_id);
        let has_connection = self.workspace.tabs[index].connection.is_some();
        // The tab backing the explorer becomes a background tab: its session
        // and schema stay available even though no editor tab is visible.
        if pane.is_some() && has_connection && self.workspace.sidebar_tab == Some(tab_id) {
            self.normalize_panes();
            self.reveal_active_tab(pane.unwrap());
            if let Some(active) = self.pane_active_id(self.workspace.focus) {
                self.auto_connect_tab(active, cx);
            }
            self.persist_state(cx);
            cx.notify();
            return;
        }

        if let Some(connection) = self.workspace.tabs[index].connection.clone()
            && close_session_action(self.session_in_use(connection.session_id, Some(tab_id)))
                == CloseSessionAction::Park
        {
            if self.session_transaction_open(connection.session_id) {
                // Closing the connection rolls the server transaction back
                // instead of parking a locked session with hidden state.
                self.disconnect_session(connection.session_id);
            } else {
                let profile = self.workspace.tabs[index]
                    .profile
                    .clone()
                    .unwrap_or_else(|| connection.profile.clone());
                // The idle pool holds at most one parked session per profile. Drop
                // any older entry so this session becomes the reusable one.
                let mut replaced = Vec::new();
                self.workspace.parked_connections.retain(|parked| {
                    if parked.profile.id == profile.id {
                        replaced.push(parked.connection.session_id);
                        false
                    } else {
                        true
                    }
                });
                for session_id in replaced {
                    self.disconnect_session(session_id);
                }
                self.workspace.parked_connections.push(LiveConnection {
                    profile,
                    connection,
                    catalog: Arc::clone(&self.workspace.tabs[index].catalog),
                    parked_at: std::time::Instant::now(),
                });
                self.prune_parked_connections(cx);
            }
        }
        self.workspace.tabs[index].connection = None;
        self.workspace.tabs.remove(index);
        self.normalize_panes();
        if self.workspace.sidebar_tab == Some(tab_id) {
            self.workspace.sidebar_tab = self
                .pane_active_id(self.workspace.focus)
                .filter(|id| {
                    self.tab_index(*id)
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
        if let Some(pane) = pane {
            self.reveal_active_tab(pane);
        }
        if let Some(active) = self.pane_active_id(self.workspace.focus) {
            self.auto_connect_tab(active, cx);
        }
        self.persist_state(cx);
        cx.notify();
    }

    /// Drop explorer-only tabs that are no longer in a pane or backing the
    /// sidebar, parking or closing their sessions instead of leaking them.
    pub(crate) fn prune_orphan_background_tabs(&mut self, cx: &mut Context<Self>) {
        let Some(sidebar) = self.workspace.sidebar_tab else {
            return;
        };
        let orphans = self
            .workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.id != sidebar
                    && !self.workspace.primary_tabs.contains(&tab.id)
                    && !self.workspace.secondary_tabs.contains(&tab.id)
            })
            .map(|tab| tab.id)
            .collect::<Vec<_>>();
        for tab_id in orphans {
            if self.tab_index(tab_id).is_some() {
                self.close_tab_now(tab_id, cx);
            }
        }
    }
}
