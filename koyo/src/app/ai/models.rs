use std::time::Duration;

use super::config::{append_model_path, is_loopback_host};
use super::request::redact_secret;
use super::transport::{api_error_message, read_limited_text, read_truncated_text, truncate};
use super::{MAX_AI_ERROR_BYTES, MAX_AI_RESPONSE_BYTES};
use std::collections::BTreeMap;

use super::config::AiProvider;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AiModel {
    pub(crate) id: String,
    pub(crate) display_name: String,
    pub(crate) context_window: Option<u32>,
    pub(crate) max_output_tokens: Option<u32>,
    pub(crate) supports_reasoning: Option<bool>,
}

impl AiModel {
    pub(crate) fn label(&self) -> String {
        if self.display_name.trim().is_empty() || self.display_name.eq_ignore_ascii_case(&self.id) {
            self.id.clone()
        } else {
            format!("{} ({})", self.display_name, self.id)
        }
    }
}

pub(crate) fn value_u32(value: &serde_json::Value) -> Option<u32> {
    value
        .as_u64()
        .and_then(|number| u32::try_from(number).ok())
        .or_else(|| value.as_str()?.trim().parse::<u32>().ok())
}

pub(crate) fn value_bool(value: &serde_json::Value) -> Option<bool> {
    value
        .as_bool()
        .or_else(|| value.as_u64().map(|number| number != 0))
        .or_else(
            || match value.as_str()?.trim().to_ascii_lowercase().as_str() {
                "true" | "yes" | "1" => Some(true),
                "false" | "no" | "0" => Some(false),
                _ => None,
            },
        )
}

pub(crate) fn pick_u32(value: &serde_json::Value, keys: &[&str]) -> Option<u32> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(value_u32))
}

pub(crate) fn pick_bool(value: &serde_json::Value, keys: &[&str]) -> Option<bool> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(value_bool))
}

pub(crate) fn is_o_series(model: &str) -> bool {
    model.starts_with("o1") || model.starts_with("o3") || model.starts_with("o4")
}

pub(crate) fn openai_limits(model: &str) -> (Option<u32>, Option<u32>, Option<bool>) {
    if model.contains("gpt-oss") {
        (Some(131_072), Some(32_768), Some(true))
    } else if model.contains("gpt-5") {
        (Some(400_000), Some(128_000), Some(true))
    } else if model.contains("gpt-4.1") {
        (Some(1_047_576), Some(32_768), Some(false))
    } else if model.contains("gpt-4o") {
        (Some(128_000), Some(16_384), Some(false))
    } else if model.contains("gpt-4-turbo") {
        (Some(128_000), Some(4_096), Some(false))
    } else if model.contains("gpt-4") {
        (Some(8_192), Some(4_096), Some(false))
    } else if model.contains("gpt-3.5") {
        (Some(16_385), Some(4_096), Some(false))
    } else if is_o_series(model) {
        (Some(200_000), Some(100_000), Some(true))
    } else {
        (None, None, None)
    }
}

pub(crate) fn anthropic_limits(model: &str) -> (Option<u32>, Option<u32>, Option<bool>) {
    if !model.contains("claude") {
        return (None, None, None);
    }
    if model.contains("3-7") || model.contains("3.7") {
        (Some(200_000), Some(64_000), Some(true))
    } else if model.contains("sonnet-4")
        || model.contains("opus-4")
        || model.contains("haiku-4")
        || model.contains("claude-4")
    {
        let max_output = if model.contains("opus") {
            32_000
        } else {
            64_000
        };
        (Some(200_000), Some(max_output), Some(true))
    } else if model.contains("3-5") || model.contains("3.5") || model.contains("haiku") {
        (Some(200_000), Some(8_192), Some(false))
    } else {
        (Some(200_000), Some(8_192), Some(false))
    }
}

pub(crate) fn gemini_limits(model: &str) -> (Option<u32>, Option<u32>, Option<bool>) {
    if !model.contains("gemini") {
        return (None, None, None);
    }
    if model.contains("2.5") || model.contains("gemini-3") {
        (Some(1_048_576), Some(65_536), Some(true))
    } else if model.contains("2.0") {
        (
            Some(1_048_576),
            Some(8_192),
            Some(model.contains("thinking")),
        )
    } else if model.contains("1.5") {
        (Some(2_097_152), Some(8_192), Some(false))
    } else {
        (Some(1_048_576), Some(8_192), None)
    }
}

