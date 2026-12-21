use gpui_kit::Window;
use gpui_kit::prelude::*;

use crate::app::*;

impl KoyoApp {
    pub(crate) fn open_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ai.settings_open {
            self.ai.settings_open = true;
            self.load_ai_config_input(window, cx);
            self.maybe_fetch_ai_models(cx);
        }
        self.ai.api_key_input.update(cx, |input, cx| {
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub(crate) fn select_ai_provider(
        &mut self,
        provider: AiProvider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.ai.settings_provider == provider {
            return;
        }
        self.ai.settings_provider = provider;
        self.ai.models.clear();
        self.ai.models_error.clear();
        self.ai.models_loading = false;
        self.ai.models_generation = self.ai.models_generation.wrapping_add(1);
        self.sync_ai_model_picker(window, cx);
        let placeholder = provider.default_base_url();
        if provider.allows_custom_base_url() {
            let current = self.ai.base_url_input.read(cx).value().trim().to_string();
            let use_default = current.is_empty()
                || AiProvider::ALL
                    .iter()
                    .any(|other| other.default_base_url() == current.as_str());
            self.ai.base_url_input.update(cx, |input, cx| {
                if use_default {
                    input.set_value(placeholder, window, cx);
                }
                input.set_placeholder(placeholder, window, cx);
            });
        } else {
            self.ai.base_url_input.update(cx, |input, cx| {
                input.set_value(placeholder, window, cx);
                input.set_placeholder(placeholder, window, cx);
            });
        }
        self.maybe_fetch_ai_models(cx);
        cx.notify();
    }

    pub(crate) fn maybe_fetch_ai_models(&mut self, cx: &mut Context<Self>) {
        let provider = self.ai.settings_provider;
        let api_key = self.ai.api_key_input.read(cx).value().trim().to_string();
        let has_auth_header = AiConfig::parse(&self.ai.config_json)
            .map(|config| {
                config.headers.keys().any(|header| {
                    matches!(
                        header.to_ascii_lowercase().as_str(),
                        "authorization" | "x-api-key" | "api-key"
                    )
                })
            })
            .unwrap_or(false);
        if provider == AiProvider::Ollama || !api_key.is_empty() || has_auth_header {
            self.fetch_ai_models(cx);
        } else {
            self.ai.models_error.clear();
        }
    }

    pub(crate) fn fetch_ai_models(&mut self, cx: &mut Context<Self>) {
        let provider = self.ai.settings_provider;
        let base_url = self.ai.base_url_input.read(cx).value().trim().to_string();
        let base_url = if base_url.is_empty() {
            provider.default_base_url().to_string()
        } else {
            base_url
        };
        let api_key = self.ai.api_key_input.read(cx).value().trim().to_string();
        let headers = AiConfig::parse(&self.ai.config_json)
            .map(|config| config.headers)
            .unwrap_or_default();
        self.ai.models_generation = self.ai.models_generation.wrapping_add(1);
        let generation = self.ai.models_generation;
        self.ai.models_loading = true;
        self.ai.models_error.clear();
        cx.notify();
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = result_tx.send(ai::list_models(provider, &base_url, &api_key, &headers).await);
        });
        cx.spawn(async move |this, cx| {
            let result = result_rx
                .await
                .unwrap_or_else(|_| Err("Fetching models was stopped.".to_string()));
            let _ = this.update(cx, |this, cx| {
                if this.ai.models_generation == generation {
                    this.finish_ai_models(result, cx);
                }
            });
        })
        .detach();
    }

