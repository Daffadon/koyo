use std::sync::Arc;

use gpui_kit::base::text::TextView;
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
