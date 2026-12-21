use super::config::{AiConfig, AiProvider, AiReasoning};
use super::messages::ChatTurn;
#[cfg(test)]
use super::messages::{AiMessage, AiRole};
use super::models::{is_o_series, model_details};
use super::tools::AiToolSpec;

/// Keep the configured API key out of anything shown in the UI.
pub(crate) fn redact_secret(message: String, api_key: &str) -> String {
    let key = api_key.trim();
    if key.len() < 4 {
        return message;
    }
    message.replace(key, "[redacted]")
}

/// Build the provider-specific request body. OpenAI-compatible providers keep
/// the chat completions shape; Anthropic and Gemini use their own schemas.
pub(crate) fn reasoning_effort(config: &AiConfig) -> Option<AiReasoning> {
    config.reasoning_effort.filter(|_| {
        config
            .supports_reasoning
            .or_else(|| model_details(config.provider, &config.model, &[]).supports_reasoning)
            != Some(false)
    })
}

pub(crate) fn openai_uses_max_completion_tokens(config: &AiConfig) -> bool {
    config.provider == AiProvider::OpenAi && {
        let model = config.model.trim().to_ascii_lowercase();
        let model = model.rsplit('/').next().unwrap_or(&model);
        is_o_series(model) || model.starts_with("gpt-5")
    }
}

pub(crate) fn openai_accepts_temperature(config: &AiConfig) -> bool {
    config.provider != AiProvider::OpenAi || {
        let model = config.model.trim().to_ascii_lowercase();
        let model = model.rsplit('/').next().unwrap_or(&model);
        !(is_o_series(model) || model.starts_with("gpt-5"))
    }
}

#[cfg(test)]
pub(crate) fn request_body(
    config: &AiConfig,
    system_prompt: &str,
    messages: &[&AiMessage],
) -> serde_json::Value {
    let turns = messages
        .iter()
        .filter_map(|message| match message.role {
            AiRole::Summary => Some(ChatTurn::System(message.content.clone())),
            AiRole::User => Some(ChatTurn::User(message.content.clone())),
            AiRole::Assistant => Some(ChatTurn::Assistant {
                content: message.content.clone(),
                tool_calls: Vec::new(),
            }),
            AiRole::Thinking | AiRole::Tool => None,
        })
        .collect::<Vec<_>>();
    request_body_turns(config, system_prompt, &turns, &[])
}

pub(crate) fn parse_json_object_or_empty(arguments: &str) -> serde_json::Value {
    serde_json::from_str::<serde_json::Value>(arguments)
        .ok()
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}

pub(crate) fn tool_call_arguments(arguments: &str) -> String {
    if arguments.trim().is_empty() {
        "{}".into()
    } else {
        arguments.to_string()
    }
}

