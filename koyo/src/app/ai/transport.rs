use std::time::Duration;

use tokio::sync::mpsc::Sender;

use super::config::{AiConfig, AiProvider};
use super::messages::{AiMessage, ChatTurn};
use super::request::request_body_turns;
use super::stream::{AiStreamEvent, StreamDelta, StreamRound, prepare_system_and_turns};
use super::tools::{AiToolCall, AiToolSpec};
use super::{MAX_AI_ERROR_BYTES, MAX_AI_RESPONSE_BYTES, MAX_AI_STREAM_BUFFER_BYTES};

pub(crate) async fn stream_inner(
    config: &AiConfig,
    messages: &[AiMessage],
    sink: &Sender<AiStreamEvent>,
    raw_system_prompt: bool,
) -> Result<(), String> {
    let (system_prompt, turns) = prepare_system_and_turns(config, messages, raw_system_prompt);
    request_stream(config, &system_prompt, &turns, &[], sink).await?;
    sink.send(AiStreamEvent::Done)
        .await
        .map_err(|_| "AI stream receiver closed.".to_string())?;
    Ok(())
}

pub(crate) async fn request_stream(
    config: &AiConfig,
    system_prompt: &str,
    turns: &[ChatTurn],
    tools: &[AiToolSpec],
    sink: &Sender<AiStreamEvent>,
) -> Result<StreamRound, String> {
    crate::app::ensure_crypto_provider();
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(120))
        .user_agent(crate::app::user_agent())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("Could not create the AI HTTP client: {error}"))?;

    let request = request_body_turns(config, system_prompt, turns, tools);

    let mut builder = client.post(config.endpoint()).json(&request);
    let api_key = config.api_key.trim();
    match config.provider {
        AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo | AiProvider::Ollama => {
            if !config
                .headers
                .keys()
                .any(|header| header.eq_ignore_ascii_case("authorization"))
                && !api_key.is_empty()
            {
                builder = builder.bearer_auth(api_key);
            }
        }
        AiProvider::Anthropic => {
            builder = builder.header("anthropic-version", "2023-06-01");
            if !api_key.is_empty() {
                builder = builder.header("x-api-key", api_key);
            }
        }
        AiProvider::Gemini => {
            if !api_key.is_empty() {
                builder = builder.header("x-goog-api-key", api_key);
            }
        }
    }
    if matches!(
        config.provider,
        AiProvider::OpenCode | AiProvider::OpenCodeGo
    ) && !config.session_id.trim().is_empty()
    {
        builder = builder.header("x-opencode-session", config.session_id.trim());
    }
    for (name, value) in &config.headers {
        builder = builder.header(name, value);
    }

    let response = builder
        .send()
        .await
        .map_err(|error| format!("AI request failed: {}", error.without_url()))?;
    let status = response.status();
    if status.is_redirection() {
        log::warn!("AI endpoint returned redirect status {status}; redirects are disabled");
    }
    if !status.is_success() {
        let body = read_truncated_text(response, MAX_AI_ERROR_BYTES).await;
        return Err(format!(
            "AI request failed with {status}: {}",
            api_error_message(&body).unwrap_or_else(|| truncate(&body, 500))
        ));
    }

    let event_stream = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("text/event-stream"));
    if !event_stream {
        let body = read_limited_text(response, MAX_AI_RESPONSE_BYTES).await?;
        let value: serde_json::Value = serde_json::from_str(&body)
            .map_err(|error| format!("Could not decode the AI response: {error}"))?;
        if let Some(error) = provider_error_message(&value) {
            return Err(format!("AI provider error: {error}"));
        }
        let (text, thinking, calls) = parse_response_value(&value, config.provider)?;
        if text.is_empty() && thinking.is_empty() && calls.is_empty() {
            return Err("AI response contained no message content.".into());
        }
        if !thinking.is_empty() {
            sink.send(AiStreamEvent::Thinking(thinking))
                .await
                .map_err(|_| "AI stream receiver closed.".to_string())?;
        }
        if !text.is_empty() {
            sink.send(AiStreamEvent::Delta(text.clone()))
                .await
                .map_err(|_| "AI stream receiver closed.".to_string())?;
        }
        return Ok(StreamRound::from_response(text, calls));
    }

    let mut response = response;
    let mut buffer = Vec::new();
    let mut done = false;
    let mut total_bytes = 0usize;
    let mut round = StreamRound::default();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Could not read the AI stream: {}", error.without_url()))?
    {
        total_bytes += chunk.len();
        if total_bytes > MAX_AI_RESPONSE_BYTES {
            return Err("AI response exceeded the size limit.".into());
        }
        buffer.extend_from_slice(&chunk);
        if buffer.len() > MAX_AI_STREAM_BUFFER_BYTES {
            return Err("AI stream line exceeded the size limit.".into());
        }
        while let Some(line) = take_sse_line(&mut buffer) {
            let line = line?;
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            let data = data.trim();
            if data.is_empty() {
                continue;
            }
            if data == "[DONE]" {
                done = true;
                break;
            }
            if handle_stream_data(data, sink, config.provider, &mut round).await? {
                done = true;
                break;
            }
        }
        if done {
            break;
        }
    }
    if !done {
        let line = String::from_utf8(std::mem::take(&mut buffer))
            .map_err(|error| format!("AI stream was not UTF-8: {error}"))?;
        let line = line.trim();
        if let Some(data) = line.strip_prefix("data:") {
            let data = data.trim();
            if data == "[DONE]" {
                done = true;
            } else if !data.is_empty() {
                done = handle_stream_data(data, sink, config.provider, &mut round).await?;
            }
        }
    }
    if !done {
        return Err("AI stream ended before completion.".into());
    }
    Ok(round)
}

