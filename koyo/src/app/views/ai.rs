use std::sync::Arc;

use gpui_kit::StatefulInteractiveElement;
use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::base::text::TextView;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{
    AiMessage, AiModel, AiProvider, AiReasoning, AiRole, KoyoApp, Palette, model_details,
};

pub(super) fn render(
    app: &KoyoApp,
    palette: &Palette,
    width: f32,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let model = app.ai.model.clone();
    let provider = app.ai.settings_provider;

    let header = h_flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(palette.sidebar_border)
        .child(
            div()
                .size(px(26.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded_md()
                .bg(palette.accent_soft)
                .child(
                    Icon::new(provider_icon(provider))
                        .with_size(Size::Small)
                        .text_color(palette.accent),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.0))
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("AI"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(model),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_1()
                .child(super::widgets::button_tooltip_if(
                    !(app.ai.pending || app.ai_messages().is_empty()),
                    Button::new("ai-new-chat")
                        .ghost()
                        .compact()
                        .icon(IconName::Plus)
                        .disabled(app.ai.pending || app.ai_messages().is_empty())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_ai_thread(window, cx);
                        })),
                    "New chat",
                ))
                .child(super::widgets::button_tooltip_if(
                    !app.ai.pending,
                    Button::new("ai-settings")
                        .ghost()
                        .compact()
                        .icon(IconName::Settings)
                        .disabled(app.ai.pending)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_ai_settings(window, cx);
                        })),
                    "AI provider settings",
                ))
                .child(super::widgets::button_tooltip(
                    Button::new("ai-close")
                        .ghost()
                        .compact()
                        .icon(IconName::PanelRightClose)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_ai(window, cx);
                        })),
                    "Hide AI",
                )),
        );

    let thread_index = app
        .ai
        .threads
        .iter()
        .position(|thread| thread.id == app.ai.active_thread)
        .unwrap_or(0);
    let thread_count = app.ai.threads.len();
    let thread_title = app
        .ai
        .threads
        .get(thread_index)
        .map(|thread| thread.title.clone())
        .unwrap_or_else(|| "New chat".into());
    let thread_bar = h_flex()
        .items_center()
        .gap_1()
        .px_3()
        .py_1()
        .border_b_1()
        .border_color(palette.sidebar_border)
        .child(super::widgets::button_tooltip(
            Button::new("ai-thread-prev")
                .ghost()
                .compact()
                .icon(IconName::ChevronLeft)
                .disabled(app.ai.pending || thread_count < 2)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.switch_ai_thread(-1, cx);
                })),
            "Previous chat",
        ))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(thread_title),
        )
        .child(div().text_xs().text_color(palette.muted).child(format!(
            "{}/{}",
            thread_index + 1,
            thread_count
        )))
        .child(super::widgets::button_tooltip(
            Button::new("ai-thread-next")
                .ghost()
                .compact()
                .icon(IconName::ChevronRight)
                .disabled(app.ai.pending || thread_count < 2)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.switch_ai_thread(1, cx);
                })),
            "Next chat",
        ))
        .child(super::widgets::button_tooltip(
            Button::new("ai-compact")
                .ghost()
                .compact()
                .icon(IconName::Minimize)
                .disabled(app.ai.pending || app.ai_messages().is_empty())
                .on_click(cx.listener(|this, _, window, cx| {
                    this.compact_ai_context(window, cx);
                })),
            "Compact context",
        ))
        .child(super::widgets::button_tooltip(
            Button::new("ai-thread-delete")
                .ghost()
                .compact()
                .icon(IconName::CircleX)
                .disabled(app.ai.pending || thread_count <= 1)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.request_delete_ai_thread(window, cx);
                })),
            "Delete chat",
        ));

    let weak_app = cx.entity().downgrade();
    let selected_provider = app.ai.settings_provider;
    let provider_button = Button::new("ai-provider")
        .secondary()
        .compact()
        .icon(provider_icon(app.ai.settings_provider))
        .label(app.ai.settings_provider.label())
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu;
            for provider in AiProvider::ALL {
                let weak_app = weak_app.clone();
                let mut item =
                    PopupMenuItem::new(provider.label()).icon(Icon::new(provider_icon(provider)));
                if provider == selected_provider {
                    item = item.checked(true);
                }
                menu = menu.item(item.on_click(move |_, window, cx| {
                    let _ = weak_app.update(cx, |this, cx| {
                        this.select_ai_provider(provider, window, cx);
                    });
                }));
            }
            menu
        });
    let base_url_value = app.ai.base_url_input.read(cx).value().trim().to_string();
    let allows_custom_base_url = app.ai.settings_provider.allows_custom_base_url();
    let has_custom_base_url =
        !base_url_value.is_empty() && base_url_value != app.ai.settings_provider.default_base_url();
    let show_base_url = allows_custom_base_url || has_custom_base_url;
    let base_url_hint = if allows_custom_base_url {
        "Ollama endpoint. Leave blank to use the local default."
    } else {
        "Custom endpoint kept from your config. Clear it to use the provider default."
    };
    let model_text = app.ai.model_input.read(cx).value().trim().to_string();
    let model_info = model_details(app.ai.settings_provider, &model_text, &app.ai.models);
    let model_limits = {
        let mut parts = Vec::new();
        if let Some(context) = model_info.context_window {
            parts.push(format!("{} context", format_token_count(context)));
        }
        if let Some(output) = model_info.max_output_tokens {
            parts.push(format!("{} output tokens", format_token_count(output)));
        }
        if parts.is_empty() {
            "Model limits are shown when the provider reports them.".to_string()
        } else {
            format!("Model limits: {}", parts.join(" · "))
        }
    };
    let max_tokens_hint = if let Some(limit) = model_info.max_output_tokens {
        format!(
            "Caps the length of each response. This model allows up to {} tokens.",
            format_token_count(limit)
        )
    } else {
        "Caps the length of each response. Leave blank to use the model default.".to_string()
    };
    let reasoning_hint = if model_info.supports_reasoning == Some(false) {
        "This model does not support a reasoning effort setting."
    } else {
        "Higher effort lets reasoning models think longer before responding. Default leaves it to the provider."
    };
    let weak_models = cx.entity().downgrade();
    let model_menu_models = app.ai.models.clone();
    let selected_model = model_text.clone();
    let model_picker = Button::new("ai-model-picker")
        .secondary()
        .compact()
        .icon(Icon::new(LucideIconName::List))
        .label("Choose model")
        .disabled(app.ai.models.is_empty())
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu;
            if model_menu_models.is_empty() {
                menu = menu.item(PopupMenuItem::new("Fetch models first").disabled(true));
            }
            for model in &model_menu_models {
                let model = model.clone();
                let weak_models = weak_models.clone();
                let mut item = PopupMenuItem::new(model.label()).icon(Icon::new(
                    if model.id.eq_ignore_ascii_case(&selected_model) {
                        IconName::Check
                    } else {
                        IconName::ChevronRight
                    },
                ));
                if model.id.eq_ignore_ascii_case(&selected_model) {
                    item = item.checked(true);
                }
                menu = menu.item(item.on_click(move |_, window, cx| {
                    let _ = weak_models.update(cx, |this, cx| {
                        set_ai_model(this, &model, window, cx);
                    });
                }));
            }
            menu
        });
    let weak_reasoning = cx.entity().downgrade();
    let current_reasoning = app.ai.settings_reasoning;
    let reasoning_label = current_reasoning
        .map(|reasoning| reasoning.label())
        .unwrap_or("Default");
    let reasoning_button = Button::new("ai-reasoning")
        .secondary()
        .compact()
        .icon(Icon::new(LucideIconName::Brain))
        .label(reasoning_label)
        .disabled(model_info.supports_reasoning == Some(false))
        .dropdown_menu(move |menu, _, _| {
            let mut menu = menu;
            let weak = weak_reasoning.clone();
            let mut default_item = PopupMenuItem::new("Default");
            if current_reasoning.is_none() {
                default_item = default_item.checked(true);
            }
            menu = menu.item(
                default_item
                    .icon(Icon::new(if current_reasoning.is_none() {
                        IconName::Check
                    } else {
                        IconName::Minus
                    }))
                    .on_click(move |_, _, cx| {
                        let _ = weak.update(cx, |this, cx| {
                            this.ai.settings_reasoning = None;
                            cx.notify();
                        });
                    }),
            );
            for option in AiReasoning::ALL {
                let weak = weak_reasoning.clone();
                let selected = current_reasoning == Some(option);
                let mut item = PopupMenuItem::new(option.label()).icon(Icon::new(if selected {
                    IconName::Check
                } else {
                    IconName::Minus
                }));
                if selected {
                    item = item.checked(true);
                }
                menu = menu.item(item.on_click(move |_, window, cx| {
                    let _ = weak.update(cx, |this, cx| {
                        this.ai.settings_reasoning = Some(option);
                        if this.ai.settings_provider == AiProvider::Anthropic {
                            let minimum = option.anthropic_budget() + 1024;
                            let current = this
                                .ai
                                .max_tokens_input
                                .read(cx)
                                .value()
                                .trim()
                                .parse::<u32>()
                                .unwrap_or(0);
                            if current < minimum {
                                let value = minimum.to_string();
                                this.ai.max_tokens_input.update(cx, |input, cx| {
                                    input.set_value(value, window, cx);
                                });
                            }
                        }
                        cx.notify();
                    });
                }));
            }
            menu
        });
    let settings = v_flex()
        .id("ai-settings")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .gap_3()
        .p_3()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Provider"),
                )
                .child(provider_button)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .whitespace_normal()
                        .child("Keys are stored in encrypted state.enc."),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(label_text("Model", palette))
                        .child(
                            Button::new("ai-fetch-models")
                                .secondary()
                                .compact()
                                .icon(IconName::RefreshCw)
                                .label(if app.ai.models_loading {
                                    "Fetching..."
                                } else {
                                    "Fetch models"
                                })
                                .disabled(app.ai.models_loading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.fetch_ai_models(cx);
                                })),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div().flex_1().min_w(px(0.0)).child(
                                Input::new(&app.ai.model_input)
                                    .aria_label("AI model")
                                    .w_full()
                                    .with_size(Size::Small),
                            ),
                        )
                        .child(model_picker),
                )
                .child(hint_text(model_limits, palette))
                .when(!app.ai.models_error.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.danger)
                            .whitespace_normal()
                            .child(app.ai.models_error.clone()),
                    )
                }),
        )
        .child(
            v_flex()
                .gap_1()
                .child(label_text("API key", palette))
                .child(
                    Input::new(&app.ai.api_key_input)
                        .aria_label("AI API key")
                        .w_full()
                        .with_size(Size::Small),
                ),
        )
        .when(show_base_url, |this| {
            this.child(
                v_flex()
                    .gap_1()
                    .child(label_text("Base URL", palette))
                    .child(
                        Input::new(&app.ai.base_url_input)
                            .aria_label("AI base URL")
                            .w_full()
                            .with_size(Size::Small),
                    )
                    .child(hint_text(base_url_hint, palette)),
            )
        })
        .child(
            v_flex()
                .gap_1()
                .child(label_text("System prompt (optional)", palette))
                .child(
                    div()
                        .rounded_md()
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.background)
                        .p_2()
                        .child(
                            Textarea::new(&app.ai.config_input)
                                .aria_label("AI system prompt")
                                .w_full()
                                .h(px(120.0))
                                .bordered(false),
                        ),
                ),
        )
        .child(
            h_flex()
                .items_start()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1()
                        .child(label_text("Temperature", palette))
                        .child(
                            Input::new(&app.ai.temperature_input)
                                .aria_label("AI temperature")
                                .w_full()
                                .with_size(Size::Small),
                        )
                        .child(hint_text(
                            "Controls randomness from 0 to 2. Lower is more focused; higher is more varied. Blank uses the provider default.",
                            palette,
                        )),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .gap_1()
                        .child(label_text("Max output tokens", palette))
                        .child(
                            Input::new(&app.ai.max_tokens_input)
                                .aria_label("AI max output tokens")
                                .w_full()
                                .with_size(Size::Small),
                        )
                        .child(hint_text(max_tokens_hint, palette)),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .child(label_text("Reasoning effort", palette))
                .child(reasoning_button)
                .child(hint_text(reasoning_hint, palette)),
        )
        .when(!app.ai.config_error.is_empty(), |this| {
            this.child(
                h_flex()
                    .items_start()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(palette.danger)
                    .bg(palette.panel)
                    .p_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .with_size(Size::Small)
                            .text_color(palette.danger),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_xs()
                            .text_color(palette.danger)
                            .whitespace_normal()
                            .child(app.ai.config_error.clone()),
                    ),
            )
        })
        .child(
            h_flex()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("ai-settings-cancel")
                        .secondary()
                        .compact()
                        .label("Cancel")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.cancel_ai_settings(window, cx);
                        })),
                )
                .child(
                    Button::new("ai-settings-save")
                        .primary()
                        .compact()
                        .label("Save")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_ai_settings(window, cx);
                        })),
                ),
        );

    let mut transcript = v_flex().gap_3().p_3();
    if app.ai_messages().is_empty() && !app.ai.pending && app.ai.error.is_empty() {
        transcript = transcript.child(
            v_flex()
                .items_center()
                .gap_2()
                .py_8()
                .child(
                    Icon::new(IconName::Bot)
                        .with_size(Size::Large)
                        .text_color(palette.muted),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Ask about your database"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .text_center()
                        .whitespace_normal()
                        .child("Use the settings button to configure an AI provider."),
                )
                .child(
                    Button::new("ai-empty-settings")
                        .primary()
                        .compact()
                        .label("Provider settings")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_ai_settings(window, cx);
                        })),
                ),
        );
    }
    let thread_id = app.ai.active_thread;
    let selection_app = cx.entity().downgrade();
    for (index, message) in app.ai_messages().iter().enumerate() {
        transcript = transcript.child(render_message(
            message,
            provider,
            thread_id,
            index,
            palette,
            selection_app.clone(),
        ));
    }
    if app.ai.pending {
        transcript = transcript.child(
            h_flex()
                .items_center()
                .gap_2()
                .text_xs()
                .text_color(palette.muted)
                .child(Icon::new(IconName::Bot).with_size(Size::Small))
                .child(if app.ai.compacting {
                    "Compacting context..."
                } else {
                    "Thinking..."
                }),
        );
    }
    if !app.ai.error.is_empty() {
        transcript = transcript.child(
            h_flex()
                .items_start()
                .gap_2()
                .rounded_md()
                .border_1()
                .border_color(palette.danger)
                .bg(palette.panel)
                .p_2()
                .child(
                    Icon::new(IconName::CircleAlert)
                        .with_size(Size::Small)
                        .text_color(palette.danger),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(palette.danger)
                        .whitespace_normal()
                        .child(app.ai.error.clone()),
                ),
        );
    }

    let chat = div()
        .id("ai-transcript")
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .track_scroll(&app.ai.scroll)
        .child(transcript);

    let composer = v_flex()
        .gap_2()
        .p_3()
        .border_t_1()
        .border_color(palette.sidebar_border)
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child("Live schema metadata attached · AI cannot execute SQL"),
        )
        .when_some(app.ai.selection.clone(), |this, selection| {
            let chars = selection.chars().count();
            this.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.panel)
                    .px_2()
                    .py_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .text_xs()
                            .text_color(palette.muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(format!("{chars} chars selected")),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("ai-selection-ask")
                                    .secondary()
                                    .compact()
                                    .label("Ask about selection")
                                    .disabled(app.ai.pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.ask_ai_about_selection(window, cx);
                                    })),
                            )
                            .child(
                                Button::new("ai-selection-insert")
                                    .outline()
                                    .compact()
                                    .label("Insert into editor")
                                    .disabled(app.ai.pending)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.insert_ai_selection_into_editor(window, cx);
                                    })),
                            )
                            .child(super::widgets::button_tooltip(
                                Button::new("ai-selection-dismiss")
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.dismiss_ai_selection(cx);
                                    })),
                                "Dismiss selection",
                            )),
                    ),
            )
        })
        .child(
            div()
                .rounded_md()
                .border_1()
                .border_color(palette.border)
                .bg(palette.background)
                .p_2()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "enter" && !event.keystroke.modifiers.shift {
                        cx.stop_propagation();
                        this.send_ai_message(window, cx);
                    }
                }))
                .child(
                    Textarea::new(&app.ai.input)
                        .aria_label("Message the database assistant")
                        .w_full()
                        .bordered(false)
                        .disabled(app.ai.pending),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(if app.ai.pending {
                            "Press Stop to cancel."
                        } else {
                            "Enter to send · Shift+Enter for newline"
                        }),
                )
                .child(if app.ai.pending {
                    Button::new("ai-stop")
                        .secondary()
                        .compact()
                        .icon(IconName::Square)
                        .label("Stop")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.stop_ai(cx);
                        }))
                        .into_any_element()
                } else {
                    Button::new("ai-send")
                        .primary()
                        .compact()
                        .icon(IconName::ArrowUp)
                        .label("Send")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.send_ai_message(window, cx);
                        }))
                        .into_any_element()
                }),
        );

    v_flex()
        .id("ai-sidebar")
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .bg(palette.sidebar)
        .child(header)
        .when(app.ai.settings_open, |this| this.child(settings))
        .when(!app.ai.settings_open, |this| {
            this.child(thread_bar).child(chat).child(composer)
        })
        .into_any_element()
}

