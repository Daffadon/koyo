use koyo_core::models::ConnectionProfile;
use uuid::Uuid;

/// One row in the sidebar connection list.
pub(super) struct ConnectionEntry<'a> {
    pub(super) profile: &'a ConnectionProfile,
    pub(super) session_id: Option<Uuid>,
    pub(super) connecting: bool,
}

impl ConnectionEntry<'_> {
    pub(super) fn is_live(&self) -> bool {
        self.session_id.is_some()
    }
}

/// Collapse live sessions and in-flight connects into one row per profile.
/// A disconnected tab is not a connection, so it keeps its reconnect control
/// in the workspace instead of a grey row here.
pub(super) fn merge_connection_entries<'a>(
    mut entries: Vec<ConnectionEntry<'a>>,
    order: &[Uuid],
) -> Vec<ConnectionEntry<'a>> {
    entries.retain(|entry| entry.is_live() || entry.connecting);
    let mut merged: Vec<ConnectionEntry<'a>> = Vec::new();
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

fn entry_rank(entry: &ConnectionEntry<'_>) -> u8 {
    if entry.session_id.is_some() { 0 } else { 1 }
}

/// Case-insensitive ASCII substring search. `needle_lower` must already be
/// lowercased; `haystack` is folded on the fly so no allocation is needed.
pub(crate) fn contains_ignore_ascii_case(haystack: &str, needle_lower: &str) -> bool {
    let needle = needle_lower.as_bytes();
    if needle.is_empty() {
        return true;
    }
    let haystack = haystack.as_bytes();
    needle.len() <= haystack.len()
        && haystack
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Target shown on the row: host and port, or the SQLite file name.
pub(super) fn connection_host(profile: &ConnectionProfile) -> String {
    if profile.engine.is_d1() {
        return format!("D1 · {}", profile.database);
    }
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
            group: String::new(),
            engine: Engine::Postgres,
            host: "127.0.0.1".into(),
            port: 5432,
            database: "koyo".into(),
            username: "koyo".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        }
    }

    fn entry(
        profile: &ConnectionProfile,
        session_id: Option<Uuid>,
        connecting: bool,
    ) -> ConnectionEntry<'_> {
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
                entry(&alpha, None, false),
                entry(&alpha, Some(live_session), false),
                entry(&beta, Some(Uuid::new_v4()), false),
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
        let rows = merge_connection_entries(vec![entry(&alpha, None, false)], &[alpha.id]);
        assert!(rows.is_empty());
    }

    #[test]
    fn a_connecting_profile_is_listed_once() {
        let alpha = profile("alpha");
        let rows = merge_connection_entries(
            vec![entry(&alpha, None, false), entry(&alpha, None, true)],
            &[alpha.id],
        );

        assert_eq!(rows.len(), 1);
        assert!(rows[0].connecting);
        assert!(!rows[0].is_live());
    }

    #[test]
    fn empty_needle_matches_everything() {
        assert!(contains_ignore_ascii_case("", ""));
        assert!(contains_ignore_ascii_case("anything", ""));
    }

    #[test]
    fn matcher_folds_ascii_case() {
        assert!(contains_ignore_ascii_case("Users", "us"));
        assert!(contains_ignore_ascii_case("USERS", "users"));
        assert!(contains_ignore_ascii_case("MixedCase", "case"));
        assert!(contains_ignore_ascii_case("public.users", "users"));
    }

    #[test]
    fn matcher_rejects_non_matches() {
        assert!(!contains_ignore_ascii_case("users", "orders"));
        assert!(!contains_ignore_ascii_case("abc", "abcd"));
        assert!(!contains_ignore_ascii_case("", "a"));
    }

    #[test]
    fn matcher_handles_unicode_without_panicking() {
        assert!(contains_ignore_ascii_case("naïve", "na"));
        assert!(contains_ignore_ascii_case("naïve", &"ÏVE".to_lowercase()));
        assert!(!contains_ignore_ascii_case("日本語", "x"));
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