pub(crate) fn take_sse_line(buffer: &mut Vec<u8>) -> Option<Result<String, String>> {
    let index = buffer.iter().position(|byte| *byte == b'\n')?;
    let line_bytes: Vec<u8> = buffer.drain(..=index).collect();
    let mut line = match String::from_utf8(line_bytes) {
        Ok(line) => line,
        Err(error) => return Some(Err(format!("AI stream was not UTF-8: {error}"))),
    };
    if line.ends_with('\n') {
        line.pop();
    }
    if line.ends_with('\r') {
        line.pop();
    }
    Some(Ok(line))
}

pub(crate) async fn handle_stream_data(
    data: &str,
    sink: &Sender<AiStreamEvent>,
    provider: AiProvider,
    round: &mut StreamRound,
) -> Result<bool, String> {
    let value: serde_json::Value = serde_json::from_str(data)
        .map_err(|error| format!("Could not decode an AI stream event: {error}"))?;
    if let Some(error) = provider_error_message(&value) {
        return Err(format!("AI provider error: {error}"));
    }
    let delta = consume_stream_value(&value, provider, round)?;
    if let Some(thinking) = delta.thinking {
        sink.send(AiStreamEvent::Thinking(thinking))
            .await
            .map_err(|_| "AI stream receiver closed.".to_string())?;
    }
    if let Some(text) = delta.text {
        sink.send(AiStreamEvent::Delta(text))
            .await
            .map_err(|_| "AI stream receiver closed.".to_string())?;
    }
    Ok(provider_stream_finished(provider, &value))
}

pub(crate) fn provider_stream_finished(provider: AiProvider, value: &serde_json::Value) -> bool {
    match provider {
        AiProvider::Anthropic => {
            value.get("type").and_then(serde_json::Value::as_str) == Some("message_stop")
        }
        AiProvider::Gemini => value
            .get("candidates")
            .and_then(serde_json::Value::as_array)
            .is_some_and(|candidates| {
                candidates.iter().any(|candidate| {
                    candidate
                        .get("finishReason")
                        .and_then(serde_json::Value::as_str)
                        .is_some_and(|reason| !reason.is_empty())
                })
            }),
        _ => false,
    }
}

pub(crate) fn provider_error_message(value: &serde_json::Value) -> Option<&str> {
    let error = value.get("error")?;
    error
        .get("message")
        .and_then(serde_json::Value::as_str)
        .or_else(|| error.as_str())
}

pub(crate) fn tool_arguments_value(arguments: &serde_json::Value) -> Option<String> {
    match arguments {
        serde_json::Value::String(text) => Some(text.clone()),
        serde_json::Value::Null => None,
        other => Some(other.to_string()),
    }
}