pub(crate) fn open_model_limits(model: &str) -> (Option<u32>, Option<u32>, Option<bool>) {
    if model.contains("claude") {
        anthropic_limits(model)
    } else if model.contains("gemini") {
        gemini_limits(model)
    } else if model.contains("gpt-") || is_o_series(model) {
        openai_limits(model)
    } else if model.contains("deepseek") {
        let reasoning =
            model.contains("r1") || model.contains("reasoner") || model.contains("thinking");
        (Some(64_000), Some(8_192), Some(reasoning))
    } else if model.contains("qwen3") || model.contains("qwen") {
        (Some(131_072), Some(8_192), Some(model.contains("qwen3")))
    } else if model.contains("kimi") {
        (
            Some(262_144),
            Some(16_384),
            Some(model.contains("thinking")),
        )
    } else if model.contains("glm") {
        (Some(131_072), Some(8_192), Some(true))
    } else if model.contains("minimax") {
        (Some(204_800), Some(16_384), Some(true))
    } else if model.contains("llama") {
        (Some(131_072), Some(8_192), Some(false))
    } else if model.contains("mistral") || model.contains("mixtral") || model.contains("codestral")
    {
        (Some(131_072), Some(8_192), Some(false))
    } else if model.contains("gemma") || model.contains("grok") || model.contains("phi-") {
        (Some(131_072), Some(8_192), Some(false))
    } else if model.contains("thinking") || model.contains("reasoner") {
        (None, Some(8_192), Some(true))
    } else {
        (None, None, None)
    }
}

pub(crate) fn known_model_limits(
    provider: AiProvider,
    id: &str,
) -> (Option<u32>, Option<u32>, Option<bool>) {
    let lower = id.trim().to_ascii_lowercase();
    let model = lower.rsplit('/').next().unwrap_or(&lower);
    match provider {
        AiProvider::OpenAi => openai_limits(model),
        AiProvider::Anthropic => anthropic_limits(model),
        AiProvider::Gemini => gemini_limits(model),
        AiProvider::OpenCode | AiProvider::OpenCodeGo | AiProvider::Ollama => {
            open_model_limits(model)
        }
    }
}

pub(crate) fn known_model(provider: AiProvider, id: &str) -> AiModel {
    let (context_window, max_output_tokens, supports_reasoning) = known_model_limits(provider, id);
    AiModel {
        id: id.trim().to_string(),
        display_name: id.trim().to_string(),
        context_window,
        max_output_tokens,
        supports_reasoning,
    }
}

pub(crate) fn model_details(provider: AiProvider, model_id: &str, fetched: &[AiModel]) -> AiModel {
    let mut info = known_model(provider, model_id);
    if let Some(model) = fetched
        .iter()
        .find(|model| model.id.eq_ignore_ascii_case(model_id.trim()))
    {
        if !model.display_name.trim().is_empty() {
            info.display_name = model.display_name.clone();
        }
        if model.context_window.is_some() {
            info.context_window = model.context_window;
        }
        if model.max_output_tokens.is_some() {
            info.max_output_tokens = model.max_output_tokens;
        }
        if model.supports_reasoning.is_some() {
            info.supports_reasoning = model.supports_reasoning;
        }
    }
    info
}

pub(crate) fn with_query_param(url: String, key: &str, value: &str) -> String {
    if let Ok(mut parsed) = reqwest::Url::parse(&url) {
        if !parsed.query_pairs().any(|(current, _)| current == key) {
            parsed.query_pairs_mut().append_pair(key, value);
        }
        parsed.into()
    } else if url.contains('?') {
        format!("{url}&{key}={value}")
    } else {
        format!("{url}?{key}={value}")
    }
}

pub(crate) fn model_page_url(base: &reqwest::Url, key: &str, value: &str) -> reqwest::Url {
    let existing = base
        .query_pairs()
        .filter(|(current, _)| current.as_ref() != key)
        .map(|(current, value)| (current.into_owned(), value.into_owned()))
        .collect::<Vec<_>>();
    let mut url = base.clone();
    url.set_query(None);
    {
        let mut query = url.query_pairs_mut();
        for (current, existing_value) in existing {
            query.append_pair(&current, &existing_value);
        }
        query.append_pair(key, value);
    }
    url
}

