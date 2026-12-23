use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::super::widgets::button_tooltip;
use crate::app::{KoyoApp, Palette};

pub(super) fn render_explorer_header(
    tab_id: u64,
    live: bool,
    has_explorer: bool,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> impl IntoElement {
    div()
        .flex()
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
                .child("EXPLORER"),
        )
        .when(has_explorer, |this| {
            this.child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(button_tooltip(
                        Button::new("expand-all-tables")
                            .ghost()
                            .compact()
                            .icon(IconName::ChevronsUpDown)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_all_expanded(tab_id, true, cx);
                            })),
                        "Expand all",
                    ))
                    .child(button_tooltip(
                        Button::new("collapse-all-tables")
                            .ghost()
                            .compact()
                            .icon(IconName::Minus)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_all_expanded(tab_id, false, cx);
                            })),
                        "Collapse all",
                    ))
                    .when(live, |this| {
                        this.child(button_tooltip(
                            Button::new("open-sql-runner")
                                .ghost()
                                .compact()
                                .icon(Icon::new(LucideIconName::FileUp))
                                .accessibility_label("Run SQL files")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_sql_runner(window, cx);
                                })),
                            "Run SQL files",
                        ))
                        .child(button_tooltip(
                            Button::new("open-erd")
                                .ghost()
                                .compact()
                                .icon(Icon::new(LucideIconName::Network))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_erd_tab(window, cx);
                                })),
                            "Open ERD",
                        ))
                        .child(button_tooltip(
                            Button::new("refresh-tables")
                                .ghost()
                                .compact()
                                .icon(IconName::RefreshCw)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_tables(tab_id, cx);
                                })),
                            "Refresh tables",
                        ))
                    }),
            )
        })
}

pub(super) fn render_explorer_search(
    filter: &Entity<InputState>,
    palette: &Palette,
) -> impl IntoElement {
    let search_field = Input::new(filter)
        .aria_label("Search tables")
        .w_full()
        .cleanable(true)
        .with_size(Size::Small)
        .prefix(
            Icon::new(IconName::Search)
                .with_size(Size::Small)
                .text_color(palette.muted),
        );

    v_flex()
        .gap_1()
        .px_3()
        .pb_2()
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child("Search tables"),
        )
        .child(search_field)
}
