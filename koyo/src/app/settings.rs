use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use koyo_core::models::ConnectionProfile;
use koyo_core::storage::{EncryptedStateStore, default_config_dir};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::agent_bridge::AgentBridgeTools;
use super::ai::{AiMessage, AiThread, DEFAULT_AI_CONFIG, DEFAULT_AI_WIDTH};
use super::{
    DEFAULT_HISTORY_LIMIT, DEFAULT_IDLE_POOL_SIZE, DEFAULT_IDLE_POOL_TTL_SECS, DEFAULT_PAGE_LIMIT,
    DEFAULT_QUERY_TIMEOUT_SECS, DEFAULT_SIDEBAR_WIDTH,
};

const STATE_FILE: &str = "state.enc";
const AI_STATE_FILE: &str = "ai.enc";
const SAVE_FLUSH_TIMEOUT: Duration = Duration::from_secs(5);
const LEGACY_STATE_FILE: &str = "state.json";
const MAX_HISTORY_ENTRY_BYTES: usize = 64 * 1024;
const MAX_HISTORY_TOTAL_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SettingsSection {
    #[default]
    Appearance,
    Data,
    Shortcuts,
    Notifications,
    Connections,
    AgentBridge,
    About,
}

impl SettingsSection {
    pub(crate) const ALL: [Self; 7] = [
        Self::Appearance,
        Self::Data,
        Self::Shortcuts,
        Self::Notifications,
        Self::Connections,
        Self::AgentBridge,
        Self::About,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Data => "Data & SQL",
            Self::Shortcuts => "Keyboard",
            Self::Notifications => "Notifications",
            Self::Connections => "Connections",
            Self::AgentBridge => "Agent Bridge",
            Self::About => "About",
        }
    }

    pub(crate) fn description(self) -> &'static str {
        match self {
            Self::Appearance => "Pick the palette for the workspace, tables, and chrome.",
            Self::Data => "Set table page size, query timeout, and history depth.",
            Self::Shortcuts => "Bind every Koyo action to your own keys.",
            Self::Notifications => "Choose which events show a toast.",
            Self::Connections => "Review connections kept open without a tab.",
            Self::AgentBridge => "Expose schema metadata and connection tools to local MCP agents.",
            Self::About => "Version, executable checksum, and local log location.",
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PersistedState {
    pub(crate) theme: String,
    pub(crate) sidebar_open: bool,
    #[serde(default = "default_sidebar_width")]
    pub(crate) sidebar_width: f32,
    pub(crate) ai_open: bool,
    #[serde(default = "default_ai_width")]
    pub(crate) ai_width: f32,
    #[serde(default = "default_ai_config")]
    pub(crate) ai_config_json: String,
    /// Legacy AI transcript fields, read once for migration and never written.
    #[serde(default, skip_serializing)]
    pub(crate) ai_messages: Vec<AiMessage>,
    #[serde(default, skip_serializing)]
    pub(crate) ai_threads: Vec<AiThread>,
    #[serde(default, skip_serializing)]
    pub(crate) ai_active_thread: u64,
    #[serde(default = "default_next_ai_thread_id", skip_serializing)]
    pub(crate) next_ai_thread_id: u64,
    /// AI conversations are written to `ai.enc` only while the sidebar is loaded.
    #[serde(skip)]
    pub(crate) ai_state: Option<PersistedAiState>,
    pub(crate) split_ratio: f32,
    pub(crate) history: Vec<QueryHistoryEntry>,
    #[serde(default)]
    pub(crate) saved_queries: Vec<SavedQuery>,
    #[serde(default)]
    pub(crate) history_collapsed: bool,
    pub(crate) workspace: WorkspaceSnapshot,
    #[serde(default)]
    pub(crate) notifications: NotificationPreferences,
    #[serde(default = "default_idle_pool_size")]
    pub(crate) idle_pool_size: usize,
    #[serde(default = "default_idle_pool_ttl_secs")]
    pub(crate) idle_pool_ttl_secs: u64,
    #[serde(default = "default_page_limit")]
    pub(crate) page_limit: u32,
    #[serde(default = "default_query_timeout_secs")]
    pub(crate) query_timeout_secs: u64,
    #[serde(default = "default_history_limit")]
    pub(crate) history_limit: usize,
    /// Saved connection IDs in most-recently-used order.
    #[serde(default, deserialize_with = "deserialize_recent_profiles")]
    pub(crate) recent_profiles: Vec<Uuid>,
    #[serde(default)]
    pub(crate) shortcuts: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) agent_bridge_enabled: bool,
    #[serde(default)]
    pub(crate) agent_bridge_token: String,
    #[serde(default)]
    pub(crate) agent_bridge_tools: AgentBridgeTools,
}

