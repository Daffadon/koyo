use super::super::*;

impl KoyoApp {
    pub(crate) fn auto_connect_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        let tab = &self.workspace.tabs[index];
        if tab.connection.is_some() {
            self.ensure_table_page(tab_id, cx);
            self.ensure_erd_metadata(tab_id, cx);
            return false;
        }
        if tab.connecting {
            return false;
        }
        let Some(profile) = tab.profile.clone() else {
            return false;
        };
        let Some((connection, catalog)) = self.connection_for_profile(&profile) else {
            return false;
        };
        let session_id = connection.session_id;
        let empty_catalog = catalog.tables.is_empty();
        let attached = self.attach_connection_to_tab(tab_id, connection, catalog, cx);
        if attached && empty_catalog {
            let loading = self.workspace.tabs.iter().any(|tab| {
                tab.catalog_loading
                    && tab
                        .connection
                        .as_ref()
                        .is_some_and(|current| current.session_id == session_id)
            });
            if !loading {
                // The catalog callback starts the focused table page after
                // releasing the session.
                self.load_tables(tab_id, cx);
            }
        } else if attached {
            self.ensure_table_page(tab_id, cx);
            self.ensure_erd_metadata(tab_id, cx);
        }
        attached
    }

    /// Attach a newly connected session to every disconnected tab that expects
    /// the same profile. The source catalog is copied so reconnecting does not
    /// fetch the schema once per tab.
    pub(crate) fn apply_pending_starters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for tab in &mut self.workspace.tabs {
            if let Some(text) = tab.pending_starter.take() {
                if let TabBody::Query(query) = &mut tab.body {
                    // Replacing a user's SQL on first connect lost work. Only
                    // replace text still equal to the untouched starter.
                    if query.editor.read(cx).value() == query.starter {
                        query.starter = text.clone();
                        query.editor.update(cx, |editor, cx| {
                            editor.set_value(text.clone(), window, cx);
                        });
                    }
                }
            }
        }
    }

    /// A disconnected tab adopts a live session for its profile. One
    /// reconnect serves every pane and the shared explorer.
    pub(crate) fn attach_profile_session(
        &mut self,
        profile_id: Uuid,
        source_tab_id: u64,
        cx: &mut Context<Self>,
    ) -> usize {
        let Some(source_index) = self.tab_index(source_tab_id) else {
            return 0;
        };
        let Some(connection) = self.workspace.tabs[source_index].connection.clone() else {
            return 0;
        };
        let catalog = self.tab_catalog(source_index);
        let tabs = self
            .workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.id != source_tab_id
                    && tab.connection.is_none()
                    && !tab.connecting
                    && tab.profile.as_ref().is_some_and(|profile| {
                        profile.id == profile_id
                            && same_connection_target(profile, &connection.profile)
                    })
            })
            .map(|tab| tab.id)
            .collect::<Vec<_>>();
        tabs.into_iter()
            .filter(|tab_id| {
                self.attach_connection_to_tab(*tab_id, connection.clone(), Arc::clone(&catalog), cx)
            })
            .count()
    }
}
