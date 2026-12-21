use std::sync::Arc;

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

pub(super) fn render_message(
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
            .child(message_markdown(
                message, thread_id, index, *palette, weak_app,
            ))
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
            .child(div().flex_1().min_w(px(0.0)).child(message_markdown(
                message, thread_id, index, *palette, weak_app,
            )))
            .into_any_element(),
    }
}
