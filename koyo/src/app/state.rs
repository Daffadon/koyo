use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::input::{EditorState, InputState, TextareaState};
use gpui_kit::component::text::TextViewState;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::dump::{DumpFormat, DumpScope};
use koyo_core::models::{
    ColumnCatalogEntry, ConnectionInfo, ConnectionProfile, Engine, ForeignKeyInfo, GridRow,
    MetadataGroup, QueryOutput, SchemaObject, SchemaObjectKind, TableFilter, TableIndexInfo,
    TablePage, TableSort, TableSummary,
};
use koyo_core::{ProfileStore, SessionManager};

use super::agent_bridge::AgentBridgeState;
use super::ai::{AiModel, AiModelPicker, AiProvider, AiReasoning, AiThread};
use super::completion::{CompletionCatalog, CompletionHandle};
use super::helpers::{
    ErdLayout, ErdUniqueIndex, QueryDiagnosis, build_erd_layout, build_table_diagram_layout,
    focus_erd_graph, table_erd_graph,
};
use super::parameters::{ParameterKey, Placeholder};
use super::settings::{
    NotificationPreferences, QueryHistoryEntry, SavedQuery, SettingsSection, SettingsStore,
    StateSaveQueue,
};
use super::sql_files::{SqlRunAction, SqlScriptFile};
use super::theme::ThemeChoice;
use super::updates::UpdateState;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;
use uuid::Uuid;

pub(crate) const DEFAULT_PAGE_LIMIT: u32 = 100;
pub(crate) const MIN_PAGE_LIMIT: u32 = 25;
pub(crate) const MAX_PAGE_LIMIT: u32 = 200;
pub(crate) const DEFAULT_QUERY_TIMEOUT_SECS: u64 = 600;
pub(crate) const MIN_QUERY_TIMEOUT_SECS: u64 = 30;
pub(crate) const MAX_QUERY_TIMEOUT_SECS: u64 = 3600;
pub(crate) const DEFAULT_HISTORY_LIMIT: usize = 100;
pub(crate) const MIN_HISTORY_LIMIT: usize = 10;
pub(crate) const MAX_HISTORY_LIMIT: usize = 1000;
pub(crate) const QUICK_OPEN_RESULT_LIMIT: usize = 100;
pub(crate) const DEFAULT_COLUMN_WIDTH: f32 = 170.0;
pub(crate) const RESULT_COLUMN_WIDTH: f32 = 180.0;
pub(crate) const MIN_COLUMN_WIDTH: f32 = 72.0;
pub(crate) const MAX_COLUMN_WIDTH: f32 = 640.0;
pub(crate) const DEFAULT_SIDEBAR_WIDTH: f32 = 300.0;
pub(crate) const MIN_SIDEBAR_WIDTH: f32 = 220.0;
pub(crate) const MAX_SIDEBAR_WIDTH: f32 = 520.0;
pub(crate) const DEFAULT_IDLE_POOL_SIZE: usize = 4;
pub(crate) const MAX_IDLE_POOL_SIZE: usize = 8;
pub(crate) const DEFAULT_IDLE_POOL_TTL_SECS: u64 = 300;
pub(crate) const MIN_IDLE_POOL_TTL_SECS: u64 = 30;
pub(crate) const MAX_IDLE_POOL_TTL_SECS: u64 = 3600;
pub(crate) const INACTIVE_CONNECTION_RECHECK: std::time::Duration =
    std::time::Duration::from_secs(180);

#[derive(Clone)]
pub(crate) struct StagedInsert {
    pub(crate) local_id: u64,
    pub(crate) values: BTreeMap<String, Option<String>>,
}

#[derive(Clone)]
pub(crate) enum StagedChange {
    Insert(StagedInsert),
    Update {
        key: Vec<Option<String>>,
        version: String,
        values: BTreeMap<String, Option<String>>,
        original: Vec<Option<String>>,
        truncated: Vec<bool>,
    },
    Delete {
        key: Vec<Option<String>>,
        version: String,
        original: Vec<Option<String>>,
        truncated: Vec<bool>,
    },
}

