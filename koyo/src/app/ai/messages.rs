use super::tools::AiToolCall;
use serde::{Deserialize, Serialize};

use super::{AI_THREAD_BYTES, AI_THREAD_MESSAGES, AI_TRANSCRIPT_BYTES, AI_TRANSCRIPT_LIMIT};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AiRole {
    User,
    Assistant,
    Summary,
    Thinking,
    Tool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AiToolTrace {
    pub(crate) name: String,
    pub(crate) arguments: String,
    #[serde(default)]
    pub(crate) done: bool,
    #[serde(default)]
    pub(crate) error: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AiMessage {
    pub(crate) role: AiRole,
    pub(crate) content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tool: Option<AiToolTrace>,
}

impl AiMessage {
    pub(crate) fn user(content: impl Into<String>) -> Self {
        Self {
            role: AiRole::User,
            content: content.into(),
            tool: None,
        }
    }

    pub(crate) fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: AiRole::Assistant,
            content: content.into(),
            tool: None,
        }
    }

    pub(crate) fn summary(content: impl Into<String>) -> Self {
        Self {
            role: AiRole::Summary,
            content: content.into(),
            tool: None,
        }
    }

    pub(crate) fn thinking(content: impl Into<String>) -> Self {
        Self {
            role: AiRole::Thinking,
            content: content.into(),
            tool: None,
        }
    }

    pub(crate) fn tool_call(name: impl Into<String>, arguments: impl Into<String>) -> Self {
        Self {
            role: AiRole::Tool,
            content: String::new(),
            tool: Some(AiToolTrace {
                name: name.into(),
                arguments: arguments.into(),
                done: false,
                error: false,
            }),
        }
    }
}

fn message_size(message: &AiMessage) -> usize {
    let tool = message
        .tool
        .as_ref()
        .map_or(0, |tool| tool.name.len() + tool.arguments.len());
    message.content.len() + tool
}