pub(crate) fn consume_stream_value(
    value: &serde_json::Value,
    provider: AiProvider,
    round: &mut StreamRound,
) -> Result<StreamDelta, String> {
    let mut text = String::new();
    let mut thinking = String::new();
    match provider {
        AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo | AiProvider::Ollama => {
            if let Some(choice) = value.get("choices").and_then(|choices| choices.get(0)) {
                if let Some(source) = choice.get("delta").or_else(|| choice.get("message")) {
                    if let Some(tool_calls) = source
                        .get("tool_calls")
                        .and_then(serde_json::Value::as_array)
                    {
                        for item in tool_calls {
                            let slot = item
                                .get("index")
                                .and_then(serde_json::Value::as_u64)
                                .unwrap_or(0) as usize;
                            let builder = round.indexed_call(slot);
                            if let Some(id) = item
                                .get("id")
                                .and_then(serde_json::Value::as_str)
                                .filter(|id| !id.is_empty())
                            {
                                builder.id = id.to_string();
                            }
                            if let Some(function) = item.get("function") {
                                if let Some(name) =
                                    function.get("name").and_then(serde_json::Value::as_str)
                                {
                                    builder.name.push_str(name);
                                }
                                if let Some(arguments) = function.get("arguments") {
                                    if let Some(arguments) = tool_arguments_value(arguments) {
                                        builder.arguments.push_str(&arguments);
                                    }
                                }
                            }
                        }
                    }
                    thinking.push_str(&reasoning_text(source));
                    if let Some(content) = source.get("content") {
                        text.push_str(&content_text(content.clone()));
                    }
                }
                if text.is_empty() {
                    if let Some(fallback) = choice.get("text").and_then(serde_json::Value::as_str) {
                        text.push_str(fallback);
                    }
                }
            }
        }
        AiProvider::Anthropic => {
            let event_type = value
                .get("type")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let index = value
                .get("index")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as usize;
            if event_type == "content_block_start" {
                let mut delta = StreamDelta::default();
                if let Some(block) = value.get("content_block") {
                    match block.get("type").and_then(serde_json::Value::as_str) {
                        Some("tool_use") => {
                            let builder = round.indexed_call(index);
                            if let Some(id) = block.get("id").and_then(serde_json::Value::as_str) {
                                builder.id = id.to_string();
                            }
                            if let Some(name) =
                                block.get("name").and_then(serde_json::Value::as_str)
                            {
                                builder.name.push_str(name);
                            }
                            if let Some(input) = block.get("input")
                                && input.as_object().is_some_and(|object| !object.is_empty())
                            {
                                builder.arguments = input.to_string();
                            }
                        }
                        Some("thinking") => {
                            if let Some(thought) =
                                block.get("thinking").and_then(serde_json::Value::as_str)
                                && !thought.is_empty()
                            {
                                delta.thinking = Some(thought.to_string());
                            }
                        }
                        _ => {}
                    }
                }
                return Ok(delta);
            }
            if let Some(delta) = value.get("delta") {
                if delta.get("type").and_then(serde_json::Value::as_str) == Some("thinking_delta")
                    || delta.get("thinking").is_some()
                {
                    if let Some(thought) = delta.get("thinking").and_then(serde_json::Value::as_str)
                        && !thought.is_empty()
                    {
                        thinking.push_str(thought);
                    }
                    return Ok(StreamDelta {
                        text: None,
                        thinking: (!thinking.is_empty()).then_some(thinking),
                    });
                }
                let partial = delta.get("type").and_then(serde_json::Value::as_str)
                    == Some("input_json_delta")
                    || delta.get("partial_json").is_some();
                if partial {
                    if let Some(fragment) = delta
                        .get("partial_json")
                        .and_then(serde_json::Value::as_str)
                    {
                        round.indexed_call(index).arguments.push_str(fragment);
                    }
                    return Ok(StreamDelta::default());
                }
                if let Some(delta_text) = delta.get("text").and_then(serde_json::Value::as_str)
                    && !delta_text.is_empty()
                {
                    text.push_str(delta_text);
                }
            }
        }
        AiProvider::Gemini => {
            if let Some(parts) = value
                .get("candidates")
                .and_then(|candidates| candidates.get(0))
                .and_then(|candidate| candidate.get("content"))
                .and_then(|content| content.get("parts"))
                .and_then(serde_json::Value::as_array)
            {
                for part in parts {
                    if let Some(part_text) = part.get("text").and_then(serde_json::Value::as_str)
                        && !part_text.is_empty()
                    {
                        if part.get("thought").and_then(serde_json::Value::as_bool) == Some(true) {
                            thinking.push_str(part_text);
                        } else {
                            text.push_str(part_text);
                        }
                    }
                    if let Some(call) = part.get("functionCall") {
                        let builder = round.push_call();
                        if let Some(name) = call.get("name").and_then(serde_json::Value::as_str) {
                            builder.name = name.to_string();
                        }
                        if let Some(arguments) = call.get("args") {
                            builder.arguments = match arguments {
                                serde_json::Value::String(text) => text.clone(),
                                other => other.to_string(),
                            };
                        }
                    }
                }
            }
        }
    }
    if !text.is_empty() {
        round.text.push_str(&text);
    }
    Ok(StreamDelta {
        text: (!text.is_empty()).then_some(text),
        thinking: (!thinking.is_empty()).then_some(thinking),
    })
}

