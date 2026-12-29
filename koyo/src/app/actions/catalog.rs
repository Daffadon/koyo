use std::collections::BTreeSet;
use std::sync::Arc;

use gpui_kit::prelude::*;
use koyo_core::database;

use crate::app::*;

impl KoyoApp {
    pub(crate) fn load_tables(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            return;
        };
        let session_id = connection.session_id;
        let ids = self
            .workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.connection
                    .as_ref()
                    .is_some_and(|connection| connection.session_id == session_id)
            })
            .map(|tab| tab.id)
            .collect::<Vec<_>>();
        for tab_id in &ids {
            if let Some(index) = self.tab_index(*tab_id) {
                self.workspace.tabs[index].catalog_loading = true;
            }
        }
        let generation = {
            let generation = self
                .workspace
                .catalog_generations
                .entry(session_id)
                .or_insert(0);
            *generation = generation.wrapping_add(1);
            *generation
        };
        let manager = self.manager.clone();
        let timeout = super::tables::TABLE_IO_TIMEOUT;
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let tables = tokio::time::timeout(
                    timeout,
                    database::list_tables(&manager, session_id),
                )
                .await
                .map_err(|_| "Loading database objects timed out.".to_string())??;
                let objects = tokio::time::timeout(
                    timeout,
                    database::list_schema_objects(&manager, session_id),
                )
                .await
                .map_err(|_| "Loading database objects timed out.".to_string())??;
                let metadata = tokio::time::timeout(
                    timeout,
                    database::list_database_metadata(&manager, session_id),
                )
                .await
                .map_err(|_| "Loading database objects timed out.".to_string())??;
                let columns = tokio::time::timeout(
                    timeout,
                    database::list_column_catalog(&manager, session_id),
                )
                .await
                .map_err(|_| "Loading database objects timed out.".to_string())??;
                Ok::<_, String>((tables, objects, metadata, columns))
            },
            move |this, cx, result| {
                if this.workspace.catalog_generations.get(&session_id).copied() != Some(generation) {
                    return;
                }
                let ids = this.workspace.tabs
                    .iter()
                    .filter(|tab| {
                        tab.connection
                            .as_ref()
                            .is_some_and(|connection| connection.session_id == session_id)
                    })
                    .map(|tab| tab.id)
                    .collect::<Vec<_>>();
                for tab_id in &ids {
                    if let Some(index) = this.tab_index(*tab_id) {
                        this.workspace.tabs[index].catalog_loading = false;
                    }
                }
                match result {
                    Ok((tables, objects, metadata, columns)) => {
                        let snapshot = Arc::new(CatalogSnapshot::new(
                            tables,
                            objects,
                            metadata,
                            columns,
                        ));
                        let object_count = snapshot.schema_objects.len();
                        for same_session_id in ids {
                            let Some(index) = this.tab_index(same_session_id) else {
                                continue;
                            };
                            // Keep the explorer expansion state across refreshes.
                            this.workspace.tabs[index].set_catalog(Arc::clone(&snapshot));
                            if let TabBody::Erd(erd) = &mut this.workspace.tabs[index].body {
                                // Keep the current diagram and viewport visible while
                                // relationships reload after a catalog refresh.
                                erd.stale = true;
                            }
                            let mut removed = None;
                            if let TabBody::Table(table) = &mut this.workspace.tabs[index].body {
                                if !snapshot.has_table(&table.schema, &table.table) {
                                    let had_content = table.page.is_some()
                                        || !table.staged.is_empty()
                                        || table.diagram_metadata_loaded
                                        || !table.foreign_keys.is_empty();
                                    table.page = None;
                                    table.page_cursor = None;
                                    table.page_cursor_history.clear();
                                    table.staged.clear();
                                    table.selected_keys.clear();
                                    table.total_rows_cache = None;
                                    table.foreign_keys.clear();
                                    table.foreign_keys_revision =
                                        table.foreign_keys_revision.wrapping_add(1);
                                    table.indexes.clear();
                                    table.diagram_metadata_loaded = false;
                                    table.loading = false;
                                    table.cancelling = false;
                                    table.operation_id = None;
                                    table.load_sequence = table.load_sequence.wrapping_add(1);
                                    if had_content {
                                        removed = Some(format!(
                                            "{}.{} no longer exists in the database.",
                                            table.schema, table.table
                                        ));
                                    }
                                }
                            }
                            if let Some(message) = removed {
                                this.workspace.tabs[index].notice = message;
                            }
                        }
                        this.workspace.status = format!("{object_count} objects.");
                    }
                    Err(error) => {
                        log::error!("database object load failed on session {session_id}: {error}");
                        if database::is_connection_lost(&error) {
                            this.mark_connection_lost(
                                session_id,
                                "Connection lost while loading database objects. Reconnect to continue.",
                                cx,
                            );
                        } else {
                            for tab_id in ids {
                                if let Some(index) = this.tab_index(tab_id) {
                                    this.workspace.tabs[index].notice = error.clone();
                                }
                            }
                        }
                    }
                }
                // Table pages use try_lock and fail fast while the catalog
                // task owns the session. Start only the focused table after
                // this task releases it; every other tab loads on activation.
                if let Some(active) = this.pane_active_id(this.workspace.focus) {
                    this.ensure_table_page(active, cx);
                    this.ensure_erd_metadata(active, cx);
                } else {
                    this.ensure_table_page(tab_id, cx);
                    this.ensure_erd_metadata(tab_id, cx);
                }
                this.resume_diagram_metadata(session_id, cx);
                cx.notify();
            },
        );
    }

    pub(crate) fn refresh_tables(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.load_tables(tab_id, cx);
        cx.notify();
    }

    /// Reload catalogs for live sessions that are idle. Called when the window
    /// regains focus because another process may have migrated the database
    /// without going through a Koyo query.
    pub(crate) fn refresh_idle_catalogs(&mut self, cx: &mut Context<Self>) {
        let mut sessions = Vec::new();
        for tab in &self.workspace.tabs {
            let Some(connection) = &tab.connection else {
                continue;
            };
            let session_id = connection.session_id;
            if sessions.contains(&session_id)
                || self.session_is_busy(session_id)
                || self.session_transaction_open(session_id)
            {
                continue;
            }
            sessions.push(session_id);
        }
        for session_id in sessions {
            let Some(tab_id) = self.workspace.tabs.iter().find_map(|tab| {
                tab.connection
                    .as_ref()
                    .filter(|connection| connection.session_id == session_id)
                    .map(|_| tab.id)
            }) else {
                continue;
            };
            self.load_tables(tab_id, cx);
        }
    }

    pub(crate) fn set_expanded(
        &mut self,
        tab_id: u64,
        schema: String,
        expanded: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if expanded {
            self.workspace.tabs[index].expanded.insert(schema);
        } else {
            self.workspace.tabs[index].expanded.remove(&schema);
        }
        cx.notify();
    }

    pub(crate) fn set_all_expanded(&mut self, tab_id: u64, expanded: bool, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if !expanded {
            self.workspace.tabs[index].expanded.clear();
            cx.notify();
            return;
        }

        let mut keys = BTreeSet::new();
        keys.insert("Schemas".to_string());
        for object in &self.workspace.tabs[index].catalog.schema_objects {
            keys.insert(object.schema.clone());
            keys.insert(format!("{}/{:?}", object.schema, object.kind));
        }
        for group in &self.workspace.tabs[index].catalog.metadata_groups {
            keys.insert(format!("group:{}", group.name));
        }
        self.workspace.tabs[index].expanded = keys;
        cx.notify();
    }
}
