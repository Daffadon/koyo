use std::collections::BTreeSet;
use std::sync::Arc;

use gpui_kit::prelude::*;
use koyo_core::database;
use koyo_core::models::{ColumnCatalogEntry, MetadataGroup, SchemaObject, TableSummary};

use crate::app::*;

impl KoyoApp {
    pub(crate) fn load_tables(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.tabs[index].connection.clone() else {
            return;
        };
        let session_id = connection.session_id;
        let ids = self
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
                self.tabs[index].catalog_loading = true;
            }
        }
        let generation = {
            let generation = self.catalog_generations.entry(session_id).or_insert(0);
            *generation = generation.wrapping_add(1);
            *generation
        };
        let manager = self.manager.clone();
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let tables: Vec<TableSummary> = database::list_tables(&manager, session_id).await?;
                let objects: Vec<SchemaObject> =
                    database::list_schema_objects(&manager, session_id).await?;
                let metadata: Vec<MetadataGroup> =
                    database::list_database_metadata(&manager, session_id).await?;
                let columns: Vec<ColumnCatalogEntry> =
                    database::list_column_catalog(&manager, session_id).await?;
                Ok::<_, String>((tables, objects, metadata, columns))
            },
            move |this, cx, result| {
                if this.catalog_generations.get(&session_id).copied() != Some(generation) {
                    return;
                }
                let ids = this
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
                    if let Some(index) = this.tab_index(*tab_id) {
                        this.tabs[index].catalog_loading = false;
                    }
                }
                match result {
                    Ok((tables, objects, metadata, columns)) => {
                        let snapshot = Arc::new(CatalogSnapshot {
                            tables,
                            schema_objects: objects,
                            metadata_groups: metadata,
                            columns,
                        });
                        let object_count = snapshot.schema_objects.len();
                        for same_session_id in ids {
                            let Some(index) = this.tab_index(same_session_id) else {
                                continue;
                            };
                            // Keep the explorer expansion state across refreshes.
                            this.tabs[index].catalog = Arc::clone(&snapshot);
                            if let TabBody::Query(query) = &mut this.tabs[index].body {
                                query.completion.borrow_mut().replace(
                                    &snapshot.tables,
                                    &snapshot.schema_objects,
                                    &snapshot.columns,
                                );
                            }
                        }
                        this.status = format!("{object_count} objects.");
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
                                    this.tabs[index].notice = error.clone();
                                }
                            }
                        }
                    }
                }
                // Table pages use try_lock and fail fast while the catalog
                // task owns the session. Start only the focused table after
                // this task releases it; every other tab loads on activation.
                if let Some(active) = this.pane_active_id(this.focus) {
                    this.ensure_table_page(active, cx);
                } else {
                    this.ensure_table_page(tab_id, cx);
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn refresh_tables(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        self.load_tables(tab_id, cx);
        cx.notify();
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
            self.tabs[index].expanded.insert(schema);
        } else {
            self.tabs[index].expanded.remove(&schema);
        }
        cx.notify();
    }

    pub(crate) fn set_all_expanded(&mut self, tab_id: u64, expanded: bool, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if !expanded {
            self.tabs[index].expanded.clear();
            cx.notify();
            return;
        }

        let mut keys = BTreeSet::new();
        keys.insert("Schemas".to_string());
        for object in &self.tabs[index].catalog.schema_objects {
            keys.insert(object.schema.clone());
            keys.insert(format!("{}/{:?}", object.schema, object.kind));
        }
        for group in &self.tabs[index].catalog.metadata_groups {
            keys.insert(format!("group:{}", group.name));
        }
        self.tabs[index].expanded = keys;
        cx.notify();
    }
}
