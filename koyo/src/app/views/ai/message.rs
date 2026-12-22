use std::sync::Arc;

use gpui_kit::StatefulInteractiveElement;
use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::base::text::TextView;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{AiMessage, AiProvider, AiRole, KoyoApp, Palette};

use super::widgets::provider_icon;

pub(super) fn block_images(_: &SharedUri) -> ImageSource {
    ImageSource::Custom(Arc::new(|_, _| {
        Some(Err(ImageCacheError::Asset(
            "AI message images are disabled.".into(),
        )))
    }))
}

fn message_markdown(
    message: &AiMessage,
    thread_id: u64,
    index: usize,
    palette: Palette,
    weak_app: WeakEntity<KoyoApp>,
) -> TextView {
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
    .code_block_actions(move |code_block, _, _| {
        let lang = code_block.lang().filter(|lang| !lang.trim().is_empty());
        let copy_app = weak_app.clone();
        let copy_code = code_block.code();
        let insert_app = weak_app.clone();
        let insert_code = code_block.code();
        h_flex()
            .items_center()
            .gap_1()
            .px_1()
            .when_some(lang, |this, lang| {
                this.child(div().px_1().text_xs().text_color(palette.muted).child(lang))
            })
            .child(super::super::widgets::button_tooltip(
                Button::new("copy")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(IconName::Copy)
                    .on_click(move |_, _, cx| {
                        let code = copy_code.to_string();
                        let _ = copy_app.update(cx, |this, cx| {
                            this.copy_to_clipboard(code, "Copied code block.", cx);
                        });
                    }),
                "Copy code",
            ))
            .child(super::super::widgets::button_tooltip(
                Button::new("insert-editor")
                    .ghost()
                    .with_size(Size::XSmall)
                    .icon(IconName::SquareTerminal)
                    .on_click(move |_, window, cx| {
                        let code = insert_code.to_string();
                        let _ = insert_app.update(cx, |this, cx| {
                            this.insert_ai_code_into_editor(&code, window, cx);
                        });
                    }),
                "Insert into SQL editor",
            ))
    })
    .w_full()
    .text_sm()
    .selectable(true)
}

fn pretty_tool_output(raw: &str) -> String {
    serde_json::from_str::<serde_json::Value>(raw)
        .ok()
        .and_then(|value| serde_json::to_string_pretty(&value).ok())
        .unwrap_or_else(|| raw.to_string())
}

fn render_tool_message(
    message: &AiMessage,
    thread_id: u64,
    index: usize,
    palette: &Palette,
    weak_app: WeakEntity<KoyoApp>,
    expanded: bool,
    mono: &SharedString,
) -> AnyElement {
    let tool = message.tool.as_ref();
    let name = tool
        .map(|tool| tool.name.clone())
        .unwrap_or_else(|| "tool".into());
    let arguments = tool
        .map(|tool| tool.arguments.trim().to_string())
        .unwrap_or_default();
    let done = tool.is_none_or(|tool| tool.done);
    let error = tool.is_some_and(|tool| tool.error);
    let (status_label, status_color) = if !done {
        ("Running...", palette.accent)
    } else if error {
        ("Failed", palette.danger)
    } else {
        ("Done", palette.success)
    };
    let has_output = !message.content.trim().is_empty();

    let mut bubble = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .gap_1()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel)
        .px_2()
        .py_1()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .w_full()
                .child(
                    Icon::new(LucideIconName::ToolCase)
                        .with_size(Size::XSmall)
                        .text_color(palette.muted),
                )
                .child(div().text_xs().text_color(palette.muted).child("Tool call"))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(name),
                )
                .child(div().text_xs().text_color(status_color).child(status_label))
                .when(has_output, |this| {
                    let weak_app = weak_app.clone();
                    this.child(super::super::widgets::button_tooltip(
                        Button::new(SharedString::from(format!(
                            "ai-tool-details-{thread_id}-{index}"
                        )))
                        .ghost()
                        .with_size(Size::XSmall)
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .on_click(move |_, _, cx| {
                            let _ = weak_app.update(cx, |this, cx| {
                                this.toggle_ai_tool_details((thread_id, index), cx);
                            });
                        }),
                        if expanded {
                            "Hide result"
                        } else {
                            "Show result"
                        },
                    ))
                }),
        );
    if !arguments.is_empty() && arguments != "{}" {
        bubble = bubble.child(
            div()
                .font_family(mono.clone())
                .text_xs()
                .text_color(palette.muted)
                .whitespace_normal()
                .child(arguments),
        );
    }
    if expanded && has_output {
        bubble = bubble.child(
            div()
                .id(SharedString::from(format!(
                    "ai-tool-output-{thread_id}-{index}"
                )))
                .rounded_sm()
                .border_1()
                .border_color(palette.border)
                .bg(palette.background)
                .p_2()
                .max_h(px(220.0))
                .overflow_y_scroll()
                .font_family(mono.clone())
                .text_xs()
                .text_color(if error {
                    palette.danger
                } else {
                    palette.foreground
                })
                .whitespace_normal()
                .child(pretty_tool_output(&message.content)),
        );
    }

    h_flex()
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
                .border_1()
                .border_color(palette.border)
                .bg(palette.panel)
                .child(
                    Icon::new(LucideIconName::ToolCase)
                        .with_size(Size::XSmall)
                        .text_color(palette.muted),
                ),
        )
        .child(bubble)
        .into_any_element()
}

fn render_thinking_message(message: &AiMessage, palette: &Palette) -> AnyElement {
    h_flex()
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
                .border_1()
                .border_color(palette.border)
                .bg(palette.panel)
                .child(
                    Icon::new(LucideIconName::BrainCog)
                        .with_size(Size::XSmall)
                        .text_color(palette.muted),
                ),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.0))
                .gap_1()
                .rounded_md()
                .border_1()
                .border_color(palette.border)
                .bg(palette.panel)
                .px_2()
                .py_1()
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(Icon::new(LucideIconName::BrainCog).with_size(Size::XSmall))
                        .child("Thinking"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .whitespace_normal()
                        .child(message.content.clone()),
                ),
        )
        .into_any_element()
}

pub(super) fn render_message(
    message: &AiMessage,
    provider: AiProvider,
    thread_id: u64,
    index: usize,
    palette: &Palette,
    weak_app: WeakEntity<KoyoApp>,
    tool_expanded: bool,
    mono: &SharedString,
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
            .child(message_markdown(
                message, thread_id, index, *palette, weak_app,
            ))
            .into_any_element(),
        AiRole::Thinking => render_thinking_message(message, palette),
        AiRole::Tool => render_tool_message(
            message,
            thread_id,
            index,
            palette,
            weak_app,
            tool_expanded,
            mono,
        ),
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
            .child(div().flex_1().min_w(px(0.0)).child(message_markdown(
                message, thread_id, index, *palette, weak_app,
            )))
            .into_any_element(),
    }
}
