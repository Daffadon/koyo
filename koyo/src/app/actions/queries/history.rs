use gpui_kit::Window;
use koyo_core::models::{ConnectionProfile, Engine};

use super::*;

impl KoyoApp {
    pub(crate) fn record_query_history(
        &mut self,
        sql: String,
        profile: Option<ConnectionProfile>,
        success: bool,
        duration_ms: u128,
        cx: &mut Context<Self>,
    ) {
        let sql = sql.trim_end().to_string();
        if sql.trim().is_empty() {
            return;
        }
        let profile_id = profile.as_ref().map(|profile| profile.id.to_string());
        self.settings
            .history
            .retain(|entry| !(entry.sql == sql && entry.profile_id == profile_id));
        self.settings.history.insert(
            0,
            QueryHistoryEntry {
                sql,
                profile_id,
                profile_name: profile
                    .as_ref()
                    .map(|profile| profile.name.clone())
                    .unwrap_or_else(|| "No profile".into()),
                success,
                duration_ms: duration_ms.min(u64::MAX as u128) as u64,
                at: unix_seconds(),
            },
        );
        trim_history(&mut self.settings.history, self.settings.history_limit);
        self.persist_state(cx);
    }

    pub(crate) fn history_profile(&self, entry: &QueryHistoryEntry) -> Option<ConnectionProfile> {
        let id = entry.profile_id.as_deref()?;
        self.profiles
            .iter()
            .find(|profile| profile.id.to_string() == id)
            .cloned()
    }

    pub(crate) fn set_history_sql(
        &mut self,
        tab_id: u64,
        sql: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
            return;
        };
        query.editor.update(cx, |editor, cx| {
            editor.replace_all(sql.to_string(), window, cx);
        });
        // History SQL is not a starter; a later connection must not replace it.
        query.starter = String::new().into();
        query.pending_run = false;
        query.definition_kind = None;
        query.definition_target = None;
        cx.notify();
    }

    pub(crate) fn query_table(
        &mut self,
        engine: Engine,
        schema: &str,
        table: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_sql_tab(window, cx);
        let Some(tab_id) = self.pane_active_id(self.workspace.focus) else {
            return;
        };
        let sql = table_preview_sql(engine, schema, table);
        self.set_history_sql(tab_id, &sql, window, cx);
        self.focus_query_editor(tab_id, window, cx);
        self.workspace.status = format!("Loaded a preview query for {schema}.{table}.");
        cx.notify();
    }

    pub(crate) fn load_history_entry(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.settings.history.get(index).cloned() else {
            return;
        };
        let profile = self.history_profile(&entry);
        let tab_id = if let Some(tab_index) = self.focused_index() {
            if matches!(
                &self.workspace.tabs[tab_index].body,
                TabBody::Query(query) if !query.running && !query_has_unsaved_sql(query, cx)
            ) {
                self.workspace.tabs[tab_index].id
            } else {
                let tab = self.make_query_tab(profile, window, cx);
                self.add_tab(tab, self.workspace.focus)
            }
        } else {
            let tab = self.make_query_tab(profile, window, cx);
            self.add_tab(tab, self.workspace.focus)
        };
        self.set_history_sql(tab_id, &entry.sql, window, cx);
        self.focus_query_editor(tab_id, window, cx);
        self.workspace.status = "Loaded query from history.".into();
        cx.notify();
    }

    pub(crate) fn rerun_history(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.settings.history.get(index).cloned() else {
            return;
        };
        let desired_profile = self.history_profile(&entry);
        let desired_id = entry.profile_id.clone();
        let matches_profile = |profile: Option<&ConnectionProfile>| match (&desired_id, profile) {
            (None, _) => true,
            (Some(id), Some(profile)) => profile.id.to_string() == *id,
            (Some(_), None) => false,
        };
        let tab_id = self
            .focused_index()
            .filter(|index| match &self.workspace.tabs[*index].body {
                TabBody::Query(query) => {
                    !query.running
                        && !query_has_unsaved_sql(query, cx)
                        && matches_profile(self.workspace.tabs[*index].profile.as_ref())
                }
                TabBody::Table(_) | TabBody::Erd(_) => false,
            })
            .map(|index| self.workspace.tabs[index].id)
            .unwrap_or_else(|| {
                let tab = self.make_query_tab(desired_profile.clone(), window, cx);
                self.add_tab(tab, self.workspace.focus)
            });
        self.set_history_sql(tab_id, &entry.sql, window, cx);
        let connected = self
            .tab_index(tab_id)
            .is_some_and(|index| self.workspace.tabs[index].connection.is_some());
        if connected {
            self.run_query(tab_id, window, cx);
        } else if let Some(profile) = desired_profile.or_else(|| {
            self.tab_index(tab_id)
                .and_then(|index| self.workspace.tabs[index].profile.clone())
        }) {
            if let Some(index) = self.tab_index(tab_id)
                && let TabBody::Query(query) = &mut self.workspace.tabs[index].body
            {
                query.pending_run = true;
            }
            self.connect_profile(profile.id, Some(tab_id), false, window, cx);
        } else {
            if let Some(index) = self.tab_index(tab_id) {
                self.workspace.tabs[index].notice =
                    "Connect a database to re-run this query.".into();
            }
            cx.notify();
        }
    }

    pub(crate) fn request_clear_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.confirm(
            window,
            cx,
            "Clear query history?",
            "This removes all saved SQL history from this machine.",
            |this, cx| this.clear_history(cx),
        );
    }

    pub(crate) fn clear_history(&mut self, cx: &mut Context<Self>) {
        self.settings.history.clear();
        self.persist_state(cx);
        cx.notify();
    }
}