pub(crate) fn request_body_turns(
    config: &AiConfig,
    system_prompt: &str,
    turns: &[ChatTurn],
    tools: &[AiToolSpec],
) -> serde_json::Value {
    let mut body = serde_json::Map::new();
    body.insert("model".into(), config.model.clone().into());
    let reasoning = reasoning_effort(config);
    match config.provider {
        AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo | AiProvider::Ollama => {
            let mut chat = vec![serde_json::json!({
                "role": "system",
                "content": system_prompt,
            })];
            for turn in turns {
                chat.push(match turn {
                    ChatTurn::System(content) => {
                        serde_json::json!({"role": "system", "content": content})
                    }
                    ChatTurn::User(content) => {
                        serde_json::json!({"role": "user", "content": content})
                    }
                    ChatTurn::Assistant {
                        content,
                        tool_calls,
                    } if tool_calls.is_empty() => {
                        serde_json::json!({"role": "assistant", "content": content})
                    }
                    ChatTurn::Assistant {
                        content,
                        tool_calls,
                    } => {
                        let calls = tool_calls
                            .iter()
                            .map(|call| {
                                serde_json::json!({
                                    "id": call.id,
                                    "type": "function",
                                    "function": {
                                        "name": call.name,
                                        "arguments": tool_call_arguments(&call.arguments),
                                    }
                                })
                            })
                            .collect::<Vec<_>>();
                        serde_json::json!({
                            "role": "assistant",
                            "content": if content.is_empty() {
                                serde_json::Value::Null
                            } else {
                                serde_json::json!(content)
                            },
                            "tool_calls": calls,
                        })
                    }
                    ChatTurn::Tool {
                        call_id, content, ..
                    } => serde_json::json!({
                        "role": "tool",
                        "tool_call_id": call_id,
                        "content": content,
                    }),
                });
            }
            body.insert("messages".into(), chat.into());
            body.insert("stream".into(), true.into());
            if let Some(temperature) = config.temperature
                && openai_accepts_temperature(config)
            {
                body.insert("temperature".into(), temperature.into());
            }
            if config.max_tokens > 0 {
                let key = if openai_uses_max_completion_tokens(config) {
                    "max_completion_tokens"
                } else {
                    "max_tokens"
                };
                body.insert(key.into(), config.max_tokens.into());
            }
            if let Some(reasoning) = reasoning {
                body.insert("reasoning_effort".into(), reasoning.as_str().into());
            }
            if !tools.is_empty() {
                let definitions = tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "type": "function",
                            "function": {
                                "name": tool.name,
                                "description": tool.description,
                                "parameters": tool.parameters,
                            }
                        })
                    })
                    .collect::<Vec<_>>();
                body.insert("tools".into(), definitions.into());
            }
        }
        AiProvider::Anthropic => {
            let mut max_tokens = if config.max_tokens > 0 {
                config.max_tokens
            } else {
                2048
            };
            let thinking_budget = reasoning.map(|reasoning| {
                let budget = reasoning.anthropic_budget();
                if max_tokens <= budget {
                    max_tokens = budget + 1024;
                }
                budget
            });
            body.insert("max_tokens".into(), max_tokens.into());
            body.insert("system".into(), system_prompt.into());
            let mut chat = Vec::new();
            let mut index = 0usize;
            while index < turns.len() {
                match &turns[index] {
                    ChatTurn::System(_) => {
                        index += 1;
                    }
                    ChatTurn::User(content) => {
                        chat.push(serde_json::json!({"role": "user", "content": content}));
                        index += 1;
                    }
                    ChatTurn::Assistant {
                        content,
                        tool_calls,
                    } if tool_calls.is_empty() => {
                        chat.push(serde_json::json!({"role": "assistant", "content": content}));
                        index += 1;
                    }
                    ChatTurn::Assistant {
                        content,
                        tool_calls,
                    } => {
                        let mut blocks = Vec::new();
                        if !content.is_empty() {
                            blocks.push(serde_json::json!({"type": "text", "text": content}));
                        }
                        for call in tool_calls {
                            blocks.push(serde_json::json!({
                                "type": "tool_use",
                                "id": call.id,
                                "name": call.name,
                                "input": parse_json_object_or_empty(&call.arguments),
                            }));
                        }
                        chat.push(serde_json::json!({"role": "assistant", "content": blocks}));
                        index += 1;
                    }
                    ChatTurn::Tool { .. } => {
                        let mut blocks = Vec::new();
                        while index < turns.len() {
                            let ChatTurn::Tool {
                                call_id, content, ..
                            } = &turns[index]
                            else {
                                break;
                            };
                            blocks.push(serde_json::json!({
                                "type": "tool_result",
                                "tool_use_id": call_id,
                                "content": content,
                            }));
                            index += 1;
                        }
                        chat.push(serde_json::json!({"role": "user", "content": blocks}));
                    }
                }
            }
            body.insert("messages".into(), chat.into());
            body.insert("stream".into(), true.into());
            if let Some(budget) = thinking_budget {
                body.insert(
                    "thinking".into(),
                    serde_json::json!({"type": "enabled", "budget_tokens": budget}),
                );
            } else if let Some(temperature) = config.temperature {
                body.insert("temperature".into(), temperature.into());
            }
            if !tools.is_empty() {
                let definitions = tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "name": tool.name,
                            "description": tool.description,
                            "input_schema": tool.parameters,
                        })
                    })
                    .collect::<Vec<_>>();
                body.insert("tools".into(), definitions.into());
            }
        }
        AiProvider::Gemini => {
            body.insert(
                "systemInstruction".into(),
                serde_json::json!({"parts": [{"text": system_prompt}]}),
            );
            let mut contents = Vec::new();
            let mut index = 0usize;
            while index < turns.len() {
                match &turns[index] {
                    ChatTurn::System(_) => {
                        index += 1;
                    }
                    ChatTurn::User(content) => {
                        contents.push(serde_json::json!({
                            "role": "user",
                            "parts": [{"text": content}],
                        }));
                        index += 1;
                    }
                    ChatTurn::Assistant {
                        content,
                        tool_calls,
                    } => {
                        let mut parts = Vec::new();
                        if !content.is_empty() {
                            parts.push(serde_json::json!({"text": content}));
                        }
                        for call in tool_calls {
                            parts.push(serde_json::json!({
                                "functionCall": {
                                    "name": call.name,
                                    "args": parse_json_object_or_empty(&call.arguments),
                                }
                            }));
                        }
                        contents.push(serde_json::json!({"role": "model", "parts": parts}));
                        index += 1;
                    }
                    ChatTurn::Tool { .. } => {
                        let mut parts = Vec::new();
                        while index < turns.len() {
                            let ChatTurn::Tool { name, content, .. } = &turns[index] else {
                                break;
                            };
                            let result = serde_json::from_str::<serde_json::Value>(content)
                                .unwrap_or_else(|_| serde_json::json!(content));
                            parts.push(serde_json::json!({
                                "functionResponse": {
                                    "name": name,
                                    "response": {"result": result},
                                }
                            }));
                            index += 1;
                        }
                        contents.push(serde_json::json!({"role": "user", "parts": parts}));
                    }
                }
            }
            body.insert("contents".into(), contents.into());
            let mut generation = serde_json::Map::new();
            if let Some(temperature) = config.temperature {
                generation.insert("temperature".into(), temperature.into());
            }
            if config.max_tokens > 0 {
                generation.insert("maxOutputTokens".into(), config.max_tokens.into());
            }
            if let Some(reasoning) = reasoning {
                generation.insert(
                    "thinkingConfig".into(),
                    serde_json::json!({
                        "thinkingBudget": reasoning.gemini_budget(),
                        "includeThoughts": true,
                    }),
                );
            }
            body.insert("generationConfig".into(), generation.into());
            if !tools.is_empty() {
                let declarations = tools
                    .iter()
                    .map(|tool| {
                        serde_json::json!({
                            "name": tool.name,
                            "description": tool.description,
                            "parameters": tool.parameters,
                        })
                    })
                    .collect::<Vec<_>>();
                body.insert(
                    "tools".into(),
                    serde_json::json!([{"functionDeclarations": declarations}]).into(),
                );
            }
        }
    }
    serde_json::Value::Object(body)
}
