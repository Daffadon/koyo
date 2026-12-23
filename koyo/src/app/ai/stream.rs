use tokio::sync::mpsc::Sender;

use super::config::{AiConfig, effective_system_prompt};
use super::messages::{AiMessage, AiRole, ChatTurn, compact_chunks};
use super::request::{redact_secret, tool_call_arguments};
use super::tools::{
    AiToolCall, AiToolContext, assistant_tool_specs, execute_tool_result, tool_error_json,
};
use super::transport::{request_stream, stream_inner};
use super::{AI_COMPACT_CHUNK_BYTES, AI_MAX_TOOL_ROUNDS, COMPACT_AI_PROMPT, MERGE_AI_PROMPT};

pub(crate) async fn complete_with_mode(
    config: &AiConfig,
    messages: &[AiMessage],
    raw_system_prompt: bool,
) -> Result<String, String> {
    let (sender, mut receiver) = tokio::sync::mpsc::channel(32);
    let stream = async {
        if let Err(error) = stream_inner(config, messages, &sender, raw_system_prompt).await {
            let _ = sender.send(AiStreamEvent::Error(error)).await;
        }
    };
    tokio::pin!(stream);
    let mut text = String::new();
    let mut error = None;
    loop {
        tokio::select! {
            _ = &mut stream => break,
            event = receiver.recv() => {
                match event {
                    Some(AiStreamEvent::Delta(delta)) => text.push_str(&delta),
                    Some(AiStreamEvent::Error(message)) => error = Some(message),
                    Some(AiStreamEvent::Done)
                    | Some(AiStreamEvent::Thinking(_))
                    | Some(AiStreamEvent::ToolCall { .. })
                    | Some(AiStreamEvent::ToolResult { .. })
                    | None => {}
                }
            }
        }
    }
    while let Ok(event) = receiver.try_recv() {
        match event {
            AiStreamEvent::Delta(delta) => text.push_str(&delta),
            AiStreamEvent::Error(message) => error = Some(message),
            AiStreamEvent::Done
            | AiStreamEvent::Thinking(_)
            | AiStreamEvent::ToolCall { .. }
            | AiStreamEvent::ToolResult { .. } => {}
        }
    }
    if let Some(error) = error {
        return Err(redact_secret(error, &config.api_key));
    }
    if text.trim().is_empty() {
        return Err("AI returned an empty response.".into());
    }
    Ok(text)
}

#[cfg(test)]
pub(crate) async fn complete(config: &AiConfig, messages: &[AiMessage]) -> Result<String, String> {
    complete_with_mode(config, messages, false).await
}

pub(crate) async fn compact(config: &AiConfig, messages: &[AiMessage]) -> Result<String, String> {
    let chunks = compact_chunks(messages, AI_COMPACT_CHUNK_BYTES);
    if chunks.is_empty() {
        return Err("There is no AI context to compact.".into());
    }
    let mut summaries = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let mut chunk_config = config.clone();
        chunk_config.system_prompt = COMPACT_AI_PROMPT.into();
        chunk_config.temperature = Some(0.1);
        chunk_config.max_tokens = 1024;
        summaries.push(complete_with_mode(&chunk_config, &chunk, true).await?);
    }
    let mut rounds = 0;
    while summaries.len() > 1 {
        let prev_len = summaries.len();
        let mut groups: Vec<(String, usize)> = Vec::new();
        let mut group = String::new();
        let mut count = 0usize;
        for summary in summaries {
            if !group.is_empty() && group.len() + summary.len() + 2 > AI_COMPACT_CHUNK_BYTES {
                groups.push((std::mem::take(&mut group), count));
                count = 0;
            }
            if !group.is_empty() {
                group.push_str("\n\n");
            }
            group.push_str(&summary);
            count += 1;
        }
        if !group.is_empty() {
            groups.push((group, count));
        }
        if groups.len() >= prev_len {
            summaries = groups.into_iter().map(|(text, _)| text).collect();
            break;
        }
        let mut merged = Vec::with_capacity(groups.len());
        for (group, group_count) in groups {
            if group_count == 1 {
                merged.push(group);
                continue;
            }
            let mut merge_config = config.clone();
            merge_config.system_prompt = MERGE_AI_PROMPT.into();
            merge_config.temperature = Some(0.1);
            merge_config.max_tokens = 1024;
            merged.push(complete_with_mode(&merge_config, &[AiMessage::user(group)], true).await?);
        }
        summaries = merged;
        rounds += 1;
        if rounds > 4 {
            break;
        }
    }
    Ok(summaries.join("\n\n"))
}

#[derive(Debug)]
pub(crate) enum AiStreamEvent {
    Delta(String),
    Thinking(String),
    ToolCall {
        name: String,
        arguments: String,
    },
    ToolResult {
        name: String,
        output: String,
        error: bool,
    },
    Done,
    Error(String),
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct StreamDelta {
    pub(crate) text: Option<String>,
    pub(crate) thinking: Option<String>,
}

#[derive(Default)]
pub(crate) struct ToolCallBuilder {
    pub(crate) slot: usize,
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) arguments: String,
}

#[derive(Default)]
pub(crate) struct StreamRound {
    pub(crate) text: String,
    pub(crate) calls: Vec<ToolCallBuilder>,
}

