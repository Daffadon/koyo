use std::time::{Duration, Instant};

use gpui_kit::prelude::*;
use gpui_kit::{Focusable, ScrollHandle, Window};
use tokio::sync::mpsc;

use crate::app::*;

fn ai_scroll_near_bottom(scroll: &ScrollHandle) -> bool {
    let offset = f32::from(scroll.offset().y);
    let max = f32::from(scroll.max_offset().y);
    offset <= -max + 32.0
}

pub(crate) fn restore_ai_threads(saved: &PersistedState) -> (Vec<AiThread>, u64, u64) {
    let mut threads = if !saved.ai_threads.is_empty() {
        saved
            .ai_threads
            .iter()
            .map(|thread| AiThread {
                id: thread.id,
                title: if thread.title.trim().is_empty() {
                    thread_title_from_messages(&thread.messages)
                } else {
                    thread.title.clone()
                },
                messages: thread.messages.clone(),
            })
            .collect::<Vec<_>>()
    } else if !saved.ai_messages.is_empty() {
        let messages = saved.ai_messages.clone();
        vec![AiThread {
            id: 1,
            title: thread_title_from_messages(&messages),
            messages,
        }]
    } else {
        Vec::new()
    };
    if threads.len() > AI_THREAD_LIMIT
        && let Some(index) = threads
            .iter()
            .position(|thread| thread.id == saved.ai_active_thread)
    {
        threads.swap(0, index);
    }
    threads.truncate(AI_THREAD_LIMIT);
    for thread in &mut threads {
        trim_thread_messages(&mut thread.messages);
    }
    if threads.is_empty() {
        threads.push(AiThread::new(1));
    }
    let active = if threads
        .iter()
        .any(|thread| thread.id == saved.ai_active_thread)
    {
        saved.ai_active_thread
    } else {
        threads[0].id
    };
    let max_id = threads
        .iter()
        .map(|thread| thread.id)
        .max()
        .unwrap_or_default();
    let next = saved.next_ai_thread_id.max(max_id.saturating_add(1)).max(1);
    (threads, active, next)
}

impl KoyoApp {
    pub(crate) fn ai_messages(&self) -> &[AiMessage] {
        self.ai
            .threads
            .iter()
            .find(|thread| thread.id == self.ai.active_thread)
            .map(|thread| thread.messages.as_slice())
            .unwrap_or(&[])
    }

    pub(crate) fn ai_schema_context(&self) -> Option<String> {
        let index = self.sidebar_index().or_else(|| self.focused_index())?;
        let tab = self.workspace.tabs.get(index)?;
        let profile = tab.profile.as_ref()?;
        tab.connection.as_ref()?;
        let (foreign_keys, open_table) = match &tab.body {
            TabBody::Table(table) => (
                table.foreign_keys.as_slice(),
                table
                    .page
                    .as_ref()
                    .map(|page| (table.schema.as_str(), table.table.as_str(), page)),
            ),
            TabBody::Query(_) => (&[][..], None),
        };
        schema_context(
            profile.engine,
            &profile.database,
            &tab.catalog.tables,
            &tab.catalog.schema_objects,
            &tab.catalog.columns,
            foreign_keys,
            open_table,
        )
    }

    fn active_ai_thread_mut(&mut self) -> Option<&mut AiThread> {
        self.ai
            .threads
            .iter_mut()
            .find(|thread| thread.id == self.ai.active_thread)
    }

    pub(crate) fn toggle_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.open = !self.ai.open;
        if !self.ai.open {
            self.ai.settings_open = false;
            self.ai.selection = None;
            self.ai.selection_source = None;
            // Closing removes the focused composer. Put focus back on the
            // workspace so the global shortcut can reopen the panel.
            self.root_focus.focus(window, cx);
        } else if !self.ai.settings_open {
            self.focus_ai_input(window, cx);
        }
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn close_ai(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.open = false;
        self.ai.settings_open = false;
        self.ai.selection = None;
        self.ai.selection_source = None;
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

    pub(crate) fn open_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai.settings_open {
            self.ai.settings_open = true;
            self.load_ai_config_input(window, cx);
        }
        self.ai.api_key_input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn cancel_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.settings_open = false;
        self.load_ai_config_input(window, cx);
        self.ai.config_error = AiConfig::parse(&self.ai.config_json)
            .err()
            .unwrap_or_default();
        self.focus_ai_input(window, cx);
        cx.notify();
    }

