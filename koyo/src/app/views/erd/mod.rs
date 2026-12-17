use std::cell::Cell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::CursorStyle;
use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::v_flex;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::*;

mod canvas;
mod card;
mod chrome;
mod panel;

use canvas::{paint_edges, paint_grid, paint_groups};
use card::{NodeEmphasis, render_node_card, render_schema_label};
use chrome::{
    render_header, render_hint, render_placeholder, render_reconnect, render_zoom_controls,
};
use panel::render_relationship_panel;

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

    let selected = erd.selected.clone();
    let focused_graph = selected.as_ref().map(|focus| focus_erd_graph(graph, focus));
    let layout = build_erd_layout(
        focused_graph.as_ref().unwrap_or(graph),
        &tab.catalog.columns,
    );
    let mono = cx.theme().mono_font_family.clone();
    let zoom = erd.zoom.clamp(0.25, 2.5);
    let pan = erd.pan;
    let edges = layout.edges.clone();
    let groups = layout.groups.clone();
    let focus = selected.clone().or_else(|| erd.hovered.clone());
    let focus_index = focus.as_ref().and_then(|(schema, table)| {
        layout
            .nodes
            .iter()
            .position(|node| node.schema == *schema && node.table == *table)
    });
    let mut related = BTreeSet::new();
    if let Some((schema, table)) = focus.as_ref() {
        let focus_schema = schema.as_str();
        let focus_table = table.as_str();
        for fk in &graph.foreign_keys {
            if fk.schema == focus_schema && fk.table == focus_table {
                related.insert((fk.referenced_schema.as_str(), fk.referenced_table.as_str()));
            } else if fk.referenced_schema == focus_schema && fk.referenced_table == focus_table {
                related.insert((fk.schema.as_str(), fk.table.as_str()));
            }
        }
    }

    let canvas_layer = div()
        .id(("erd-background", tab_id))
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.select_erd_table(tab_id, None, cx);
                this.begin_erd_pan(tab_id, event.position, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _, _| record_viewport(viewport.clone(), bounds),
                move |bounds, _, window, _| {
                    paint_grid(window, bounds, pan, zoom, &palette);
                    paint_groups(window, bounds, pan, zoom, &groups, &palette);
                    paint_edges(window, bounds, pan, zoom, &edges, focus_index, &palette);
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
        for group in &layout.groups {
            container = container.child(render_schema_label(group, zoom, pan, &palette));
        }
        for node in &layout.nodes {
            let emphasis = match focus.as_ref() {
                None => NodeEmphasis::Normal,
                Some((schema, table)) if node.schema == *schema && node.table == *table => {
                    NodeEmphasis::Focused
                }
                Some(_) if related.contains(&(node.schema.as_str(), node.table.as_str())) => {
                    NodeEmphasis::Related
                }
                Some(_) => NodeEmphasis::Dimmed,
            };
            container = container.child(render_node_card(
                tab_id, node, emphasis, zoom, pan, &palette, &mono, cx,
            ));
        }
        if let Some(selected) = selected.as_ref() {
            container = container.child(render_relationship_panel(
                tab_id, graph, selected, &palette, &mono, cx,
            ));
        }
    }

    let hint = match selected.as_ref() {
        Some((schema, table)) => {
            let name = if schema.is_empty() {
                table.clone()
            } else {
                format!("{schema}.{table}")
            };
            format!("Focused on {name} · Click another table to refocus · Click canvas to show all")
        }
        None => "Hover a table to trace · Click to focus · Drag to pan · Ctrl+scroll to zoom"
            .to_string(),
    };

    container = container
        .child(render_hint(hint, &palette))
        .child(render_zoom_controls(tab_id, zoom, &palette, cx));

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