pub(crate) enum TabBody {
    Query(QueryTab),
    Table(TableTab),
    Erd(ErdTab),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct ErdGraph {
    pub(crate) tables: Vec<(String, String)>,
    pub(crate) foreign_keys: Vec<ForeignKeyInfo>,
    /// Non-primary unique indexes used for UQ badges and cardinality.
    pub(crate) unique_indexes: Vec<ErdUniqueIndex>,
}

pub(crate) struct ErdLayoutCache {
    catalog: usize,
    graph_revision: u64,
    selected: Option<(String, String)>,
    layout: Rc<ErdLayout>,
}

/// Connection-wide, read-only entity relationship canvas. It belongs to one
/// profile/session, not to a single table tab.
pub(crate) struct ErdTab {
    pub(crate) graph: Option<ErdGraph>,
    pub(crate) graph_revision: u64,
    pub(crate) layout_cache: RefCell<Option<ErdLayoutCache>>,
    pub(crate) loading: bool,
    pub(crate) stale: bool,
    pub(crate) error: String,
    pub(crate) generation: u64,
    pub(crate) zoom: f32,
    pub(crate) pan: (f32, f32),
    pub(crate) pan_last: Option<(f32, f32)>,
    pub(crate) selected: Option<(String, String)>,
    pub(crate) search_input: Entity<InputState>,
    pub(crate) viewport: Rc<Cell<Option<(f32, f32, f32, f32)>>>,
}

impl ErdTab {
    pub(crate) fn new(search_input: Entity<InputState>) -> Self {
        Self {
            graph: None,
            graph_revision: 0,
            layout_cache: RefCell::new(None),
            loading: false,
            stale: false,
            error: String::new(),
            generation: 0,
            zoom: 1.0,
            pan: (super::ERD_MARGIN, super::ERD_MARGIN),
            pan_last: None,
            selected: None,
            search_input,
            viewport: Rc::new(Cell::new(None)),
        }
    }

    pub(crate) fn clear_graph(&mut self) {
        self.graph = None;
        self.graph_revision = self.graph_revision.wrapping_add(1);
        self.layout_cache.borrow_mut().take();
        self.loading = false;
        self.stale = false;
        self.error.clear();
        self.selected = None;
        self.generation = self.generation.wrapping_add(1);
    }