    pub(crate) fn save_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let seed = AiConfig::parse(&self.ai.config_json)
            .or_else(|_| AiConfig::parse(DEFAULT_AI_CONFIG))
            .expect("default AI config parses");
        let base_url = self.ai.base_url_input.read(cx).value().trim().to_string();
        let api_key = self.ai.api_key_input.read(cx).value().trim().to_string();
        let model = self.ai.model_input.read(cx).value().trim().to_string();
        let system_prompt = self.ai.config_input.read(cx).value().trim().to_string();
        let temperature_text = self
            .ai
            .temperature_input
            .read(cx)
            .value()
            .trim()
            .to_string();
        let max_tokens_text = self.ai.max_tokens_input.read(cx).value().trim().to_string();
        let temperature = if temperature_text.is_empty() {
            None
        } else {
            match temperature_text.parse::<f32>() {
                Ok(value) if (0.0..=2.0).contains(&value) => Some(value),
                Ok(_) => {
                    self.ai.config_error = "Temperature must be between 0 and 2.".into();
                    cx.notify();
                    return;
                }
                Err(_) => {
                    self.ai.config_error = "Temperature must be a number.".into();
                    cx.notify();
                    return;
                }
            }
        };
        let max_tokens = if max_tokens_text.is_empty() {
            2048
        } else {
            match max_tokens_text.parse::<u32>() {
                Ok(value) if value > 0 => value,
                _ => {
                    self.ai.config_error = "Max tokens must be a positive number.".into();
                    cx.notify();
                    return;
                }
            }
        };
        let json = serde_json::json!({
            "provider": self.ai.settings_provider.as_str(),
            "base_url": base_url,
            "api_key": api_key,
            "model": model,
            "system_prompt": system_prompt,
            "temperature": temperature,
            "max_tokens": max_tokens,
            "headers": seed.headers,
        });
        let json = match serde_json::to_string_pretty(&json) {
            Ok(json) => json,
            Err(error) => {
                self.ai.config_error = format!("Could not encode AI configuration: {error}");
                cx.notify();
                return;
            }
        };
        match AiConfig::parse(&json) {
            Ok(config) => {
                let normalized = serde_json::json!({
                    "provider": config.provider.as_str(),
                    "base_url": config.base_url,
                    "api_key": config.api_key,
                    "model": config.model,
                    "system_prompt": config.system_prompt,
                    "temperature": config.temperature,
                    "max_tokens": config.max_tokens,
                    "headers": config.headers,
                });
                self.ai.config_json = serde_json::to_string_pretty(&normalized).unwrap_or(json);
                self.ai.config_error.clear();
                self.ai.model = config.model;
                self.ai.settings_open = false;
                self.persist_state(cx);
                self.focus_ai_input(window, cx);
            }
            Err(error) => self.ai.config_error = error,
        }
        cx.notify();
    }

    pub(crate) fn new_ai_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.pending {
            return;
        }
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
        self.ai.selection = None;
        self.ai.selection_source = None;
        self.ai.settings_open = false;
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        self.focus_ai_input(window, cx);
        cx.notify();
    }

    pub(crate) fn switch_ai_thread(&mut self, delta: isize, cx: &mut Context<Self>) {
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
        self.ai.selection = None;
        self.ai.selection_source = None;
        self.ai.settings_open = false;
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn request_delete_ai_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    fn delete_ai_thread(&mut self, cx: &mut Context<Self>) {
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
        self.ai.selection = None;
        self.ai.selection_source = None;
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn compact_ai_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.pending || self.ai_messages().is_empty() {
            return;
        }
        let mut config = match AiConfig::parse(&self.ai.config_json) {
            Ok(config) => config,
            Err(error) => {
                self.ai.config_error = error.clone();
                self.ai.error = error;
                self.ai.settings_open = true;
                self.load_ai_config_input(window, cx);
                cx.notify();
                return;
            }
        };
        config.session_id = format!("koyo-thread-{}", self.ai.active_thread);

        self.ai.generation = self.ai.generation.wrapping_add(1);
        let generation = self.ai.generation;
        self.ai.pending = true;
        self.ai.compacting = true;
        self.ai.error.clear();
        self.ai.config_error.clear();
        cx.notify();

        let messages = transcript_snapshot(self.ai_messages())
            .into_iter()
            .filter(|message| !message.content.trim().is_empty())
            .collect::<Vec<_>>();
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let task = self.runtime.spawn(async move {
            let _ = result_tx.send(ai::compact(&config, &messages).await);
        });
        self.ai.task = Some(task);
        cx.spawn(async move |this, cx| {
            let result = result_rx
                .await
                .unwrap_or_else(|_| Err("AI compaction was stopped.".to_string()));
            let _ = this.update(cx, |this, cx| {
                if this.ai.generation == generation {
                    this.finish_ai_compact(result, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn stop_ai(&mut self, cx: &mut Context<Self>) {
        if !self.ai.pending {
            return;
        }
        self.ai.generation = self.ai.generation.wrapping_add(1);
        if let Some(task) = self.ai.task.take() {
            task.abort();
        }
        let compacting = self.ai.compacting;
        self.ai.pending = false;
        self.ai.compacting = false;
        if !compacting && let Some(thread) = self.active_ai_thread_mut() {
            discard_empty_assistant(&mut thread.messages);
            trim_thread_messages(&mut thread.messages);
        }
        self.ai.error.clear();
        self.workspace.status = "AI response stopped.".into();
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();
    }

    pub(crate) fn send_ai_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.pending {
            return;
        }
        let prompt = self.ai.input.read(cx).value().trim().to_string();
        if prompt.is_empty() {
            return;
        }
        let mut config = match AiConfig::parse(&self.ai.config_json) {
            Ok(config) => config,
            Err(error) => {
                self.ai.config_error = error.clone();
                self.ai.error = error;
                self.ai.settings_open = true;
                self.load_ai_config_input(window, cx);
                cx.notify();
                return;
            }
        };
        config.session_id = format!("koyo-thread-{}", self.ai.active_thread);

        self.ai.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        if let Some(thread) = self.active_ai_thread_mut() {
            if thread.messages.is_empty() {
                thread.title = thread_title(&prompt);
            }
            thread.messages.push(AiMessage::user(prompt));
            thread.messages.push(AiMessage::assistant(""));
        }
        self.ai.generation = self.ai.generation.wrapping_add(1);
        let generation = self.ai.generation;
        self.ai.pending = true;
        self.ai.compacting = false;
        self.ai.config_error.clear();
        self.ai.error.clear();
        self.ai.selection = None;
        self.ai.selection_source = None;
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();

        let mut messages = transcript_snapshot(self.ai_messages())
            .into_iter()
            .filter(|message| !message.content.trim().is_empty())
            .collect::<Vec<_>>();
        if let Some(context) = self.ai_schema_context() {
            messages.insert(0, AiMessage::summary(context));
        }
        let (sender, mut receiver) = mpsc::channel(32);
        let task = self
            .runtime
            .spawn(async move { ai::stream(&config, &messages, sender).await });
        self.ai.task = Some(task);
        cx.spawn(async move |this, cx| {
            let mut terminal = false;
            let mut pending_text = String::new();
            let mut last_draw = Instant::now();
            const DRAW_INTERVAL: Duration = Duration::from_millis(50);

            while let Some(event) = receiver.recv().await {
                let event = if let AiStreamEvent::Delta(text) = event {
                    pending_text.push_str(&text);
                    // Coalesce every delta already queued so a burst of SSE
                    // events does not reparse the Markdown transcript repeatedly.
                    let mut terminal_event = None;
                    while let Ok(next) = receiver.try_recv() {
                        match next {
                            AiStreamEvent::Delta(more) => pending_text.push_str(&more),
                            other => {
                                terminal_event = Some(other);
                                break;
                            }
                        }
                    }
                    if terminal_event.is_none() && last_draw.elapsed() < DRAW_INTERVAL {
                        continue;
                    }
                    let text = std::mem::take(&mut pending_text);
                    last_draw = Instant::now();
                    let _ = this.update(cx, |this, cx| {
                        if this.ai.generation == generation {
                            this.append_ai_delta(text, cx);
                        }
                    });
                    match terminal_event {
                        Some(event) => event,
                        None => continue,
                    }
                } else {
                    event
                };
                if !pending_text.is_empty() {
                    let text = std::mem::take(&mut pending_text);
                    let _ = this.update(cx, |this, cx| {
                        if this.ai.generation == generation {
                            this.append_ai_delta(text, cx);
                        }
                    });
                }
                match event {
                    AiStreamEvent::Delta(_) => {}
                    AiStreamEvent::Done => {
                        terminal = true;
                        let _ = this.update(cx, |this, cx| {
                            if this.ai.generation == generation {
                                this.finish_ai_stream(None, cx);
                            }
                        });
                        break;
                    }
                    AiStreamEvent::Error(error) => {
                        terminal = true;
                        let _ = this.update(cx, |this, cx| {
                            if this.ai.generation == generation {
                                this.finish_ai_stream(Some(error), cx);
                            }
                        });
                        break;
                    }
                }
            }
            if !terminal {
                if !pending_text.is_empty() {
                    let _ = this.update(cx, |this, cx| {
                        if this.ai.generation == generation {
                            this.append_ai_delta(pending_text, cx);
                        }
                    });
                }
                let _ = this.update(cx, |this, cx| {
                    if this.ai.generation == generation {
                        this.finish_ai_stream(
                            Some("AI stream ended unexpectedly.".to_string()),
                            cx,
                        );
                    }
                });
            }
        })
        .detach();
    }

    fn append_ai_delta(&mut self, text: String, cx: &mut Context<Self>) {
        let follow = ai_scroll_near_bottom(&self.ai.scroll);
        if let Some(thread) = self.active_ai_thread_mut() {
            append_ai_delta(&mut thread.messages, &text);
        }
        if follow {
            self.ai.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    fn finish_ai_stream(&mut self, error: Option<String>, cx: &mut Context<Self>) {
        let follow = ai_scroll_near_bottom(&self.ai.scroll);
        self.ai.task = None;
        self.ai.pending = false;
        self.ai.compacting = false;
        if let Some(thread) = self.active_ai_thread_mut() {
            let reply = finish_reply(&mut thread.messages, error);
            trim_thread_messages(&mut thread.messages);
            self.ai.error = reply;
        }
        if follow {
            self.ai.scroll.scroll_to_bottom();
        }
        self.persist_state(cx);
        cx.notify();
    }

    fn finish_ai_compact(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.ai.task = None;
        self.ai.pending = false;
        self.ai.compacting = false;
        if let Some(thread) = self.active_ai_thread_mut() {
            self.ai.error = apply_compact_result(&mut thread.messages, result);
        }
        if self.ai.error.is_empty() {
            self.workspace.status = "AI context compacted.".into();
        }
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

    fn load_ai_config_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = AiConfig::parse(&self.ai.config_json)
            .or_else(|_| AiConfig::parse(DEFAULT_AI_CONFIG))
            .expect("default AI config parses");
        self.ai.settings_provider = config.provider;
        set_input(&self.ai.api_key_input, &config.api_key, window, cx);
        set_input(&self.ai.model_input, &config.model, window, cx);
        set_input(&self.ai.base_url_input, &config.base_url, window, cx);
        let temperature = config
            .temperature
            .map(|value| value.to_string())
            .unwrap_or_default();
        set_input(&self.ai.temperature_input, &temperature, window, cx);
        set_input(
            &self.ai.max_tokens_input,
            &config.max_tokens.to_string(),
            window,
            cx,
        );
        self.ai.config_input.update(cx, |input, cx| {
            input.set_value(config.system_prompt, window, cx);
        });
    }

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

    fn focus_ai_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_migrates_legacy_transcript_into_a_thread() {
        let mut saved = PersistedState::default();
        saved.ai_messages = vec![
            AiMessage::user("How do I list users?"),
            AiMessage::assistant("Run a SELECT."),
        ];

        let (threads, active, next) = restore_ai_threads(&saved);

        assert_eq!(threads.len(), 1);
        assert_eq!(threads[0].id, 1);
        assert_eq!(threads[0].title, "How do I list users?");
        assert_eq!(threads[0].messages.len(), 2);
        assert_eq!(active, 1);
        assert_eq!(next, 2);
    }

    #[test]
    fn restore_keeps_full_thread_transcripts() {
        let mut saved = PersistedState::default();
        saved.ai_threads = vec![AiThread {
            id: 1,
            title: "Long".into(),
            messages: (0..150)
                .map(|index| AiMessage::user(format!("message {index}")))
                .collect(),
        }];

        let (threads, _, _) = restore_ai_threads(&saved);
        assert_eq!(threads[0].messages.len(), 150);
    }

    #[test]
    fn restore_prefers_threads_and_repairs_active_and_next_ids() {
        let mut saved = PersistedState::default();
        saved.ai_messages = vec![AiMessage::user("ignored legacy")];
        saved.ai_threads = vec![
            AiThread {
                id: 4,
                title: "First".into(),
                messages: vec![AiMessage::user("a")],
            },
            AiThread {
                id: 8,
                title: String::new(),
                messages: vec![AiMessage::user("b")],
            },
        ];
        saved.ai_active_thread = 99;
        saved.next_ai_thread_id = 2;

        let (threads, active, next) = restore_ai_threads(&saved);

        assert_eq!(threads.len(), 2);
        assert_eq!(threads[1].title, "b");
        assert_eq!(active, 4);
        assert_eq!(next, 9);
    }
}