fn reasoning_text(value: &serde_json::Value) -> String {
    ["reasoning_content", "reasoning", "thinking"]
        .iter()
        .filter_map(|key| value.get(*key))
        .map(|value| content_text(value.clone()))
        .collect::<Vec<_>>()
        .join("")
}

#[cfg(test)]
pub(crate) fn stream_delta(value: &serde_json::Value, provider: AiProvider) -> Option<String> {
    let mut round = StreamRound::default();
    consume_stream_value(value, provider, &mut round)
        .ok()
        .and_then(|delta| delta.text)
}

#[cfg(test)]
pub(crate) fn stream_thinking_delta(
    value: &serde_json::Value,
    provider: AiProvider,
) -> Option<String> {
    let mut round = StreamRound::default();
    consume_stream_value(value, provider, &mut round)
        .ok()
        .and_then(|delta| delta.thinking)
}

pub(crate) fn parse_response_value(
    value: &serde_json::Value,
    provider: AiProvider,
) -> Result<(String, String, Vec<AiToolCall>), String> {
    let mut text = String::new();
    let mut thinking = String::new();
    let mut calls = Vec::new();
    match provider {
        AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo | AiProvider::Ollama => {
            let choice = value
                .get("choices")
                .and_then(|choices| choices.get(0))
                .ok_or_else(|| "AI response contained no choices.".to_string())?;
            let message = choice.get("message");
            if let Some(message) = message {
                thinking.push_str(&reasoning_text(message));
            }
            if let Some(content) = message
                .and_then(|message| message.get("content"))
                .or_else(|| choice.get("delta").and_then(|delta| delta.get("content")))
            {
                text = content_text(content.clone());
            }
            if text.trim().is_empty() {
                text = choice
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
            }
            if let Some(tool_calls) = message
                .and_then(|message| message.get("tool_calls"))
                .and_then(serde_json::Value::as_array)
            {
                for (index, item) in tool_calls.iter().enumerate() {
                    let function = item.get("function");
                    let name = function
                        .and_then(|function| function.get("name"))
                        .and_then(serde_json::Value::as_str)
                        .unwrap_or_default();
                    if name.is_empty() {
                        continue;
                    }
                    let arguments = function
                        .and_then(|function| function.get("arguments"))
                        .and_then(tool_arguments_value)
                        .unwrap_or_else(|| "{}".into());
                    let id = item
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .filter(|id| !id.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("call_{}", index + 1));
                    calls.push(AiToolCall {
                        id,
                        name: name.to_string(),
                        arguments,
                    });
                }
            }
        }
        AiProvider::Anthropic => {
            let Some(content) = value.get("content") else {
                return Ok((text, thinking, calls));
            };
            let Some(parts) = content.as_array() else {
                return Ok((content_text(content.clone()), thinking, calls));
            };
            for (index, part) in parts.iter().enumerate() {
                match part.get("type").and_then(serde_json::Value::as_str) {
                    Some("tool_use") => {
                        let name = part
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default();
                        if name.is_empty() {
                            continue;
                        }
                        let input = part
                            .get("input")
                            .cloned()
                            .unwrap_or_else(|| serde_json::json!({}));
                        let arguments = if input.is_object() {
                            input.to_string()
                        } else {
                            "{}".into()
                        };
                        let id = part
                            .get("id")
                            .and_then(serde_json::Value::as_str)
                            .filter(|id| !id.is_empty())
                            .map(str::to_string)
                            .unwrap_or_else(|| format!("call_{}", index + 1));
                        calls.push(AiToolCall {
                            id,
                            name: name.to_string(),
                            arguments,
                        });
                    }
                    Some("thinking") => {
                        if let Some(thought) = part
                            .get("thinking")
                            .or_else(|| part.get("text"))
                            .and_then(serde_json::Value::as_str)
                        {
                            thinking.push_str(thought);
                        }
                    }
                    _ => {
                        if let Some(part_text) = part
                            .get("text")
                            .or_else(|| part.get("content"))
                            .and_then(serde_json::Value::as_str)
                        {
                            text.push_str(part_text);
                        }
                    }
                }
            }
        }
        AiProvider::Gemini => {
            if let Some(parts) = value
                .get("candidates")
                .and_then(|candidates| candidates.get(0))
                .and_then(|candidate| candidate.get("content"))
                .and_then(|content| content.get("parts"))
                .and_then(serde_json::Value::as_array)
            {
                for part in parts {
                    if let Some(part_text) = part.get("text").and_then(serde_json::Value::as_str) {
                        if part.get("thought").and_then(serde_json::Value::as_bool) == Some(true) {
                            thinking.push_str(part_text);
                        } else {
                            text.push_str(part_text);
                        }
                    }
                    if let Some(call) = part.get("functionCall") {
                        let name = call
                            .get("name")
                            .and_then(serde_json::Value::as_str)
                            .unwrap_or_default();
                        if name.is_empty() {
                            continue;
                        }
                        let arguments = call
                            .get("args")
                            .and_then(tool_arguments_value)
                            .unwrap_or_else(|| "{}".into());
                        calls.push(AiToolCall {
                            id: format!("call_{}", calls.len() + 1),
                            name: name.to_string(),
                            arguments,
                        });
                    }
                }
            }
        }
    }
    Ok((text, thinking, calls))
}

