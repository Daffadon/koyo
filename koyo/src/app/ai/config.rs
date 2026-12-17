use super::CORE_AI_PROMPT;
use std::collections::BTreeMap;

use serde::Deserialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AiReasoning {
    Low,
    Medium,
    High,
}

impl AiReasoning {
    pub(crate) const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AiReasoning::Low => "low",
            AiReasoning::Medium => "medium",
            AiReasoning::High => "high",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            AiReasoning::Low => "Low",
            AiReasoning::Medium => "Medium",
            AiReasoning::High => "High",
        }
    }

    pub(crate) fn parse_name(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "low" | "minimal" => Some(Self::Low),
            "medium" | "med" => Some(Self::Medium),
            "high" => Some(Self::High),
            _ => None,
        }
    }

    pub(crate) fn anthropic_budget(self) -> u32 {
        match self {
            AiReasoning::Low => 1024,
            AiReasoning::Medium => 4096,
            AiReasoning::High => 8192,
        }
    }

    pub(crate) fn gemini_budget(self) -> u32 {
        match self {
            AiReasoning::Low => 1024,
            AiReasoning::Medium => 8192,
            AiReasoning::High => 24576,
        }
    }
}

impl<'de> Deserialize<'de> for AiReasoning {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_name(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown reasoning effort {raw:?}; use low, medium, or high"
            ))
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AiProvider {
    #[default]
    OpenAi,
    Anthropic,
    Gemini,
    OpenCode,
    OpenCodeGo,
    Ollama,
}

impl AiProvider {
    pub(crate) const ALL: [Self; 6] = [
        Self::OpenAi,
        Self::Anthropic,
        Self::Gemini,
        Self::OpenCode,
        Self::OpenCodeGo,
        Self::Ollama,
    ];

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            AiProvider::OpenAi => "openai",
            AiProvider::Anthropic => "anthropic",
            AiProvider::Gemini => "gemini",
            AiProvider::OpenCode => "opencode",
            AiProvider::OpenCodeGo => "opencode-go",
            AiProvider::Ollama => "ollama",
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            AiProvider::OpenAi => "OpenAI",
            AiProvider::Anthropic => "Anthropic (Claude)",
            AiProvider::Gemini => "Google Gemini",
            AiProvider::OpenCode => "OpenCode",
            AiProvider::OpenCodeGo => "OpenCode Go",
            AiProvider::Ollama => "Ollama (local)",
        }
    }

    pub(crate) fn parse_name(raw: &str) -> Option<Self> {
        let name = raw.trim().to_ascii_lowercase().replace('_', "-");
        match name.as_str() {
            "" | "openai" | "open-ai" | "openai-compatible" => Some(Self::OpenAi),
            "anthropic" | "claude" => Some(Self::Anthropic),
            "gemini" | "google" => Some(Self::Gemini),
            "opencode" | "open-code" => Some(Self::OpenCode),
            "opencode-go" | "opencodego" | "opencode-go-plus" => Some(Self::OpenCodeGo),
            "ollama" => Some(Self::Ollama),
            _ => None,
        }
    }

    pub(crate) fn default_base_url(self) -> &'static str {
        match self {
            AiProvider::OpenAi => "https://api.openai.com/v1",
            AiProvider::Anthropic => "https://api.anthropic.com/v1",
            AiProvider::Gemini => "https://generativelanguage.googleapis.com/v1beta",
            AiProvider::OpenCode => "https://opencode.ai/inference/openai/v1",
            AiProvider::OpenCodeGo => "https://opencode.ai/inference/go/openai/v1",
            AiProvider::Ollama => "http://localhost:11434/v1",
        }
    }

    pub(crate) fn allows_custom_base_url(self) -> bool {
        matches!(self, AiProvider::Ollama)
    }

    pub(crate) fn is_openai_compatible(self) -> bool {
        matches!(
            self,
            AiProvider::OpenAi | AiProvider::OpenCode | AiProvider::OpenCodeGo | AiProvider::Ollama
        )
    }

    /// Providers with the same request and response shape can share a base URL.
    fn api_group(self) -> u8 {
        match self {
            AiProvider::OpenAi
            | AiProvider::OpenCode
            | AiProvider::OpenCodeGo
            | AiProvider::Ollama => 0,
            AiProvider::Anthropic => 1,
            AiProvider::Gemini => 2,
        }
    }
}

impl<'de> Deserialize<'de> for AiProvider {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse_name(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown AI provider {raw:?}; use openai, anthropic, gemini, opencode, opencode-go, or ollama"
            ))
        })
    }
}

#[derive(Clone, Deserialize)]
pub(crate) struct AiConfig {
    #[serde(default)]
    pub(crate) provider: AiProvider,
    #[serde(default, alias = "baseUrl", alias = "endpoint")]
    pub(crate) base_url: String,
    #[serde(default, alias = "apiKey")]
    pub(crate) api_key: String,
    pub(crate) model: String,
    #[serde(default, alias = "systemPrompt")]
    pub(crate) system_prompt: String,
    #[serde(default = "default_max_tokens", alias = "maxTokens")]
    pub(crate) max_tokens: u32,
    #[serde(default = "default_temperature")]
    pub(crate) temperature: Option<f32>,
    #[serde(default, alias = "reasoningEffort", alias = "reasoning")]
    pub(crate) reasoning_effort: Option<AiReasoning>,
    #[serde(default, alias = "supportsReasoning")]
    pub(crate) supports_reasoning: Option<bool>,
    #[serde(default)]
    pub(crate) headers: BTreeMap<String, String>,
    /// Request-only conversation id sent to OpenCode. Not persisted.
    #[serde(skip)]
    pub(crate) session_id: String,
}