fn label_text(text: &'static str, palette: &Palette) -> impl IntoElement {
    div().text_xs().text_color(palette.muted).child(text)
}

fn hint_text(text: impl Into<SharedString>, palette: &Palette) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(palette.muted)
        .whitespace_normal()
        .child(text.into())
}

const ICON_OPENAI: &[u8] = include_bytes!("../../../assets/ai-icons/openai.svg");
const ICON_ANTHROPIC: &[u8] = include_bytes!("../../../assets/ai-icons/anthropic.svg");
const ICON_GEMINI: &[u8] = include_bytes!("../../../assets/ai-icons/gemini.svg");
const ICON_OPENCODE: &[u8] = include_bytes!("../../../assets/ai-icons/opencode.svg");
const ICON_OLLAMA: &[u8] = include_bytes!("../../../assets/ai-icons/ollama.svg");

fn provider_icon(provider: AiProvider) -> Icon {
    let svg = match provider {
        AiProvider::OpenAi => ICON_OPENAI,
        AiProvider::Anthropic => ICON_ANTHROPIC,
        AiProvider::Gemini => ICON_GEMINI,
        AiProvider::OpenCode | AiProvider::OpenCodeGo => ICON_OPENCODE,
        AiProvider::Ollama => ICON_OLLAMA,
    };
    Icon::default().data(svg)
}

