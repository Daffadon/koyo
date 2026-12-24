use gpui_kit::Window;
use gpui_kit::prelude::*;

use crate::app::*;

impl KoyoApp {
    pub(crate) fn toggle_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.open = !self.ai.open;
        if !self.ai.open {
            self.ai.settings_open = false;
            self.ai.expanded_ai_tools.clear();
            // Closing removes the focused composer. Put focus back on the
            // workspace so the global shortcut can reopen the panel.
            self.root_focus.focus(window, cx);
        } else {
            self.ensure_ai_loaded(cx);
            self.ensure_ai_widgets(window, cx);
            if !self.ai.settings_open {
                self.focus_ai_input(window, cx);
            }
        }
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn close_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.open = false;
        self.ai.settings_open = false;
        self.ai.expanded_ai_tools.clear();
        self.root_focus.focus(window, cx);
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn set_ai_width(&mut self, width: f32, cx: &mut Context<Self>) {
        let width = width.clamp(MIN_AI_WIDTH, MAX_AI_WIDTH);
        if (self.ai.width - width).abs() > 0.5 {
            self.ai.width = width;
            self.ai.resizing = true;
            cx.notify();
        }
    }

    pub(crate) fn new_ai_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.pending {
            return;
        }
        self.ensure_ai_loaded(cx);
        if self.ai_messages().is_empty() {
            self.focus_ai_input(window, cx);
            return;
        }
        if self.ai.threads.len() >= AI_THREAD_LIMIT {
            self.workspace.status =
                format!("Chat thread limit ({AI_THREAD_LIMIT}) reached. Delete a thread first.");
            cx.notify();
            return;
        }
        let id = self.ai.next_thread_id;
        self.ai.next_thread_id = self.ai.next_thread_id.wrapping_add(1).max(1);
        self.ai.threads.push(AiThread::new(id));
        self.ai.active_thread = id;
        self.ai.error.clear();
        self.ai.expanded_ai_tools.clear();
        self.ai.settings_open = false;
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        self.focus_ai_input(window, cx);
        cx.notify();
    }

    pub(crate) fn switch_ai_thread(&mut self, delta: isize, cx: &mut Context<Self>) {
        self.ensure_ai_loaded(cx);
        if self.ai.pending || self.ai.threads.len() < 2 {
            return;
        }
        let Some(index) = self
            .ai
            .threads
            .iter()
            .position(|thread| thread.id == self.ai.active_thread)
        else {
            return;
        };
        let next = (index as isize + delta).rem_euclid(self.ai.threads.len() as isize) as usize;
        if next == index {
            return;
        }
        self.ai.active_thread = self.ai.threads[next].id;
        self.ai.error.clear();
        self.ai.expanded_ai_tools.clear();
        self.ai.settings_open = false;
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn request_delete_ai_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_ai_loaded(cx);
        if self.ai.pending || self.ai.threads.len() <= 1 {
            return;
        }
        self.confirm(
            window,
            cx,
            "Delete chat thread?",
            "This permanently removes this thread and its messages.",
            |this, cx| this.delete_ai_thread(cx),
        );
    }

    pub(crate) fn delete_ai_thread(&mut self, cx: &mut Context<Self>) {
        self.ensure_ai_loaded(cx);
        if self.ai.pending || self.ai.threads.len() <= 1 {
            return;
        }
        let Some(index) = self
            .ai
            .threads
            .iter()
            .position(|thread| thread.id == self.ai.active_thread)
        else {
            return;
        };
        self.ai.threads.remove(index);
        let next = index.min(self.ai.threads.len() - 1);
        self.ai.active_thread = self.ai.threads[next].id;
        self.ai.error.clear();
        self.ai.expanded_ai_tools.clear();
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn ai_threads_snapshot(&self) -> Vec<AiThread> {
        self.ai
            .threads
            .iter()
            .map(|thread| AiThread {
                id: thread.id,
                title: thread.title.clone(),
                messages: transcript_snapshot(&thread.messages),
            })
            .collect()
    }

    pub(crate) fn toggle_ai_tool_details(&mut self, key: (u64, usize), cx: &mut Context<Self>) {
        if !self.ai.expanded_ai_tools.remove(&key) {
            self.ai.expanded_ai_tools.insert(key);
        }
        cx.notify();
    }

    pub(crate) fn focus_ai_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_ai_widgets(window, cx);
        self.ai.widgets().input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
    }
}
