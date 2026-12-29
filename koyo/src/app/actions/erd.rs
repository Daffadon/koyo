use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::SessionManager;
use koyo_core::database;
use koyo_core::models::{ConnectionProfile, SchemaObjectKind};
use uuid::Uuid;

use super::notifications::ToastCategory;
use crate::app::*;

const ERD_IO_TIMEOUT: Duration = Duration::from_secs(30);
const MIN_ERD_ZOOM: f32 = 0.25;
const MAX_ERD_ZOOM: f32 = 2.5;

/// Load non-primary unique indexes for the ERD's tables so single-column vs
/// composite uniqueness can be shown and one-to-one relationships told apart
/// from one-to-many. Best effort: index permission errors just fall back to the
/// primary-key heuristic.
async fn load_erd_unique_indexes(
    manager: Arc<SessionManager>,
    session_id: Uuid,
    tables: &[(String, String)],
) -> Vec<ErdUniqueIndex> {
    let mut tasks = tokio::task::JoinSet::new();
    for (schema, table) in tables {
        let manager = Arc::clone(&manager);
        let schema = schema.clone();
        let table = table.clone();
        tasks.spawn(async move {
            let indexes = database::list_indexes(&manager, session_id, &schema, &table).await;
            (schema, table, indexes)
        });
    }
    let mut unique_indexes = Vec::new();
    while let Some(joined) = tasks.join_next().await {
        let Ok((schema, table, indexes)) = joined else {
            continue;
        };
        let Ok(indexes) = indexes else {
            continue;
        };
        for index in indexes {
            if index.unique && !index.primary && !index.columns.is_empty() {
                unique_indexes.push(ErdUniqueIndex {
                    schema: schema.clone(),
                    table: table.clone(),
                    columns: index.columns,
                });
            }
        }
    }
    unique_indexes
}

impl KoyoApp {
    pub(crate) fn make_erd_tab(
        &mut self,
        profile: Option<ConnectionProfile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Tab {
        let id = self.workspace.next_tab_id;
        self.workspace.next_tab_id += 1;
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search tables to focus..."));
        cx.subscribe(
            &search,
            move |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => cx.notify(),
                InputEvent::PressEnter { .. } => this.focus_first_erd_search_match(id, cx),
                _ => {}
            },
        )
        .detach();
        Tab {
            id,
            title: erd_tab_title(profile.as_ref()),
            profile,
            connection: None,
            catalog: Arc::default(),
            expanded: BTreeSet::new(),
            notice: String::new(),
            connecting: false,
            connection_attempt: None,
            joined_connect_previous: None,
            catalog_loading: false,
            pending_starter: None,
            body: TabBody::Erd(ErdTab::new(search)),
        }
    }

    /// Open (or focus) the connection-wide ERD tab in the active pane.
    pub(crate) fn open_erd_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(source_index) = self.sidebar_index() else {
            return;
        };
        let source = &self.workspace.tabs[source_index];
        let Some(profile) = source.profile.clone() else {
            self.workspace.status = "Open a connection before viewing its ERD.".into();
            cx.notify();
            return;
        };
        let connection = source.connection.clone();
        let catalog = Arc::clone(&source.catalog);
        let expanded = source.expanded.clone();
        let target_pane = self.workspace.focus;

        let existing = self
            .pane_tab_ids(target_pane)
            .iter()
            .copied()
            .find(|tab_id| {
                self.tab_index(*tab_id).is_some_and(|index| {
                    let tab = &self.workspace.tabs[index];
                    matches!(tab.body, TabBody::Erd(_))
                        && tab.profile.as_ref().map(|profile| profile.id) == Some(profile.id)
                })
            });
        if let Some(tab_id) = existing {
            if let Some(order) = self
                .pane_tab_ids(target_pane)
                .iter()
                .position(|id| *id == tab_id)
            {
                self.switch_tab(target_pane, order, window, cx);
            }
            if let Some(index) = self.tab_index(tab_id) {
                if let Some(connection) = connection {
                    let same_session = self.workspace.tabs[index]
                        .connection
                        .as_ref()
                        .map(|current| current.session_id)
                        == Some(connection.session_id);
                    if !same_session {
                        self.workspace.tabs[index].connection = Some(connection);
                        self.workspace.tabs[index].connecting = false;
                        self.workspace.tabs[index].connection_attempt = None;
                        self.workspace.tabs[index].profile = Some(profile.clone());
                        self.workspace.tabs[index].set_catalog(Arc::clone(&catalog));
                        if let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body {
                            erd.clear_graph();
                        }
                    } else if self.workspace.tabs[index].catalog.tables.is_empty()
                        && !catalog.tables.is_empty()
                    {
                        self.workspace.tabs[index].set_catalog(Arc::clone(&catalog));
                    }
                }
            }
            self.ensure_erd_metadata(tab_id, cx);
            self.focus_tab(tab_id, window, cx);
            self.persist_state(cx);
            cx.notify();
            return;
        }

