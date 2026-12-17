use std::ops::Range;

use gpui_kit::component::input::EditorState;
use gpui_kit::{Entity, Window};
use koyo_core::database;
use koyo_core::models::Engine;

use super::*;

impl KoyoApp {
    pub(crate) fn cancel_task(&mut self, tab_id: u64, table_only: bool, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            return;
        };
        let running = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => !table_only && query.running,
            TabBody::Table(table) => table.loading,
            TabBody::Erd(_) => false,
        };
        if !running {
            return;
        }
        let operation_id = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => query.operation_id,
            TabBody::Table(table) => table.operation_id,
            TabBody::Erd(_) => None,
        };
        let Some(operation_id) = operation_id else {
            self.workspace.tabs[index].notice = "This operation cannot be cancelled.".into();
            cx.notify();
            return;
        };
        match &mut self.workspace.tabs[index].body {
            TabBody::Query(query) => query.cancelling = true,
            TabBody::Table(table) => table.cancelling = true,
            TabBody::Erd(_) => return,
        }
        cx.notify();

        let manager = self.manager.clone();
        let engine = self.workspace.tabs[index]
            .profile
            .as_ref()
            .map(|profile| profile.engine);
        self.spawn_task(
            cx,
            tab_id,
            async move {
                database::cancel_query(&manager, connection.session_id, operation_id).await
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    return;
                };
                let same_operation = match &this.workspace.tabs[index].body {
                    TabBody::Query(query) => query.operation_id == Some(operation_id),
                    TabBody::Table(table) => table.operation_id == Some(operation_id),
                    TabBody::Erd(_) => false,
                };
                if !same_operation {
                    return;
                }
                match result {
                    Ok(sent) => {
                        if sent && engine == Some(Engine::SqlServer) {
                            this.disconnect_tabs_for_session(
                                connection.session_id,
                                "SQL Server cancelled the statement by closing its session. Reconnect to continue.",
                                true,
                                cx,
                            );
                        } else {
                            this.workspace.tabs[index].notice = "Cancellation requested.".into();
                        }
                    }
                    Err(error) => {
                        match &mut this.workspace.tabs[index].body {
                            TabBody::Query(query) => query.cancelling = false,
                            TabBody::Table(table) => table.cancelling = false,
                            TabBody::Erd(_) => {}
                        }
                        this.workspace.tabs[index].notice = error;
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn focused_query_editor(&self) -> Option<Entity<EditorState>> {
        self.focused_index().and_then(|index| {
            self.workspace
                .tabs
                .get(index)
                .and_then(|tab| match &tab.body {
                    TabBody::Query(query) => Some(query.editor.clone()),
                    TabBody::Table(_) | TabBody::Erd(_) => None,
                })
        })
    }

    pub(crate) fn apply_editor_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        edit: fn(&str, Range<usize>) -> EditorEdit,
    ) {
        let Some(editor) = self.focused_query_editor() else {
            return;
        };
        editor.update(cx, |editor, cx| {
            let text = editor.value().to_string();
            let selection = editor.selected_range();
            let result = edit(&text, selection.clone());
            if result.text == text && result.selection == selection {
                return;
            }
            editor.set_selected_range(0..text.len(), cx);
            editor.replace(result.text, window, cx);
            let len = editor.value().len();
            let start = result.selection.start.min(len);
            let end = result.selection.end.min(len);
            editor.set_selected_range(start..end, cx);
        });
    }

    pub(crate) fn toggle_sql_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_editor_edit(window, cx, toggle_comment);
    }

    pub(crate) fn move_line_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_editor_edit(window, cx, move_line_up);
    }

    pub(crate) fn move_line_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_editor_edit(window, cx, move_line_down);
    }

    pub(crate) fn duplicate_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_editor_edit(window, cx, duplicate_line);
    }

    pub(crate) fn delete_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.apply_editor_edit(window, cx, delete_line);
    }
}
