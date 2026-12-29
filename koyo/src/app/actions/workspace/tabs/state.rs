use super::super::*;

impl KoyoApp {
    pub(crate) fn schedule_editor_persist(&mut self, cx: &mut Context<Self>) {
        // Dropping the previous debounce task cancels it.
        self.workspace.editor_persist_task.take();
        self.workspace.editor_persist_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_secs(1))
                .await;
            let _ = this.update(cx, |this, cx| {
                this.persist_state(cx);
                cx.notify();
            });
        }));
    }

    pub(crate) fn tab_index(&self, tab_id: u64) -> Option<usize> {
        self.workspace.tabs.iter().position(|tab| tab.id == tab_id)
    }

    pub(crate) fn pane_tab_ids(&self, pane: Pane) -> &[u64] {
        match pane {
            Pane::Primary => &self.workspace.primary_tabs,
            Pane::Secondary => &self.workspace.secondary_tabs,
        }
    }

    pub(crate) fn tab_scroll(&self, pane: Pane) -> &ScrollHandle {
        match pane {
            Pane::Primary => &self.workspace.primary_tab_scroll,
            Pane::Secondary => &self.workspace.secondary_tab_scroll,
        }
    }

    pub(crate) fn reveal_active_tab(&self, pane: Pane) {
        self.tab_scroll(pane)
            .scroll_to_item(self.pane_selected(pane));
    }

    pub(crate) fn pane_selected(&self, pane: Pane) -> usize {
        let active = match pane {
            Pane::Primary => self.workspace.primary_active,
            Pane::Secondary => self.workspace.secondary_active,
        };
        self.pane_tab_ids(pane)
            .iter()
            .position(|id| *id == active)
            .unwrap_or(0)
    }

    pub(crate) fn pane_active_id(&self, pane: Pane) -> Option<u64> {
        let id = match pane {
            Pane::Primary => self.workspace.primary_active,
            Pane::Secondary if self.workspace.split.is_some() => self.workspace.secondary_active,
            Pane::Secondary => 0,
        };
        (id != 0 && self.tab_index(id).is_some()).then_some(id)
    }

    pub(crate) fn pane_index(&self, pane: Pane) -> Option<usize> {
        self.pane_active_id(pane).and_then(|id| self.tab_index(id))
    }

    pub(crate) fn focused_index(&self) -> Option<usize> {
        self.pane_index(self.workspace.focus)
            .or_else(|| self.pane_index(Pane::Primary))
    }

    pub(crate) fn sidebar_index(&self) -> Option<usize> {
        self.workspace
            .sidebar_tab
            .and_then(|id| self.tab_index(id))
            .or_else(|| self.focused_index())
    }

    pub(crate) fn focus_pane(&mut self, pane: Pane, cx: &mut Context<Self>) {
        if self.pane_index(pane).is_some() && self.workspace.focus != pane {
            self.workspace.focus = pane;
            self.persist_state(cx);
            cx.notify();
        }
    }

    pub(crate) fn add_tab(&mut self, tab: Tab, pane: Pane) -> u64 {
        let id = tab.id;
        self.workspace.tabs.push(tab);
        let pane = if pane == Pane::Secondary && self.workspace.split.is_none() {
            Pane::Primary
        } else {
            pane
        };
        match pane {
            Pane::Primary => {
                self.workspace.primary_tabs.push(id);
                self.workspace.primary_active = id;
            }
            Pane::Secondary => {
                self.workspace.secondary_tabs.push(id);
                self.workspace.secondary_active = id;
            }
        }
        self.reveal_active_tab(pane);
        let source_live = self
            .workspace
            .sidebar_tab
            .and_then(|tab_id| self.tab_index(tab_id))
            .is_some_and(|index| self.workspace.tabs[index].connection.is_some());
        if !source_live {
            self.workspace.sidebar_tab = Some(id);
        }
        id
    }

    pub(crate) fn duplicate_tab(
        &mut self,
        source_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        enum DuplicateBody {
            Query {
                sql: String,
                starter: SharedString,
                result_view: ResultView,
            },
            Table {
                schema: String,
                table: String,
                page_limit: u32,
                mode: TableMode,
                foreign_keys: Vec<koyo_core::models::ForeignKeyInfo>,
                indexes: Vec<koyo_core::models::TableIndexInfo>,
                diagram_metadata_loaded: bool,
                diagram_zoom: f32,
                diagram_pan: (f32, f32),
                page: Option<koyo_core::models::TablePage>,
                page_cursor: Option<Vec<Option<String>>>,
                page_cursor_history: Vec<(u32, Option<Vec<Option<String>>>)>,
                total_rows_cache: Option<u64>,
                filters: Vec<koyo_core::models::TableFilter>,
                filter_text: String,
                sort: Option<koyo_core::models::TableSort>,
                column_widths: Vec<f32>,
            },
            Erd {
                graph: Option<ErdGraph>,
                zoom: f32,
                pan: (f32, f32),
            },
        }

        let Some(index) = self.tab_index(source_id) else {
            return self.make_query_tab(None, window, cx);
        };
        let source = &self.workspace.tabs[index];
        let profile = source.profile.clone();
        let connection = source.connection.clone();
        let catalog = Arc::clone(&source.catalog);
        let expanded = source.expanded.clone();
        let title = source.title.clone();
        let body = match &source.body {
            TabBody::Query(query) => DuplicateBody::Query {
                sql: query.editor.read(cx).value().to_string(),
                starter: query.starter.clone(),
                result_view: query.result_view,
            },
            TabBody::Table(table) => DuplicateBody::Table {
                schema: table.schema.clone(),
                table: table.table.clone(),
                page_limit: table.page_limit,
                mode: table.mode,
                foreign_keys: table.foreign_keys.clone(),
                indexes: table.indexes.clone(),
                diagram_metadata_loaded: table.diagram_metadata_loaded,
                diagram_zoom: table.diagram_zoom,
                diagram_pan: table.diagram_pan,
                page: table.page.clone(),
                page_cursor: table.page_cursor.clone(),
                page_cursor_history: table.page_cursor_history.clone(),
                total_rows_cache: table.total_rows_cache,
                filters: table.filters.clone(),
                filter_text: table.filter_input.read(cx).value().to_string(),
                sort: table.sort.clone(),
                column_widths: table.column_widths.clone(),
            },
            TabBody::Erd(erd) => DuplicateBody::Erd {
                graph: erd.graph.clone(),
                zoom: erd.zoom,
                pan: erd.pan,
            },
        };

        let mut tab = match body {
            DuplicateBody::Query {
                sql,
                starter,
                result_view,
            } => {
                let mut tab = self.make_query_tab(profile, window, cx);
                if let TabBody::Query(query) = &mut tab.body {
                    query.editor.update(cx, |editor, cx| {
                        editor.set_value(sql, window, cx);
                    });
                    query.starter = starter;
                    query.result_view = result_view;
                }
                tab
            }
            DuplicateBody::Table {
                schema,
                table,
                page_limit,
                mode,
                foreign_keys,
                indexes,
                diagram_metadata_loaded,
                diagram_zoom,
                diagram_pan,
                page,
                page_cursor,
                page_cursor_history,
                total_rows_cache,
                filters,
                filter_text,
                sort,
                column_widths,
            } => {
                let Some(profile) = profile else {
                    return self.make_query_tab(None, window, cx);
                };
                let mut tab = self.make_table_tab(profile, schema, table, window, cx);
                if let TabBody::Table(table) = &mut tab.body {
                    table.page_limit = page_limit;
                    table.mode = mode;
                    table.foreign_keys_revision = table.foreign_keys_revision.wrapping_add(1);
                    table.foreign_keys = foreign_keys;
                    table.foreign_keys_loading = false;
                    table.indexes = indexes;
                    table.diagram_metadata_loaded = diagram_metadata_loaded;
                    table.diagram_zoom = diagram_zoom;
                    table.diagram_pan = diagram_pan;
                    table.page = page;
                    table.page_cursor = page_cursor;
                    table.page_cursor_history = page_cursor_history;
                    table.total_rows_cache = total_rows_cache;
                    table.filters = filters;
                    table.filter_input.update(cx, |input, cx| {
                        input.set_value(filter_text, window, cx);
                    });
                    table.sort = sort;
                    table.column_widths = column_widths;
                    table.loading = false;
                }
                tab
            }
            DuplicateBody::Erd { graph, zoom, pan } => {
                let mut tab = self.make_erd_tab(profile, window, cx);
                if let TabBody::Erd(erd) = &mut tab.body {
                    erd.graph = graph;
                    erd.zoom = zoom;
                    erd.pan = pan;
                }
                tab
            }
        };
        tab.title = title;
        tab.connection = connection;
        tab.set_catalog(catalog);
        tab.expanded = expanded;
        tab.connecting = false;
        tab.notice.clear();
        tab
    }
}