    pub(crate) fn cached_layout(
        &self,
        graph: &ErdGraph,
        catalog: &Arc<CatalogSnapshot>,
    ) -> Rc<ErdLayout> {
        let catalog_key = Arc::as_ptr(catalog) as usize;
        if let Some(cache) = self.layout_cache.borrow().as_ref()
            && cache.catalog == catalog_key
            && cache.graph_revision == self.graph_revision
            && cache.selected == self.selected
        {
            return Rc::clone(&cache.layout);
        }
        let layout = Rc::new(match self.selected.as_ref() {
            Some(focus) => {
                let focused = focus_erd_graph(graph, focus);
                build_erd_layout(&focused, &catalog.columns)
            }
            None => build_erd_layout(graph, &catalog.columns),
        });
        *self.layout_cache.borrow_mut() = Some(ErdLayoutCache {
            catalog: catalog_key,
            graph_revision: self.graph_revision,
            selected: self.selected.clone(),
            layout: Rc::clone(&layout),
        });
        layout
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pane {
    Primary,
    Secondary,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SplitAxis {
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenTableMode {
    FocusOrOpen,
    NewTab,
    OtherPane,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ResultView {
    Table,
    Json,
}

pub(crate) struct QueryTab {
    pub(crate) editor: Entity<EditorState>,
    pub(crate) completion: CompletionHandle,
    /// Text installed as the starter query. Used to tell an untouched editor
    /// from SQL the user typed before the first connection completed.
    pub(crate) starter: SharedString,
    pub(crate) output: Option<QueryOutput>,
    pub(crate) last_sql: Option<String>,
    pub(crate) cached_json_result: RefCell<Option<Entity<TextViewState>>>,
    pub(crate) active_result: usize,
    pub(crate) result_view: ResultView,
    pub(crate) json_pretty: bool,
    pub(crate) diagnosis: Option<QueryDiagnosis>,
    pub(crate) diagnosis_generation: u64,
    pub(crate) diagnosis_stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub(crate) error: String,
    pub(crate) running: bool,
    pub(crate) cancelling: bool,
    pub(crate) operation_id: Option<Uuid>,
    pub(crate) duration_ms: Option<u128>,
    pub(crate) memory_bytes: Option<u64>,
    pub(crate) results_collapsed: bool,
    pub(crate) pending_run: bool,
    pub(crate) definition_kind: Option<koyo_core::models::SchemaObjectKind>,
    pub(crate) definition_target: Option<(String, String)>,
    pub(crate) result_column_widths: Vec<Vec<f32>>,
    pub(crate) result_resize_pointer_x: Option<f32>,
    pub(crate) result_resize_column: Option<(usize, usize)>,
}

impl QueryTab {
    /// Invalidate the current diagnosis and ask any in-flight probes to stop
    /// before the next probe starts.
    pub(crate) fn clear_diagnosis(&mut self) -> bool {
        if let Some(stop) = self.diagnosis_stop.take() {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        let changed = self.diagnosis.take().is_some();
        self.diagnosis_generation = self.diagnosis_generation.wrapping_add(1);
        changed
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TableMode {
    Data,
    Diagram,
}

pub(crate) fn key_is_truncated(page: &TablePage, row: &GridRow) -> bool {
    page.columns.iter().enumerate().any(|(index, column)| {
        column.primary_key && row.truncated.get(index).copied().unwrap_or(false)
    })
}

pub(crate) struct TableDiagramLayoutCache {
    catalog: usize,
    foreign_keys_revision: u64,
    layout: Rc<ErdLayout>,
}

pub(crate) struct TableTab {
    pub(crate) schema: String,
    pub(crate) table: String,
    /// Fixed at tab creation so changing the setting cannot shift offsets
    /// underneath staged edits or an in-flight export.
    pub(crate) page_limit: u32,
    pub(crate) mode: TableMode,
    pub(crate) foreign_keys: Vec<ForeignKeyInfo>,
    pub(crate) foreign_keys_revision: u64,
    pub(crate) diagram_layout_cache: RefCell<Option<TableDiagramLayoutCache>>,
    pub(crate) foreign_keys_loading: bool,
    pub(crate) indexes: Vec<TableIndexInfo>,
    pub(crate) diagram_metadata_loaded: bool,
    pub(crate) diagram_generation: u64,
    pub(crate) diagram_zoom: f32,
    pub(crate) diagram_pan: (f32, f32),
    pub(crate) diagram_pan_last: Option<(f32, f32)>,
    pub(crate) diagram_viewport: Rc<Cell<Option<(f32, f32, f32, f32)>>>,
    pub(crate) page: Option<TablePage>,
    /// Cursor used to fetch the current page (keyset pagination).
    pub(crate) page_cursor: Option<Vec<Option<String>>>,
    /// Previous (offset, cursor) entries for going back a page.
    pub(crate) page_cursor_history: Vec<(u32, Option<Vec<Option<String>>>)>,
    pub(crate) total_rows_cache: Option<u64>,
    pub(crate) filters: Vec<TableFilter>,
    pub(crate) sort: Option<TableSort>,
    pub(crate) staged: Vec<StagedChange>,
    pub(crate) selected_keys: BTreeSet<Vec<Option<String>>>,
    pub(crate) loading: bool,
    pub(crate) cancelling: bool,
    pub(crate) operation_id: Option<Uuid>,
    pub(crate) next_insert_id: u64,
    pub(crate) load_sequence: u64,
    pub(crate) filter_input: Entity<InputState>,
    pub(crate) filter_error: String,
    pub(crate) column_widths: Vec<f32>,
    pub(crate) resize_pointer_x: Option<f32>,
    pub(crate) resize_column: Option<usize>,
    pub(crate) column_resized: bool,
    pub(crate) exporting: bool,
    pub(crate) export_generation: u64,
    pub(crate) export_abort: Option<tokio::task::AbortHandle>,
}

impl TableTab {
    pub(crate) fn cached_diagram_layout(&self, catalog: &Arc<CatalogSnapshot>) -> Rc<ErdLayout> {
        let catalog_key = Arc::as_ptr(catalog) as usize;
        if let Some(cache) = self.diagram_layout_cache.borrow().as_ref()
            && cache.catalog == catalog_key
            && cache.foreign_keys_revision == self.foreign_keys_revision
        {
            return Rc::clone(&cache.layout);
        }
        let mut graph = table_erd_graph(&self.schema, &self.table, &self.foreign_keys);
        for index in &self.indexes {
            if index.unique && !index.primary && !index.columns.is_empty() {
                graph.unique_indexes.push(ErdUniqueIndex {
                    schema: self.schema.clone(),
                    table: self.table.clone(),
                    columns: index.columns.clone(),
                });
            }
        }
        let layout = Rc::new(build_table_diagram_layout(&graph, &catalog.columns));
        *self.diagram_layout_cache.borrow_mut() = Some(TableDiagramLayoutCache {
            catalog: catalog_key,
            foreign_keys_revision: self.foreign_keys_revision,
            layout: Rc::clone(&layout),
        });
        layout
    }
}

/// A connected session kept alive after its last tab closes. Tabs can park
/// here so opening a new tab does not force a reconnect.
pub(crate) struct LiveConnection {
    pub(crate) profile: ConnectionProfile,
    pub(crate) connection: ConnectionInfo,
    pub(crate) catalog: Arc<CatalogSnapshot>,
    /// When this connection entered the idle pool, used for TTL and cap.
    pub(crate) parked_at: std::time::Instant,
}

#[derive(Clone, Default)]
pub(crate) struct CatalogSnapshot {
    pub(crate) tables: Vec<TableSummary>,
    pub(crate) schema_objects: Vec<SchemaObject>,
    pub(crate) metadata_groups: Vec<MetadataGroup>,
    pub(crate) columns: Vec<ColumnCatalogEntry>,
    /// Shared completion index for every tab attached to this snapshot.
    pub(crate) completion: Arc<CompletionCatalog>,
}

impl CatalogSnapshot {
    pub(crate) fn new(
        tables: Vec<TableSummary>,
        schema_objects: Vec<SchemaObject>,
        metadata_groups: Vec<MetadataGroup>,
        columns: Vec<ColumnCatalogEntry>,
    ) -> Self {
        let completion = Arc::new(CompletionCatalog::new(&tables, &schema_objects, &columns));
        Self {
            tables,
            schema_objects,
            metadata_groups,
            columns,
            completion,
        }
    }

    pub(crate) fn has_table(&self, schema: &str, table: &str) -> bool {
        self.tables
            .iter()
            .any(|candidate| candidate.schema == schema && candidate.name == table)
            || self.schema_objects.iter().any(|object| {
                object.schema == schema
                    && object.name == table
                    && matches!(
                        object.kind,
                        SchemaObjectKind::Table | SchemaObjectKind::View
                    )
            })
    }
}

pub(crate) struct Tab {
    pub(crate) id: u64,
    pub(crate) title: SharedString,
    pub(crate) profile: Option<ConnectionProfile>,
    pub(crate) connection: Option<ConnectionInfo>,
    pub(crate) catalog: Arc<CatalogSnapshot>,
    pub(crate) expanded: BTreeSet<String>,
    pub(crate) notice: String,
    pub(crate) connecting: bool,
    /// Identifies the in-flight connection attempt so a cancelled attempt
    /// cannot overwrite a newer one when its task eventually returns.
    pub(crate) connection_attempt: Option<Uuid>,
    /// Original profile when this tab joined another tab's in-flight connect.
    /// `Some(None)` means the tab had no profile before joining.
    pub(crate) joined_connect_previous: Option<Option<ConnectionProfile>>,
    pub(crate) catalog_loading: bool,
    pub(crate) pending_starter: Option<SharedString>,
    pub(crate) body: TabBody,
}

impl Tab {
    pub(crate) fn engine(&self) -> Option<Engine> {
        self.profile.as_ref().map(|profile| profile.engine)
    }

    /// Point the tab at a connection's catalog. Query tabs also swap their
    /// completion handle to the snapshot's shared index.
    pub(crate) fn set_catalog(&mut self, catalog: Arc<CatalogSnapshot>) {
        if let TabBody::Query(query) = &mut self.body {
            query.completion.set(Arc::clone(&catalog.completion));
        }
        self.catalog = catalog;
    }

    /// Recompute the visible tab title from the current profile name and
    /// table target, so profile edits do not leave stale tab labels.
    pub(crate) fn refresh_title(&mut self) {
        self.title = match &self.body {
            TabBody::Query(_) => super::query_tab_title(self.profile.as_ref()),
            TabBody::Table(table) => match self.profile.as_ref() {
                Some(profile) => super::table_tab_title(profile, &table.schema, &table.table),
                None => self.title.clone(),
            },
            TabBody::Erd(_) => super::erd_tab_title(self.profile.as_ref()),
        };
    }

    /// Mark this tab's in-flight connection attempt as finished without a
    /// session, clearing any queued run that depended on it.
    pub(crate) fn fail_connection_attempt(&mut self, notice: impl Into<String>) {
        self.connecting = false;
        self.connection_attempt = None;
        self.notice = notice.into();
        if let TabBody::Query(query) = &mut self.body {
            query.pending_run = false;
            query.definition_kind = None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConnectionField {
    Name,
    Url,
    Host,
    Port,
    Database,
    Username,
    Password,
    SqlitePath,
}

pub(crate) struct ConnectionDialog {
    pub(crate) engine: Engine,
    pub(crate) editing: Option<Uuid>,
    pub(crate) target_tab: Option<u64>,
    pub(crate) name: Entity<InputState>,
    pub(crate) group: Entity<InputState>,
    pub(crate) collapsed_groups: BTreeSet<String>,
    pub(crate) url: Entity<InputState>,
    pub(crate) host: Entity<InputState>,
    pub(crate) port: Entity<InputState>,
    pub(crate) database: Entity<InputState>,
    pub(crate) username: Entity<InputState>,
    pub(crate) password: Entity<InputState>,
    pub(crate) sqlite_path: Entity<InputState>,
    pub(crate) ssl_disable: bool,
    pub(crate) color: String,
    pub(crate) read_only: bool,
    pub(crate) busy: bool,
    /// Tab owned by the in-flight dialog connection, including tabs created
    /// by the dialog when no target tab existed.
    pub(crate) attempt_tab: Option<u64>,
    pub(crate) attempt_abort: Option<tokio::task::AbortHandle>,
    /// Result of the last Test connection attempt: `true` for success.
    pub(crate) test_result: Option<(bool, String)>,
    pub(crate) test_abort: Option<tokio::task::AbortHandle>,
    /// Identifies the in-flight Test connection attempt so a stale result
    /// cannot mutate a newer dialog or connection state.
    pub(crate) test_attempt: Option<Uuid>,
    pub(crate) _field_subscriptions: Vec<gpui_kit::Subscription>,
    pub(crate) error: String,
    pub(crate) error_field: Option<ConnectionField>,
}

pub(crate) enum CellTarget {
    Update {
        key: Vec<Option<String>>,
        version: String,
        original: Vec<Option<String>>,
        truncated: Vec<bool>,
        column: String,
        original_value: Option<String>,
    },
    Insert {
        local_id: u64,
        column: usize,
    },
}

pub(crate) struct CellEdit {
    pub(crate) tab_id: u64,
    pub(crate) target: CellTarget,
    pub(crate) input: Entity<TextareaState>,
    pub(crate) is_null: bool,
    pub(crate) insert_is_default: bool,
    pub(crate) title: SharedString,
    pub(crate) column_name: String,
    pub(crate) nullable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ExportScope {
    CurrentPage,
    Page,
    Range,
    All,
}

pub(crate) struct QueryParametersDialog {
    pub(crate) tab_id: u64,
    pub(crate) sql: String,
    pub(crate) placeholders: Vec<Placeholder>,
    pub(crate) fields: Vec<QueryParameterField>,
    pub(crate) focus: FocusHandle,
}

pub(crate) struct QueryParameterField {
    pub(crate) key: ParameterKey,
    pub(crate) input: Entity<InputState>,
    pub(crate) raw: bool,
}

/// A one-shot SQL file runner attached to one live connection. Nothing here is
/// persisted: closing discards the selection and any result.
pub(crate) struct SqlRunnerDialog {
    pub(crate) tab_id: u64,
    pub(crate) session_id: Uuid,
    pub(crate) profile_name: String,
    pub(crate) engine: Engine,
    pub(crate) files: Vec<SqlScriptFile>,
    pub(crate) selected: Option<usize>,
    pub(crate) running: bool,
    pub(crate) cancelling: bool,
    pub(crate) operation_id: Option<Uuid>,
    pub(crate) transaction_enabled: bool,
    pub(crate) run_action: Option<SqlRunAction>,
    /// Dialog file indices that make up the current run, in execution order.
    pub(crate) run_map: Vec<usize>,
    pub(crate) run_generation: u64,
    pub(crate) summary: Option<SqlRunSummary>,
    pub(crate) error: String,
    pub(crate) notice: String,
    pub(crate) focus: FocusHandle,
}

pub(crate) struct SqlRunSummary {
    pub(crate) action: SqlRunAction,
    pub(crate) duration_ms: u128,
    pub(crate) statements: usize,
    pub(crate) affected_rows: u64,
    pub(crate) transaction_used: bool,
    pub(crate) rolled_back: bool,
    pub(crate) partial: bool,
    pub(crate) transaction_open: bool,
    pub(crate) failure_file: Option<String>,
    pub(crate) failure_statement: Option<usize>,
    pub(crate) failure_line: Option<usize>,
    pub(crate) failure_message: Option<String>,
    pub(crate) cancelled: bool,
}

impl SqlRunnerDialog {
    pub(crate) fn new(
        tab_id: u64,
        session_id: Uuid,
        profile_name: String,
        engine: Engine,
        focus: FocusHandle,
    ) -> Self {
        let transaction_enabled = koyo_core::sql_script::supports_transactional_script(engine);
        Self {
            tab_id,
            session_id,
            profile_name,
            engine,
            files: Vec::new(),
            selected: None,
            running: false,
            cancelling: false,
            operation_id: None,
            transaction_enabled,
            run_action: None,
            run_map: Vec::new(),
            run_generation: 0,
            summary: None,
            error: String::new(),
            notice: String::new(),
            focus,
        }
    }
}

pub(crate) struct TableExportDialog {
    pub(crate) tab_id: u64,
    pub(crate) title: SharedString,
    pub(crate) current_page: u32,
    pub(crate) total_pages: u32,
    pub(crate) scope: ExportScope,
    pub(crate) page: Entity<InputState>,
    pub(crate) end_page: Entity<InputState>,
    pub(crate) path: Entity<InputState>,
    pub(crate) file_name: String,
    pub(crate) error: String,
}

pub(crate) struct DumpDialog {
    pub(crate) tab_id: u64,
    pub(crate) session_id: Uuid,
    pub(crate) profile: ConnectionProfile,
    pub(crate) profile_name: String,
    pub(crate) format: DumpFormat,
    pub(crate) scope: DumpScope,
    pub(crate) clean: bool,
    pub(crate) path: Entity<InputState>,
    pub(crate) error: String,
}

pub(crate) struct QuickOpen {
    pub(crate) input: Entity<InputState>,
    pub(crate) selected: usize,
    pub(crate) scroll: ScrollHandle,
    pub(crate) _subscription: gpui_kit::Subscription,
    pub(crate) return_focus: Option<FocusHandle>,
}

pub(crate) struct ConfirmState {
    pub(crate) title: String,
    pub(crate) description: String,
    pub(crate) action: std::rc::Rc<dyn Fn(&mut KoyoApp, &mut Context<KoyoApp>)>,
    pub(crate) close_window: bool,
    pub(crate) return_focus: Option<FocusHandle>,
}

pub(crate) struct AiWidgets {
    pub(crate) input: Entity<TextareaState>,
    pub(crate) api_key_input: Entity<InputState>,
    pub(crate) model_picker: Entity<AiModelPicker>,
    pub(crate) _model_picker_subscription: gpui_kit::Subscription,
    pub(crate) base_url_input: Entity<InputState>,
    pub(crate) config_input: Entity<TextareaState>,
}

pub(crate) struct AiState {
    /// Conversations are loaded from disk only when the sidebar is first opened.
    pub(crate) loaded: bool,
    /// Composer and provider inputs are created the first time the sidebar opens.
    pub(crate) widgets: Option<AiWidgets>,
    pub(crate) open: bool,
    pub(crate) width: f32,
    pub(crate) resizing: bool,
    pub(crate) settings_open: bool,
    pub(crate) config_json: String,
    pub(crate) model: String,
    pub(crate) config_error: String,
    pub(crate) settings_provider: AiProvider,
    pub(crate) settings_reasoning: Option<AiReasoning>,
    pub(crate) models: Vec<AiModel>,
    pub(crate) models_loading: bool,
    pub(crate) models_error: String,
    pub(crate) models_generation: u64,
    pub(crate) model_draft: String,
    pub(crate) threads: Vec<AiThread>,
    pub(crate) active_thread: u64,
    pub(crate) next_thread_id: u64,
    pub(crate) task: Option<JoinHandle<()>>,
    pub(crate) generation: u64,
    pub(crate) compacting: bool,
    pub(crate) pending: bool,
    pub(crate) error: String,
    pub(crate) scroll: ScrollHandle,
    pub(crate) expanded_ai_tools: BTreeSet<(u64, usize)>,
}

impl AiState {
    pub(crate) fn widgets(&self) -> &AiWidgets {
        self.widgets
            .as_ref()
            .expect("AI widgets are created before the sidebar is used")
    }
}

pub(crate) struct SettingsState {
    pub(crate) open: bool,
    pub(crate) focus: FocusHandle,
    pub(crate) section: SettingsSection,
    pub(crate) theme_choice: ThemeChoice,
    pub(crate) shortcuts: BTreeMap<String, String>,
    pub(crate) shortcut_capture: Option<&'static str>,
    pub(crate) shortcut_error: String,
    pub(crate) notifications: NotificationPreferences,
    pub(crate) idle_pool_size: usize,
    pub(crate) idle_pool_ttl_secs: u64,
    pub(crate) page_limit: u32,
    pub(crate) query_timeout_secs: u64,
    pub(crate) history_limit: usize,
    pub(crate) history: Vec<QueryHistoryEntry>,
    pub(crate) saved_queries: Vec<SavedQuery>,
    pub(crate) recent_profiles: Vec<Uuid>,
    pub(crate) history_filter: Entity<InputState>,
    pub(crate) history_collapsed: bool,
    pub(crate) history_scroll: ScrollHandle,
    pub(crate) update: UpdateState,
}

pub(crate) struct WorkspaceState {
    pub(crate) parked_connections: Vec<LiveConnection>,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) primary_tabs: Vec<u64>,
    pub(crate) secondary_tabs: Vec<u64>,
    pub(crate) primary_active: u64,
    pub(crate) secondary_active: u64,
    pub(crate) primary_tab_scroll: ScrollHandle,
    pub(crate) secondary_tab_scroll: ScrollHandle,
    pub(crate) explorer_filter: Entity<InputState>,
    pub(crate) profile_filter: Entity<InputState>,
    pub(crate) split: Option<SplitAxis>,
    pub(crate) split_ratio: f32,
    pub(crate) split_resizing: bool,
    pub(crate) focus: Pane,
    pub(crate) sidebar_open: bool,
    pub(crate) sidebar_width: f32,
    pub(crate) sidebar_resizing: bool,
    /// Tab whose connection owns the shared explorer. Switching tabs does not
    /// replace it; only connecting or closing the source tab changes it.
    pub(crate) sidebar_tab: Option<u64>,
    pub(crate) status: String,
    pub(crate) dialog: Option<ConnectionDialog>,
    pub(crate) confirm_focus: FocusHandle,
    pub(crate) parameters_focus: FocusHandle,
    pub(crate) cell_edit: Option<CellEdit>,
    pub(crate) confirm: Option<ConfirmState>,
    pub(crate) parameters: Option<QueryParametersDialog>,
    pub(crate) export: Option<TableExportDialog>,
    pub(crate) dump: Option<DumpDialog>,
    pub(crate) sql_runner: Option<SqlRunnerDialog>,
    pub(crate) sql_runner_focus: FocusHandle,
    pub(crate) quick_open: Option<QuickOpen>,
    pub(crate) next_tab_id: u64,
    pub(crate) allow_close: bool,
    pub(crate) editor_persist_task: Option<Task<()>>,
    pub(crate) inactive_since: Option<std::time::Instant>,
    pub(crate) catalog_generations: HashMap<Uuid, u64>,
    pub(crate) session_transactions: HashMap<Uuid, bool>,
}

pub(crate) struct KoyoApp {
    pub(crate) store: ProfileStore,
    pub(crate) settings_store: SettingsStore,
    pub(crate) save_queue: Arc<StateSaveQueue>,
    pub(crate) persistence_disabled: bool,
    pub(crate) manager: Arc<SessionManager>,
    pub(crate) runtime: Arc<Runtime>,
    pub(crate) profiles: Vec<ConnectionProfile>,
    pub(crate) root_focus: FocusHandle,
    pub(crate) window_handle: gpui_kit::AnyWindowHandle,
    pub(crate) workspace: WorkspaceState,
    pub(crate) settings: SettingsState,
    pub(crate) ai: AiState,
    pub(crate) agent_bridge: AgentBridgeState,
}

impl TabBody {
    pub(crate) fn table(&self) -> Option<&TableTab> {
        match self {
            TabBody::Table(table) => Some(table),
            _ => None,
        }
    }
}