#[derive(Clone, Debug)]
pub(crate) enum ChatTurn {
    System(String),
    User(String),
    Assistant {
        content: String,
        tool_calls: Vec<AiToolCall>,
    },
    Tool {
        call_id: String,
        name: String,
        content: String,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct AiThread {
    pub(crate) id: u64,
    pub(crate) title: String,
    pub(crate) messages: Vec<AiMessage>,
}

impl AiThread {
    pub(crate) fn new(id: u64) -> Self {
        Self {
            id,
            title: "New chat".into(),
            messages: Vec::new(),
        }
    }
}

pub(crate) fn thread_title(prompt: &str) -> String {
    let line = prompt.lines().next().unwrap_or_default().trim();
    let mut title = line.chars().take(48).collect::<String>();
    if line.chars().count() > 48 {
        title.push_str("...");
    }
    if title.is_empty() {
        "New chat".into()
    } else {
        title
    }
}

pub(crate) fn thread_title_from_messages(messages: &[AiMessage]) -> String {
    messages
        .iter()
        .find(|message| message.role == AiRole::User)
        .map(|message| thread_title(&message.content))
        .unwrap_or_else(|| "New chat".into())
}

pub(crate) fn transcript_snapshot(messages: &[AiMessage]) -> Vec<AiMessage> {
    let mut snapshot = Vec::new();
    let mut bytes = 0usize;
    for message in messages.iter().rev() {
        if message.role != AiRole::Tool && message.content.trim().is_empty() {
            continue;
        }
        let size = message_size(message);
        if snapshot.len() >= AI_THREAD_MESSAGES {
            break;
        }
        if bytes + size > AI_THREAD_BYTES {
            // Keep the newest message even when one answer exceeds the soft
            // byte budget; otherwise a single long reply erases the transcript.
            if snapshot.is_empty() {
                snapshot.push(message.clone());
            }
            break;
        }
        bytes += size;
        snapshot.push(message.clone());
    }
    snapshot.reverse();
    snapshot
}

/// Model-facing transcript: drops UI-only thinking/tool traces, then merges
/// consecutive assistant messages that were separated by a tool round so
/// providers keep the same user/assistant alternation as before.
pub(crate) fn model_transcript_snapshot(messages: &[AiMessage]) -> Vec<AiMessage> {
    let mut snapshot = Vec::new();
    let mut bytes = 0usize;
    for message in messages.iter().rev() {
        if matches!(message.role, AiRole::Tool | AiRole::Thinking)
            || message.content.trim().is_empty()
        {
            continue;
        }
        if snapshot.len() >= AI_TRANSCRIPT_LIMIT {
            break;
        }
        let size = message.content.len();
        if bytes + size > AI_TRANSCRIPT_BYTES {
            if snapshot.is_empty() {
                snapshot.push(message.clone());
            }
            break;
        }
        bytes += size;
        snapshot.push(message.clone());
    }
    snapshot.reverse();
    let mut merged: Vec<AiMessage> = Vec::with_capacity(snapshot.len());
    for mut message in snapshot {
        message.tool = None;
        if let Some(last) = merged.last_mut()
            && last.role == AiRole::Assistant
            && message.role == AiRole::Assistant
        {
            last.content.push_str("\n\n");
            last.content.push_str(&message.content);
            continue;
        }
        merged.push(message);
    }
    let leading_assistants = merged
        .iter()
        .take_while(|message| message.role == AiRole::Assistant)
        .count();
    if leading_assistants > 0 {
        merged.drain(..leading_assistants);
    }
    merged
}

/// Keep the live thread bounded. The request snapshot has its own, tighter
/// cap; without this, a long-lived thread would keep every old reply in memory
/// and in `state.enc`.
pub(crate) fn trim_thread_messages(messages: &mut Vec<AiMessage>) {
    let mut start = messages.len();
    let mut bytes = 0usize;
    for (index, message) in messages.iter().enumerate().rev() {
        let next_bytes = bytes.saturating_add(message_size(message));
        let too_many = messages.len() - index > AI_THREAD_MESSAGES;
        let too_large = next_bytes > AI_THREAD_BYTES && index + 1 < messages.len();
        if too_many || too_large {
            start = index + 1;
            break;
        }
        bytes = next_bytes;
        start = index;
    }
    if start > 0 {
        messages.drain(..start);
    }
}

pub(crate) fn append_ai_delta(messages: &mut Vec<AiMessage>, text: &str) {
    if let Some(last) = messages.last_mut()
        && last.role == AiRole::Assistant
    {
        last.content.push_str(text);
    } else {
        messages.push(AiMessage::assistant(text));
    }
}

pub(crate) fn append_ai_thinking(messages: &mut Vec<AiMessage>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = messages.last_mut()
        && last.role == AiRole::Thinking
    {
        last.content.push_str(text);
        return;
    }
    discard_empty_assistant(messages);
    messages.push(AiMessage::thinking(text));
}

pub(crate) fn append_ai_tool_call(messages: &mut Vec<AiMessage>, name: &str, arguments: &str) {
    discard_empty_assistant(messages);
    messages.push(AiMessage::tool_call(name, arguments));
}

pub(crate) fn finish_ai_tool_call(
    messages: &mut Vec<AiMessage>,
    name: &str,
    output: String,
    error: bool,
) {
    if let Some(message) = messages.iter_mut().rev().find(|message| {
        message.role == AiRole::Tool
            && message
                .tool
                .as_ref()
                .is_some_and(|tool| tool.name == name && !tool.done)
    }) {
        message.content = output;
        if let Some(tool) = &mut message.tool {
            tool.done = true;
            tool.error = error;
        }
        return;
    }
    messages.push(AiMessage {
        role: AiRole::Tool,
        content: output,
        tool: Some(AiToolTrace {
            name: name.to_string(),
            arguments: String::new(),
            done: true,
            error,
        }),
    });
}

pub(crate) fn settle_pending_tools(messages: &mut Vec<AiMessage>) {
    for message in messages.iter_mut() {
        if message.role != AiRole::Tool {
            continue;
        }
        if let Some(tool) = &mut message.tool
            && !tool.done
        {
            tool.done = true;
            tool.error = true;
            if message.content.trim().is_empty() {
                message.content = "Stopped before the tool returned.".into();
            }
        }
    }
}

pub(crate) fn discard_empty_assistant(messages: &mut Vec<AiMessage>) {
    if messages
        .last()
        .is_some_and(|message| message.role == AiRole::Assistant && message.content.is_empty())
    {
        messages.pop();
    }
}

pub(crate) fn finish_reply(messages: &mut Vec<AiMessage>, error: Option<String>) -> String {
    settle_pending_tools(messages);
    discard_empty_assistant(messages);
    match error {
        Some(error) => error,
        None if messages
            .last()
            .is_none_or(|message| message.role != AiRole::Assistant) =>
        {
            "AI returned an empty response.".into()
        }
        None => String::new(),
    }
}

pub(crate) fn apply_compact_result(
    messages: &mut Vec<AiMessage>,
    result: Result<String, String>,
) -> String {
    match result {
        Ok(summary) if !summary.trim().is_empty() => {
            *messages = vec![AiMessage::summary(summary.trim().to_string())];
            String::new()
        }
        Ok(_) => "AI returned an empty summary.".into(),
        Err(error) => error,
    }
}

pub(crate) fn compact_chunks(messages: &[AiMessage], max_bytes: usize) -> Vec<Vec<AiMessage>> {
    let mut chunks = Vec::new();
    let mut current = Vec::new();
    let mut current_bytes = 0usize;
    for message in messages {
        if matches!(message.role, AiRole::Tool | AiRole::Thinking)
            || message.content.trim().is_empty()
        {
            continue;
        }
        for part in split_utf8(&message.content, max_bytes) {
            if !current.is_empty() && current_bytes + part.len() > max_bytes {
                chunks.push(std::mem::take(&mut current));
                current_bytes = 0;
            }
            current.push(AiMessage {
                role: message.role,
                content: part.to_string(),
                tool: None,
            });
            current_bytes += part.len();
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

pub(crate) fn split_utf8(text: &str, max_bytes: usize) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    while start < text.len() {
        let mut end = (start + max_bytes).min(text.len());
        while end > start && !text.is_char_boundary(end) {
            end -= 1;
        }
        if end == start {
            end = start + text[start..].chars().next().map_or(1, char::len_utf8);
        }
        parts.push(&text[start..end]);
        start = end;
    }
    parts
}
