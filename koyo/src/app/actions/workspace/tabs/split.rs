use super::super::*;

impl KoyoApp {
    pub(crate) fn toggle_split(
        &mut self,
        axis: SplitAxis,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.workspace.split == Some(axis) {
            self.workspace
                .primary_tabs
                .extend(self.workspace.secondary_tabs.drain(..));
            self.workspace.secondary_active = 0;
            self.workspace.split = None;
            self.workspace.focus = Pane::Primary;
            self.focus_active_tab(window, cx);
            self.persist_state(cx);
            cx.notify();
            return;
        }
        if self.workspace.split.is_none() {
            self.workspace.split = Some(axis);
            let source_id = self
                .pane_active_id(self.workspace.focus)
                .or_else(|| self.pane_active_id(Pane::Primary));
            let tab = match source_id {
                Some(tab_id) => self.duplicate_tab(tab_id, window, cx),
                None => self.make_query_tab(None, window, cx),
            };
            let id = self.add_tab(tab, Pane::Secondary);
            if let Some(index) = self.tab_index(id)
                && let Some(connection) = self.workspace.tabs[index].connection.as_ref()
                && self.workspace.tabs[index].catalog.tables.is_empty()
                && !self.session_is_busy(connection.session_id)
            {
                self.load_tables(id, cx);
            }
            self.workspace.focus = Pane::Secondary;
        } else {
            self.workspace.split = Some(axis);
        }
        self.focus_active_tab(window, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn normalize_panes(&mut self) {
        let valid = self
            .workspace
            .tabs
            .iter()
            .map(|tab| tab.id)
            .collect::<Vec<_>>();
        self.workspace.primary_tabs.retain(|id| valid.contains(id));
        self.workspace
            .secondary_tabs
            .retain(|id| valid.contains(id));
        if !self
            .workspace
            .primary_tabs
            .contains(&self.workspace.primary_active)
        {
            self.workspace.primary_active =
                self.workspace.primary_tabs.first().copied().unwrap_or(0);
        }
        if self.workspace.split.is_none() || self.workspace.secondary_tabs.is_empty() {
            self.workspace.split = None;
            self.workspace.secondary_tabs.clear();
            self.workspace.secondary_active = 0;
            self.workspace.focus = Pane::Primary;
        } else if !self
            .workspace
            .secondary_tabs
            .contains(&self.workspace.secondary_active)
        {
            self.workspace.secondary_active = self.workspace.secondary_tabs[0];
        }
        if self.workspace.focus == Pane::Secondary && self.pane_index(Pane::Secondary).is_none() {
            self.workspace.focus = Pane::Primary;
        }
    }
}