/// Older state files may contain malformed recency entries; ignore anything
/// that is not a valid UUID instead of failing the whole load.
fn deserialize_recent_profiles<'de, D>(deserializer: D) -> Result<Vec<Uuid>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let ids = Vec::<String>::deserialize(deserializer)?;
    Ok(ids
        .into_iter()
        .filter_map(|id| Uuid::parse_str(&id).ok())
        .collect())
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct PersistedAiState {
    pub(crate) threads: Vec<AiThread>,
    pub(crate) active_thread: u64,
    #[serde(default = "default_next_ai_thread_id")]
    pub(crate) next_thread_id: u64,
}

impl Default for PersistedAiState {
    fn default() -> Self {
        Self {
            threads: Vec::new(),
            active_thread: 0,
            next_thread_id: 1,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct NotificationPreferences {
    pub(crate) enabled: bool,
    pub(crate) connections: bool,
    pub(crate) queries: bool,
    pub(crate) data: bool,
    pub(crate) exports: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            connections: true,
            queries: false,
            data: true,
            exports: true,
        }
    }
}

impl Default for PersistedState {
    fn default() -> Self {
        Self {
            theme: "dark".into(),
            sidebar_open: true,
            sidebar_width: default_sidebar_width(),
            ai_open: false,
            ai_width: default_ai_width(),
            ai_config_json: default_ai_config(),
            ai_messages: Vec::new(),
            ai_threads: Vec::new(),
            ai_active_thread: 0,
            next_ai_thread_id: 1,
            ai_state: None,
            split_ratio: 0.5,
            history: Vec::new(),
            saved_queries: Vec::new(),
            history_collapsed: false,
            workspace: WorkspaceSnapshot::default(),
            notifications: NotificationPreferences::default(),
            idle_pool_size: default_idle_pool_size(),
            idle_pool_ttl_secs: default_idle_pool_ttl_secs(),
            page_limit: default_page_limit(),
            query_timeout_secs: default_query_timeout_secs(),
            history_limit: default_history_limit(),
            recent_profiles: Vec::new(),
            shortcuts: BTreeMap::new(),
            agent_bridge_enabled: false,
            agent_bridge_token: String::new(),
            agent_bridge_tools: AgentBridgeTools::default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedQuery {
    pub(crate) name: String,
    pub(crate) sql: String,
    #[serde(default)]
    pub(crate) profile_id: Option<String>,
    #[serde(default)]
    pub(crate) at: u64,
}

pub(crate) const MAX_SAVED_QUERIES: usize = 100;
const MAX_SAVED_QUERY_BYTES: usize = 512 * 1024;

/// Keep the saved query library within bounded size for `state.enc`.
pub(crate) fn trim_saved_queries(queries: &mut Vec<SavedQuery>) {
    queries.truncate(MAX_SAVED_QUERIES);
    let mut total = 0usize;
    let mut keep = 0usize;
    for query in queries.iter() {
        let size =
            query.name.len() + query.sql.len() + query.profile_id.as_deref().map_or(0, str::len);
        if keep > 0 && total.saturating_add(size) > MAX_SAVED_QUERY_BYTES {
            break;
        }
        total = total.saturating_add(size);
        keep += 1;
    }
    queries.truncate(keep);
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct QueryHistoryEntry {
    pub(crate) sql: String,
    pub(crate) profile_id: Option<String>,
    pub(crate) profile_name: String,
    pub(crate) success: bool,
    pub(crate) duration_ms: u64,
    pub(crate) at: u64,
}

/// Cap query history by entry count, per-entry SQL size, and total SQL bytes
/// so large pasted scripts cannot bloat `state.enc` on every save.
pub(crate) fn trim_history(history: &mut Vec<QueryHistoryEntry>, limit: usize) {
    history.truncate(limit);
    let mut total_bytes = 0usize;
    let mut keep = 0usize;
    for entry in history.iter_mut() {
        if entry.sql.len() > MAX_HISTORY_ENTRY_BYTES {
            let cut = entry.sql.floor_char_boundary(MAX_HISTORY_ENTRY_BYTES);
            entry.sql.truncate(cut);
        }
        let next_bytes = total_bytes.saturating_add(entry.sql.len());
        if keep > 0 && next_bytes > MAX_HISTORY_TOTAL_BYTES {
            break;
        }
        total_bytes = next_bytes;
        keep += 1;
    }
    history.truncate(keep);
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct WorkspaceSnapshot {
    pub(crate) split: Option<String>,
    pub(crate) primary: Vec<TabSnapshot>,
    pub(crate) secondary: Vec<TabSnapshot>,
    pub(crate) primary_active: usize,
    pub(crate) secondary_active: usize,
    pub(crate) focus_secondary: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(crate) enum TabSnapshot {
    Query {
        profile_id: Option<String>,
        sql: String,
    },
    Table {
        profile_id: Option<String>,
        schema: String,
        table: String,
    },
    Erd {
        profile_id: Option<String>,
    },
}

impl TabSnapshot {
    pub(crate) fn profile_id(&self) -> Option<&str> {
        match self {
            TabSnapshot::Query { profile_id, .. }
            | TabSnapshot::Table { profile_id, .. }
            | TabSnapshot::Erd { profile_id } => profile_id.as_deref(),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct SettingsStore {
    encrypted: EncryptedStateStore,
    ai: EncryptedStateStore,
    legacy_path: PathBuf,
}

pub(crate) struct LoadedState {
    pub(crate) state: PersistedState,
    pub(crate) warning: Option<String>,
}

#[derive(Default)]
struct SaveQueueState {
    pending: Option<PersistedState>,
    generation: u64,
    saved_generation: u64,
    error: Option<String>,
}

#[derive(Default)]
pub(crate) struct StateSaveQueue {
    state: Mutex<SaveQueueState>,
    wake: Condvar,
}

impl StateSaveQueue {
    fn lock(&self) -> MutexGuard<'_, SaveQueueState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub(crate) fn submit(&self, state: PersistedState) {
        let mut queue = self.lock();
        queue.pending = Some(state);
        queue.generation = queue.generation.wrapping_add(1);
        queue.error = None;
        self.wake.notify_one();
    }

    pub(crate) fn flush(&self, state: PersistedState) -> Result<(), String> {
        let generation = {
            let mut queue = self.lock();
            queue.pending = Some(state);
            queue.generation = queue.generation.wrapping_add(1);
            queue.error = None;
            self.wake.notify_one();
            queue.generation
        };
        let deadline = Instant::now() + SAVE_FLUSH_TIMEOUT;
        let mut queue = self.lock();
        while queue.saved_generation < generation {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err("Saving application state timed out.".into());
            }
            let (next, timeout) = self
                .wake
                .wait_timeout(queue, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue = next;
            if timeout.timed_out() && queue.saved_generation < generation {
                return Err("Saving application state timed out.".into());
            }
        }
        queue.error.take().map_or(Ok(()), Err)
    }

    fn next(&self) -> (PersistedState, u64) {
        let mut queue = self.lock();
        loop {
            if let Some(state) = queue.pending.take() {
                return (state, queue.generation);
            }
            queue = self
                .wake
                .wait(queue)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn finish(&self, generation: u64, error: Option<String>) {
        let mut queue = self.lock();
        queue.error = error;
        queue.saved_generation = generation;
        self.wake.notify_all();
    }
}

pub(crate) fn spawn_state_save_worker(
    queue: Arc<StateSaveQueue>,
    settings: SettingsStore,
    errors: tokio::sync::mpsc::UnboundedSender<String>,
) -> Result<(), String> {
    std::thread::Builder::new()
        .name("koyo-state-save".into())
        .spawn(move || {
            loop {
                let (state, generation) = queue.next();
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    settings.save(&state)
                }))
                .unwrap_or_else(|_| Err("The state save worker panicked.".to_string()));
                if let Err(error) = &result {
                    log::error!("state save worker failed: {error}");
                    let _ = errors.send(error.clone());
                }
                queue.finish(generation, result.err());
            }
        })
        .map(|_| ())
        .map_err(|error| format!("Could not start the state save worker: {error}"))
}

impl SettingsStore {
    pub(crate) fn from_default_dir() -> Self {
        Self::new(default_config_dir())
    }

    pub(crate) fn new(config_dir: impl Into<PathBuf>) -> Self {
        let config_dir = config_dir.into();
        Self {
            encrypted: EncryptedStateStore::new(config_dir.join(STATE_FILE)),
            ai: EncryptedStateStore::new(config_dir.join(AI_STATE_FILE)),
            legacy_path: config_dir.join(LEGACY_STATE_FILE),
        }
    }

    #[cfg(test)]
    pub(crate) fn with_key(config_dir: impl Into<PathBuf>, key: [u8; 32]) -> Self {
        let config_dir = config_dir.into();
        Self {
            encrypted: EncryptedStateStore::with_key(config_dir.join(STATE_FILE), key),
            ai: EncryptedStateStore::with_key(config_dir.join(AI_STATE_FILE), key),
            legacy_path: config_dir.join(LEGACY_STATE_FILE),
        }
    }

    pub(crate) fn load(&self) -> Result<LoadedState, String> {
        if let Some(contents) = self.encrypted.load()? {
            let state = serde_json::from_slice(&contents)
                .map_err(|error| format!("Could not decode application state: {error}"))?;
            let warning = remove_legacy_state(&self.legacy_path);
            return Ok(LoadedState { state, warning });
        }

        if self.legacy_path.exists() {
            let contents = fs::read(&self.legacy_path)
                .map_err(|error| format!("Could not read legacy application state: {error}"))?;
            let state: PersistedState = serde_json::from_slice(&contents)
                .map_err(|error| format!("Could not decode legacy application state: {error}"))?;
            let encoded = serde_json::to_vec_pretty(&state)
                .map_err(|error| format!("Could not encode application state: {error}"))?;
            self.encrypted.save(&encoded)?;
            let warning = remove_legacy_state(&self.legacy_path);
            return Ok(LoadedState { state, warning });
        }

        Ok(LoadedState {
            state: PersistedState::default(),
            warning: None,
        })
    }

    pub(crate) fn save(&self, state: &PersistedState) -> Result<(), String> {
        if let Some(ai) = state.ai_state.as_ref() {
            let contents = serde_json::to_vec(ai)
                .map_err(|error| format!("Could not encode AI state: {error}"))?;
            self.ai.save(&contents)?;
        }
        let contents = serde_json::to_vec_pretty(state)
            .map_err(|error| format!("Could not encode application state: {error}"))?;
        self.encrypted.save(&contents)
    }

    pub(crate) fn has_ai_state(&self) -> bool {
        self.ai.exists()
    }

    pub(crate) fn load_ai(&self) -> Result<Option<PersistedAiState>, String> {
        let Some(contents) = self.ai.load()? else {
            return Ok(None);
        };
        serde_json::from_slice(&contents)
            .map(Some)
            .map_err(|error| format!("Could not decode AI state: {error}"))
    }

    pub(crate) fn save_ai(&self, state: &PersistedAiState) -> Result<(), String> {
        let contents = serde_json::to_vec(state)
            .map_err(|error| format!("Could not encode AI state: {error}"))?;
        self.ai.save(&contents)
    }
}

fn remove_legacy_state(path: &std::path::Path) -> Option<String> {
    if !path.exists() {
        return None;
    }
    fs::remove_file(path).err().map(|error| {
        format!(
            "Encrypted application state is in use, but the old plaintext state.json could not be removed: {error}"
        )
    })
}

pub(crate) fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn default_ai_config() -> String {
    DEFAULT_AI_CONFIG.to_string()
}

fn default_ai_width() -> f32 {
    DEFAULT_AI_WIDTH
}

fn default_sidebar_width() -> f32 {
    DEFAULT_SIDEBAR_WIDTH
}

fn default_idle_pool_size() -> usize {
    DEFAULT_IDLE_POOL_SIZE
}

fn default_idle_pool_ttl_secs() -> u64 {
    DEFAULT_IDLE_POOL_TTL_SECS
}

fn default_page_limit() -> u32 {
    DEFAULT_PAGE_LIMIT
}

fn default_query_timeout_secs() -> u64 {
    DEFAULT_QUERY_TIMEOUT_SECS
}

fn default_history_limit() -> usize {
    DEFAULT_HISTORY_LIMIT
}

fn default_next_ai_thread_id() -> u64 {
    1
}

/// Sort profiles most-recently-used first. Profiles without a recorded use keep
/// their existing store order.
/// Position of a profile in the recency list, or `usize::MAX` if never used.
pub(crate) fn recency_rank(recent_profiles: &[Uuid], id: Uuid) -> usize {
    recent_profiles
        .iter()
        .position(|recent| *recent == id)
        .unwrap_or(usize::MAX)
}

/// Saved profile IDs ordered for display: recently used first, then the stored
/// order for profiles that have not been used yet.
pub(crate) fn profile_order_by_recency(
    profiles: &[ConnectionProfile],
    recent_profiles: &[Uuid],
) -> Vec<Uuid> {
    let mut ordered = profiles
        .iter()
        .map(|profile| profile.id)
        .collect::<Vec<_>>();
    ordered.sort_by_cached_key(|id| recency_rank(recent_profiles, *id));
    ordered
}

/// Drop recency entries for profiles that no longer exist.
pub(crate) fn retain_known_recent_profiles(
    recent_profiles: &mut Vec<Uuid>,
    profiles: &[ConnectionProfile],
) {
    let known = profiles
        .iter()
        .map(|profile| profile.id)
        .collect::<HashSet<_>>();
    recent_profiles.retain(|id| known.contains(id));
}

#[cfg(test)]
mod tests {
    use super::{
        AgentBridgeTools, AiMessage, AiThread, MAX_HISTORY_ENTRY_BYTES, MAX_HISTORY_TOTAL_BYTES,
        NotificationPreferences, PersistedAiState, PersistedState, QueryHistoryEntry, SavedQuery,
        SettingsSection, SettingsStore, StateSaveQueue, TabSnapshot, WorkspaceSnapshot,
        spawn_state_save_worker, trim_history, trim_saved_queries,
    };
    use std::collections::BTreeMap;
    use std::sync::Arc;

    #[test]
    fn profiles_sort_most_recently_used_first() {
        use super::profile_order_by_recency;
        use koyo_core::models::{ConnectionProfile, Engine, SslMode};
        use uuid::Uuid;

        let profile = |name: &str| ConnectionProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            group: String::new(),
            engine: Engine::Postgres,
            host: "localhost".into(),
            port: 5432,
            database: "postgres".into(),
            username: "postgres".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        let alpha = profile("alpha");
        let beta = profile("beta");
        let gamma = profile("gamma");
        let recent = vec![gamma.id, beta.id];
        let profiles = vec![alpha.clone(), beta.clone(), gamma.clone()];

        let ordered = profile_order_by_recency(&profiles, &recent);

        assert_eq!(ordered, vec![gamma.id, beta.id, alpha.id]);
    }

    #[test]
    fn recent_profiles_drop_missing_ids() {
        use super::retain_known_recent_profiles;
        use koyo_core::models::{ConnectionProfile, Engine, SslMode};
        use uuid::Uuid;

        let profile = ConnectionProfile {
            id: Uuid::new_v4(),
            name: "alpha".into(),
            group: String::new(),
            engine: Engine::Postgres,
            host: "localhost".into(),
            port: 5432,
            database: "postgres".into(),
            username: "postgres".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        let mut recent = vec![Uuid::new_v4(), profile.id];
        retain_known_recent_profiles(&mut recent, std::slice::from_ref(&profile));
        assert_eq!(recent, vec![profile.id]);
    }

    #[test]
    fn persisted_recent_profiles_ignore_malformed_ids() {
        use super::PersistedState;

        let kept = uuid::Uuid::new_v4();
        let encoded = format!(r#"{{"recent_profiles":["not-a-uuid","{}"]}}"#, kept);
        let decoded: PersistedState = serde_json::from_str(&encoded).expect("decode state");
        assert_eq!(decoded.recent_profiles, vec![kept]);
    }

    #[test]
    fn persisted_state_round_trips_history_and_tabs() {
        let state = PersistedState {
            theme: "light".into(),
            sidebar_open: false,
            sidebar_width: 340.0,
            ai_open: true,
            ai_width: 520.0,
            ai_config_json: r#"{"base_url":"https://example.test/v1","model":"test"}"#.into(),
            ai_messages: Vec::new(),
            ai_threads: Vec::new(),
            ai_active_thread: 0,
            next_ai_thread_id: 1,
            ai_state: None,
            split_ratio: 0.6,
            history: vec![QueryHistoryEntry {
                sql: "select 1".into(),
                profile_id: Some("profile".into()),
                profile_name: "Local".into(),
                success: true,
                duration_ms: 3,
                at: 42,
            }],
            saved_queries: vec![SavedQuery {
                name: "Daily report".into(),
                sql: "select * from orders".into(),
                profile_id: Some("profile".into()),
                at: 43,
            }],
            history_collapsed: true,
            notifications: NotificationPreferences {
                enabled: true,
                connections: false,
                queries: true,
                data: false,
                exports: true,
            },
            idle_pool_size: 2,
            idle_pool_ttl_secs: 900,
            page_limit: 50,
            query_timeout_secs: 60,
            history_limit: 250,
            recent_profiles: vec![uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)],
            shortcuts: BTreeMap::from([("run_query".into(), "ctrl-alt-r".into())]),
            agent_bridge_enabled: true,
            agent_bridge_token: "bridge-token".into(),
            agent_bridge_tools: AgentBridgeTools {
                list_tables: true,
                list_objects: true,
                list_columns: false,
                list_constraints: true,
                list_indexes: true,
                list_foreign_keys: false,
                get_table_data: true,
                run_query: false,
                execute_mutation: true,
                search_connections: true,
                connect_connection: true,
                disconnect_connection: false,
            },
            workspace: WorkspaceSnapshot {
                split: Some("horizontal".into()),
                primary: vec![TabSnapshot::Query {
                    profile_id: Some("profile".into()),
                    sql: "select 2".into(),
                }],
                secondary: vec![TabSnapshot::Table {
                    profile_id: None,
                    schema: "main".into(),
                    table: "users".into(),
                }],
                primary_active: 0,
                secondary_active: 0,
                focus_secondary: true,
            },
        };

        let encoded = serde_json::to_vec(&state).expect("encode state");
        let decoded: PersistedState = serde_json::from_slice(&encoded).expect("decode state");

        assert_eq!(decoded.theme, "light");
        assert!(!decoded.sidebar_open);
        assert_eq!(decoded.sidebar_width, 340.0);
        assert!(decoded.ai_open);
        assert_eq!(decoded.ai_width, 520.0);
        assert_eq!(
            decoded.ai_config_json,
            r#"{"base_url":"https://example.test/v1","model":"test"}"#
        );
        assert!(decoded.ai_threads.is_empty());
        assert_eq!(decoded.history.len(), 1);
        assert_eq!(decoded.history[0].sql, "select 1");
        assert!(decoded.history_collapsed);
        assert!(decoded.notifications.enabled);
        assert!(!decoded.notifications.connections);
        assert!(decoded.notifications.queries);
        assert!(!decoded.notifications.data);
        assert!(decoded.notifications.exports);
        assert_eq!(decoded.idle_pool_size, 2);
        assert_eq!(decoded.idle_pool_ttl_secs, 900);
        assert_eq!(decoded.page_limit, 50);
        assert_eq!(decoded.query_timeout_secs, 60);
        assert_eq!(decoded.history_limit, 250);
        assert_eq!(
            decoded.recent_profiles,
            [uuid::Uuid::from_u128(1), uuid::Uuid::from_u128(2)]
        );
        assert_eq!(decoded.shortcuts["run_query"], "ctrl-alt-r");
        assert!(decoded.agent_bridge_enabled);
        assert_eq!(decoded.agent_bridge_token, "bridge-token");
        assert!(decoded.agent_bridge_tools.list_tables);
        assert!(decoded.agent_bridge_tools.list_objects);
        assert!(!decoded.agent_bridge_tools.list_columns);
        assert!(decoded.agent_bridge_tools.list_constraints);
        assert!(decoded.agent_bridge_tools.list_indexes);
        assert!(!decoded.agent_bridge_tools.list_foreign_keys);
        assert!(decoded.agent_bridge_tools.get_table_data);
        assert!(!decoded.agent_bridge_tools.run_query);
        assert!(decoded.agent_bridge_tools.execute_mutation);
        assert!(decoded.agent_bridge_tools.search_connections);
        assert!(decoded.agent_bridge_tools.connect_connection);
        assert!(!decoded.agent_bridge_tools.disconnect_connection);
        assert_eq!(decoded.workspace.secondary.len(), 1);
        assert!(decoded.workspace.focus_secondary);
    }

    #[test]
    fn missing_state_uses_stable_defaults() {
        let state: PersistedState = serde_json::from_slice(b"{}").expect("defaults");
        assert_eq!(state.theme, "dark");
        assert!(state.sidebar_open);
        assert_eq!(state.sidebar_width, crate::app::DEFAULT_SIDEBAR_WIDTH);
        assert!(!state.ai_open);
        assert_eq!(state.ai_width, crate::app::DEFAULT_AI_WIDTH);
        assert_eq!(state.ai_config_json, crate::app::DEFAULT_AI_CONFIG);
        assert!(state.ai_messages.is_empty());
        assert!(state.ai_threads.is_empty());
        assert_eq!(state.ai_active_thread, 0);
        assert_eq!(state.next_ai_thread_id, 1);
        assert_eq!(state.split_ratio, 0.5);
        assert!(!state.history_collapsed);
        assert!(state.notifications.enabled);
        assert!(state.notifications.connections);
        assert!(!state.notifications.queries);
        assert!(state.notifications.data);
        assert!(state.notifications.exports);
        assert_eq!(state.idle_pool_size, crate::app::DEFAULT_IDLE_POOL_SIZE);
        assert_eq!(
            state.idle_pool_ttl_secs,
            crate::app::DEFAULT_IDLE_POOL_TTL_SECS
        );
        assert_eq!(state.page_limit, crate::app::DEFAULT_PAGE_LIMIT);
        assert_eq!(
            state.query_timeout_secs,
            crate::app::DEFAULT_QUERY_TIMEOUT_SECS
        );
        assert_eq!(state.history_limit, crate::app::DEFAULT_HISTORY_LIMIT);
        assert!(state.shortcuts.is_empty());
        assert!(!state.agent_bridge_enabled);
        assert!(state.agent_bridge_token.is_empty());
        assert_eq!(state.agent_bridge_tools, AgentBridgeTools::default());
        assert_eq!(state.agent_bridge_tools.enabled_count(), 7);
        assert!(state.agent_bridge_tools.search_connections);
        assert!(!state.agent_bridge_tools.connect_connection);
        assert!(!state.agent_bridge_tools.disconnect_connection);
    }

    #[test]
    fn legacy_agent_bridge_tools_default_dangerous_tools_off() {
        let state: PersistedState = serde_json::from_slice(
            br#"{
                "agent_bridge_tools": {
                    "list_tables": true,
                    "list_objects": true,
                    "list_columns": true,
                    "list_constraints": true,
                    "list_indexes": true,
                    "list_foreign_keys": true
                }
            }"#,
        )
        .expect("legacy bridge tools decode");
        assert_eq!(state.agent_bridge_tools.enabled_count(), 7);
        assert!(state.agent_bridge_tools.search_connections);
        assert!(!state.agent_bridge_tools.connect_connection);
        assert!(!state.agent_bridge_tools.disconnect_connection);
        assert!(!state.agent_bridge_tools.get_table_data);
        assert!(!state.agent_bridge_tools.run_query);
        assert!(!state.agent_bridge_tools.execute_mutation);
    }

    #[test]
    fn legacy_state_without_notifications_uses_defaults() {
        let state: PersistedState =
            serde_json::from_str(r#"{"theme":"light","sidebar_open":false}"#)
                .expect("legacy state");
        assert!(state.notifications.enabled);
        assert!(state.notifications.connections);
        assert!(!state.notifications.queries);
        assert!(state.notifications.data);
        assert!(state.notifications.exports);
    }

    #[test]
    fn partial_notification_preferences_use_defaults() {
        let state: PersistedState = serde_json::from_str(r#"{"notifications":{"queries":true}}"#)
            .expect("partial preferences");
        assert!(state.notifications.enabled);
        assert!(state.notifications.connections);
        assert!(state.notifications.queries);
        assert!(state.notifications.data);
        assert!(state.notifications.exports);
    }

    #[test]
    fn ai_threads_are_stored_separately_from_ui_state() {
        let directory =
            std::env::temp_dir().join(format!("koyo-settings-ai-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let store = SettingsStore::with_key(&directory, [21u8; 32]);
        assert!(!store.has_ai_state());
        assert!(store.load_ai().expect("missing ai state").is_none());

        let ai_state = PersistedAiState {
            threads: vec![AiThread {
                id: 7,
                title: "Thread".into(),
                messages: vec![AiMessage::user("hello")],
            }],
            active_thread: 7,
            next_thread_id: 8,
        };
        let mut state = PersistedState::default();
        state.theme = "light".into();
        state.ai_state = Some(ai_state);
        store.save(&state).expect("save state");
        assert!(store.has_ai_state());

        let loaded = store.load().expect("load state").state;
        assert_eq!(loaded.theme, "light");
        assert!(loaded.ai_threads.is_empty());
        assert!(loaded.ai_state.is_none());
        let loaded_ai = store.load_ai().expect("load ai").expect("ai state");
        assert_eq!(loaded_ai.threads.len(), 1);
        assert_eq!(loaded_ai.threads[0].title, "Thread");
        assert_eq!(loaded_ai.threads[0].messages[0].content, "hello");
        assert_eq!(loaded_ai.active_thread, 7);
        assert_eq!(loaded_ai.next_thread_id, 8);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn settings_store_encrypts_and_reads_state() {
        let directory =
            std::env::temp_dir().join(format!("koyo-settings-encrypted-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let store = SettingsStore::with_key(&directory, [7u8; 32]);
        let mut state = PersistedState::default();
        state.theme = "light".into();
        state.sidebar_open = false;
        state.ai_open = true;
        state.ai_config_json =
            r#"{"provider":"gemini","base_url":"https://example.test/v1","api_key":"ai_secret_value","model":"test"}"#
                .into();
        state.notifications.queries = true;
        state.notifications.exports = false;
        state.idle_pool_size = 2;
        state.idle_pool_ttl_secs = 900;
        state.agent_bridge_token = "bridge_secret_value".into();
        state.history.push(QueryHistoryEntry {
            sql: "select secret_value".into(),
            profile_id: None,
            profile_name: "No profile".into(),
            success: true,
            duration_ms: 1,
            at: 1,
        });

        store.save(&state).expect("save state");
        let encrypted = std::fs::read(directory.join("state.enc")).expect("read encrypted state");
        assert!(
            !encrypted
                .windows(b"select secret_value".len())
                .any(|window| window == b"select secret_value"),
            "plaintext SQL must not be written to state.enc"
        );
        assert!(
            !encrypted
                .windows(b"ai_secret_value".len())
                .any(|window| window == b"ai_secret_value"),
            "plaintext AI API key must not be written to state.enc"
        );
        assert!(
            !encrypted
                .windows(b"bridge_secret_value".len())
                .any(|window| window == b"bridge_secret_value"),
            "plaintext Agent Bridge token must not be written to state.enc"
        );

        let loaded = store.load().expect("load state").state;
        assert_eq!(loaded.theme, "light");
        assert!(!loaded.sidebar_open);
        assert!(loaded.ai_open);
        assert!(loaded.ai_config_json.contains("ai_secret_value"));
        assert!(loaded.ai_config_json.contains("\"provider\":\"gemini\""));
        assert!(loaded.notifications.queries);
        assert!(!loaded.notifications.exports);
        assert_eq!(loaded.idle_pool_size, 2);
        assert_eq!(loaded.idle_pool_ttl_secs, 900);
        assert_eq!(loaded.agent_bridge_token, "bridge_secret_value");
        assert_eq!(loaded.history.len(), 1);
        assert_eq!(loaded.history[0].sql, "select secret_value");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn background_save_flushes_latest_state() {
        let directory =
            std::env::temp_dir().join(format!("koyo-settings-worker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let store = SettingsStore::with_key(&directory, [17u8; 32]);
        let queue = Arc::new(StateSaveQueue::default());
        let (errors, _) = tokio::sync::mpsc::unbounded_channel();
        spawn_state_save_worker(queue.clone(), store.clone(), errors)
            .expect("start state save worker");

        let mut state = PersistedState::default();
        state.theme = "light".into();
        queue.flush(state).expect("flush state");

        let loaded = store.load().expect("load saved state").state;
        assert_eq!(loaded.theme, "light");
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn save_queue_clears_previous_error_on_success() {
        let queue = StateSaveQueue::default();
        queue.finish(1, Some("transient failure".into()));
        queue.finish(2, None);
        let guard = queue.lock();
        assert_eq!(guard.saved_generation, 2);
        assert_eq!(guard.error, None);
    }

    #[test]
    fn trim_saved_queries_caps_count_and_bytes() {
        let mut queries = (0..150)
            .map(|index| SavedQuery {
                name: format!("Query {index}"),
                sql: "SELECT 1".into(),
                profile_id: None,
                at: index,
            })
            .collect::<Vec<_>>();
        trim_saved_queries(&mut queries);
        assert_eq!(queries.len(), 100);

        let mut huge = vec![
            SavedQuery {
                name: "Huge".into(),
                sql: "x".repeat(600 * 1024),
                profile_id: None,
                at: 1,
            },
            SavedQuery {
                name: "Small".into(),
                sql: "SELECT 1".into(),
                profile_id: None,
                at: 2,
            },
        ];
        trim_saved_queries(&mut huge);
        assert_eq!(huge.len(), 1);
        assert_eq!(huge[0].name, "Huge");
    }

    #[test]
    fn trim_history_caps_entry_and_total_bytes() {
        let entry = |sql: String| QueryHistoryEntry {
            sql,
            profile_id: None,
            profile_name: "Local".into(),
            success: true,
            duration_ms: 1,
            at: 1,
        };
        let mut history = (0..12)
            .map(|_| entry("a".repeat(MAX_HISTORY_ENTRY_BYTES + 100)))
            .collect::<Vec<_>>();
        trim_history(&mut history, 100);
        assert!(
            history
                .iter()
                .all(|item| item.sql.len() <= MAX_HISTORY_ENTRY_BYTES)
        );
        let total: usize = history.iter().map(|item| item.sql.len()).sum();
        assert!(total <= MAX_HISTORY_TOTAL_BYTES);
        assert!(!history.is_empty());
    }

    #[test]
    fn encrypted_state_rejects_tampering() {
        let directory =
            std::env::temp_dir().join(format!("koyo-settings-tamper-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let store = SettingsStore::with_key(&directory, [9u8; 32]);
        store.save(&PersistedState::default()).expect("save state");
        let path = directory.join("state.enc");
        let mut contents = std::fs::read(&path).expect("read state");
        let last = contents.len() - 1;
        contents[last] ^= 0x01;
        std::fs::write(&path, contents).expect("write tampered state");

        assert!(store.load().is_err());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn leftover_plaintext_state_is_removed_when_encrypted_state_exists() {
        let directory =
            std::env::temp_dir().join(format!("koyo-settings-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let store = SettingsStore::with_key(&directory, [13u8; 32]);
        store.save(&PersistedState::default()).expect("save state");
        std::fs::write(directory.join("state.json"), b"{}").expect("write stale plaintext");

        store.load().expect("load encrypted state");

        assert!(!directory.join("state.json").exists());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn settings_section_defaults_to_appearance() {
        assert_eq!(SettingsSection::default(), SettingsSection::Appearance);
        assert_eq!(
            SettingsSection::ALL,
            [
                SettingsSection::Appearance,
                SettingsSection::Data,
                SettingsSection::Shortcuts,
                SettingsSection::Notifications,
                SettingsSection::Connections,
                SettingsSection::AgentBridge,
                SettingsSection::About
            ]
        );
    }

    #[test]
    fn plaintext_state_is_migrated_and_removed() {
        let directory =
            std::env::temp_dir().join(format!("koyo-settings-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).expect("create config dir");
        let mut state = PersistedState::default();
        state.theme = "light".into();
        let plaintext = serde_json::to_vec_pretty(&state).expect("encode legacy state");
        std::fs::write(directory.join("state.json"), plaintext).expect("write legacy state");

        let store = SettingsStore::with_key(&directory, [11u8; 32]);
        let loaded = store.load().expect("migrate state").state;

        assert_eq!(loaded.theme, "light");
        assert!(!directory.join("state.json").exists());
        assert!(directory.join("state.enc").exists());
        let _ = std::fs::remove_dir_all(directory);
    }
}
