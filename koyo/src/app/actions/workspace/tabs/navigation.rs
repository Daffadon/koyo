use super::super::*;

impl KoyoApp {
    pub(crate) fn detach_tab_from_pane(&mut self, tab_id: u64) -> Option<Pane> {
        let pane = if self.workspace.primary_tabs.contains(&tab_id) {
            Some(Pane::Primary)
        } else if self.workspace.secondary_tabs.contains(&tab_id) {
            Some(Pane::Secondary)
        } else {
            None
        };
        let pane = pane?;
        let ids = match pane {
            Pane::Primary => &mut self.workspace.primary_tabs,
            Pane::Secondary => &mut self.workspace.secondary_tabs,
        };
        let closed_position = ids.iter().position(|id| *id == tab_id).unwrap_or(0);
        ids.retain(|id| *id != tab_id);
        let active = match pane {
            Pane::Primary => &mut self.workspace.primary_active,
            Pane::Secondary => &mut self.workspace.secondary_active,
        };
        if *active == tab_id {
            *active = neighbor_after_close(ids, closed_position);
        }
        Some(pane)
    }

    pub(crate) fn reorder_tab(
        &mut self,
        tab_id: u64,
        target_id: u64,
        pane: Pane,
        cx: &mut Context<Self>,
    ) {
        if tab_id == target_id || (pane == Pane::Secondary && self.workspace.split.is_none()) {
            return;
        }
        let source = if self.workspace.primary_tabs.contains(&tab_id) {
            Some(Pane::Primary)
        } else if self.workspace.secondary_tabs.contains(&tab_id) {
            Some(Pane::Secondary)
        } else {
            None
        };
        let Some(source) = source else {
            return;
        };
        let Some(mut target_index) = self
            .pane_tab_ids(pane)
            .iter()
            .position(|id| *id == target_id)
        else {
            return;
        };
        if source == pane
            && self
                .pane_tab_ids(pane)
                .iter()
                .position(|id| *id == tab_id)
                .is_some_and(|source_index| source_index < target_index)
        {
            target_index = target_index.saturating_sub(1);
        }
        match source {
            Pane::Primary => {
                self.workspace.primary_tabs.retain(|id| *id != tab_id);
                if self.workspace.primary_active == tab_id {
                    self.workspace.primary_active =
                        self.workspace.primary_tabs.first().copied().unwrap_or(0);
                }
            }
            Pane::Secondary => {
                self.workspace.secondary_tabs.retain(|id| *id != tab_id);
                if self.workspace.secondary_active == tab_id {
                    self.workspace.secondary_active =
                        self.workspace.secondary_tabs.first().copied().unwrap_or(0);
                }
            }
        }
        match pane {
            Pane::Primary => {
                let index = target_index.min(self.workspace.primary_tabs.len());
                self.workspace.primary_tabs.insert(index, tab_id);
                self.workspace.primary_active = tab_id;
            }
            Pane::Secondary => {
                let index = target_index.min(self.workspace.secondary_tabs.len());
                self.workspace.secondary_tabs.insert(index, tab_id);
                self.workspace.secondary_active = tab_id;
            }
        }
        self.workspace.focus = pane;
        self.normalize_panes();
        self.reveal_active_tab(pane);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn move_active_tab(&mut self, direction: isize, cx: &mut Context<Self>) {
        let pane = self.workspace.focus;
        let Some(active) = self.pane_active_id(pane) else {
            return;
        };
        let tabs = match pane {
            Pane::Primary => &mut self.workspace.primary_tabs,
            Pane::Secondary => &mut self.workspace.secondary_tabs,
        };
        if !move_tab_id(tabs, active, direction) {
            return;
        }
        self.reveal_active_tab(pane);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn move_tab_to_pane(&mut self, tab_id: u64, target: Pane, cx: &mut Context<Self>) {
        if target == Pane::Secondary && self.workspace.split.is_none() {
            return;
        }
        let source = if self.workspace.primary_tabs.contains(&tab_id) {
            Some(Pane::Primary)
        } else if self.workspace.secondary_tabs.contains(&tab_id) {
            Some(Pane::Secondary)
        } else {
            None
        };
        let Some(source) = source else {
            return;
        };
        if source == target {
            self.workspace.focus = target;
            cx.notify();
            return;
        }
        match source {
            Pane::Primary => {
                self.workspace.primary_tabs.retain(|id| *id != tab_id);
                if self.workspace.primary_active == tab_id {
                    self.workspace.primary_active =
                        self.workspace.primary_tabs.first().copied().unwrap_or(0);
                }
            }
            Pane::Secondary => {
                self.workspace.secondary_tabs.retain(|id| *id != tab_id);
                if self.workspace.secondary_active == tab_id {
                    self.workspace.secondary_active =
                        self.workspace.secondary_tabs.first().copied().unwrap_or(0);
                }
            }
        }
        match target {
            Pane::Primary => {
                self.workspace.primary_tabs.push(tab_id);
                self.workspace.primary_active = tab_id;
            }
            Pane::Secondary => {
                self.workspace.secondary_tabs.push(tab_id);
                self.workspace.secondary_active = tab_id;
            }
        }
        self.workspace.focus = target;
        self.normalize_panes();
        self.reveal_active_tab(target);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn switch_tab(
        &mut self,
        pane: Pane,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.pane_tab_ids(pane).get(index).copied() else {
            return;
        };
        match pane {
            Pane::Primary => self.workspace.primary_active = id,
            Pane::Secondary => self.workspace.secondary_active = id,
        }
        self.workspace.focus = pane;
        self.reveal_active_tab(pane);
        self.normalize_panes();
        self.auto_connect_tab(id, cx);
        self.focus_tab(id, window, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn cycle_tab(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.pane_tab_ids(self.workspace.focus).len();
        if count < 2 {
            return;
        }
        let current = self.pane_selected(self.workspace.focus);
        let next = if direction >= 0 {
            (current + 1) % count
        } else {
            (current + count - 1) % count
        };
        self.switch_tab(self.workspace.focus, next, window, cx);
    }

    pub(crate) fn focus_query_editor(
        &self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            return;
        };
        query.editor.read(cx).focus_handle(cx).focus(window, cx);
    }

    /// Focus the active tab's editor, or the workspace root for table tabs.
    /// Keeping a valid focus target makes global shortcuts continue to work
    /// after switching or closing tabs.
    pub(crate) fn focus_tab(&self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let target = if let Some(index) = self.tab_index(tab_id)
            && let TabBody::Query(query) = &self.workspace.tabs[index].body
        {
            query.editor.read(cx).focus_handle(cx)
        } else {
            self.root_focus.clone()
        };

        if target.is_rendered(window) {
            target.focus(window, cx);
            return;
        }

        // The newly active tab is not in the rendered tree yet. Keep shortcuts
        // alive on the workspace root, then move focus to the tab after the
        // frame that mounts it.
        let root = self.root_focus.clone();
        root.focus(window, cx);
        window.on_next_frame(move |window, _| {
            let target = target.clone();
            let root = root.clone();
            window.on_next_frame(move |window, cx| {
                if target.is_rendered(window) {
                    target.focus(window, cx);
                } else {
                    root.focus(window, cx);
                }
            });
        });
    }

    pub(crate) fn focus_active_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pane_active_id(self.workspace.focus) {
            Some(tab_id) => self.focus_tab(tab_id, window, cx),
            None => self.root_focus.focus(window, cx),
        }
    }
}