#[cfg(test)]
pub(crate) fn response_text(body: &str, provider: AiProvider) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| format!("Could not decode the AI response: {error}"))?;
    if let Some(error) = provider_error_message(&value) {
        return Err(format!("AI provider error: {error}"));
    }
    let (text, _, _) = parse_response_value(&value, provider)?;
    if text.trim().is_empty() {
        return Err("AI response contained no message content.".into());
    }
    Ok(text)
}

pub(crate) async fn read_limited_text(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<String, String> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| format!("Could not read the AI response: {}", error.without_url()))?
    {
        if bytes.len() + chunk.len() > limit {
            return Err(format!("AI response exceeded the {limit} byte limit."));
        }
        bytes.extend_from_slice(&chunk);
    }
    String::from_utf8(bytes).map_err(|error| format!("AI response was not UTF-8: {error}"))
}

pub(crate) async fn read_truncated_text(mut response: reqwest::Response, limit: usize) -> String {
    let mut bytes = Vec::new();
    while let Ok(Some(chunk)) = response.chunk().await {
        let remaining = limit.saturating_sub(bytes.len());
        if remaining == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        if bytes.len() >= limit {
            break;
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

pub(crate) fn api_error_message(body: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = value
        .get("error")
        .and_then(|error| error.get("message"))
        .and_then(|message| message.as_str())
        .or_else(|| value.get("message").and_then(|message| message.as_str()))?;
    Some(message.to_string())
}

pub(crate) fn content_text(content: serde_json::Value) -> String {
    match content {
        serde_json::Value::String(text) => text,
        serde_json::Value::Array(parts) => parts
            .into_iter()
            .filter_map(|part| {
                part.get("text")
                    .or_else(|| part.get("content"))
                    .and_then(|text| text.as_str())
                    .map(str::to_string)
            })
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    }
}

pub(crate) fn truncate(text: &str, limit: usize) -> String {
    let mut truncated = text.chars().take(limit).collect::<String>();
    if text.chars().count() > limit {
        truncated.push_str("...");
    }
    truncated
}
