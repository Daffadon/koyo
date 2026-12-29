use gpui_kit::InteractiveElement;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use uuid::Uuid;

use super::super::widgets::{control_focus, is_activation_key};
use super::connections::{ConnectionEntry, connection_host};
use crate::app::{KoyoApp, Palette, profile_color_swatch};

enum ConnectionListEntry<'a> {
    Group { label: String, count: usize },
    Row(&'a ConnectionEntry<'a>),
}

fn connection_row(
    entry: &ConnectionEntry<'_>,
    tab_id: u64,
    selected_profile: Option<Uuid>,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let profile_id = entry.profile.id;
    let selected = selected_profile == Some(profile_id);
    let live = entry.is_live();
    let status_color = if live {
        palette.success
    } else if entry.connecting {
        palette.warning
    } else {
        palette.muted
    };
    let status_label = if live {
        "connected"
    } else if entry.connecting {
        "connecting"
    } else {
        "disconnected"
    };
    let profile_name = entry.profile.name.clone();
    let disconnect_label = format!("Disconnect {profile_name}");
    let color = profile_color_swatch(&entry.profile.color);
    let read_only = entry.profile.read_only;
    v_flex()
        .id(SharedString::from(format!("connection-block-{profile_id}")))
        .rounded_md()
        .when(selected, |this| this.bg(palette.selection.clone()))
        .child(
            div()
                .id(SharedString::from(format!("connection-{profile_id}")))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .aria_label(format!("{} connection {status_label}", entry.profile.name))
                .hover(|style| style.bg(palette.panel))
                .track_focus(&control_focus(
                    tab_id,
                    format!("connection-row-{profile_id}"),
                    cx,
                ))
                .tab_stop(true)
                .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if is_activation_key(event) {
                        this.select_sidebar_profile(profile_id, window, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.select_sidebar_profile(profile_id, window, cx);
                }))
                .when_some(color, |this, color| {
                    this.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
                })
                .child(
                    super::super::connection::engine_icon(entry.profile.engine)
                        .with_size(Size::Small)
                        .text_color(palette.muted),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .flex_shrink(1.0)
                        .text_sm()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(profile_name),
                )
                .when(read_only, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.warning)
                            .child("RO"),
                    )
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(palette.muted)
                        .text_right()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(connection_host(entry.profile)),
                )
                .child({
                    let dot = div().w(px(6.0)).h(px(6.0)).rounded_full().bg(status_color);
                    if entry.connecting {
                        dot.with_animation(
                            SharedString::from(format!("connection-pulse-{profile_id}")),
                            Animation::new(std::time::Duration::from_millis(1000))
                                .repeat()
                                .with_max_fps(2.0),
                            |el, delta| el.opacity(if delta < 0.5 { 1.0 } else { 0.25 }),
                        )
                        .into_any_element()
                    } else {
                        dot.into_any_element()
                    }
                })
                .child(
                    Button::new(SharedString::from(format!(
                        "connection-disconnect-{profile_id}"
                    )))
                    .ghost()
                    .compact()
                    .icon(
                        Icon::default().data(include_bytes!("../../../../assets/icons/unplug.svg")),
                    )
                    .accessibility_label(disconnect_label.clone())
                    .tooltip(disconnect_label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.request_disconnect_profile(profile_id, window, cx);
                    })),
                ),
        )
        .into_any_element()
}

impl KoyoApp {
    pub(super) fn render_connections(
        &self,
        palette: &Palette,
        tab_id: u64,
        connection_rows: &[ConnectionEntry<'_>],
        selected_profile: Option<Uuid>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let empty_copy = if self.profiles.is_empty() {
            "No active connections. Add a profile to open a session."
        } else {
            "Connect a saved profile to browse."
        };
        let has_groups = connection_rows
            .iter()
            .any(|entry| !entry.profile.group.trim().is_empty());
        let mut entries = Vec::with_capacity(connection_rows.len() + 1);
        if has_groups {
            for (_, label, rows) in crate::app::group_items(connection_rows.iter(), |entry| {
                entry.profile.group.as_str()
            }) {
                entries.push(ConnectionListEntry::Group {
                    label,
                    count: rows.len(),
                });
                entries.extend(rows.into_iter().map(ConnectionListEntry::Row));
            }
        } else {
            entries.extend(connection_rows.iter().map(ConnectionListEntry::Row));
        }

        v_flex()
            .gap_1()
            .px_3()
            .py_3()
            .border_b_1()
            .border_color(palette.sidebar_border)
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .px_1()
                    .pb_1()
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("CONNECTIONS"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(format!("{}", connection_rows.len())),
                    ),
            )
            .when(connection_rows.is_empty(), |this| {
                this.child(
                    v_flex()
                        .gap_2()
                        .p_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .whitespace_normal()
                                .child(empty_copy),
                        )
                        .child(
                            Button::new("sidebar-connect")
                                .primary()
                                .compact()
                                .icon(IconName::Plus)
                                .label("Connect")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_connection_dialog(None, window, cx);
                                })),
                        ),
                )
            })
            .child(
                v_flex()
                    .id("connection-list")
                    .gap_1()
                    .min_h(px(0.0))
                    // Keep the list from crowding the schema tree; it scrolls.
                    .max_h(px(240.0))
                    .overflow_y_scroll()
                    .children(entries.into_iter().map(|entry| {
                        match entry {
                            ConnectionListEntry::Group { label, count } => h_flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .pt_1()
                                .pb_1()
                                .child(
                                    Icon::new(IconName::Folder)
                                        .with_size(Size::Small)
                                        .text_color(palette.muted),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.muted)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.muted)
                                        .child(format!("{count}")),
                                )
                                .into_any_element(),
                            ConnectionListEntry::Row(entry) => {
                                connection_row(entry, tab_id, selected_profile, palette, cx)
                            }
                        }
                    })),
            )
    }
}