fn format_token_count(value: u32) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn set_ai_model(
    app: &mut KoyoApp,
    model: &AiModel,
    window: &mut Window,
    cx: &mut Context<KoyoApp>,
) {
    let model_id = model.id.clone();
    app.ai.model_input.update(cx, |input, cx| {
        input.set_value(model_id, window, cx);
    });
    if let Some(limit) = model.max_output_tokens {
        let limit = limit.to_string();
        app.ai.max_tokens_input.update(cx, |input, cx| {
            input.set_value(limit, window, cx);
        });
    }
    if model.supports_reasoning == Some(false) {
        app.ai.settings_reasoning = None;
    }
    app.ai.models_error.clear();
    cx.notify();
}

fn block_images(_: &SharedUri) -> ImageSource {
    ImageSource::Custom(Arc::new(|_, _| {
        Some(Err(ImageCacheError::Asset(
            "AI message images are disabled.".into(),
        )))
    }))
}

fn render_message(
    message: &AiMessage,
    provider: AiProvider,
    thread_id: u64,
    index: usize,
    palette: &Palette,
    weak_app: WeakEntity<KoyoApp>,
) -> AnyElement {
    match message.role {
        AiRole::User => h_flex()
            .justify_end()
            .child(
                div()
                    .max_w(px(300.0))
                    .rounded_lg()
                    .bg(palette.accent_soft)
                    .px_3()
                    .py_2()
                    .text_sm()
                    .whitespace_normal()
                    .child(message.content.clone()),
            )
            .into_any_element(),
        AiRole::Summary => v_flex()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .bg(palette.panel)
            .p_2()
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(Icon::new(IconName::Minimize).with_size(Size::Small))
                    .child("Context summary"),
            )
            .child(
                TextView::markdown(
                    SharedString::from(format!("ai-message-{thread_id}-{index}")),
                    message.content.clone(),
                )
                .image_source(block_images)
                .on_link_click(|url, _, _, cx| {
                    if url.starts_with("https://") || url.starts_with("http://") {
                        cx.open_url(url);
                    } else {
                        log::info!("blocked non-http(s) AI Markdown link");
                    }
                })
                .on_selection_change({
                    let weak_app = weak_app.clone();
                    move |selection, _, cx| {
                        let text = selection
                            .map(|selection| selection.text.trim().to_string())
                            .filter(|text| !text.is_empty());
                        let _ = weak_app.update(cx, |this, cx| {
                            if let Some(text) = text {
                                if this.ai.selection.as_deref() != Some(text.as_str())
                                    || this.ai.selection_source != Some(index)
                                {
                                    this.ai.selection = Some(text);
                                    this.ai.selection_source = Some(index);
                                    cx.notify();
                                }
                            } else if this.ai.selection_source == Some(index) {
                                this.ai.selection = None;
                                this.ai.selection_source = None;
                                cx.notify();
                            }
                        });
                    }
                })
                .w_full()
                .text_sm()
                .selectable(true),
            )
            .into_any_element(),
        AiRole::Assistant => h_flex()
            .items_start()
            .gap_2()
            .child(
                div()
                    .size(px(22.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(palette.accent_soft)
                    .child(
                        Icon::new(provider_icon(provider))
                            .with_size(Size::Small)
                            .text_color(palette.accent),
                    ),
            )
            .child(
                div().flex_1().min_w(px(0.0)).child(
                    TextView::markdown(
                        SharedString::from(format!("ai-message-{thread_id}-{index}")),
                        message.content.clone(),
                    )
                    .image_source(block_images)
                    .on_link_click(|url, _, _, cx| {
                        if url.starts_with("https://") || url.starts_with("http://") {
                            cx.open_url(url);
                        } else {
                            log::info!("blocked non-http(s) AI Markdown link");
                        }
                    })
                    .on_selection_change({
                        let weak_app = weak_app.clone();
                        move |selection, _, cx| {
                            let text = selection
                                .map(|selection| selection.text.trim().to_string())
                                .filter(|text| !text.is_empty());
                            let _ = weak_app.update(cx, |this, cx| {
                                if let Some(text) = text {
                                    if this.ai.selection.as_deref() != Some(text.as_str())
                                        || this.ai.selection_source != Some(index)
                                    {
                                        this.ai.selection = Some(text);
                                        this.ai.selection_source = Some(index);
                                        cx.notify();
                                    }
                                } else if this.ai.selection_source == Some(index) {
                                    this.ai.selection = None;
                                    this.ai.selection_source = None;
                                    cx.notify();
                                }
                            });
                        }
                    })
                    .w_full()
                    .text_sm()
                    .selectable(true),
                ),
            )
            .into_any_element(),
    }
}