impl StreamRound {
    pub(crate) fn indexed_call(&mut self, slot: usize) -> &mut ToolCallBuilder {
        if let Some(index) = self.calls.iter().position(|call| call.slot == slot) {
            return &mut self.calls[index];
        }
        self.calls.push(ToolCallBuilder {
            slot,
            ..Default::default()
        });
        self.calls.last_mut().expect("pushed tool call")
    }

    pub(crate) fn push_call(&mut self) -> &mut ToolCallBuilder {
        let slot = self.calls.len();
        self.calls.push(ToolCallBuilder {
            slot,
            ..Default::default()
        });
        self.calls.last_mut().expect("pushed tool call")
    }

    pub(crate) fn into_parts(self) -> (String, Vec<AiToolCall>) {
        let mut calls = Vec::new();
        for (index, builder) in self.calls.into_iter().enumerate() {
            let name = builder.name.trim().to_string();
            if name.is_empty() {
                continue;
            }
            let id = if builder.id.trim().is_empty() {
                format!("call_{}", index + 1)
            } else {
                builder.id.trim().to_string()
            };
            calls.push(AiToolCall {
                id,
                name,
                arguments: tool_call_arguments(&builder.arguments),
            });
        }
        (self.text, calls)
    }

    pub(crate) fn from_response(text: String, calls: Vec<AiToolCall>) -> Self {
        Self {
            text,
            calls: calls
                .into_iter()
                .enumerate()
                .map(|(slot, call)| ToolCallBuilder {
                    slot,
                    id: call.id,
                    name: call.name,
                    arguments: call.arguments,
                })
                .collect(),
        }
    }
}

/// Run a streaming chat completion and forward deltas to `sink`.
#[cfg(test)]
pub(crate) async fn stream(config: &AiConfig, messages: &[AiMessage], sink: Sender<AiStreamEvent>) {
    if let Err(error) = stream_inner(config, messages, &sink, false).await {
        let error = redact_secret(error, &config.api_key);
        let _ = sink.send(AiStreamEvent::Error(error)).await;
    }
}

/// Run a streaming chat completion with read-only schema tools available. The
/// model can call tools over multiple rounds before producing its final reply.
/// Dangerous data and SQL tools are bridge-only and never exposed here.
pub(crate) async fn stream_with_tools(
    config: &AiConfig,
    messages: &[AiMessage],
    context: AiToolContext,
    sink: Sender<AiStreamEvent>,
) {
    if let Err(error) = stream_with_tools_inner(config, messages, &context, &sink).await {
        let error = redact_secret(error, &config.api_key);
        let _ = sink.send(AiStreamEvent::Error(error)).await;
    }
}

pub(crate) async fn stream_with_tools_inner(
    config: &AiConfig,
    messages: &[AiMessage],
    context: &AiToolContext,
    sink: &Sender<AiStreamEvent>,
) -> Result<(), String> {
    let (system_prompt, mut turns) = prepare_system_and_turns(config, messages, false);
    let tools = assistant_tool_specs();
    for round_index in 0..=AI_MAX_TOOL_ROUNDS {
        let round = request_stream(config, &system_prompt, &turns, &tools, sink).await?;
        let (text, tool_calls) = round.into_parts();
        if tool_calls.is_empty() {
            sink.send(AiStreamEvent::Done)
                .await
                .map_err(|_| "AI stream receiver closed.".to_string())?;
            return Ok(());
        }
        if round_index == AI_MAX_TOOL_ROUNDS {
            return Err("AI requested too many tool calls.".into());
        }
        turns.push(ChatTurn::Assistant {
            content: text,
            tool_calls: tool_calls.clone(),
        });
        for call in tool_calls {
            sink.send(AiStreamEvent::ToolCall {
                name: call.name.clone(),
                arguments: call.arguments.clone(),
            })
            .await
            .map_err(|_| "AI stream receiver closed.".to_string())?;
            let (output, error) = match execute_tool_result(&call, context).await {
                Ok(value) => (value.to_string(), false),
                Err(error) => (tool_error_json(error), true),
            };
            sink.send(AiStreamEvent::ToolResult {
                name: call.name.clone(),
                output: output.clone(),
                error,
            })
            .await
            .map_err(|_| "AI stream receiver closed.".to_string())?;
            turns.push(ChatTurn::Tool {
                call_id: call.id,
                name: call.name,
                content: output,
            });
        }
    }
    Ok(())
}

pub(crate) fn prepare_system_and_turns(
    config: &AiConfig,
    messages: &[AiMessage],
    raw_system_prompt: bool,
) -> (String, Vec<ChatTurn>) {
    let mut system_prompt = if raw_system_prompt {
        config.system_prompt.clone()
    } else {
        effective_system_prompt(&config.system_prompt)
    };
    let mut extra_system = String::new();
    let mut turns = Vec::with_capacity(messages.len());
    for message in messages {
        match message.role {
            AiRole::Summary if !config.provider.is_openai_compatible() => {
                if !extra_system.is_empty() {
                    extra_system.push_str("\n\n");
                }
                extra_system.push_str(&message.content);
            }
            AiRole::Summary => turns.push(ChatTurn::System(message.content.clone())),
            AiRole::User => turns.push(ChatTurn::User(message.content.clone())),
            AiRole::Assistant => turns.push(ChatTurn::Assistant {
                content: message.content.clone(),
                tool_calls: Vec::new(),
            }),
            AiRole::Thinking | AiRole::Tool => {}
        }
    }
    if !extra_system.is_empty() {
        system_prompt.push_str("\n\n");
        system_prompt.push_str(&extra_system);
    }
    (system_prompt, turns)
}
