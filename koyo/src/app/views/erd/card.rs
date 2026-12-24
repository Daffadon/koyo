use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{InteractiveElement, StatefulInteractiveElement};

use crate::app::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NodeEmphasis {
    Focused,
    Related,
    Normal,
}

pub(super) fn render_column_row(
    column: &ErdColumn,
    zoom: f32,
    palette: &Palette,
    mono: &SharedString,
) -> AnyElement {
    let mut badges = h_flex()
        .w(px(46.0 * zoom))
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
    match column.unique {
        ErdUnique::None => {}
        ErdUnique::Single if !column.primary_key => {
            badges = badges.child(
                div()
                    .text_size(px(9.0 * zoom))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.success)
                    .child("UQ"),
            );
        }
        ErdUnique::Composite => {
            badges = badges.child(
                div()
                    .text_size(px(9.0 * zoom))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.success)
                    .child("UQ*"),
            );
        }
        ErdUnique::Single => {}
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

pub(crate) fn render_node_card(
    tab_id: u64,
    node: &ErdNode,
    emphasis: NodeEmphasis,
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
    let border_color = match emphasis {
        NodeEmphasis::Focused => palette.accent.opacity(0.9),
        NodeEmphasis::Related => palette.accent.opacity(0.45),
        NodeEmphasis::Normal => palette.border,
    };

    let mut card = v_flex()
        .absolute()
        .left(px(screen_x))
        .top(px(screen_y))
        .w(px(node.width * zoom))
        .h(px(node.height * zoom))
        .rounded(px(9.0 * zoom))
        .border_1()
        .border_color(border_color)
        .bg(palette.panel)
        .overflow_hidden()
        // Block canvas clicks and panning behind the card while letting wheel and pinch
        // gestures reach the canvas scroll handler.
        .block_mouse_except_scroll()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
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
                    cx.stop_propagation();
                    this.select_erd_table(
                        tab_id,
                        Some((open_schema.clone(), open_table.clone())),
                        cx,
                    );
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

    let mut body = v_flex()
        .id(SharedString::from(format!(
            "erd-card-{tab_id}-{}-{}",
            node.schema, node.table
        )))
        .w_full()
        .flex_1()
        .min_h(px(0.0))
        .on_click(cx.listener({
            let schema = node.schema.clone();
            let table = node.table.clone();
            move |this, _, _, cx| {
                this.toggle_erd_table_selection(tab_id, (schema.clone(), table.clone()), cx);
            }
        }));
    if node.columns.is_empty() {
        body = body.child(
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
            body = body.child(render_column_row(column, zoom, palette, mono));
        }
    }
    if node.hidden_columns > 0 {
        body = body.child(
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
    card = card.child(body);
    card.into_any_element()
}

pub(crate) fn render_schema_label(
    group: &ErdSchemaGroup,
    zoom: f32,
    pan: (f32, f32),
    palette: &Palette,
) -> AnyElement {
    let label = if group.schema.is_empty() {
        "(no schema)".to_string()
    } else {
        group.schema.clone()
    };
    h_flex()
        .absolute()
        .left(px(pan.0 + (group.x + ERD_SCHEMA_PADDING * 0.75) * zoom))
        .top(px(pan.1 + (group.y + 6.0) * zoom))
        .items_center()
        .gap(px(6.0 * zoom))
        .rounded(px(6.0 * zoom))
        .border_1()
        .border_color(palette.border.opacity(0.7))
        .bg(palette.panel.opacity(0.9))
        .px(px(6.0 * zoom))
        .py(px(2.0 * zoom))
        .child(
            div()
                .text_size(px(11.0 * zoom))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.accent)
                .child(label),
        )
        .child(
            div()
                .text_size(px(10.0 * zoom))
                .text_color(palette.muted)
                .child(format!("{} tables", group.tables)),
        )
        .into_any_element()
}

#[cfg(test)]
mod scroll_tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    #[derive(Clone, Default)]
    struct Counters {
        scrolls: Rc<Cell<usize>>,
        pinches: Rc<Cell<usize>>,
        header_clicks: Rc<Cell<usize>>,
        body_clicks: Rc<Cell<usize>>,
        overlay_clicks: Rc<Cell<usize>>,
        background_downs: Rc<Cell<usize>>,
    }

    struct Probe {
        counters: Counters,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let c = self.counters.clone();
            let scrolls = c.scrolls.clone();
            let pinches = c.pinches.clone();
            let background_downs = c.background_downs.clone();
            let header_clicks = c.header_clicks.clone();
            let body_clicks = c.body_clicks.clone();
            let overlay_clicks = c.overlay_clicks.clone();
            div()
                .relative()
                .size_full()
                .id("canvas")
                .debug_selector(|| "canvas".into())
                .on_scroll(move |_, _, _| scrolls.set(scrolls.get() + 1))
                .capture_pinch(move |_, _, _| pinches.set(pinches.get() + 1))
                .child(div().id("background").absolute().inset_0().on_mouse_down(
                    MouseButton::Left,
                    move |_, _, cx| {
                        background_downs.set(background_downs.get() + 1);
                        cx.stop_propagation();
                    },
                ))
                .child(
                    v_flex()
                        .absolute()
                        .left(px(20.0))
                        .top(px(20.0))
                        .w(px(220.0))
                        .h(px(160.0))
                        .rounded(px(9.0))
                        .border_1()
                        .overflow_hidden()
                        .block_mouse_except_scroll()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            h_flex()
                                .id("card-header")
                                .debug_selector(|| "card-header".into())
                                .w_full()
                                .h(px(32.0))
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(6.0))
                                .px(px(9.0))
                                .cursor_pointer()
                                .hover(|style| style.bg(gpui_kit::hsla(0.0, 0.0, 1.0, 0.1)))
                                .on_click(move |_, _, cx| {
                                    header_clicks.set(header_clicks.get() + 1);
                                    cx.stop_propagation();
                                })
                                .child(
                                    Icon::new(LucideIconName::Table2)
                                        .with_size(Size::Size(px(13.0))),
                                )
                                .child(div().flex_1().child("users")),
                        )
                        .child(
                            v_flex()
                                .id("card-body")
                                .debug_selector(|| "card-body".into())
                                .w_full()
                                .flex_1()
                                .min_h(px(0.0))
                                .on_click(move |_, _, _| {
                                    body_clicks.set(body_clicks.get() + 1);
                                })
                                .child(
                                    h_flex()
                                        .w_full()
                                        .h(px(24.0))
                                        .items_center()
                                        .child(div().child("id")),
                                ),
                        ),
                )
                .child(
                    div()
                        .id("overlay")
                        .debug_selector(|| "overlay".into())
                        .absolute()
                        .top(px(10.0))
                        .right(px(10.0))
                        .w(px(80.0))
                        .h(px(30.0))
                        .block_mouse_except_scroll()
                        .on_click(move |_, _, cx| {
                            overlay_clicks.set(overlay_clicks.get() + 1);
                            cx.stop_propagation();
                        }),
                )
        }
    }

    #[::core::prelude::v1::test]
    fn gestures_over_cards_and_overlays_reach_canvas() {
        let mut app = gpui_kit::TestAppContext::single();
        app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
        });
        let counters = Counters::default();
        let probe_counters = counters.clone();
        let (_, cx) = app.add_window_view(move |_, _| Probe {
            counters: probe_counters,
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let canvas = cx.debug_bounds("canvas").expect("canvas bounds");
        let header = cx.debug_bounds("card-header").expect("header bounds");
        let body = cx.debug_bounds("card-body").expect("body bounds");
        let overlay = cx.debug_bounds("overlay").expect("overlay bounds");

        let scroll = |cx: &mut gpui_kit::VisualTestContext, position, modifiers| {
            cx.simulate_event(ScrollEvent {
                position,
                delta: gpui::ScrollDelta::Pixels(point(px(0.0), px(-10.0))),
                modifiers,
                ..Default::default()
            });
        };

        cx.simulate_mouse_move(header.center(), None, Modifiers::default());
        scroll(cx, header.center(), Modifiers::default());
        assert_eq!(counters.scrolls.get(), 1, "wheel over card header");
        cx.simulate_mouse_move(header.center(), None, Modifiers::default());
        scroll(
            cx,
            header.center(),
            Modifiers {
                control: true,
                ..Default::default()
            },
        );
        assert_eq!(counters.scrolls.get(), 2, "ctrl+wheel over card header");
        cx.simulate_mouse_move(body.center(), None, Modifiers::default());
        scroll(cx, body.center(), Modifiers::default());
        assert_eq!(counters.scrolls.get(), 3, "wheel over card body");
        cx.simulate_mouse_move(overlay.center(), None, Modifiers::default());
        scroll(cx, overlay.center(), Modifiers::default());
        assert_eq!(counters.scrolls.get(), 4, "wheel over canvas overlay");
        cx.simulate_event(PinchEvent {
            position: header.center(),
            delta: 0.1,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        });
        assert_eq!(counters.pinches.get(), 1, "pinch over card header");

        cx.simulate_click(header.center(), Modifiers::default());
        assert_eq!(counters.header_clicks.get(), 1, "header click");
        assert_eq!(
            counters.background_downs.get(),
            0,
            "card blocks canvas press"
        );
        cx.simulate_click(body.center(), Modifiers::default());
        assert_eq!(counters.body_clicks.get(), 1, "body click");
        assert_eq!(
            counters.background_downs.get(),
            0,
            "card blocks canvas press"
        );
        cx.simulate_click(overlay.center(), Modifiers::default());
        assert_eq!(counters.overlay_clicks.get(), 1, "overlay click");
        assert_eq!(
            counters.background_downs.get(),
            0,
            "overlay blocks canvas press"
        );

        cx.simulate_click(canvas.center(), Modifiers::default());
        assert_eq!(counters.background_downs.get(), 1, "background press");
    }
}