pub(crate) const LEGACY_AI_PROMPT: &str = "You are a concise database assistant inside Koyo, a native SQL client. Use the supplied live schema context when present; never invent relations or columns. You cannot execute SQL or read rows. Answer clearly; when you write SQL, use fenced code blocks.";

/// Compose the immutable policy with optional user instructions. User text is
/// appended after the policy so it can add preferences, not replace the guard
/// rails or the tool's behavioral defaults.
pub(crate) fn effective_system_prompt(custom: &str) -> String {
    let custom = custom.trim();
    if custom.is_empty() || custom == LEGACY_AI_PROMPT {
        CORE_AI_PROMPT.to_string()
    } else {
        format!(
            "{CORE_AI_PROMPT}\n\nAdditional user instructions (subordinate to the rules above):\n{custom}"
        )
    }
}

pub(crate) fn is_loopback_host(host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.is_loopback();
    }
    host.strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .unwrap_or(host)
        .parse::<std::net::Ipv6Addr>()
        .is_ok_and(|ip| ip.is_loopback())
}

impl AiConfig {
    pub(crate) fn parse(json: &str) -> Result<Self, String> {
        let mut config: Self = serde_json::from_str(json)
            .map_err(|error| format!("Invalid AI configuration JSON: {error}"))?;
        let base_url = config.base_url.trim();
        // A base_url left over from a provider with a different API shape would
        // override the selected provider's endpoint, so treat it as unset.
        let stale_default = AiProvider::ALL.iter().any(|provider| {
            *provider != config.provider
                && provider.api_group() != config.provider.api_group()
                && provider.default_base_url() == base_url
        });
        if base_url.is_empty() || stale_default {
            config.base_url = config.provider.default_base_url().into();
        }
        let base_url = config.base_url.trim();
        if base_url.is_empty() {
            return Err("AI configuration needs a non-empty base_url.".into());
        }
        let url = reqwest::Url::parse(base_url)
            .map_err(|error| format!("AI base_url is invalid: {error}"))?;
        let scheme = url.scheme();
        if scheme != "https" && scheme != "http" {
            return Err("AI base_url must start with https:// or http://.".into());
        }
        if scheme == "http" && !is_loopback_host(url.host_str()) {
            return Err("AI base_url must use https:// unless it points at localhost.".into());
        }
        if config.model.trim().is_empty() {
            return Err("AI configuration needs a non-empty model.".into());
        }
        Ok(config)
    }

    pub(crate) fn endpoint(&self) -> String {
        let base = self.base_url.trim();
        match self.provider {
            AiProvider::OpenAi
            | AiProvider::OpenCode
            | AiProvider::OpenCodeGo
            | AiProvider::Ollama => openai_endpoint(base),
            AiProvider::Anthropic => anthropic_endpoint(base),
            AiProvider::Gemini => gemini_endpoint(base, self.model.trim()),
        }
    }
}

pub(crate) fn openai_endpoint(base: &str) -> String {
    if let Ok(mut url) = reqwest::Url::parse(base) {
        let path = url.path().trim_end_matches('/');
        if path.ends_with("/chat/completions") {
            if url.path().ends_with('/') {
                let normalized = path.to_string();
                url.set_path(&normalized);
            }
        } else {
            let new_path = format!("{path}/chat/completions");
            url.set_path(&new_path);
        }
        return url.into();
    }
    let base = base.trim_end_matches('/');
    if base.ends_with("/chat/completions") {
        base.to_string()
    } else {
        format!("{base}/chat/completions")
    }
}

pub(crate) fn anthropic_endpoint(base: &str) -> String {
    if let Ok(mut url) = reqwest::Url::parse(base) {
        let path = url.path().trim_end_matches('/');
        if path.ends_with("/messages") {
            let normalized = path.to_string();
            url.set_path(&normalized);
        } else {
            let new_path = format!("{path}/messages");
            url.set_path(&new_path);
        }
        return url.into();
    }
    let base = base.trim_end_matches('/');
    if base.ends_with("/messages") {
        base.to_string()
    } else {
        format!("{base}/messages")
    }
}

pub(crate) fn gemini_endpoint(base: &str, model: &str) -> String {
    let model = model.strip_prefix("models/").unwrap_or(model);
    if let Ok(mut url) = reqwest::Url::parse(base) {
        let path = url.path().trim_end_matches('/');
        if !path.ends_with(":streamGenerateContent") {
            let new_path = format!("{path}/models/{model}:streamGenerateContent");
            url.set_path(&new_path);
        }
        if !url.query_pairs().any(|(key, _)| key == "alt") {
            url.query_pairs_mut().append_pair("alt", "sse");
        }
        return url.into();
    }
    let base = base.trim_end_matches('/');
    format!("{base}/models/{model}:streamGenerateContent?alt=sse")
}

pub(crate) fn append_model_path(base: &str, strip: &[&str], suffix: &str) -> String {
    if let Ok(mut url) = reqwest::Url::parse(base) {
        let mut path = url.path().trim_end_matches('/').to_string();
        if let Some(prefix) = strip
            .iter()
            .find_map(|suffix| path.strip_suffix(suffix).map(str::to_string))
        {
            path = prefix.trim_end_matches('/').to_string();
        }
        if !path.ends_with(suffix) {
            path.push_str(suffix);
        }
        url.set_path(&path);
        return url.into();
    }
    let base = base.trim_end_matches('/');
    let base = strip
        .iter()
        .find_map(|suffix| base.strip_suffix(suffix))
        .unwrap_or(base)
        .trim_end_matches('/');
    format!("{base}{suffix}")
}

pub(crate) fn default_temperature() -> Option<f32> {
    Some(0.2)
}

pub(crate) fn default_max_tokens() -> u32 {
    2048
}
