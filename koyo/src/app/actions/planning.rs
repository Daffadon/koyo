//! Pure decisions for connection and tab lifecycle.
//!
//! These live away from the GPUI modules so their tests compile without the
//! element types, which exceed the default macro recursion budget.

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
    /// Kill the session instead of parking it.
    Disconnect,
    /// Keep the session in the idle pool for reuse.
    Park,
}

/// Decide whether closing the last tab on a session kills it or parks it.
pub(crate) fn close_session_action(
    session_in_use: bool,
    busy: bool,
    pool_size: usize,
) -> CloseSessionAction {
    if session_in_use {
        CloseSessionAction::Keep
    } else if busy || pool_size == 0 {
        CloseSessionAction::Disconnect
    } else {
        CloseSessionAction::Park
    }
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
        assert_eq!(
            close_session_action(true, true, 0),
            CloseSessionAction::Keep
        );
        assert_eq!(
            close_session_action(true, false, 4),
            CloseSessionAction::Keep
        );
    }

    #[test]
    fn busy_session_is_disconnected() {
        assert_eq!(
            close_session_action(false, true, 4),
            CloseSessionAction::Disconnect
        );
    }

    #[test]
    fn disabled_pool_disconnects() {
        assert_eq!(
            close_session_action(false, false, 0),
            CloseSessionAction::Disconnect
        );
    }

    #[test]
    fn clean_session_is_parked() {
        assert_eq!(
            close_session_action(false, false, 4),
            CloseSessionAction::Park
        );
    }
}