    pub(crate) fn finish_ai_models(
        &mut self,
        result: Result<Vec<AiModel>, String>,
        cx: &mut Context<Self>,
    ) {
        self.ai.models_loading = false;
        match result {
            Ok(models) if !models.is_empty() => {
                self.ai.models = models;
                self.ai.models_error.clear();
                let model_id = self.ai.model_draft.trim().to_string();
                let current_model = self
                    .ai
                    .models
                    .iter()
                    .find(|model| model.id.eq_ignore_ascii_case(&model_id))
                    .cloned();
                if let Some(model) = current_model {
                    if model.supports_reasoning == Some(false) {
                        self.ai.settings_reasoning = None;
                    }
                    if let Some(limit) = model.max_output_tokens {
                        let current = self.ai.max_tokens_input.read(cx).value().trim().to_string();
                        let apply = current.is_empty()
                            || current == "2048"
                            || current.parse::<u32>().is_ok_and(|value| value > limit);
                        if apply {
                            let input = self.ai.max_tokens_input.clone();
                            let value = limit.to_string();
                            let _ = cx.update_window(self.window_handle, move |_, window, cx| {
                                set_input(&input, &value, window, cx);
                            });
                        }
                    }
                }
            }
            Ok(_) => {
                self.ai.models.clear();
                self.ai.models_error = "The provider returned no models.".into();
            }
            Err(error) => {
                self.ai.models_error = error;
            }
        }
        let picker = self.ai.model_picker.clone();
        let models = self.ai.models.clone();
        let selected = self.ai.model_draft.clone();
        let _ = cx.update_window(self.window_handle, move |_, window, cx| {
            sync_model_picker(&picker, &models, &selected, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn choose_ai_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        let model_id = model_id.trim().to_string();
        if model_id.is_empty() {
            return;
        }
        self.ai.model_draft = model_id.clone();
        self.ai.models_error.clear();
        if let Some(model) = self
            .ai
            .models
            .iter()
            .find(|model| model.id.eq_ignore_ascii_case(&model_id))
            && model.supports_reasoning == Some(false)
        {
            self.ai.settings_reasoning = None;
        }
        cx.notify();
    }

    pub(crate) fn sync_ai_model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picker = self.ai.model_picker.clone();
        let models = self.ai.models.clone();
        let selected = self.ai.model_draft.clone();
        sync_model_picker(&picker, &models, &selected, window, cx);
    }

    pub(crate) fn cancel_ai_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ai.settings_open = false;
        self.ai.models_generation = self.ai.models_generation.wrapping_add(1);
        self.ai.models_loading = false;
        self.ai.models.clear();
        self.ai.models_error.clear();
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
        let base_url = if base_url.is_empty() {
            self.ai.settings_provider.default_base_url().to_string()
        } else {
            base_url
        };
        let api_key = self.ai.api_key_input.read(cx).value().trim().to_string();
        let model = self.ai.model_draft.trim().to_string();
        let system_prompt = self.ai.config_input.read(cx).value().trim().to_string();
        let max_tokens_text = self.ai.max_tokens_input.read(cx).value().trim().to_string();
        let model_info = ai::model_details(self.ai.settings_provider, &model, &self.ai.models);
        let mut max_tokens = if max_tokens_text.is_empty() {
            model_info.max_output_tokens.unwrap_or(2048)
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
        if let Some(limit) = model_info.max_output_tokens
            && max_tokens > limit
        {
            self.ai.config_error =
                format!("Max tokens cannot exceed {limit} for {}.", model_info.id);
            cx.notify();
            return;
        }
        let reasoning = if model_info.supports_reasoning == Some(false) {
            None
        } else {
            self.ai.settings_reasoning
        };
        if self.ai.settings_provider == AiProvider::Anthropic
            && let Some(reasoning) = reasoning
        {
            let minimum = reasoning.anthropic_budget() + 1024;
            if max_tokens < minimum {
                if model_info
                    .max_output_tokens
                    .is_some_and(|limit| minimum > limit)
                {
                    self.ai.config_error = format!(
                        "Anthropic {} reasoning needs more than {} max tokens, above this model's limit.",
                        reasoning.label().to_ascii_lowercase(),
                        reasoning.anthropic_budget()
                    );
                    cx.notify();
                    return;
                }
                max_tokens = minimum;
            }
        }
        let reasoning_json = reasoning.map(|reasoning| reasoning.as_str());
        let json = serde_json::json!({
            "provider": self.ai.settings_provider.as_str(),
            "base_url": base_url,
            "api_key": api_key,
            "model": model,
            "system_prompt": system_prompt,
            "temperature": seed.temperature,
            "max_tokens": max_tokens,
            "reasoning_effort": reasoning_json,
            "supports_reasoning": model_info.supports_reasoning,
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
                    "reasoning_effort": config.reasoning_effort.map(|reasoning| reasoning.as_str()),
                    "supports_reasoning": config.supports_reasoning,
                    "headers": config.headers,
                });
                self.ai.config_json = serde_json::to_string_pretty(&normalized).unwrap_or(json);
                self.ai.config_error.clear();
                self.ai.model = config.model;
                self.ai.settings_reasoning = config.reasoning_effort;
                self.ai.settings_open = false;
                self.persist_state(cx);
                self.focus_ai_input(window, cx);
            }
            Err(error) => self.ai.config_error = error,
        }
        cx.notify();
    }

    pub(crate) fn load_ai_config_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let config = AiConfig::parse(&self.ai.config_json)
            .or_else(|_| AiConfig::parse(DEFAULT_AI_CONFIG))
            .expect("default AI config parses");
        self.ai.settings_provider = config.provider;
        self.ai.settings_reasoning = config.reasoning_effort;
        set_input(&self.ai.api_key_input, &config.api_key, window, cx);
        self.ai.model_draft = config.model.clone();
        set_input(&self.ai.base_url_input, &config.base_url, window, cx);
        set_input(
            &self.ai.max_tokens_input,
            &config.max_tokens.to_string(),
            window,
            cx,
        );
        self.ai.config_input.update(cx, |input, cx| {
            input.set_value(config.system_prompt, window, cx);
        });
        self.sync_ai_model_picker(window, cx);
    }
}
