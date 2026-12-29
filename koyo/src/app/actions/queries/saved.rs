use gpui_kit::Window;
use uuid::Uuid;

use super::*;

pub(crate) fn saved_query_name(sql: &str) -> String {
    let line = sql
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("Saved query");
    let mut name = line.chars().take(48).collect::<String>();
    if line.chars().count() > 48 {
        name.push_str("...");
    }
    name
}

impl KoyoApp {
    pub(crate) fn save_current_query(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.focused_index() else {
            self.workspace.status = "Open a SQL tab before saving a query.".into();
            cx.notify();
            return;
        };
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            self.workspace.status = "Open a SQL tab before saving a query.".into();
            cx.notify();
            return;
        };
        let editor = query.editor.read(cx);
        let selected = editor.selected_value();
        let sql = if selected.trim().is_empty() {
            editor.value().to_string()
        } else {
            selected.to_string()
        };
        let sql = sql.trim().to_string();
        if sql.is_empty() {
            self.workspace.status = "Enter SQL before saving a query.".into();
            cx.notify();
            return;
        }
        let profile_id = self.workspace.tabs[index]
            .profile
            .as_ref()
            .map(|profile| profile.id.to_string());
        let name = saved_query_name(&sql);
        self.settings
            .saved_queries
            .retain(|entry| !(entry.sql == sql && entry.profile_id == profile_id));
        self.settings.saved_queries.insert(
            0,
            SavedQuery {
                name,
                sql,
                profile_id,
                at: unix_seconds(),
            },
        );
        trim_saved_queries(&mut self.settings.saved_queries);
        self.workspace.status = "Saved query.".into();
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn load_saved_query(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.settings.saved_queries.get(index).cloned() else {
            return;
        };
        let profile_id = entry
            .profile_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        let profile = profile_id.and_then(|id| {
            self.profiles
                .iter()
                .find(|profile| profile.id == id)
                .cloned()
        });
        let tab_id = match self.focused_index() {
            Some(index)
                if matches!(
                    &self.workspace.tabs[index].body,
                    TabBody::Query(query) if !query.running && !query_has_unsaved_sql(query, cx)
                ) =>
            {
                self.workspace.tabs[index].id
            }
            _ => {
                let tab = self.make_query_tab(profile, window, cx);
                self.add_tab(tab, self.workspace.focus)
            }
        };
        self.set_history_sql(tab_id, &entry.sql, window, cx);
        self.focus_query_editor(tab_id, window, cx);
        self.workspace.status = "Loaded saved query.".into();
        cx.notify();
    }

    pub(crate) fn delete_saved_query(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.settings.saved_queries.len() {
            return;
        }
        self.settings.saved_queries.remove(index);
        self.persist_state(cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::saved_query_name;

    #[test]
    fn saved_query_name_uses_first_line_and_caps_length() {
        assert_eq!(saved_query_name("select 1\nfrom t"), "select 1");
        let long = format!("select {}", "x".repeat(60));
        assert!(saved_query_name(&long).ends_with("..."));
        assert_eq!(saved_query_name(&long).chars().count(), 51);
        assert_eq!(saved_query_name("   \n  "), "Saved query");
    }
}
