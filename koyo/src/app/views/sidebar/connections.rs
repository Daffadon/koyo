use koyo_core::models::{ConnectionInfo, ConnectionProfile};
use uuid::Uuid;

/// One row in the sidebar connection list.
pub(super) struct ConnectionEntry {
    pub(super) profile: ConnectionProfile,
    pub(super) tab_id: Option<u64>,
    pub(super) session_id: Option<Uuid>,
    pub(super) connecting: bool,
    pub(super) object_count: usize,
    pub(super) server: Option<String>,
}

impl ConnectionEntry {
    pub(super) fn is_live(&self) -> bool {
        self.session_id.is_some()
    }
}

/// Collapse tabs and parked sessions into one row per profile. A live session
/// outranks a pending connect, which outranks a disconnected tab.
pub(super) fn merge_connection_entries(
    entries: Vec<ConnectionEntry>,
    order: &[Uuid],
) -> Vec<ConnectionEntry> {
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
    if entry.session_id.is_some() {
        0
    } else if entry.connecting {
        1
    } else {
        2
    }
}

pub(super) fn server_summary(connection: &ConnectionInfo) -> String {
    let version = connection
        .server_version
        .split(' ')
        .next()
        .unwrap_or_default();
    format!("{} · {}", connection.current_user, version)
}

pub(super) fn connection_target(profile: &ConnectionProfile) -> String {
    if profile.engine.is_sqlite() {
        profile.sqlite_path.clone()
    } else {
        format!("{}@{}:{}", profile.username, profile.host, profile.port)
    }
}

pub(super) fn connection_database(profile: &ConnectionProfile) -> String {
    if profile.engine.is_sqlite() {
        "SQLite file".to_string()
    } else {
        profile.database.clone()
    }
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
        tab_id: Option<u64>,
    ) -> ConnectionEntry {
        ConnectionEntry {
            profile,
            tab_id,
            session_id,
            connecting,
            object_count: 0,
            server: None,
        }
    }

    #[test]
    fn one_row_per_profile_prefers_the_live_tab() {
        let alpha = profile("alpha");
        let beta = profile("beta");
        let live_session = Uuid::new_v4();
        let rows = merge_connection_entries(
            vec![
                entry(alpha.clone(), None, false, Some(1)),
                entry(alpha.clone(), Some(live_session), false, Some(2)),
                entry(beta.clone(), Some(Uuid::new_v4()), false, None),
            ],
            &[beta.id, alpha.id],
        );

        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].profile.id, beta.id);
        assert!(rows[0].is_live());
        assert_eq!(rows[1].tab_id, Some(2));
        assert_eq!(rows[1].session_id, Some(live_session));
    }

    #[test]
    fn a_connecting_tab_outranks_a_disconnected_one() {
        let alpha = profile("alpha");
        let rows = merge_connection_entries(
            vec![
                entry(alpha.clone(), None, false, Some(1)),
                entry(alpha.clone(), None, true, Some(2)),
            ],
            &[alpha.id],
        );

        assert_eq!(rows.len(), 1);
        assert!(rows[0].connecting);
        assert_eq!(rows[0].tab_id, Some(2));
    }
}