        let mut tab = self.make_erd_tab(Some(profile.clone()), window, cx);
        tab.connection = connection;
        tab.connecting = false;
        tab.set_catalog(catalog);
        tab.expanded = expanded;
        let tab_id = self.add_tab(tab, target_pane);
        self.attach_profile_session(profile.id, tab_id, cx);
        self.ensure_erd_metadata(tab_id, cx);
        self.focus_pane(target_pane, cx);
        self.focus_tab(tab_id, window, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn ensure_erd_metadata(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(session_id) = self.workspace.tabs[index]
            .connection
            .as_ref()
            .map(|connection| connection.session_id)
        else {
            return;
        };
        let needs_catalog = {
            let TabBody::Erd(erd) = &self.workspace.tabs[index].body else {
                return;
            };
            if erd.loading || (erd.graph.is_some() && !erd.stale) {
                return;
            }
            self.workspace.tabs[index].catalog.tables.is_empty()
                && self.workspace.tabs[index].catalog.schema_objects.is_empty()
        };
        if self.workspace.tabs.iter().any(|tab| {
            tab.catalog_loading
                && tab
                    .connection
                    .as_ref()
                    .is_some_and(|connection| connection.session_id == session_id)
        }) {
            return;
        }
        if self.session_is_busy(session_id) {
            return;
        }
        if needs_catalog {
            self.load_tables(tab_id, cx);
            return;
        }
        self.load_erd_metadata(tab_id, cx);
    }

    pub(crate) fn load_erd_metadata(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            return;
        };
        let session_id = connection.session_id;
        if self.session_is_busy(session_id) {
            return;
        }
        let catalog = Arc::clone(&self.workspace.tabs[index].catalog);
        let generation = {
            let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body else {
                return;
            };
            if erd.loading {
                return;
            }
            erd.loading = true;
            erd.error.clear();
            erd.generation = erd.generation.wrapping_add(1);
            erd.generation
        };
        let manager = self.manager.clone();
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let mut tables = BTreeSet::new();
                for table in &catalog.tables {
                    tables.insert((table.schema.clone(), table.name.clone()));
                }
                for object in &catalog.schema_objects {
                    if matches!(
                        object.kind,
                        SchemaObjectKind::Table | SchemaObjectKind::View
                    ) {
                        tables.insert((object.schema.clone(), object.name.clone()));
                    }
                }
                let tables = tables.into_iter().collect::<Vec<_>>();
                let foreign_keys = if tables.is_empty() {
                    Vec::new()
                } else {
                    tokio::time::timeout(
                        ERD_IO_TIMEOUT,
                        database::list_all_foreign_keys(&manager, session_id),
                    )
                    .await
                    .map_err(|_| "Loading relationships timed out.".to_string())??
                };
                let unique_indexes = if tables.is_empty() {
                    Vec::new()
                } else {
                    match tokio::time::timeout(
                        ERD_IO_TIMEOUT,
                        load_erd_unique_indexes(manager, session_id, &tables),
                    )
                    .await
                    {
                        Ok(indexes) => indexes,
                        Err(_) => Vec::new(),
                    }
                };
                Ok::<_, String>(ErdGraph {
                    tables,
                    foreign_keys,
                    unique_indexes,
                })
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    return;
                };
                if this.workspace.tabs[index]
                    .connection
                    .as_ref()
                    .map(|connection| connection.session_id)
                    != Some(session_id)
                {
                    return;
                }
                let catalog_columns = this.workspace.tabs[index].catalog.columns.clone();
                let mut auto_fit = None;
                let error = if let TabBody::Erd(erd) = &mut this.workspace.tabs[index].body {
                    if erd.generation != generation {
                        return;
                    }
                    erd.loading = false;
                    match result {
                        Ok(graph) => {
                            let first_load = erd.graph.is_none();
                            if erd
                                .selected
                                .as_ref()
                                .is_some_and(|focus| !graph.tables.contains(focus))
                            {
                                erd.selected = None;
                            }
                            erd.graph = Some(graph.clone());
                            erd.graph_revision = erd.graph_revision.wrapping_add(1);
                            erd.stale = false;
                            erd.error.clear();
                            if first_load && let Some((_, _, width, height)) = erd.viewport.get() {
                                let layout = build_erd_layout(&graph, &catalog_columns);
                                if let Some((zoom, pan_x, pan_y)) =
                                    fit_erd_transform(&layout, width, height)
                                {
                                    auto_fit = Some((zoom, pan_x, pan_y));
                                }
                            }
                            None
                        }
                        Err(error) => {
                            erd.error = error.clone();
                            Some(error)
                        }
                    }
                } else {
                    None
                };
                if let (Some((zoom, pan_x, pan_y)), TabBody::Erd(erd)) =
                    (auto_fit, &mut this.workspace.tabs[index].body)
                {
                    erd.zoom = zoom;
                    erd.pan = (pan_x, pan_y);
                }
                if let Some(error) = error {
                    if database::is_connection_lost(&error) {
                        this.mark_connection_lost(
                            session_id,
                            "Connection lost while loading relationships. Reconnect to continue.",
                            cx,
                        );
                    } else {
                        this.workspace.tabs[index].notice = error;
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn refresh_erd_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if erd.loading {
            return;
        }
        self.load_tables(tab_id, cx);
    }

    pub(crate) fn begin_erd_pan(
        &mut self,
        tab_id: u64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body {
            erd.pan_last = Some((f32::from(position.x), f32::from(position.y)));
        }
        cx.notify();
    }

    pub(crate) fn drag_erd_pan(
        &mut self,
        tab_id: u64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let Some((last_x, last_y)) = erd.pan_last else {
            return;
        };
        let x = f32::from(position.x);
        let y = f32::from(position.y);
        erd.pan.0 += x - last_x;
        erd.pan.1 += y - last_y;
        erd.pan_last = Some((x, y));
        cx.notify();
    }

    pub(crate) fn end_erd_pan(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body {
            erd.pan_last = None;
        }
        cx.notify();
    }

    pub(crate) fn pan_erd(
        &mut self,
        tab_id: u64,
        delta_x: f32,
        delta_y: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body else {
            return;
        };
        erd.pan.0 += delta_x;
        erd.pan.1 += delta_y;
        cx.notify();
    }

    pub(crate) fn zoom_erd(
        &mut self,
        tab_id: u64,
        factor: f32,
        anchor: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let old_zoom = erd.zoom.clamp(MIN_ERD_ZOOM, MAX_ERD_ZOOM);
        let new_zoom = (old_zoom * factor).clamp(MIN_ERD_ZOOM, MAX_ERD_ZOOM);
        if (new_zoom - old_zoom).abs() < f32::EPSILON {
            return;
        }
        let anchor = anchor.or_else(|| {
            erd.viewport
                .get()
                .map(|(_, _, width, height)| (width * 0.5, height * 0.5))
        });
        if let Some((anchor_x, anchor_y)) = anchor {
            let ratio = new_zoom / old_zoom;
            erd.pan.0 = anchor_x - (anchor_x - erd.pan.0) * ratio;
            erd.pan.1 = anchor_y - (anchor_y - erd.pan.1) * ratio;
        }
        erd.zoom = new_zoom;
        cx.notify();
    }

    pub(crate) fn fit_erd(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Erd(erd) = &self.workspace.tabs[index].body else {
            return;
        };
        let Some(graph) = erd.graph.as_ref() else {
            return;
        };
        let Some((_, _, width, height)) = erd.viewport.get() else {
            return;
        };
        let layout = build_erd_layout(graph, &self.workspace.tabs[index].catalog.columns);
        let Some((zoom, pan_x, pan_y)) = fit_erd_transform(&layout, width, height) else {
            return;
        };
        if let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body {
            erd.zoom = zoom;
            erd.pan = (pan_x, pan_y);
        }
        cx.notify();
    }

    pub(crate) fn export_erd_drawio(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let catalog = Arc::clone(&self.workspace.tabs[index].catalog);
        let (graph, selected) = {
            let TabBody::Erd(erd) = &self.workspace.tabs[index].body else {
                return;
            };
            let Some(graph) = erd.graph.as_ref() else {
                return;
            };
            (graph.clone(), erd.selected.clone())
        };
        let effective = match selected.as_ref() {
            Some(focus) => focus_erd_graph(&graph, focus),
            None => graph,
        };
        let layout = build_erd_layout(&effective, &catalog.columns);
        let title = match selected.as_ref() {
            Some((schema, table)) if !schema.is_empty() => format!("{schema}.{table}"),
            Some((_, table)) => table.clone(),
            None => "ERD".to_string(),
        };
        let xml = erd_drawio_xml(&layout, &title);
        // Run the native save dialog off the UI thread; the modal dialog pumps
        // window messages, and a background task completing inside the click
        // handler would panic on a reentrant App borrow.
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let Some(handle) = rfd::AsyncFileDialog::new()
                    .add_filter("draw.io diagram", &["drawio"])
                    .set_file_name("erd.drawio")
                    .save_file()
                    .await
                else {
                    return Ok(None);
                };
                let path = handle.path().to_path_buf();
                let path = if path.extension().is_none() {
                    path.with_extension("drawio")
                } else {
                    path
                };
                write_private_export(&path, xml.as_bytes()).map(|()| Some(path))
            },
            move |this, cx, result: Result<Option<PathBuf>, String>| match result {
                Ok(Some(path)) => {
                    if let Some(index) = this.tab_index(tab_id) {
                        let message = format!("Exported diagram to {}.", path.display());
                        this.workspace.tabs[index].notice = message;
                    }
                    let file_name = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("draw.io");
                    this.push_toast(
                        ToastCategory::Exports,
                        tab_id.to_string(),
                        Notification::success(format!("Saved {file_name}.")).title("draw.io ready"),
                        cx,
                    );
                    cx.notify();
                }
                Ok(None) => {}
                Err(error) => {
                    log::error!("draw.io export failed: {error}");
                    if let Some(index) = this.tab_index(tab_id) {
                        let message = format!("draw.io export failed: {error}");
                        this.workspace.tabs[index].notice = message;
                    }
                    this.push_toast(
                        ToastCategory::Exports,
                        tab_id.to_string(),
                        Notification::error("Export failed. See the tab for details.")
                            .title("draw.io failed")
                            .autohide(false),
                        cx,
                    );
                    cx.notify();
                }
            },
        );
    }

    pub(crate) fn select_erd_table(
        &mut self,
        tab_id: u64,
        table: Option<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let catalog = Arc::clone(&self.workspace.tabs[index].catalog);
        let TabBody::Erd(erd) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if erd.selected == table {
            return;
        }
        erd.selected = table;
        if let Some(graph) = erd.graph.as_ref() {
            let layout = if let Some(focus) = erd.selected.as_ref() {
                let focused = focus_erd_graph(graph, focus);
                build_erd_layout(&focused, &catalog.columns)
            } else {
                build_erd_layout(graph, &catalog.columns)
            };
            if let Some((_, _, width, height)) = erd.viewport.get()
                && let Some((zoom, pan_x, pan_y)) = fit_erd_transform(&layout, width, height)
            {
                erd.zoom = zoom;
                erd.pan = (pan_x, pan_y);
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_erd_table_selection(
        &mut self,
        tab_id: u64,
        table: (String, String),
        cx: &mut Context<Self>,
    ) {
        let next = {
            let Some(index) = self.tab_index(tab_id) else {
                return;
            };
            let TabBody::Erd(erd) = &self.workspace.tabs[index].body else {
                return;
            };
            if erd.selected.as_ref() == Some(&table) {
                None
            } else {
                Some(table)
            }
        };
        self.select_erd_table(tab_id, next, cx);
    }

    pub(crate) fn clear_focused_erd_table(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(tab_id) = self.pane_active_id(self.workspace.focus) else {
            return false;
        };
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        let has_selection = matches!(
            &self.workspace.tabs[index].body,
            TabBody::Erd(erd) if erd.selected.is_some()
        );
        if !has_selection {
            return false;
        }
        self.select_erd_table(tab_id, None, cx);
        true
    }

    pub(crate) fn focus_active_erd_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.focused_index() else {
            return;
        };
        let search = match &self.workspace.tabs[index].body {
            TabBody::Erd(erd) if erd.graph.is_some() => erd.search_input.clone(),
            _ => return,
        };
        search.read(cx).focus_handle(cx).focus(window, cx);
    }

    pub(crate) fn focus_first_erd_search_match(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let first = {
            let TabBody::Erd(erd) = &self.workspace.tabs[index].body else {
                return;
            };
            let Some(graph) = erd.graph.as_ref() else {
                return;
            };
            let query = erd.search_input.read(cx).value().to_string();
            erd_search_matches(&graph.tables, &query).into_iter().next()
        };
        let Some(table) = first else {
            return;
        };
        self.choose_erd_search_result(tab_id, table, cx);
    }

    pub(crate) fn choose_erd_search_result(
        &mut self,
        tab_id: u64,
        table: (String, String),
        cx: &mut Context<Self>,
    ) {
        self.select_erd_table(tab_id, Some(table), cx);
        let search =
            self.tab_index(tab_id)
                .and_then(|index| match &self.workspace.tabs[index].body {
                    TabBody::Erd(erd) => Some(erd.search_input.clone()),
                    _ => None,
                });
        if let Some(search) = search {
            let _ = cx.update_window(self.window_handle, move |_, window, cx| {
                set_input(&search, "", window, cx);
            });
        }
        cx.notify();
    }
}
