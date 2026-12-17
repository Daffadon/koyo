use gpui_kit::prelude::*;
use gpui_kit::{Focusable, Window};

use crate::app::*;

impl KoyoApp {
    pub(crate) fn ask_ai_about_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.pending {
            return;
        }
        let Some(selection) = self.ai.selection.take() else {
            return;
        };
        self.ai.selection_source = None;
        let quoted = selection
            .trim()
            .lines()
            .map(|line| format!("> {line}"))
            .collect::<Vec<_>>()
            .join("\n");
        let prompt = format!("About this selection:\n\n{quoted}\n\n");
        self.ai.input.update(cx, |input, cx| {
            input.set_value(prompt, window, cx);
        });
        self.ai.settings_open = false;
        self.focus_ai_input(window, cx);
        cx.notify();
    }

    pub(crate) fn insert_ai_selection_into_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(selection) = self.ai.selection.clone() else {
            return;
        };
        let Some(editor) = self.focused_query_editor() else {
            self.workspace.status =
                "Open a SQL tab in the focused pane to insert the selection.".into();
            cx.notify();
            return;
        };
        self.ai.selection = None;
        self.ai.selection_source = None;
        editor.update(cx, |editor, cx| {
            editor.insert(selection, window, cx);
        });
        editor.read(cx).focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub(crate) fn dismiss_ai_selection(&mut self, cx: &mut Context<Self>) {
        if self.ai.selection.take().is_some() {
            self.ai.selection_source = None;
            cx.notify();
        }
    }
}
