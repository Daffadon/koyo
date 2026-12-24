use std::time::{Duration, Instant};

use gpui_kit::Window;
use gpui_kit::prelude::*;
use tokio::sync::mpsc;

use super::ai_scroll_near_bottom;
use crate::app::*;

impl KoyoApp {
    pub(crate) fn compact_ai_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_ai_loaded(cx);
        self.ensure_ai_widgets(window, cx);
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

        let messages = model_transcript_snapshot(self.ai_messages());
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
            settle_pending_tools(&mut thread.messages);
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
        self.ensure_ai_loaded(cx);
        self.ensure_ai_widgets(window, cx);
        let prompt = self.ai.widgets().input.read(cx).value().trim().to_string();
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

        self.ai.widgets().input.update(cx, |input, cx| {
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
        self.ai.scroll.scroll_to_bottom();
        self.persist_state(cx);
        cx.notify();

        let messages = model_transcript_snapshot(self.ai_messages());
        let tool_context = self.ai_tool_context();
        let (sender, mut receiver) = mpsc::channel(32);
        let task = self.runtime.spawn(async move {
            ai::stream_with_tools(&config, &messages, tool_context, sender).await
        });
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
                    AiStreamEvent::Thinking(text) => {
                        let _ = this.update(cx, |this, cx| {
                            if this.ai.generation == generation {
                                this.append_ai_thinking(text, cx);
                            }
                        });
                    }
                    AiStreamEvent::ToolCall { name, arguments } => {
                        let _ = this.update(cx, |this, cx| {
                            if this.ai.generation == generation {
                                this.append_ai_tool_call(name, arguments, cx);
                            }
                        });
                    }
                    AiStreamEvent::ToolResult {
                        name,
                        output,
                        error,
                    } => {
                        let _ = this.update(cx, |this, cx| {
                            if this.ai.generation == generation {
                                this.finish_ai_tool_call(&name, output, error, cx);
                            }
                        });
                    }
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

    pub(crate) fn append_ai_delta(&mut self, text: String, cx: &mut Context<Self>) {
        let follow = ai_scroll_near_bottom(&self.ai.scroll);
        if let Some(thread) = self.active_ai_thread_mut() {
            append_ai_delta(&mut thread.messages, &text);
        }
        if follow {
            self.ai.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(crate) fn append_ai_thinking(&mut self, text: String, cx: &mut Context<Self>) {
        let follow = ai_scroll_near_bottom(&self.ai.scroll);
        if let Some(thread) = self.active_ai_thread_mut() {
            append_ai_thinking(&mut thread.messages, &text);
        }
        if follow {
            self.ai.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(crate) fn append_ai_tool_call(
        &mut self,
        name: String,
        arguments: String,
        cx: &mut Context<Self>,
    ) {
        let follow = ai_scroll_near_bottom(&self.ai.scroll);
        if let Some(thread) = self.active_ai_thread_mut() {
            append_ai_tool_call(&mut thread.messages, &name, &arguments);
        }
        if follow {
            self.ai.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(crate) fn finish_ai_tool_call(
        &mut self,
        name: &str,
        output: String,
        error: bool,
        cx: &mut Context<Self>,
    ) {
        let follow = ai_scroll_near_bottom(&self.ai.scroll);
        if let Some(thread) = self.active_ai_thread_mut() {
            finish_ai_tool_call(&mut thread.messages, name, output, error);
        }
        if follow {
            self.ai.scroll.scroll_to_bottom();
        }
        cx.notify();
    }

    pub(crate) fn finish_ai_stream(&mut self, error: Option<String>, cx: &mut Context<Self>) {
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

    pub(crate) fn finish_ai_compact(
        &mut self,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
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
}
