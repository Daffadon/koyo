use gpui_kit::Window;
use gpui_kit::component::notification::Notification;
use gpui_kit::prelude::*;

use super::notifications::ToastCategory;
use crate::app::{
    KoyoApp, MAX_HISTORY_LIMIT, MAX_IDLE_POOL_SIZE, MAX_IDLE_POOL_TTL_SECS, MAX_PAGE_LIMIT,
    MAX_QUERY_TIMEOUT_SECS, MIN_HISTORY_LIMIT, MIN_IDLE_POOL_TTL_SECS, MIN_PAGE_LIMIT,
    MIN_QUERY_TIMEOUT_SECS, SHORTCUTS, SettingsSection, display_keys, external_shortcut_conflict,
    keys_equal, keys_for, shortcut_conflict, trim_history, validate_keys,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotificationPreference {
    Enabled,
    Connections,
    Queries,
    Data,
    Exports,
}

impl KoyoApp {
    pub(crate) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open
            || self.workspace.dialog.is_some()
            || self.workspace.confirm.is_some()
            || self.workspace.export.is_some()
        {
            return;
        }
        self.settings.open = true;
        self.settings.focus.focus(window, cx);
        cx.notify();
    }

    pub(crate) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.open {
            self.settings.open = false;
            let was_capturing = self.settings.shortcut_capture.take().is_some();
            self.settings.shortcut_error.clear();
            if was_capturing {
                self.apply_shortcut_bindings(cx);
            }
            self.root_focus.focus(window, cx);
            cx.notify();
        }
    }

    pub(crate) fn set_settings_section(
        &mut self,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) {
        if self.settings.section != section {
            self.settings.section = section;
            let was_capturing = self.settings.shortcut_capture.take().is_some();
            if was_capturing {
                self.apply_shortcut_bindings(cx);
            }
            self.settings.shortcut_error.clear();
            cx.notify();
        }
    }

    pub(crate) fn begin_shortcut_capture(
        &mut self,
        action: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.shortcut_capture = Some(action);
        self.settings.shortcut_error.clear();
        self.settings.focus.focus(window, cx);
        self.apply_shortcut_bindings(cx);
        cx.notify();
    }

    pub(crate) fn cancel_shortcut_capture(&mut self, cx: &mut Context<Self>) {
        if self.settings.shortcut_capture.take().is_some() {
            self.apply_shortcut_bindings(cx);
        }
        self.settings.shortcut_error.clear();
        cx.notify();
    }

    pub(crate) fn set_shortcut(
        &mut self,
        action: &'static str,
        keys: String,
        cx: &mut Context<Self>,
    ) {
        let Some(spec) = SHORTCUTS.iter().find(|spec| spec.id == action) else {
            self.settings.shortcut_error = "Unknown shortcut action.".into();
            cx.notify();
            return;
        };
        let os = cx.platform_info().os;
        let current = keys_for(&self.settings.shortcuts, spec);
        if keys_equal(&keys, current, os) {
            self.settings.shortcut_capture = None;
            self.settings.shortcut_error.clear();
            self.apply_shortcut_bindings(cx);
            cx.notify();
            return;
        }
        if let Err(error) = validate_keys(action, &keys, cx) {
            self.settings.shortcut_error = error;
            cx.notify();
            return;
        }
        if let Some(label) = shortcut_conflict(&self.settings.shortcuts, action, &keys, os) {
            self.settings.shortcut_error =
                format!("{} is already used by {label}.", display_keys(&keys));
            cx.notify();
            return;
        }
        if keys_equal(&keys, spec.default_keys, os) {
            self.settings.shortcuts.remove(action);
        } else {
            if let Some(owner) = external_shortcut_conflict(&keys, os, cx) {
                self.settings.shortcut_error =
                    format!("{} is already used by {owner}.", display_keys(&keys));
                cx.notify();
                return;
            }
            self.settings.shortcuts.insert(action.to_string(), keys);
        }
        self.settings.shortcut_capture = None;
        self.settings.shortcut_error.clear();
        self.apply_shortcut_bindings(cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn reset_shortcut(&mut self, action: &'static str, cx: &mut Context<Self>) {
        self.settings.shortcut_capture = None;
        if self.settings.shortcuts.remove(action).is_some() {
            self.persist_state(cx);
        }
        self.apply_shortcut_bindings(cx);
        self.settings.shortcut_error.clear();
        cx.notify();
    }

    pub(crate) fn set_notification_preference(
        &mut self,
        preference: NotificationPreference,
        value: bool,
        cx: &mut Context<Self>,
    ) {
        match preference {
            NotificationPreference::Enabled => self.settings.notifications.enabled = value,
            NotificationPreference::Connections => self.settings.notifications.connections = value,
            NotificationPreference::Queries => self.settings.notifications.queries = value,
            NotificationPreference::Data => self.settings.notifications.data = value,
            NotificationPreference::Exports => self.settings.notifications.exports = value,
        }
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn set_idle_pool_size(&mut self, size: usize, cx: &mut Context<Self>) {
        self.settings.idle_pool_size = size.min(MAX_IDLE_POOL_SIZE);
        self.trim_idle_pool(cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn set_idle_pool_ttl_secs(&mut self, seconds: u64, cx: &mut Context<Self>) {
        self.settings.idle_pool_ttl_secs =
            seconds.clamp(MIN_IDLE_POOL_TTL_SECS, MAX_IDLE_POOL_TTL_SECS);
        self.trim_idle_pool(cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn set_page_limit(&mut self, rows: u32, cx: &mut Context<Self>) {
        self.settings.page_limit = rows.clamp(MIN_PAGE_LIMIT, MAX_PAGE_LIMIT);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn set_query_timeout_secs(&mut self, seconds: u64, cx: &mut Context<Self>) {
        self.settings.query_timeout_secs =
            seconds.clamp(MIN_QUERY_TIMEOUT_SECS, MAX_QUERY_TIMEOUT_SECS);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn set_history_limit(&mut self, entries: usize, cx: &mut Context<Self>) {
        self.settings.history_limit = entries.clamp(MIN_HISTORY_LIMIT, MAX_HISTORY_LIMIT);
        trim_history(&mut self.settings.history, self.settings.history_limit);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn disconnect_idle_connections(&mut self, cx: &mut Context<Self>) {
        let idle = std::mem::take(&mut self.workspace.parked_connections);
        let count = idle.len();
        for parked in idle {
            self.disconnect_session(parked.connection.session_id);
        }
        if count > 0 {
            self.workspace.status = format!("Closed {count} idle connections.");
            self.push_toast(
                ToastCategory::Connections,
                "idle-pool",
                Notification::info(format!(
                    "Closed {count} idle {}.",
                    if count == 1 {
                        "connection"
                    } else {
                        "connections"
                    }
                ))
                .title("Idle connections closed"),
                cx,
            );
        }
        cx.notify();
    }

    fn trim_idle_pool(&mut self, cx: &mut Context<Self>) {
        while self.workspace.parked_connections.len() > self.settings.idle_pool_size {
            let evicted = self.workspace.parked_connections.remove(0);
            self.disconnect_session(evicted.connection.session_id);
        }
        let ttl = std::time::Duration::from_secs(self.settings.idle_pool_ttl_secs);
        let mut index = 0;
        while index < self.workspace.parked_connections.len() {
            if self.workspace.parked_connections[index].parked_at.elapsed() <= ttl {
                index += 1;
                continue;
            }
            let expired = self.workspace.parked_connections.remove(index);
            self.disconnect_session(expired.connection.session_id);
        }
        cx.notify();
    }
}