pub(crate) fn anthropic_next_cursor(value: &serde_json::Value) -> Option<String> {
    if value.get("has_more").and_then(|more| more.as_bool()) != Some(true) {
        return None;
    }
    value
        .get("last_id")
        .and_then(|id| id.as_str())
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

pub(crate) fn models_url(provider: AiProvider, base_url: &str) -> String {
    let base = base_url.trim();
    let base = if base.is_empty() {
        provider.default_base_url()
    } else {
        base
    };
    match provider {
        AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo => {
            append_model_path(base, &["/chat/completions", "/models"], "/models")
        }
        AiProvider::Anthropic => with_query_param(
            append_model_path(base, &["/messages", "/models"], "/models"),
            "limit",
            "1000",
        ),
        AiProvider::Gemini => with_query_param(
            append_model_path(base, &[":streamGenerateContent", "/models"], "/models"),
            "pageSize",
            "1000",
        ),
        AiProvider::Ollama => {
            if let Ok(mut url) = reqwest::Url::parse(base) {
                let path = url.path().trim_end_matches('/');
                let path = path.strip_suffix("/v1").unwrap_or(path);
                url.set_path(&format!("{path}/api/tags"));
                url.into()
            } else {
                let base = base.trim_end_matches('/');
                let base = base.strip_suffix("/v1").unwrap_or(base);
                format!("{base}/api/tags")
            }
        }
    }
}

pub(crate) fn model_entries<'a>(
    value: &'a serde_json::Value,
    provider: AiProvider,
) -> Vec<&'a serde_json::Value> {
    let key = match provider {
        AiProvider::Gemini | AiProvider::Ollama => "models",
        AiProvider::Anthropic => "data",
        AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo => "data",
    };
    value
        .get(key)
        .or_else(|| value.get("data"))
        .or_else(|| value.get("models"))
        .and_then(|items| items.as_array())
        .map(|items| items.iter().collect())
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) fn parse_models(provider: AiProvider, body: &str) -> Result<Vec<AiModel>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|error| format!("Could not decode the model list: {error}"))?;
    parse_models_value(provider, &value)
}

pub(crate) fn parse_models_value(
    provider: AiProvider,
    value: &serde_json::Value,
) -> Result<Vec<AiModel>, String> {
    if let Some(error) = value
        .get("error")
        .and_then(|error| error.get("message").or(Some(error)))
        .and_then(|message| message.as_str())
    {
        return Err(format!("AI provider error: {error}"));
    }
    let mut models = Vec::new();
    for item in model_entries(value, provider) {
        if provider == AiProvider::Gemini {
            let supported = item
                .get("supportedGenerationMethods")
                .and_then(|methods| methods.as_array())
                .map(|methods| {
                    methods.iter().any(|method| {
                        matches!(
                            method.as_str(),
                            Some("generateContent" | "streamGenerateContent")
                        )
                    })
                })
                .unwrap_or(true);
            if !supported {
                continue;
            }
        }
        let raw_id = match provider {
            AiProvider::Gemini => item.get("name").and_then(|name| name.as_str()),
            AiProvider::Ollama => item
                .get("model")
                .and_then(|name| name.as_str())
                .or_else(|| item.get("name").and_then(|name| name.as_str())),
            _ => item
                .get("id")
                .and_then(|id| id.as_str())
                .or_else(|| item.get("name").and_then(|name| name.as_str())),
        };
        let Some(raw_id) = raw_id else {
            continue;
        };
        let id = raw_id
            .trim()
            .strip_prefix("models/")
            .unwrap_or(raw_id.trim());
        if id.is_empty() {
            continue;
        }
        let display_name = item
            .get("display_name")
            .or_else(|| item.get("displayName"))
            .and_then(|name| name.as_str())
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(id)
            .to_string();
        let context_window = pick_u32(
            item,
            &[
                "context_length",
                "context_window",
                "max_context_length",
                "inputTokenLimit",
            ],
        );
        let max_output_tokens = pick_u32(
            item,
            &[
                "max_output_tokens",
                "max_completion_tokens",
                "outputTokenLimit",
            ],
        )
        .or_else(|| {
            item.get("top_provider")
                .and_then(|top| pick_u32(top, &["max_completion_tokens", "max_output_tokens"]))
        });
        let supports_reasoning =
            pick_bool(item, &["supports_reasoning", "reasoning"]).or_else(|| {
                item.get("capabilities")
                    .and_then(|capabilities| pick_bool(capabilities, &["reasoning", "thinking"]))
            });
        models.push(AiModel {
            id: id.to_string(),
            display_name,
            context_window,
            max_output_tokens,
            supports_reasoning,
        });
    }
    Ok(models)
}

