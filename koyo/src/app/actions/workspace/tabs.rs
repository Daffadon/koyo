use gpui_kit::component::input::InputEvent;

use super::super::planning::{CloseSessionAction, close_session_action};
use super::*;

impl KoyoApp {
    fn schedule_editor_persist(&mut self, cx: &mut Context<Self>) {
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

    pub(super) fn duplicate_tab(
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
                page: Option<koyo_core::models::TablePage>,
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
                page: table.page.clone(),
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
                    query.completion.borrow_mut().replace(
                        &catalog.tables,
                        &catalog.schema_objects,
                        &catalog.columns,
                    );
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
                page,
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
                    table.foreign_keys = foreign_keys;
                    table.foreign_keys_loading = false;
                    table.indexes = indexes;
                    table.diagram_metadata_loaded = diagram_metadata_loaded;
                    table.page = page;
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
                let mut tab = self.make_erd_tab(profile);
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
        tab.catalog = catalog;
        tab.expanded = expanded;
        tab.connecting = false;
        tab.notice.clear();
        tab
    }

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

    pub(crate) fn make_query_tab(
        &mut self,
        profile: Option<ConnectionProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let id = self.workspace.next_tab_id;
        self.workspace.next_tab_id += 1;
        let engine = profile
            .as_ref()
            .map(|profile| profile.engine)
            .unwrap_or(Engine::Postgres);
        let starter = starter_sql(engine);
        let completion = Rc::new(RefCell::new(CompletionCatalog::default()));
        let editor = cx.new(|cx| {
            let mut editor = gpui_kit::component::input::EditorState::new(window, cx)
                .default_value(starter.clone());
            // The SQL grammar also colors `--` and `/* ... */` comments.
            editor.set_highlighter("sql", cx);
            editor
        });
        cx.subscribe(&editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_editor_persist(cx);
            }
        })
        .detach();
        let provider: Rc<dyn gpui_kit::base::input::CompletionProvider> =
            Rc::new(SqlCompletionProvider::new(completion.clone()));
        editor.update(cx, |editor, _| {
            let lsp = editor.lsp_mut();
            lsp.completion_provider = Some(provider);
            // Schema-qualified names routinely exceed 240 px; keep the full
            // identifier readable. The popup still clamps to the window edge.
            lsp.completion_menu.max_width = px(640.0);
        });

        let title = query_tab_title(profile.as_ref());
        Tab {
            id,
            title,
            profile,
            connection: None,
            catalog: Arc::default(),
            expanded: BTreeSet::new(),
            notice: String::new(),
            connecting: false,
            connection_attempt: None,
            catalog_loading: false,
            pending_starter: None,
            body: TabBody::Query(QueryTab {
                editor,
                completion,
                starter: starter.into(),
                output: None,
                cached_json_result: RefCell::new(None),
                active_result: 0,
                result_view: ResultView::Table,
                json_pretty: false,
                error: String::new(),
                running: false,
                cancelling: false,
                operation_id: None,
                duration_ms: None,
                results_collapsed: false,
                pending_run: false,
                definition_kind: None,
                result_column_widths: Vec::new(),
                result_resize_pointer_x: None,
                result_resize_column: None,
            }),
        }
    }

    pub(crate) fn make_table_tab(
        &mut self,
        profile: ConnectionProfile,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let id = self.workspace.next_tab_id;
        self.workspace.next_tab_id += 1;
        let filter_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Filter: column = value AND column2 contains text")
        });
        cx.observe(&filter_input, |_, _, cx| cx.notify()).detach();
        Tab {
            id,
            title: table_tab_title(&profile, &schema, &table),
            profile: Some(profile),
            connection: None,
            catalog: Arc::default(),
            expanded: BTreeSet::new(),
            notice: String::new(),
            connecting: true,
            connection_attempt: None,
            catalog_loading: false,
            pending_starter: None,
            body: TabBody::Table(TableTab {
                schema,
                table,
                page_limit: self.settings.page_limit,
                mode: TableMode::Data,
                foreign_keys: Vec::new(),
                foreign_keys_loading: false,
                indexes: Vec::new(),
                diagram_metadata_loaded: false,
                diagram_generation: 0,
                page: None,
                total_rows_cache: None,
                filters: Vec::new(),
                sort: None,
                staged: Vec::new(),
                selected_keys: BTreeSet::new(),
                loading: true,
                cancelling: false,
                operation_id: None,
                next_insert_id: 1,
                load_sequence: 0,
                filter_input,
                filter_error: String::new(),
                column_widths: Vec::new(),
                resize_pointer_x: None,
                resize_column: None,
                column_resized: false,
                exporting: false,
                export_generation: 0,
                export_abort: None,
            }),
        }
    }

    /// New SQL tabs use the connection selected in the explorer. With no live
    /// selection they stay empty until the user connects them.
    pub(crate) fn new_sql_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let source = self
            .sidebar_index()
            .and_then(|index| self.workspace.tabs.get(index))
            .map(|tab| {
                (
                    tab.profile.clone(),
                    tab.connection.clone(),
                    Arc::clone(&tab.catalog),
                )
            });
        let (profile, mut shared, mut catalog) = source.unwrap_or_default();
        if shared.is_none()
            && let Some(profile) = profile.clone()
        {
            if let Some((connection, live_catalog)) = self.connection_for_profile(&profile) {
                shared = Some(connection);
                catalog = live_catalog;
            }
        }
        let waiting = shared.is_none()
            && profile
                .as_ref()
                .is_some_and(|profile| self.profile_is_connecting(profile));
        let mut tab = self.make_query_tab(profile.clone(), window, cx);
        if let Some(connection) = shared.clone() {
            tab.connection = Some(connection);
            tab.connecting = false;
            tab.catalog = Arc::clone(&catalog);
            if let TabBody::Query(query) = &mut tab.body {
                query.completion.borrow_mut().replace(
                    &catalog.tables,
                    &catalog.schema_objects,
                    &catalog.columns,
                );
            }
        } else if waiting {
            tab.notice = "Waiting for the connection to finish.".into();
        }
        let tab_id = self.add_tab(tab, self.workspace.focus);
        if let Some(connection) = shared {
            let loading = self.workspace.tabs.iter().any(|tab| {
                tab.catalog_loading
                    && tab
                        .connection
                        .as_ref()
                        .is_some_and(|current| current.session_id == connection.session_id)
            });
            if !loading && catalog.tables.is_empty() {
                self.load_tables(tab_id, cx);
            }
        } else if let Some(profile) = profile
            && !waiting
        {
            self.connect_profile(profile.id, Some(tab_id), false, window, cx);
        }
        self.focus_tab(tab_id, window, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab_id) = self.pane_active_id(self.workspace.focus) else {
            return;
        };
        self.close_tab(tab_id, window, cx);
    }

    fn tab_close_needs_confirm(&self, tab_id: u64, cx: &App) -> bool {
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

    fn detach_tab_from_pane(&mut self, tab_id: u64) -> Option<Pane> {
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
        let Some(target_index) = self
            .pane_tab_ids(pane)
            .iter()
            .position(|id| *id == target_id)
        else {
            return;
        };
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

    pub(super) fn focus_active_tab(&self, window: &mut Window, cx: &mut Context<Self>) {
        match self.pane_active_id(self.workspace.focus) {
            Some(tab_id) => self.focus_tab(tab_id, window, cx),
            None => self.root_focus.focus(window, cx),
        }
    }

    /// A disconnected tab adopts a live session for its profile. One
    /// reconnect serves every pane and the shared explorer.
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
