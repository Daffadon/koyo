use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::super::widgets;
use crate::app::{KoyoApp, Palette, TabBody};

fn saved_query_preview(sql: &str) -> String {
    let mut preview = sql.split_whitespace().collect::<Vec<_>>().join(" ");
    if preview.chars().count() > 64 {
        preview = preview.chars().take(61).collect::<String>() + "...";
    }
    preview
}

impl KoyoApp {
    pub(super) fn render_saved_queries_panel(
        &self,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let has_current_sql = self.focused_index().is_some_and(|index| {
            matches!(&self.workspace.tabs[index].body, TabBody::Query(query) if !query.editor.read(cx).value().trim().is_empty())
        });
        let queries = &self.settings.saved_queries;
        if queries.is_empty() && !has_current_sql {
            return None;
        }
        let rows = queries
            .iter()
            .enumerate()
            .map(|(index, query)| {
                let preview = saved_query_preview(&query.sql);
                v_flex()
                    .id(("saved-query", index))
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.panel))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.load_saved_query(index, window, cx);
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::FileText)
                                    .with_size(Size::Small)
                                    .text_color(palette.muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(query.name.clone()),
                            )
                            .child(widgets::button_tooltip(
                                Button::new(("saved-query-delete", index))
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Delete)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.delete_saved_query(index, cx);
                                    })),
                                "Remove saved query",
                            )),
                    )
                    .child(
                        div()
                            .pl(px(18.0))
                            .text_xs()
                            .text_color(palette.muted)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(preview),
                    )
            })
            .collect::<Vec<_>>();

        Some(
            v_flex()
                .flex_shrink_0()
                .max_h(px(180.0))
                .border_t_1()
                .border_color(palette.sidebar_border)
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .pt_3()
                        .pb_1()
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("SAVED QUERIES ({})", queries.len())),
                        )
                        .child(widgets::button_tooltip(
                            Button::new("save-current-query")
                                .ghost()
                                .compact()
                                .icon(IconName::Plus)
                                .disabled(!has_current_sql)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.save_current_query(cx);
                                })),
                            "Save current query",
                        )),
                )
                .when(queries.is_empty(), |this| {
                    this.child(
                        div()
                            .px_4()
                            .pb_3()
                            .text_xs()
                            .text_color(palette.muted)
                            .child("No saved queries yet."),
                    )
                })
                .when(!queries.is_empty(), |this| {
                    this.child(
                        v_flex()
                            .id("saved-query-list")
                            .flex_1()
                            .min_h(px(0.0))
                            .overflow_y_scroll()
                            .px_2()
                            .pb_2()
                            .gap_1()
                            .children(rows),
                    )
                })
                .into_any_element(),
        )
    }
}
