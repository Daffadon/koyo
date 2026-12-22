use gpui_kit::prelude::*;
use gpui_kit::{Focusable, Window};

use crate::app::*;

impl KoyoApp {
    /// Insert a Markdown code block into the focused SQL editor, or open a new
    /// SQL tab when the focused pane is not showing a query editor.
    pub(crate) fn insert_ai_code_into_editor(
        &mut self,
        code: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if code.trim().is_empty() {
            return;
        }
        if let Some(editor) = self.focused_query_editor() {
            editor.update(cx, |editor, cx| {
                editor.insert(code.to_string(), window, cx);
            });
            editor.read(cx).focus_handle(cx).focus(window, cx);
            self.workspace.status = "Inserted code into the SQL editor.".into();
            cx.notify();
            return;
        }
        self.new_sql_tab(window, cx);
        let Some(tab_id) = self.pane_active_id(self.workspace.focus) else {
            return;
        };
        self.set_history_sql(tab_id, code, window, cx);
        self.focus_query_editor(tab_id, window, cx);
        self.workspace.status = "Opened code in a new SQL tab.".into();
        cx.notify();
    }
}
