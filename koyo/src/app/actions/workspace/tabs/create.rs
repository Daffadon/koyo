use gpui_kit::component::input::InputEvent;

use super::super::*;

impl KoyoApp {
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
        cx.subscribe(&editor, move |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                if this.reset_query_diagnosis(id) {
                    cx.notify();
                }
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
                last_sql: None,
                cached_json_result: RefCell::new(None),
                active_result: 0,
                result_view: ResultView::Table,
                json_pretty: false,
                diagnosis: None,
                diagnosis_generation: 0,
                diagnosis_stop: None,
                error: String::new(),
                running: false,
                cancelling: false,
                operation_id: None,
                duration_ms: None,
                memory_bytes: None,
                results_collapsed: false,
                pending_run: false,
                definition_kind: None,
                definition_target: None,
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
                foreign_keys_revision: 0,
                diagram_layout_cache: std::cell::RefCell::new(None),
                foreign_keys_loading: false,
                indexes: Vec::new(),
                diagram_metadata_loaded: false,
                diagram_generation: 0,
                diagram_zoom: 1.0,
                diagram_pan: (crate::app::ERD_MARGIN, crate::app::ERD_MARGIN),
                diagram_pan_last: None,
                diagram_viewport: std::rc::Rc::new(std::cell::Cell::new(None)),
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
}
