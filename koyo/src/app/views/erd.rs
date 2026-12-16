use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme as _, Disableable as _};
use gpui_kit::component::{Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{CursorStyle, InteractiveElement, StatefulInteractiveElement};

use super::widgets::button_tooltip;
use crate::app::*;

type ViewportProbe = Rc<Cell<Option<(f32, f32, f32, f32)>>>;

fn record_viewport(viewport: ViewportProbe, bounds: Bounds<Pixels>) {
    viewport.set(Some((
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    )));
}

fn viewport_probe(viewport: ViewportProbe) -> impl IntoElement {
    canvas(
        move |bounds, _, _| record_viewport(viewport, bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .size_full()
}

fn paint_grid(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pan: (f32, f32),
    zoom: f32,
    palette: &Palette,
) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let spacing = (28.0 * zoom).max(10.0);
    let start_x = pan.0.rem_euclid(spacing);
    let start_y = pan.1.rem_euclid(spacing);
    let mut builder = PathBuilder::stroke(px(1.0));
    let mut drew = false;
    let mut x = start_x;
    while x < width {
        builder.move_to(bounds.origin + point(px(x), px(0.0)));
        builder.line_to(bounds.origin + point(px(x), px(height)));
        x += spacing;
        drew = true;
    }
    let mut y = start_y;
    while y < height {
        builder.move_to(bounds.origin + point(px(0.0), px(y)));
        builder.line_to(bounds.origin + point(px(width), px(y)));
        y += spacing;
        drew = true;
    }
    if drew && let Ok(path) = builder.build() {
        window.paint_path(path, palette.border.opacity(0.28));
    }
}

fn paint_edges(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pan: (f32, f32),
    zoom: f32,
    edges: &[ErdEdge],
    palette: &Palette,
) {
    let origin = bounds.origin;
    let line_color = palette.muted.opacity(0.82);
    let stroke_width = (1.4 * zoom).clamp(1.0, 2.6);
    let arrow_size = (7.5 * zoom).clamp(4.0, 10.0);
    let half = arrow_size * 0.48;
    let screen = |x: f32, y: f32| origin + point(px(pan.0 + x * zoom), px(pan.1 + y * zoom));
    for edge in edges {
        let from = screen(edge.from_x, edge.from_y);
        let to = screen(edge.to_x, edge.to_y);
        let c1 = screen(edge.c1_x, edge.c1_y);
        let c2 = screen(edge.c2_x, edge.c2_y);
        let mut builder = PathBuilder::stroke(px(stroke_width));
        builder.move_to(from);
        builder.cubic_bezier_to(to, c1, c2);
        if let Ok(path) = builder.build() {
            window.paint_path(path, line_color);
        }
        let base_x = to.x - px(edge.arrow_x * arrow_size);
        let base_y = to.y - px(edge.arrow_y * arrow_size);
        let perp_x = edge.arrow_y * half;
        let perp_y = -edge.arrow_x * half;
        let mut arrow = PathBuilder::fill();
        arrow.move_to(to);
        arrow.line_to(point(base_x + px(perp_x), base_y + px(perp_y)));
        arrow.line_to(point(base_x - px(perp_x), base_y - px(perp_y)));
        arrow.close();
        if let Ok(path) = arrow.build() {
            window.paint_path(path, line_color);
        }
    }
}

fn render_column_row(
    column: &ErdColumn,
    zoom: f32,
    palette: &Palette,
    mono: &SharedString,
) -> AnyElement {
    let mut badges = h_flex()
        .w(px(34.0 * zoom))
        .flex_shrink_0()
        .items_center()
        .gap(px(2.0 * zoom));
    if column.primary_key {
        badges = badges.child(
            div()
                .text_size(px(9.0 * zoom))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.accent)
                .child("PK"),
        );
    }
    if column.foreign_key {
        badges = badges.child(
            div()
                .text_size(px(9.0 * zoom))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.warning)
                .child("FK"),
        );
    }
    let mut data_type = column.data_type.clone();
    if column.nullable {
        data_type.push('?');
    }
    h_flex()
        .w_full()
        .h(px(ERD_ROW_HEIGHT * zoom))
        .items_center()
        .gap(px(4.0 * zoom))
        .px(px(8.0 * zoom))
        .when(column.primary_key, |this| {
            this.bg(palette.accent_soft.opacity(0.32))
        })
        .child(badges)
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(px(11.5 * zoom))
                .font_family(mono.clone())
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(column.name.clone()),
        )
        .child(
            div()
                .max_w(px(106.0 * zoom))
                .flex_shrink_0()
                .text_size(px(10.0 * zoom))
                .font_family(mono.clone())
                .text_color(palette.muted)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(data_type),
        )
        .into_any_element()
}

