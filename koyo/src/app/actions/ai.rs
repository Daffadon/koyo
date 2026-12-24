use gpui_kit::ScrollHandle;
use gpui_kit::Window;
use gpui_kit::component::combobox::ComboboxState;
use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::prelude::*;

use crate::app::*;

fn ai_scroll_near_bottom(scroll: &ScrollHandle) -> bool {
    let offset = f32::from(scroll.offset().y);
    let max = f32::from(scroll.max_offset().y);
    offset <= -max + 32.0
}

pub(crate) fn restore_ai_threads(saved: &PersistedState) -> (Vec<AiThread>, u64, u64) {
    let threads = if !saved.ai_threads.is_empty() {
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
    normalize_ai_threads(threads, saved.ai_active_thread, saved.next_ai_thread_id)
}

pub(crate) fn normalize_ai_threads(
    mut threads: Vec<AiThread>,
    requested_active: u64,
    requested_next: u64,
) -> (Vec<AiThread>, u64, u64) {
    if threads.len() > AI_THREAD_LIMIT
        && let Some(index) = threads
            .iter()
            .position(|thread| thread.id == requested_active)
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
    let active = if threads.iter().any(|thread| thread.id == requested_active) {
        requested_active
    } else {
        threads[0].id
    };
    let max_id = threads
        .iter()
        .map(|thread| thread.id)
        .max()
        .unwrap_or_default();
    let next = requested_next.max(max_id.saturating_add(1)).max(1);
    (threads, active, next)
}

impl KoyoApp {
    /// AI conversations live in a separate encrypted file and are loaded only
    /// when the sidebar is first opened.
    pub(crate) fn ensure_ai_loaded(&mut self, cx: &mut Context<Self>) {
        if self.ai.loaded {
            return;
        }
        self.ai.loaded = true;
        let state = match self.settings_store.load_ai() {
            Ok(Some(state)) => state,
            Ok(None) => PersistedAiState::default(),
            Err(error) => {
                log::warn!("could not load AI state: {error}");
                self.ai.error = error;
                PersistedAiState::default()
            }
        };
        let (threads, active, next) =
            normalize_ai_threads(state.threads, state.active_thread, state.next_thread_id);
        self.ai.threads = threads;
        self.ai.active_thread = active;
        self.ai.next_thread_id = next;
        cx.notify();
    }

    /// Create the composer and provider inputs the first time the sidebar or
    /// its settings are shown. Nothing here is needed while AI stays hidden.
    pub(crate) fn ensure_ai_widgets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ai.widgets.is_some() {
            return;
        }
        let seed = AiConfig::parse(&self.ai.config_json)
            .or_else(|_| AiConfig::parse(DEFAULT_AI_CONFIG))
            .expect("default AI config parses");
        let input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask about your database...")
                .submit_on_enter(true)
                .auto_grow(1, 6)
        });
        let api_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("API key")
                .default_value(seed.api_key.clone())
        });
        let model_picker = cx.new(|cx| {
            ComboboxState::new(ModelListDelegate::new(Vec::new()), Vec::new(), window, cx)
                .searchable(true)
        });
        let model_picker_subscription = subscribe_model_picker(&model_picker, cx);
        let base_url_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(seed.provider.default_base_url())
                .default_value(seed.base_url.clone())
        });
        let config_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .default_value(seed.system_prompt.clone())
                .auto_grow(3, 10)
        });
        self.ai.widgets = Some(AiWidgets {
            input,
            api_key_input,
            model_picker,
            _model_picker_subscription: model_picker_subscription,
            base_url_input,
            config_input,
        });
        self.ai.settings_provider = seed.provider;
        self.ai.settings_reasoning = seed.reasoning_effort;
        self.ai.model_draft = seed.model;
    }
}

mod chat;
mod context;
mod settings;
mod sql;
mod threads;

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
