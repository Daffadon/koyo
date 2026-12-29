use super::*;

impl KoyoApp {
    pub(super) fn restore_workspace(
        &mut self,
        snapshot: &WorkspaceSnapshot,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.workspace.split = match snapshot.split.as_deref() {
            Some("vertical") => Some(SplitAxis::Vertical),
            Some("horizontal") => Some(SplitAxis::Horizontal),
            _ => None,
        };
        if !snapshot.secondary.is_empty() && self.workspace.split.is_none() {
            self.workspace.split = Some(SplitAxis::Vertical);
        }
        if snapshot.secondary.is_empty() {
            self.workspace.split = None;
        }

        let mut primary_ids = Vec::new();
        let mut secondary_ids = Vec::new();
        for (pane, tabs, ids) in [
            (Pane::Primary, &snapshot.primary, &mut primary_ids),
            (Pane::Secondary, &snapshot.secondary, &mut secondary_ids),
        ] {
            if pane == Pane::Secondary && self.workspace.split.is_none() {
                continue;
            }
            for saved_tab in tabs {
                let profile = saved_tab.profile_id().and_then(|id| {
                    self.profiles
                        .iter()
                        .find(|profile| profile.id.to_string() == id)
                        .cloned()
                });
                match saved_tab {
                    TabSnapshot::Query { sql, .. } => {
                        let mut tab = self.make_query_tab(profile, window, cx);
                        if let TabBody::Query(query) = &mut tab.body {
                            query.editor.update(cx, |editor, cx| {
                                editor.set_value(sql.clone(), window, cx);
                            });
                            // Restored SQL is not a starter; connection setup
                            // must not overwrite it.
                            query.starter = String::new().into();
                        }
                        let id = self.add_tab(tab, pane);
                        ids.push(id);
                    }
                    TabSnapshot::Table { schema, table, .. } => {
                        let Some(profile) = profile else {
                            continue;
                        };
                        let mut tab =
                            self.make_table_tab(profile, schema.clone(), table.clone(), window, cx);
                        tab.connecting = false;
                        tab.notice = "Restored tab. Reconnect to load rows.".into();
                        if let TabBody::Table(table) = &mut tab.body {
                            table.loading = false;
                        }
                        let id = self.add_tab(tab, pane);
                        ids.push(id);
                    }
                    TabSnapshot::Erd { .. } => {
                        let mut tab = self.make_erd_tab(profile, window, cx);
                        tab.connecting = false;
                        tab.notice = "Restored tab. Reconnect to load relationships.".into();
                        let id = self.add_tab(tab, pane);
                        ids.push(id);
                    }
                }
            }
        }

        if primary_ids.is_empty() && secondary_ids.is_empty() {
            return;
        }
        self.workspace.primary_active = primary_ids
            .get(snapshot.primary_active)
            .copied()
            .or_else(|| primary_ids.first().copied())
            .unwrap_or(0);
        self.workspace.secondary_active = secondary_ids
            .get(snapshot.secondary_active)
            .copied()
            .or_else(|| secondary_ids.first().copied())
            .unwrap_or(0);
        self.workspace.focus = if snapshot.focus_secondary && self.workspace.split.is_some() {
            Pane::Secondary
        } else {
            Pane::Primary
        };
        self.normalize_panes();
        self.workspace.sidebar_tab = self
            .pane_active_id(self.workspace.focus)
            .or_else(|| self.workspace.primary_tabs.first().copied())
            .or_else(|| self.workspace.secondary_tabs.first().copied());
        self.prune_orphan_background_tabs(cx);
    }

    pub(crate) fn persist_state(&mut self, cx: &App) {
        if self.persistence_disabled {
            return;
        }
        let state = self.persisted_state(cx);
        self.save_queue.submit(state);
    }

    pub(crate) fn persist_state_sync(&mut self, cx: &App) {
        if self.persistence_disabled {
            return;
        }
        let state = self.persisted_state(cx);
        if let Err(error) = self.save_queue.flush(state) {
            log::error!("could not save Koyo state: {error}");
            self.workspace.status = error;
        }
    }

