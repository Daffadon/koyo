use gpui_kit::ScrollHandle;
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
