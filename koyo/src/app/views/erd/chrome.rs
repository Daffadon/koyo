use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::super::widgets::button_tooltip;
use super::{ViewportProbe, viewport_probe};
use crate::app::*;

pub(super) fn render_header(
    tab_id: u64,
    tab: &Tab,
    erd: &ErdTab,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let live = tab.connection.is_some();
    let profile_name = tab
        .profile
        .as_ref()
        .map(|profile| profile.name.clone())
        .unwrap_or_else(|| "Connection".into());
    let detail = if !live {
        if tab.connecting {
            "Connecting...".to_string()
        } else {
            "Reconnect to load relationships.".to_string()
        }
    } else if let Some(graph) = erd.graph.as_ref() {
        let mut detail = format!(
            "{} tables · {} relationships · read-only",
            graph.tables.len(),
            graph.foreign_keys.len()
        );
        if let Some((schema, table)) = erd.selected.as_ref() {
            let name = if schema.is_empty() {
                table.clone()
            } else {
                format!("{schema}.{table}")
            };
            detail.push_str(&format!(" · focused on {name}"));
        }
        detail
    } else if erd.loading {
        "Loading relationships...".to_string()
    } else if !erd.error.is_empty() {
        "Could not load relationships.".to_string()
    } else {
        format!("{profile_name} · read-only")
    };
    let search = Input::new(&erd.search_input)
        .aria_label("Search tables to focus")
        .w(px(240.0))
        .cleanable(true)
        .disabled(erd.graph.is_none())
        .with_size(Size::Small)
        .prefix(
            Icon::new(IconName::Search)
                .with_size(Size::Small)
                .text_color(palette.muted),
        );
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap_3()
        .px_5()
        .py_3()
        .border_b_1()
        .border_color(palette.border)
        .child(
            v_flex()
                .min_w(px(0.0))
                .gap_0p5()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(LucideIconName::Network)
                                .with_size(Size::Small)
                                .text_color(palette.accent),
                        )
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Entity relationships"),
                        ),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(palette.muted)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(detail),
                ),
        )
        .when(live, |this| {
            this.child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .child(search)
                    .child(button_tooltip(
                        Button::new(("erd-export", tab_id))
                            .ghost()
                            .compact()
                            .icon(IconName::ArrowDown)
                            .disabled(erd.graph.is_none() || erd.loading)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.export_erd_drawio(tab_id, cx);
                            })),
                        "Export as draw.io",
                    ))
                    .child(button_tooltip(
                        Button::new(("erd-refresh", tab_id))
                            .ghost()
                            .compact()
                            .icon(IconName::RefreshCw)
                            .disabled(erd.loading)
                            .when(erd.loading, |this| this.text_color(palette.foreground))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.refresh_erd_tab(tab_id, cx);
                            })),
                        "Refresh relationships (F5)",
                    )),
            )
        })
        .into_any_element()
}

pub(super) fn render_placeholder(
    title: &'static str,
    detail: &'static str,
    loading: bool,
    viewport: ViewportProbe,
    palette: &Palette,
) -> AnyElement {
    let indicator = if loading {
        Spinner::new()
            .with_size(Size::Large)
            .color(palette.muted)
            .into_any_element()
    } else {
        Icon::new(LucideIconName::Network)
            .with_size(Size::Large)
            .text_color(palette.muted)
            .into_any_element()
    };
    v_flex()
        .relative()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(palette.canvas)
        .child(viewport_probe(viewport))
        .child(
            v_flex()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(indicator)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(div().text_xs().text_color(palette.muted).child(detail)),
        )
        .into_any_element()
}

pub(super) fn render_reconnect(
    tab_id: u64,
    tab: &Tab,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let reconnect_profile = tab.profile.as_ref().map(|profile| profile.id);
    let label = if reconnect_profile.is_some() {
        "Reconnect"
    } else {
        "Connect"
    };
    let title = if tab.connecting {
        "Connecting..."
    } else if reconnect_profile.is_some() {
        "Connection closed"
    } else {
        "No connection"
    };
    let detail = if tab.connecting {
        "Waiting for the database session."
    } else {
        "Reconnect to load the entity relationship diagram."
    };
    v_flex()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .gap_2()
        .bg(palette.canvas)
        .child(
            Icon::new(LucideIconName::Network)
                .with_size(Size::Large)
                .text_color(palette.muted),
        )
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(div().text_xs().text_color(palette.muted).child(detail))
        .when_some(reconnect_profile, |this, profile_id| {
            this.child(
                Button::new(("erd-reconnect", tab_id))
                    .primary()
                    .compact()
                    .label(label)
                    .disabled(tab.connecting)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.connect_profile(profile_id, Some(tab_id), false, window, cx);
                    })),
            )
        })
        .when(reconnect_profile.is_none(), |this| {
            this.child(
                Button::new(("erd-connect", tab_id))
                    .primary()
                    .compact()
                    .label(label)
                    .disabled(tab.connecting)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_connection_dialog(Some(tab_id), window, cx);
                    })),
            )
        })
        .into_any_element()
}

pub(super) fn render_hint(hint: String, palette: &Palette) -> AnyElement {
    div()
        .absolute()
        .top(px(12.0))
        .left(px(12.0))
        .block_mouse_except_scroll()
        .px_2()
        .py_1()
        .rounded_md()
        .bg(palette.panel.opacity(0.92))
        .border_1()
        .border_color(palette.border)
        .text_xs()
        .text_color(palette.muted)
        .child(hint)
        .into_any_element()
}

pub(super) fn render_zoom_controls(
    tab_id: u64,
    zoom: f32,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    h_flex()
        .absolute()
        .bottom(px(16.0))
        .right(px(16.0))
        .block_mouse_except_scroll()
        .items_center()
        .gap_1()
        .rounded_lg()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel)
        .px_2()
        .py_1()
        .child(button_tooltip(
            Button::new(("erd-zoom-out", tab_id))
                .ghost()
                .compact()
                .icon(IconName::Minus)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.zoom_erd(tab_id, 1.0 / 1.2, None, cx);
                })),
            "Zoom out (Ctrl/⌘ + -)",
        ))
        .child(
            div()
                .min_w(px(46.0))
                .text_center()
                .text_xs()
                .text_color(palette.muted)
                .child(format!("{:.0}%", zoom * 100.0)),
        )
        .child(button_tooltip(
            Button::new(("erd-zoom-in", tab_id))
                .ghost()
                .compact()
                .icon(IconName::Plus)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.zoom_erd(tab_id, 1.2, None, cx);
                })),
            "Zoom in (Ctrl/⌘ + =)",
        ))
        .child(button_tooltip(
            Button::new(("erd-fit", tab_id))
                .ghost()
                .compact()
                .icon(IconName::Frame)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.fit_erd(tab_id, cx);
                })),
            "Fit to view (Ctrl/⌘ + 0)",
        ))
        .into_any_element()
}
