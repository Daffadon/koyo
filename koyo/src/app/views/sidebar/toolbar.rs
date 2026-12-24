use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::InputState;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::super::widgets::{button_tooltip, search_input};
use crate::app::{KoyoApp, Palette};

pub(super) fn render_explorer_header(
    tab_id: u64,
    live: bool,
    has_explorer: bool,
    can_dump: bool,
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
                        let app = cx.entity();
                        this.child(button_tooltip(
                            Button::new("refresh-tables")
                                .ghost()
                                .compact()
                                .icon(IconName::RefreshCw)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_tables(tab_id, cx);
                                })),
                            "Refresh tables",
                        ))
                        .child(
                            Button::new("explorer-actions")
                                .ghost()
                                .compact()
                                .icon(IconName::Ellipsis)
                                .accessibility_label("Database actions")
                                .tooltip("Database actions")
                                .dropdown_menu(move |menu, _, _| {
                                    let run_app = app.clone();
                                    let erd_app = app.clone();
                                    let dump_app = app.clone();
                                    let mut menu = menu
                                        .item(
                                            PopupMenuItem::new("Run SQL files")
                                                .icon(Icon::new(LucideIconName::FileUp))
                                                .on_click(move |_, window, cx| {
                                                    let _ = run_app.update(cx, |this, cx| {
                                                        this.open_sql_runner(window, cx);
                                                    });
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new("Open ERD")
                                                .icon(Icon::new(LucideIconName::Network))
                                                .on_click(move |_, window, cx| {
                                                    let _ = erd_app.update(cx, |this, cx| {
                                                        this.open_erd_tab(window, cx);
                                                    });
                                                }),
                                        );
                                    if can_dump {
                                        menu = menu.item(
                                            PopupMenuItem::new("Dump database")
                                                .icon(Icon::new(LucideIconName::DatabaseBackup))
                                                .on_click(move |_, window, cx| {
                                                    let _ = dump_app.update(cx, |this, cx| {
                                                        this.open_dump(window, cx);
                                                    });
                                                }),
                                        );
                                    }
                                    menu
                                }),
                        )
                    }),
            )
        })
}

pub(super) fn render_explorer_search(
    filter: &Entity<InputState>,
    palette: &Palette,
) -> impl IntoElement {
    let search_field = search_input(filter, "Search tables", palette);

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