/// Fetch the provider's model list and enrich entries with known limits.
pub(crate) async fn list_models(
    provider: AiProvider,
    base_url: &str,
    api_key: &str,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<AiModel>, String> {
    let key = api_key.to_string();
    list_models_request(provider, base_url, api_key, headers)
        .await
        .map_err(|error| redact_secret(error, &key))
}

pub(crate) async fn list_models_request(
    provider: AiProvider,
    base_url: &str,
    api_key: &str,
    headers: &BTreeMap<String, String>,
) -> Result<Vec<AiModel>, String> {
    crate::app::ensure_crypto_provider();
    let api_key = api_key.trim();
    let has_auth_header = headers.keys().any(|header| {
        matches!(
            header.to_ascii_lowercase().as_str(),
            "authorization" | "x-api-key" | "api-key"
        )
    });
    if api_key.is_empty() && !has_auth_header && provider != AiProvider::Ollama {
        return Err("Add an API key to fetch models from this provider.".into());
    }
    let url = reqwest::Url::parse(&models_url(provider, base_url))
        .map_err(|error| format!("AI base_url is invalid: {error}"))?;
    let scheme = url.scheme();
    if scheme != "https" && scheme != "http" {
        return Err("AI base_url must start with https:// or http://.".into());
    }
    if scheme == "http" && !is_loopback_host(url.host_str()) {
        return Err("AI base_url must use https:// unless it points at localhost.".into());
    }
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .read_timeout(Duration::from_secs(30))
        .user_agent(crate::app::user_agent())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| format!("Could not create the AI HTTP client: {error}"))?;
    let mut models = Vec::new();
    let mut cursor: Option<String> = None;
    for _ in 0..20 {
        let page_url = match cursor.as_deref() {
            Some(cursor) => {
                let key = match provider {
                    AiProvider::Anthropic => "after_id",
                    AiProvider::Gemini => "pageToken",
                    _ => break,
                };
                model_page_url(&url, key, cursor)
            }
            None => url.clone(),
        };
        let mut builder = client
            .get(page_url)
            .header(reqwest::header::ACCEPT, "application/json");
        match provider {
            AiProvider::OpenAi
            | AiProvider::OpenCode
            | AiProvider::OpenCodeGo
            | AiProvider::Ollama => {
                if !has_auth_header && !api_key.is_empty() {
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
        for (name, value) in headers {
            builder = builder.header(name, value);
        }
        let response = builder
            .send()
            .await
            .map_err(|error| format!("Could not fetch models: {}", error.without_url()))?;
        let status = response.status();
        if status.is_redirection() {
            log::warn!(
                "AI model list endpoint returned redirect status {status}; redirects are disabled"
            );
        }
        if !status.is_success() {
            let body = read_truncated_text(response, MAX_AI_ERROR_BYTES).await;
            return Err(format!(
                "Could not fetch models ({status}): {}",
                api_error_message(&body).unwrap_or_else(|| truncate(&body, 500))
            ));
        }
        let body = read_limited_text(response, MAX_AI_RESPONSE_BYTES).await?;
        let value: serde_json::Value = serde_json::from_str(&body)
            .map_err(|error| format!("Could not decode the model list: {error}"))?;
        let mut page_models = parse_models_value(provider, &value)?;
        models.append(&mut page_models);
        cursor = match provider {
            AiProvider::Anthropic => anthropic_next_cursor(&value),
            AiProvider::Gemini => value
                .get("nextPageToken")
                .and_then(|token| token.as_str())
                .map(str::trim)
                .filter(|token| !token.is_empty())
                .map(str::to_string),
            _ => None,
        };
        if cursor.is_none() {
            break;
        }
    }
    for model in &mut models {
        let known = known_model(provider, &model.id);
        let (context_window, max_output_tokens, supports_reasoning) = (
            known.context_window,
            known.max_output_tokens,
            known.supports_reasoning,
        );
        if model.context_window.is_none() {
            model.context_window = context_window;
        }
        if model.max_output_tokens.is_none() {
            model.max_output_tokens = max_output_tokens;
        }
        if model.supports_reasoning.is_none() {
            model.supports_reasoning = supports_reasoning;
        }
    }
    models.sort_by(|left, right| {
        left.id
            .to_ascii_lowercase()
            .cmp(&right.id.to_ascii_lowercase())
            .then_with(|| left.id.cmp(&right.id))
    });
    models.dedup_by(|left, right| left.id.eq_ignore_ascii_case(&right.id));
    if models.is_empty() {
        return Err("The provider returned no models.".into());
    }
    Ok(models)
}