    fn persisted_state(&mut self, cx: &App) -> PersistedState {
        let ai_state = self.ai.loaded.then(|| PersistedAiState {
            threads: self.ai_threads_snapshot(),
            active_thread: self.ai.active_thread,
            next_thread_id: self.ai.next_thread_id,
        });
        PersistedState {
            theme: self.settings.theme_choice.as_str().into(),
            sidebar_open: self.workspace.sidebar_open,
            sidebar_width: self.workspace.sidebar_width,
            ai_open: self.ai.open,
            ai_width: self.ai.width,
            ai_config_json: self.ai.config_json.clone(),
            ai_messages: Vec::new(),
            ai_threads: Vec::new(),
            ai_active_thread: 0,
            next_ai_thread_id: 1,
            ai_state,
            split_ratio: self.workspace.split_ratio,
            history: self.settings.history.clone(),
            saved_queries: self.settings.saved_queries.clone(),
            history_collapsed: self.settings.history_collapsed,
            workspace: self.workspace_snapshot(cx),
            notifications: self.settings.notifications.clone(),
            idle_pool_size: self.settings.idle_pool_size,
            idle_pool_ttl_secs: self.settings.idle_pool_ttl_secs,
            page_limit: self.settings.page_limit,
            query_timeout_secs: self.settings.query_timeout_secs,
            history_limit: self.settings.history_limit,
            recent_profiles: self.settings.recent_profiles.clone(),
            shortcuts: self.settings.shortcuts.clone(),
            agent_bridge_enabled: self.agent_bridge.enabled,
            agent_bridge_token: self.agent_bridge.token.clone(),
            agent_bridge_tools: self.agent_bridge.tools,
        }
    }

    fn workspace_snapshot(&self, cx: &App) -> WorkspaceSnapshot {
        let snapshot = |tab: &Tab| -> Option<TabSnapshot> {
            let profile_id = tab.profile.as_ref().map(|profile| profile.id.to_string());
            match &tab.body {
                TabBody::Query(query) => Some(TabSnapshot::Query {
                    profile_id,
                    sql: query.editor.read(cx).value().to_string(),
                }),
                TabBody::Table(table) => Some(TabSnapshot::Table {
                    profile_id,
                    schema: table.schema.clone(),
                    table: table.table.clone(),
                }),
                TabBody::Erd(_) => Some(TabSnapshot::Erd { profile_id }),
            }
        };
        let primary = self
            .workspace
            .primary_tabs
            .iter()
            .filter_map(|id| self.tab_index(*id))
            .filter_map(|index| snapshot(&self.workspace.tabs[index]))
            .collect::<Vec<_>>();
        let secondary = self
            .workspace
            .secondary_tabs
            .iter()
            .filter_map(|id| self.tab_index(*id))
            .filter_map(|index| snapshot(&self.workspace.tabs[index]))
            .collect::<Vec<_>>();
        WorkspaceSnapshot {
            split: self.workspace.split.map(|axis| {
                match axis {
                    SplitAxis::Vertical => "vertical",
                    SplitAxis::Horizontal => "horizontal",
                }
                .to_string()
            }),
            primary_active: self
                .workspace
                .primary_tabs
                .iter()
                .position(|id| *id == self.workspace.primary_active)
                .unwrap_or(0),
            secondary_active: self
                .workspace
                .secondary_tabs
                .iter()
                .position(|id| *id == self.workspace.secondary_active)
                .unwrap_or(0),
            primary,
            secondary,
            focus_secondary: self.workspace.focus == Pane::Secondary,
        }
    }

    pub(crate) fn has_unsaved_work(&self, cx: &App) -> bool {
        self.workspace
            .session_transactions
            .values()
            .any(|open| *open)
            || self
                .workspace
                .sql_runner
                .as_ref()
                .is_some_and(|dialog| dialog.running || !dialog.files.is_empty())
            || self.workspace.tabs.iter().any(|tab| match &tab.body {
                TabBody::Query(query) => query.running || query_has_unsaved_sql(query, cx),
                TabBody::Table(table) => !table.staged.is_empty() || table.exporting,
                TabBody::Erd(_) => false,
            })
    }

    pub(crate) fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.workspace.confirm = Some(ConfirmState {
            title: "Close Koyo?".into(),
            description: "A query, SQL file run, or export is running, a transaction is open, a SQL editor has text, or edits are staged. Running work stops and uncommitted work is lost; saved workspace SQL is restored when possible.".into(),
            action: std::rc::Rc::new(|_, _| {}),
            close_window: true,
            return_focus: window.focused(cx),
        });
        self.workspace.confirm_focus.focus(window, cx);
        cx.notify();
    }
}
