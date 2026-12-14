//! Pure decisions for connection and tab lifecycle.
//!
//! These live away from the GPUI modules so their tests compile without the
//! element types, which exceed the default macro recursion budget.

use std::time::Duration;

use uuid::Uuid;

/// Which tab a connect request should use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConnectTab {
    /// Create a fresh query tab.
    New,
    /// Reuse the existing target tab.
    Existing(u64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnectPlan {
    pub(crate) tab: ConnectTab,
    pub(crate) adopt_sidebar: bool,
}

/// Minimal facts about the tab named by a connect request's `target`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ConnectTargetTab {
    pub(crate) id: u64,
    pub(crate) profile_id: Option<Uuid>,
    pub(crate) connected: bool,
}

/// Pure target decision for `KoyoApp::connect_profile`.
pub(crate) fn plan_connect_target(
    profile_id: Uuid,
    target: Option<u64>,
    target_tab: Option<ConnectTargetTab>,
    from_dialog: bool,
) -> ConnectPlan {
    let retarget_live_tab = target_tab
        .is_some_and(|tab| tab.connected && tab.profile_id.is_some_and(|id| id != profile_id));
    let adopt_sidebar = from_dialog && (target.is_none() || retarget_live_tab);
    let tab = match target_tab {
        Some(tab) if !retarget_live_tab => ConnectTab::Existing(tab.id),
        _ => ConnectTab::New,
    };
    ConnectPlan { tab, adopt_sidebar }
}

/// What closing a tab should do with its live session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CloseSessionAction {
    /// Another tab still uses the session; leave it alone.
    Keep,
    /// Keep the session without a tab so the connection stays open.
    Park,
}

/// Closing the last tab never closes its connection.
pub(crate) fn close_session_action(session_in_use: bool) -> CloseSessionAction {
    if session_in_use {
        CloseSessionAction::Keep
    } else {
        CloseSessionAction::Park
    }
}

/// Indices of parked connections that should close: expired by `ttl`, then
/// the oldest survivors until at most `cap` remain. Input order is stable for
/// equal ages, so ties close the earlier park first.
pub(crate) fn parked_to_close(ages: &[Duration], ttl: Duration, cap: usize) -> Vec<usize> {
    let mut close: Vec<usize> = ages
        .iter()
        .enumerate()
        .filter(|(_, age)| **age >= ttl)
        .map(|(index, _)| index)
        .collect();

    let mut survivors: Vec<usize> = (0..ages.len())
        .filter(|index| !close.contains(index))
        .collect();
    if survivors.len() > cap {
        // Larger age means parked longer. Close the oldest first.
        survivors.sort_by(|a, b| ages[*b].cmp(&ages[*a]));
        let excess = survivors.len() - cap;
        close.extend(survivors.into_iter().take(excess));
    }

    close.sort_unstable();
    close
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(id: u64, profile_id: Option<Uuid>, connected: bool) -> ConnectTargetTab {
        ConnectTargetTab {
            id,
            profile_id,
            connected,
        }
    }

    #[test]
    fn live_tab_on_another_profile_opens_a_new_tab() {
        let profile_id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let plan = plan_connect_target(
            profile_id,
            Some(7),
            Some(target(7, Some(other), true)),
            false,
        );
        assert_eq!(plan.tab, ConnectTab::New);
        assert!(!plan.adopt_sidebar);
    }

    #[test]
    fn disconnected_tab_is_retargeted_in_place() {
        let profile_id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let plan = plan_connect_target(
            profile_id,
            Some(7),
            Some(target(7, Some(other), false)),
            false,
        );
        assert_eq!(plan.tab, ConnectTab::Existing(7));
    }

    #[test]
    fn missing_target_opens_a_new_tab() {
        let profile_id = Uuid::new_v4();
        let plan = plan_connect_target(profile_id, None, None, false);
        assert_eq!(plan.tab, ConnectTab::New);
    }

    #[test]
    fn in_use_session_is_kept() {
        assert_eq!(close_session_action(true), CloseSessionAction::Keep);
    }

    #[test]
    fn last_tab_parks_the_session() {
        assert_eq!(close_session_action(false), CloseSessionAction::Park);
    }

    #[test]
    fn parked_to_close_expires_old_and_trims_to_cap() {
        let ttl = Duration::from_secs(300);
        // Index 1 is expired, the rest are fresh but exceed a cap of two.
        let ages = [
            Duration::from_secs(10),
            Duration::from_secs(400),
            Duration::from_secs(20),
            Duration::from_secs(30),
            Duration::from_secs(40),
        ];
        // The expired entry and the two oldest survivors (40s, 30s) close.
        assert_eq!(parked_to_close(&ages, ttl, 2), vec![1, 3, 4]);
    }

    #[test]
    fn parked_to_close_keeps_everything_under_cap() {
        let ttl = Duration::from_secs(300);
        let ages = [Duration::from_secs(10), Duration::from_secs(20)];
        assert!(parked_to_close(&ages, ttl, 4).is_empty());
        assert!(parked_to_close(&[], ttl, 4).is_empty());
    }
}