fn render_node_card(
    tab_id: u64,
    node: &ErdNode,
    zoom: f32,
    pan: (f32, f32),
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let screen_x = pan.0 + node.x * zoom;
    let screen_y = pan.1 + node.y * zoom;
    let open_schema = node.schema.clone();
    let open_table = node.table.clone();
    let header_title = if node.schema.is_empty() {
        node.table.clone()
    } else {
        format!("{}.{}", node.schema, node.table)
    };

    let mut card = v_flex()
        .absolute()
        .left(px(screen_x))
        .top(px(screen_y))
        .w(px(node.width * zoom))
        .h(px(node.height * zoom))
        .rounded(px(9.0 * zoom))
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel)
        .overflow_hidden()
        .child(
            h_flex()
                .id(SharedString::from(format!(
                    "erd-node-{tab_id}-{}-{}",
                    node.schema, node.table
                )))
                .w_full()
                .h(px(ERD_HEADER_HEIGHT * zoom))
                .flex_shrink_0()
                .items_center()
                .gap(px(6.0 * zoom))
                .px(px(9.0 * zoom))
                .border_b_1()
                .border_color(palette.border)
                .bg(palette.panel_alt.opacity(0.55))
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent_soft))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_related_table(
                        tab_id,
                        open_schema.clone(),
                        open_table.clone(),
                        OpenTableMode::FocusOrOpen,
                        window,
                        cx,
                    );
                }))
                .child(
                    Icon::new(LucideIconName::Table2)
                        .with_size(Size::Size(px(13.0 * zoom)))
                        .text_color(palette.muted),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(px(12.0 * zoom))
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_family(mono.clone())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(header_title),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(9.5 * zoom))
                        .text_color(palette.muted)
                        .child(format!("{} cols", node.total_columns)),
                ),
        );

    if node.columns.is_empty() {
        card = card.child(
            div()
                .h(px(ERD_ROW_HEIGHT * zoom))
                .flex()
                .items_center()
                .px(px(10.0 * zoom))
                .text_size(px(10.5 * zoom))
                .text_color(palette.muted)
                .child("No column metadata"),
        );
    } else {
        for column in &node.columns {
            card = card.child(render_column_row(column, zoom, palette, mono));
        }
    }
    if node.hidden_columns > 0 {
        card = card.child(
            div()
                .h(px(ERD_ROW_HEIGHT * zoom))
                .flex()
                .items_center()
                .px(px(10.0 * zoom))
                .border_t_1()
                .border_color(palette.border)
                .text_size(px(10.0 * zoom))
                .text_color(palette.muted)
                .child(format!("+{} more columns", node.hidden_columns)),
        );
    }
    card.into_any_element()
}

fn render_header(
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
        format!(
            "{} tables · {} relationships · read-only",
            graph.tables.len(),
            graph.foreign_keys.len()
        )
    } else if erd.loading {
        "Loading relationships...".to_string()
    } else if !erd.error.is_empty() {
        "Could not load relationships.".to_string()
    } else {
        format!("{profile_name} · read-only")
    };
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
            this.child(button_tooltip(
                Button::new(("erd-refresh", tab_id))
                    .ghost()
                    .compact()
                    .icon(IconName::RefreshCw)
                    .disabled(erd.loading)
                    .when(erd.loading, |this| this.text_color(palette.foreground))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.refresh_erd_tab(tab_id, cx);
                    })),
                "Refresh relationships",
            ))
        })
        .into_any_element()
}

