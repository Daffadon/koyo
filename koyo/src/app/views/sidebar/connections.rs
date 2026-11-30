use koyo_core::models::ConnectionProfile;
use uuid::Uuid;

/// One row in the sidebar connection list.
pub(super) struct ConnectionEntry {
    pub(super) profile: ConnectionProfile,
    pub(super) session_id: Option<Uuid>,
    pub(super) connecting: bool,
}

impl ConnectionEntry {
    pub(super) fn is_live(&self) -> bool {
        self.session_id.is_some()
    }
}

/// Collapse live sessions and in-flight connects into one row per profile.
/// A disconnected tab is not a connection, so it keeps its reconnect control
/// in the workspace instead of a grey row here.
pub(super) fn merge_connection_entries(
    mut entries: Vec<ConnectionEntry>,
    order: &[Uuid],
) -> Vec<ConnectionEntry> {
    entries.retain(|entry| entry.is_live() || entry.connecting);
    let mut merged: Vec<ConnectionEntry> = Vec::new();
    for entry in entries {
        match merged
            .iter_mut()
            .find(|kept| kept.profile.id == entry.profile.id)
        {
            Some(kept) => {
                if entry_rank(&entry) < entry_rank(kept) {
                    *kept = entry;
                }
            }
            None => merged.push(entry),
        }
    }
    merged.sort_by_key(|entry| {
        order
            .iter()
            .position(|id| *id == entry.profile.id)
            .unwrap_or(usize::MAX)
    });
    merged
}

fn entry_rank(entry: &ConnectionEntry) -> u8 {
    if entry.session_id.is_some() { 0 } else { 1 }
}

/// Target shown on the row: host and port, or the SQLite file name.
pub(super) fn connection_host(profile: &ConnectionProfile) -> String {
    if !profile.engine.is_sqlite() {
        return format!("{}:{}", profile.host, profile.port);
    }
    std::path::Path::new(&profile.sqlite_path)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| profile.sqlite_path.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use koyo_core::models::{Engine, SslMode};

    fn profile(name: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            engine: Engine::Postgres,
            host: "127.0.0.1".into(),
            port: 5432,
            database: "koyo".into(),
            username: "koyo".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
        }
    }

    fn entry(
        profile: ConnectionProfile,
        session_id: Option<Uuid>,
        connecting: bool,
    ) -> ConnectionEntry {
        ConnectionEntry {
            profile,
            session_id,
            connecting,
        }
    }

    #[test]
    fn one_row_per_profile_prefers_the_live_tab() {
        let alpha = profile("alpha");
        let beta = profile("beta");
        let live_session = Uuid::new_v4();
        let rows = merge_connection_entries(
            vec![
                entry(alpha.clone(), None, false),
                entry(alpha.clone(), Some(live_session), false),
                entry(beta.clone(), Some(Uuid::new_v4()), false),
            ],
            &[beta.id, alpha.id],
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].profile.id, beta.id);
        assert!(rows[0].is_live());
        assert_eq!(rows[1].session_id, Some(live_session));
    }

    #[test]
    fn disconnected_tabs_are_not_listed() {
        let alpha = profile("alpha");
        let rows = merge_connection_entries(vec![entry(alpha.clone(), None, false)], &[alpha.id]);
        assert!(rows.is_empty());
    }

    #[test]
    fn a_connecting_profile_is_listed_once() {
        let alpha = profile("alpha");
        let rows = merge_connection_entries(
            vec![
                entry(alpha.clone(), None, false),
                entry(alpha.clone(), None, true),
            ],
            &[alpha.id],
        );

        assert_eq!(rows.len(), 1);
        assert!(rows[0].connecting);
        assert!(!rows[0].is_live());
    }

    #[test]
    fn rows_show_the_host_or_the_sqlite_file_name() {
        let mut postgres = profile("alpha");
        assert_eq!(connection_host(&postgres), "127.0.0.1:5432");

        postgres.engine = Engine::Sqlite;
        postgres.sqlite_path = "data/koyo.db".into();
        assert_eq!(connection_host(&postgres), "koyo.db");
    }
}
