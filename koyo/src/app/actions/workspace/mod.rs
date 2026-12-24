use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::combobox::ComboboxState;
use gpui_kit::component::input::{
    DeleteToPreviousWordStart, Enter, IndentInline, InputState, TextareaState,
};
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::database;
use koyo_core::models::{ConnectionInfo, ConnectionProfile, Engine};
use koyo_core::{ProfileStore, SessionManager};
use tokio::runtime::Runtime;
use uuid::Uuid;

use super::ai::restore_ai_threads;
use super::notifications::ToastCategory;
use crate::app::completion::{CompletionCatalog, SqlCompletionProvider};
use crate::app::*;

mod columns;
mod editor;
mod persistence;
mod sessions;
mod tabs;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DisconnectReason {
    Manual,
    Lost,
    SessionClosed,
}

pub(crate) fn same_connection_target(a: &ConnectionProfile, b: &ConnectionProfile) -> bool {
    a.engine == b.engine
        && a.host == b.host
        && a.port == b.port
        && a.database == b.database
        && a.username == b.username
        && a.ssl_mode == b.ssl_mode
        && a.sqlite_path == b.sqlite_path
}

impl KoyoApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>, runtime: Arc<Runtime>) -> Self {
        let store = ProfileStore::from_default_dir();
        let settings = SettingsStore::from_default_dir();
        let (saved, state_warning, mut persistence_error) = match settings.load() {
            Ok(loaded) => (loaded.state, loaded.warning, None),
            Err(error) => {
                log::error!("could not load Koyo state: {error}");
                (PersistedState::default(), Some(error.clone()), Some(error))
            }
        };
        let (profiles, mut status) = match store.load_profiles() {
            Ok(profiles) => {
                let status = if profiles.is_empty() {
                    "Add a connection to get started.".to_string()
                } else {
                    "Choose a saved connection.".to_string()
                };
                (profiles, status)
            }
            Err(error) => {
                log::error!("could not load saved connection profiles: {error}");
                (Vec::new(), error)
            }
        };
        if let Some(warning) = store.take_migration_warning() {
            log::warn!("{warning}");
            status = warning;
        }
        if let Some(warning) = state_warning {
            log::warn!("{warning}");
            status = warning;
        }
        let ai_config_json = saved.ai_config_json.clone();
        let theme_choice = ThemeChoice::from_persisted(&saved.theme);
        let ai_config_error = AiConfig::parse(&ai_config_json).err().unwrap_or_default();
        let ai_model = AiConfig::parse(&ai_config_json)
            .map(|config| config.model)
            .unwrap_or_else(|_| "Not configured".into());
        // Old state files kept AI transcripts inline; move them to ai.enc so
        // future launches can stay lazy.
        if !settings.has_ai_state()
            && (!saved.ai_threads.is_empty() || !saved.ai_messages.is_empty())
        {
            let (threads, active_thread, next_thread_id) = restore_ai_threads(&saved);
            if let Err(error) = settings.save_ai(&PersistedAiState {
                threads,
                active_thread,
                next_thread_id,
            }) {
                log::warn!("could not migrate AI threads: {error}");
            }
        }
        let save_queue = Arc::new(StateSaveQueue::default());
        let (agent_bridge, agent_bridge_rx) = AgentBridgeState::new(
            saved.agent_bridge_enabled,
            saved.agent_bridge_token.clone(),
            saved.agent_bridge_tools,
        );
        let (save_error_tx, mut save_error_rx) = tokio::sync::mpsc::unbounded_channel();
        if let Err(error) =
            spawn_state_save_worker(save_queue.clone(), settings.clone(), save_error_tx)
        {
            log::error!("{error}");
            status = error.clone();
            persistence_error = Some(error);
        }
        let ai_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask about your database...")
                .submit_on_enter(true)
                .auto_grow(1, 6)
        });
        let ai_seed = AiConfig::parse(&ai_config_json)
            .or_else(|_| AiConfig::parse(DEFAULT_AI_CONFIG))
            .expect("default AI config parses");
        let ai_api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("API key")
                .default_value(ai_seed.api_key.clone())
        });
        let ai_model_picker = cx.new(|cx| {
            ComboboxState::new(ModelListDelegate::new(Vec::new()), Vec::new(), window, cx)
                .searchable(true)
        });
        let ai_model_subscription = subscribe_model_picker(&ai_model_picker, cx);
        let ai_base_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(ai_seed.provider.default_base_url())
                .default_value(ai_seed.base_url.clone())
        });

        let ai_config_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(ai_seed.system_prompt.clone())
                .auto_grow(3, 10)
        });
        let explorer_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search tables"));
        let profile_filter =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search saved connections"));
        let history_filter = cx.new(|cx| InputState::new(window, cx).placeholder("Search history"));
        let mut app = Self {
            store,
            settings_store: settings,
            save_queue,
            persistence_disabled: persistence_error.is_some(),
            manager: Arc::new(SessionManager::default()),
            runtime,
            profiles,
            root_focus: cx.focus_handle(),
            window_handle: window.window_handle(),
            workspace: WorkspaceState {
                parked_connections: Vec::new(),
                tabs: Vec::new(),
                primary_tabs: Vec::new(),
                secondary_tabs: Vec::new(),
                primary_active: 0,
                secondary_active: 0,
                primary_tab_scroll: ScrollHandle::new(),
                secondary_tab_scroll: ScrollHandle::new(),
                explorer_filter,
                profile_filter,
                split: None,
                split_ratio: saved.split_ratio.clamp(0.15, 0.85),
                split_resizing: false,
                focus: Pane::Primary,
                sidebar_open: saved.sidebar_open,
                sidebar_width: saved
                    .sidebar_width
                    .clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH),
                sidebar_resizing: false,
                sidebar_tab: None,
                status,
                dialog: None,
                confirm_focus: cx.focus_handle(),
                parameters_focus: cx.focus_handle(),
                cell_edit: None,
                confirm: None,
                parameters: None,
                export: None,
                dump: None,
                sql_runner: None,
                sql_runner_focus: cx.focus_handle(),
                quick_open: None,
                next_tab_id: 1,
                allow_close: false,
                editor_persist_task: None,
                inactive_since: None,
                catalog_generations: HashMap::new(),
                session_transactions: HashMap::new(),
            },
            settings: SettingsState {
                open: false,
                focus: cx.focus_handle(),
                section: SettingsSection::default(),
                theme_choice,
                shortcuts: saved.shortcuts.clone(),
                shortcut_capture: None,
                shortcut_error: String::new(),
                notifications: saved.notifications.clone(),
                idle_pool_size: saved.idle_pool_size.clamp(1, MAX_IDLE_POOL_SIZE),
                idle_pool_ttl_secs: saved
                    .idle_pool_ttl_secs
                    .clamp(MIN_IDLE_POOL_TTL_SECS, MAX_IDLE_POOL_TTL_SECS),
                page_limit: saved.page_limit.clamp(MIN_PAGE_LIMIT, MAX_PAGE_LIMIT),
                query_timeout_secs: saved
                    .query_timeout_secs
                    .clamp(MIN_QUERY_TIMEOUT_SECS, MAX_QUERY_TIMEOUT_SECS),
                history_limit: saved
                    .history_limit
                    .clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT),
                history: saved.history.clone(),
                history_filter,
                history_collapsed: saved.history_collapsed,
                history_scroll: ScrollHandle::new(),
                update: UpdateState::default(),
            },
            ai: AiState {
                loaded: false,
                open: saved.ai_open,
                width: saved.ai_width.clamp(MIN_AI_WIDTH, MAX_AI_WIDTH),
                resizing: false,
                settings_open: false,
                config_json: ai_config_json,
                model: ai_model,
                config_error: ai_config_error,
                settings_provider: ai_seed.provider,
                settings_reasoning: ai_seed.reasoning_effort,
                models: Vec::new(),
                models_loading: false,
                models_error: String::new(),
                models_generation: 0,
                api_key_input: ai_api_key_input,
                model_draft: ai_seed.model.clone(),
                model_picker: ai_model_picker,
                _model_picker_subscription: ai_model_subscription,
                base_url_input: ai_base_url_input,
                threads: Vec::new(),
                active_thread: 0,
                next_thread_id: 1,
                task: None,
                generation: 0,
                compacting: false,
                input: ai_input,
                config_input: ai_config_input,
                pending: false,
                error: String::new(),
                scroll: ScrollHandle::new(),
                expanded_ai_tools: Default::default(),
            },
            agent_bridge,
        };
        trim_history(&mut app.settings.history, app.settings.history_limit);
        if app.ai.open {
            app.ensure_ai_loaded(cx);
        }
        app.apply_shortcut_bindings(cx);
        cx.spawn(async move |this, cx| {
            while let Some(error) = save_error_rx.recv().await {
                let _ = this.update(cx, |this, cx| {
                    this.workspace.status = error;
                    cx.notify();
                });
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this
                    .update(cx, |this, cx| this.prune_parked_connections(cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        apply_theme(app.settings.theme_choice, cx);
        if let Some(error) = persistence_error {
            app.push_toast(
                ToastCategory::Connections,
                "persistence-disabled",
                Notification::warning(error)
                    .title("Settings will not be saved")
                    .autohide(false),
                cx,
            );
        }
        app.restore_workspace(&saved.workspace, window, cx);
        app.focus_active_tab(window, cx);
        spawn_bridge_dispatcher(cx, agent_bridge_rx);
        app.start_saved_agent_bridge(cx);

        let weak = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let mut allow = true;
            let _ = weak.update(cx, |app, cx| {
                if app.workspace.allow_close {
                    return;
                }
                app.persist_state_sync(cx);
                if app.has_unsaved_work(cx) {
                    allow = false;
                    app.confirm_close(window, cx);
                }
            });
            allow
        });
        cx.observe(&app.workspace.explorer_filter, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&app.workspace.profile_filter, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&app.settings.history_filter, |_, _, cx| cx.notify())
            .detach();
        cx.observe_window_activation(window, |this, window, cx| {
            this.handle_window_activation(window.is_window_active(), cx);
        })
        .detach();
        app
    }

    pub(crate) fn modal_shortcuts_blocked(&self) -> bool {
        self.workspace.dialog.is_some()
            || self.settings.open
            || self.workspace.cell_edit.is_some()
            || self.workspace.confirm.is_some()
            || self.workspace.parameters.is_some()
            || self.workspace.export.is_some()
            || self.workspace.dump.is_some()
            || self.workspace.sql_runner.is_some()
            || self.workspace.quick_open.is_some()
    }

    pub(crate) fn workspace_shortcuts_blocked(&self) -> bool {
        self.modal_shortcuts_blocked() || self.ai.settings_open
    }

    pub(crate) fn set_split_ratio(&mut self, ratio: f32, cx: &mut Context<Self>) {
        if self.workspace.split.is_some() {
            let ratio = ratio.clamp(0.15, 0.85);
            if (self.workspace.split_ratio - ratio).abs() > 0.001 {
                self.workspace.split_ratio = ratio;
                self.workspace.split_resizing = true;
                cx.notify();
            }
        }
    }

    pub(crate) fn set_sidebar_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = width.clamp(MIN_SIDEBAR_WIDTH, MAX_SIDEBAR_WIDTH);
        if (self.workspace.sidebar_width - width).abs() > 0.5 {
            self.workspace.sidebar_width = width;
            self.workspace.sidebar_resizing = true;
            cx.notify();
        }
    }

    pub(crate) fn set_theme(&mut self, choice: ThemeChoice, cx: &mut Context<Self>) {
        if self.settings.theme_choice == choice {
            return;
        }
        self.settings.theme_choice = choice;
        apply_theme(choice, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn toggle_history(&mut self, cx: &mut Context<Self>) {
        self.settings.history_collapsed = !self.settings.history_collapsed;
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.workspace.sidebar_open = !self.workspace.sidebar_open;
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn confirm(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        title: impl Into<String>,
        description: impl Into<String>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.workspace.confirm = Some(ConfirmState {
            title: title.into(),
            description: description.into(),
            action: std::rc::Rc::new(action),
            close_window: false,
            return_focus: window.focused(cx),
        });
        self.workspace.confirm_focus.focus(window, cx);
        cx.notify();
    }

    /// A confirmation whose action changes the active tab. Returning focus to
    /// the old editor would leave the window focused on a detached element.
    pub(crate) fn confirm_then_focus_active_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        title: impl Into<String>,
        description: impl Into<String>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) {
        self.workspace.confirm = Some(ConfirmState {
            title: title.into(),
            description: description.into(),
            action: std::rc::Rc::new(action),
            close_window: false,
            return_focus: None,
        });
        self.workspace.confirm_focus.focus(window, cx);
        cx.notify();
    }

    /// Confirmation raised from an action that has no `Window` parameter.
    /// Focus arrives on the next effect cycle so Escape still dismisses it.
    pub(crate) fn confirm_deferred(
        &mut self,
        title: impl Into<String>,
        description: impl Into<String>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let return_focus = self
            .focused_query_editor()
            .map(|editor| editor.read(cx).focus_handle(cx).clone());
        self.confirm_deferred_returning(title, description, return_focus, action, cx);
    }

    /// Confirmation raised from a modal dialog that must regain focus after
    /// the user confirms or cancels.
    pub(crate) fn confirm_deferred_returning(
        &mut self,
        title: impl Into<String>,
        description: impl Into<String>,
        return_focus: Option<FocusHandle>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.workspace.confirm = Some(ConfirmState {
            title: title.into(),
            description: description.into(),
            action: std::rc::Rc::new(action),
            close_window: false,
            return_focus,
        });
        let window_handle = self.window_handle;
        let focus = self.workspace.confirm_focus.clone();
        cx.defer(move |cx| {
            let _ = cx.update_window(window_handle, |_, window, cx| {
                focus.focus(window, cx);
            });
        });
        cx.notify();
    }

    pub(crate) fn resolve_confirm(
        &mut self,
        confirmed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.workspace.confirm.take() else {
            return;
        };
        if pending.close_window {
            if confirmed {
                self.persist_state_sync(cx);
                self.workspace.allow_close = true;
                if self.settings.update.exit_on_close {
                    self.exit_for_update();
                } else {
                    window.remove_window();
                }
            } else {
                cx.notify();
            }
            return;
        }
        if confirmed {
            (pending.action)(self, cx);
        }
        match pending.return_focus {
            Some(focus) => focus.focus(window, cx),
            None => self.focus_active_tab(window, cx),
        }
        cx.notify();
    }
}

pub(super) fn move_tab_id(tabs: &mut Vec<u64>, tab_id: u64, direction: isize) -> bool {
    let Some(from) = tabs.iter().position(|id| *id == tab_id) else {
        return false;
    };
    let Some(to) = from.checked_add_signed(direction) else {
        return false;
    };
    if to >= tabs.len() {
        return false;
    }
    let id = tabs.remove(from);
    tabs.insert(to, id);
    true
}

pub(super) fn previous_horizontal_whitespace_start(value: &str, cursor: usize) -> Option<usize> {
    let cursor = value.floor_char_boundary(cursor.min(value.len()));
    let before = &value[..cursor];
    let start = before.trim_end_matches([' ', '\t']).len();
    (start < cursor).then_some(start)
}

pub(super) fn neighbor_after_close(remaining: &[u64], closed_position: usize) -> u64 {
    remaining
        .get(closed_position)
        .copied()
        .or_else(|| {
            closed_position
                .checked_sub(1)
                .and_then(|index| remaining.get(index).copied())
        })
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{
        KoyoApp, move_tab_id, neighbor_after_close, previous_horizontal_whitespace_start,
        same_connection_target,
    };
    use koyo_core::models::{ConnectionProfile, Engine, SslMode};
    use uuid::Uuid;

    fn profile(name: &str, host: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            engine: Engine::Postgres,
            host: host.into(),
            port: 5432,
            database: "app".into(),
            username: "koyo".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
        }
    }

    #[test]
    fn pooled_reuse_requires_the_same_connection_target() {
        let live = profile("Local", "db.internal");
        let renamed = profile("Renamed", "db.internal");
        let moved = profile("Local", "other.internal");
        let mut same_id = renamed.clone();
        same_id.id = live.id;

        assert!(same_connection_target(&live, &renamed));
        assert!(!same_connection_target(&live, &moved));
        assert!(same_connection_target(&live, &same_id));
    }

    #[test]
    fn shared_session_stays_in_use_until_the_last_tab_closes() {
        let shared = Uuid::new_v4();
        let other = Uuid::new_v4();
        let tabs = [(1, Some(shared)), (2, Some(shared)), (3, Some(other))];

        assert!(KoyoApp::session_is_used(tabs, shared, Some(1)));
        assert!(KoyoApp::session_is_used(tabs, shared, Some(2)));
        assert!(!KoyoApp::session_is_used(
            [(1, Some(shared))],
            shared,
            Some(1)
        ));
        assert!(!KoyoApp::session_is_used(tabs, Uuid::new_v4(), None));
    }

    #[test]
    fn closing_a_tab_selects_its_right_neighbor_then_left_neighbor() {
        assert_eq!(neighbor_after_close(&[10, 30], 1), 30);
        assert_eq!(neighbor_after_close(&[10, 20], 2), 20);
        assert_eq!(neighbor_after_close(&[], 0), 0);
    }

    #[test]
    fn moves_tabs_one_step_and_stops_at_edges() {
        let mut tabs = vec![1, 2, 3];
        assert!(move_tab_id(&mut tabs, 2, -1));
        assert_eq!(tabs, vec![2, 1, 3]);
        assert!(move_tab_id(&mut tabs, 2, 1));
        assert_eq!(tabs, vec![1, 2, 3]);
        assert!(!move_tab_id(&mut tabs, 1, -1));
        assert!(!move_tab_id(&mut tabs, 3, 1));
    }

    #[test]
    fn ctrl_backspace_removes_only_trailing_horizontal_whitespace() {
        assert_eq!(previous_horizontal_whitespace_start("select ", 7), Some(6));
        assert_eq!(previous_horizontal_whitespace_start("\t  x", 3), Some(0));
        assert_eq!(previous_horizontal_whitespace_start("select", 6), None);
        assert_eq!(previous_horizontal_whitespace_start("select\n", 7), None);
        assert_eq!(previous_horizontal_whitespace_start("aé ", 2), None);
    }
}