fn render_placeholder(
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

fn render_reconnect(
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

pub(super) fn render(
    app: &KoyoApp,
    index: usize,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let Some(tab) = app.workspace.tabs.get(index) else {
        return div().into_any_element();
    };
    let TabBody::Erd(erd) = &tab.body else {
        return div().into_any_element();
    };
    let tab_id = tab.id;
    let palette = *palette;
    let viewport = erd.viewport.clone();
    let header = render_header(tab_id, tab, erd, &palette, cx);

    if tab.connection.is_none() {
        return v_flex()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            .child(header)
            .child(render_reconnect(tab_id, tab, &palette, cx))
            .into_any_element();
    }

    let Some(graph) = erd.graph.as_ref() else {
        if !erd.error.is_empty() {
            return v_flex()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .h_full()
                .overflow_hidden()
                .child(header)
                .child(render_placeholder(
                    "Could not load relationships",
                    "Refresh to try loading the database schema again.",
                    false,
                    viewport,
                    &palette,
                ))
                .into_any_element();
        }
        return v_flex()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden()
            .child(header)
            .child(render_placeholder(
                "Loading relationships...",
                "Reading tables, columns, and foreign keys from this connection.",
                true,
                viewport,
                &palette,
            ))
            .into_any_element();
    };

    let layout = build_erd_layout(graph, &tab.catalog.columns);
    let mono = cx.theme().mono_font_family.clone();
    let zoom = erd.zoom.clamp(0.25, 2.5);
    let pan = erd.pan;
    let edges = layout.edges.clone();

    let canvas_layer = div()
        .id(("erd-background", tab_id))
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.begin_erd_pan(tab_id, event.position, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _, _| record_viewport(viewport.clone(), bounds),
                move |bounds, _, window, _| {
                    paint_grid(window, bounds, pan, zoom, &palette);
                    paint_edges(window, bounds, pan, zoom, &edges, &palette);
                },
            )
            .absolute()
            .size_full(),
        );

    let mut container = div()
        .id(("erd-canvas", tab_id))
        .relative()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(palette.canvas)
        .cursor(if erd.pan_last.is_some() {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.dragging() {
                this.drag_erd_pan(tab_id, event.position, cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.end_erd_pan(tab_id, cx);
            }),
        )
        .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
            let delta = event.delta.pixel_delta(px(20.0));
            if event.modifiers.control || event.modifiers.platform {
                let anchor = this.tab_index(tab_id).and_then(|index| {
                    let TabBody::Erd(erd) = &this.workspace.tabs[index].body else {
                        return None;
                    };
                    erd.viewport.get().map(|(origin_x, origin_y, _, _)| {
                        (
                            f32::from(event.position.x) - origin_x,
                            f32::from(event.position.y) - origin_y,
                        )
                    })
                });
                let factor = (f32::from(delta.y) * 0.005).exp();
                this.zoom_erd(tab_id, factor, anchor, cx);
            } else {
                this.pan_erd(tab_id, f32::from(delta.x), f32::from(delta.y), cx);
            }
            cx.stop_propagation();
        }))
        .on_pinch(cx.listener(move |this, event: &PinchEvent, _, cx| {
            let anchor = this.tab_index(tab_id).and_then(|index| {
                let TabBody::Erd(erd) = &this.workspace.tabs[index].body else {
                    return None;
                };
                erd.viewport.get().map(|(origin_x, origin_y, _, _)| {
                    (
                        f32::from(event.position.x) - origin_x,
                        f32::from(event.position.y) - origin_y,
                    )
                })
            });
            this.zoom_erd(tab_id, (1.0 + event.delta).max(0.25), anchor, cx);
            cx.stop_propagation();
        }))
        .child(canvas_layer);

    if graph.tables.is_empty() {
        container = container.child(
            v_flex()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .gap_2()
                .child(
                    Icon::new(LucideIconName::Network)
                        .with_size(Size::Large)
                        .text_color(palette.muted),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("No tables found"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Refresh after creating tables in this connection."),
                ),
        );
    } else {
        for node in &layout.nodes {
            container = container.child(render_node_card(
                tab_id, node, zoom, pan, &palette, &mono, cx,
            ));
        }
    }

    container = container
        .child(
            div()
                .absolute()
                .top(px(12.0))
                .left(px(12.0))
                .occlude()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(palette.panel.opacity(0.92))
                .border_1()
                .border_color(palette.border)
                .text_xs()
                .text_color(palette.muted)
                .child("Read-only · drag to pan · Ctrl+scroll to zoom"),
        )
        .child(
            h_flex()
                .absolute()
                .bottom(px(16.0))
                .right(px(16.0))
                .occlude()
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
                    "Zoom out",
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
                    "Zoom in",
                ))
                .child(button_tooltip(
                    Button::new(("erd-fit", tab_id))
                        .ghost()
                        .compact()
                        .icon(IconName::Frame)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fit_erd(tab_id, cx);
                        })),
                    "Fit to view",
                )),
        );

    v_flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(header)
        .child(container)
        .into_any_element()
}
