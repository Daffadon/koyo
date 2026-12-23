use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{CursorStyle, InteractiveElement, StatefulInteractiveElement};
use koyo_core::models::{ColumnInfo, Engine, ForeignKeyInfo, TablePage};

use super::super::erd::{
    NodeEmphasis, paint_edges, paint_grid, paint_groups, render_node_card, render_schema_label,
};
use crate::app::*;

fn column_row(
    column: &ColumnInfo,
    foreign_key: bool,
    mono: &SharedString,
    palette: &Palette,
    last: bool,
) -> AnyElement {
    h_flex()
        .items_center()
        .gap_3()
        .px_3()
        .py_1()
        .when(!last, |this| this.border_b_1().border_color(palette.border))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .font_family(mono.clone())
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(column.name.clone()),
        )
        .child(
            div()
                .w(px(124.0))
                .flex_shrink_0()
                .text_right()
                .text_xs()
                .font_family(mono.clone())
                .text_color(palette.muted)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(column.data_type.clone()),
        )
        .when(column.primary_key, |this| {
            this.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(palette.accent_soft)
                    .text_xs()
                    .font_family(mono.clone())
                    .text_color(palette.accent)
                    .child("PK"),
            )
        })
        .when(foreign_key, |this| {
            this.child(
                div()
                    .px_2()
                    .py_0p5()
                    .rounded_sm()
                    .bg(palette.warning.opacity(0.16))
                    .text_xs()
                    .font_family(mono.clone())
                    .text_color(palette.warning)
                    .child("FK"),
            )
        })
        .into_any_element()
}

fn table_sheet(
    table: &TableTab,
    page: Option<&TablePage>,
    palette: &Palette,
    mono: &SharedString,
) -> AnyElement {
    let column_count = page.map(|page| page.columns.len()).unwrap_or(0);
    let visible_columns = page
        .map(|page| page.columns.iter().take(12).collect::<Vec<_>>())
        .unwrap_or_default();

    let mut body = v_flex();
    for (index, column) in visible_columns.iter().enumerate() {
        let foreign_key = table.foreign_keys.iter().any(|fk| {
            fk.schema == table.schema && fk.table == table.table && fk.column == column.name
        });
        body = body.child(column_row(
            column,
            foreign_key,
            mono,
            palette,
            index + 1 == visible_columns.len(),
        ));
    }
    if column_count == 0 {
        body = body.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(palette.muted)
                .child("No column metadata loaded."),
        );
    }

    v_flex()
        .w(px(420.0))
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel)
        .overflow_hidden()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .min_w(px(0.0))
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::LayoutDashboard)
                                .with_size(Size::Small)
                                .text_color(palette.muted),
                        )
                        .child(
                            div()
                                .min_w(px(0.0))
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .font_family(mono.clone())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(format!("{}.{}", table.schema, table.table)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!(
                            "{column_count} {}",
                            if column_count == 1 {
                                "column"
                            } else {
                                "columns"
                            }
                        )),
                ),
        )
        .child(body)
        .when(column_count > 12, |this| {
            this.child(
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(palette.border)
                    .text_xs()
                    .text_color(palette.muted)
                    .child(format!("{} more columns not shown", column_count - 12)),
            )
        })
        .into_any_element()
}

fn open_related_from_menu(
    app: &Entity<KoyoApp>,
    tab_id: u64,
    schema: String,
    table: String,
    mode: OpenTableMode,
    cx: &mut App,
) {
    let window_handle = app.read(cx).window_handle;
    let _ = cx.update_window(window_handle, |_, window, cx| {
        let _ = app.update(cx, |this, cx| {
            this.open_related_table(tab_id, schema, table, mode, window, cx);
        });
    });
}

#[allow(clippy::too_many_arguments)]
fn relation_ref(
    tab_id: u64,
    role: &str,
    schema: &str,
    table: &str,
    column: &str,
    show_schema: bool,
    current: bool,
    palette: &Palette,
    mono: &SharedString,
    index: usize,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let full = format!("{schema}.{table}.{column}");
    let tooltip = format!("Open {schema}.{table} ({column}). Right-click for tab options.");
    let open_schema = schema.to_string();
    let open_table = table.to_string();
    let menu_schema = open_schema.clone();
    let menu_table = open_table.clone();
    let app = cx.entity();
    let label = if show_schema {
        format!("{schema}.{table}")
    } else {
        table.to_string()
    };
    h_flex()
        .id(SharedString::from(format!(
            "relationship-{tab_id}-{role}-{index}-{full}"
        )))
        .max_w(px(320.0))
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .rounded_sm()
        .when(current, |this| {
            this.bg(palette.accent_soft).text_color(palette.accent)
        })
        .cursor_pointer()
        .aria_label(format!("Open {label}"))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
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
        .context_menu(move |menu, _, _cx| {
            let mut menu = menu;
            for (label, mode) in [
                ("Open table", OpenTableMode::FocusOrOpen),
                ("Open in new tab", OpenTableMode::NewTab),
                ("Open in other pane", OpenTableMode::OtherPane),
            ] {
                let app = app.clone();
                let schema = menu_schema.clone();
                let table = menu_table.clone();
                menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                    open_related_from_menu(&app, tab_id, schema.clone(), table.clone(), mode, cx);
                }));
            }
            menu
        })
        .occlude(true)
        .child(
            v_flex()
                .min_w(px(0.0))
                .gap_0p5()
                .child(
                    div()
                        .min_w(px(0.0))
                        .text_xs()
                        .font_family(mono.clone())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                )
                .child(
                    div()
                        .min_w(px(0.0))
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(if current {
                            palette.accent
                        } else {
                            palette.muted
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(column.to_string()),
                ),
        )
        .when(current, |this| {
            this.child(
                div()
                    .w(px(4.0))
                    .h(px(4.0))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(palette.accent),
            )
        })
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn relationship_row(
    tab_id: u64,
    fk: &ForeignKeyInfo,
    table: &TableTab,
    palette: &Palette,
    mono: &SharedString,
    index: usize,
    first: bool,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let outgoing = fk.schema == table.schema && fk.table == table.table;
    let (from_schema, from_table, from_column) = if outgoing {
        (fk.schema.as_str(), fk.table.as_str(), fk.column.as_str())
    } else {
        (
            fk.referenced_schema.as_str(),
            fk.referenced_table.as_str(),
            fk.referenced_column.as_str(),
        )
    };
    let (to_schema, to_table, to_column) = if outgoing {
        (
            fk.referenced_schema.as_str(),
            fk.referenced_table.as_str(),
            fk.referenced_column.as_str(),
        )
    } else {
        (fk.schema.as_str(), fk.table.as_str(), fk.column.as_str())
    };
    let show_schema = !from_schema.eq_ignore_ascii_case(to_schema);

    h_flex()
        .items_center()
        .gap_2()
        .px_3()
        .py_2()
        .when(!first, |this| {
            this.border_t_1().border_color(palette.border)
        })
        .child(relation_ref(
            tab_id,
            "from",
            from_schema,
            from_table,
            from_column,
            show_schema,
            outgoing,
            palette,
            mono,
            index,
            cx,
        ))
        .child(
            Icon::new(IconName::ChevronRight)
                .with_size(Size::Small)
                .text_color(palette.muted),
        )
        .child(relation_ref(
            tab_id,
            "to",
            to_schema,
            to_table,
            to_column,
            show_schema,
            !outgoing,
            palette,
            mono,
            index,
            cx,
        ))
        .child(div().flex_1().min_w(px(0.0)))
        .when(!fk.constraint_name.is_empty(), |this| {
            let constraint = fk.constraint_name.clone();
            this.child(
                div()
                    .id(SharedString::from(format!(
                        "relationship-constraint-{tab_id}-{index}"
                    )))
                    .max_w(px(180.0))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .font_family(mono.clone())
                    .text_color(palette.muted)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .tooltip(move |window, cx| Tooltip::new(constraint.clone()).build(window, cx))
                    .child(fk.constraint_name.clone()),
            )
        })
        .into_any_element()
}

fn relationships_panel(
    tab_id: u64,
    table: &TableTab,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let mut panel = v_flex()
        .flex_1()
        .min_w(px(340.0))
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.background)
        .overflow_hidden()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Relationships"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{}", table.foreign_keys.len())),
                ),
        );

    if table.foreign_keys_loading {
        panel = panel.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(palette.muted)
                .child("Loading relationships..."),
        );
    } else if table.foreign_keys.is_empty() {
        panel = panel.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(palette.muted)
                .child("No foreign keys point at or from this table."),
        );
    } else {
        for (index, fk) in table.foreign_keys.iter().enumerate() {
            panel = panel.child(relationship_row(
                tab_id,
                fk,
                table,
                palette,
                mono,
                index,
                index == 0,
                cx,
            ));
        }
    }

    panel.into_any_element()
}

fn indexes_panel(
    tab_id: u64,
    table: &TableTab,
    palette: &Palette,
    mono: &SharedString,
) -> AnyElement {
    let mut panel = v_flex()
        .flex_1()
        .min_w(px(340.0))
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.background)
        .overflow_hidden()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Indexes and constraints"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{}", table.indexes.len())),
                ),
        );

    if table.foreign_keys_loading {
        panel = panel.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(palette.muted)
                .child("Loading indexes..."),
        );
    } else if table.indexes.is_empty() {
        panel = panel.child(
            div()
                .px_3()
                .py_4()
                .text_xs()
                .text_color(palette.muted)
                .child("No indexes reported for this relation."),
        );
    } else {
        for (index, item) in table.indexes.iter().enumerate() {
            let name = item.name.clone();
            let columns = item.columns.join(", ");
            panel = panel.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .when(index > 0, |this| {
                        this.border_t_1().border_color(palette.border)
                    })
                    .child(
                        v_flex()
                            .min_w(px(0.0))
                            .flex_1()
                            .gap_0p5()
                            .child(
                                div()
                                    .id(SharedString::from(format!("index-name-{tab_id}-{index}")))
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_family(mono.clone())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(name.clone()).build(window, cx)
                                    })
                                    .child(item.name.clone()),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "index-columns-{tab_id}-{index}"
                                    )))
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_family(mono.clone())
                                    .text_color(palette.muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(columns.clone()).build(window, cx)
                                    })
                                    .child(item.columns.join(", ")),
                            ),
                    )
                    .when(item.primary, |this| {
                        this.child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(palette.accent_soft)
                                .text_xs()
                                .font_family(mono.clone())
                                .text_color(palette.accent)
                                .child("PK"),
                        )
                    })
                    .when(item.unique && !item.primary, |this| {
                        this.child(
                            div()
                                .px_2()
                                .py_0p5()
                                .rounded_sm()
                                .bg(palette.success.opacity(0.14))
                                .text_xs()
                                .font_family(mono.clone())
                                .text_color(palette.success)
                                .child("UNIQUE"),
                        )
                    }),
            );
        }
    }

    panel.into_any_element()
}

fn ddl_panel(
    tab_id: u64,
    engine: Engine,
    table: &TableTab,
    page: Option<&TablePage>,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let columns = page.map(|page| page.columns.as_slice()).unwrap_or(&[]);
    let ddl = table_ddl(
        engine,
        &table.schema,
        &table.table,
        columns,
        &table.foreign_keys,
    );
    let ddl_for_copy = ddl.clone();
    v_flex()
        .w_full()
        .flex_shrink_0()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.background)
        .overflow_hidden()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    v_flex()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("Create table"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .child("DDL from current metadata"),
                        ),
                )
                .child(
                    Button::new(("copy-table-ddl", tab_id))
                        .ghost()
                        .compact()
                        .icon(IconName::Copy)
                        .accessibility_label("Copy CREATE TABLE DDL")
                        .tooltip("Copy CREATE TABLE DDL")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_to_clipboard(
                                ddl_for_copy.clone(),
                                "Copied CREATE TABLE DDL.",
                                cx,
                            );
                        })),
                ),
        )
        .child(
            v_flex()
                .id(("table-ddl", tab_id))
                .w_full()
                .max_h(px(300.0))
                .items_start()
                .overflow_scroll()
                .p_3()
                .gap_0p5()
                .children(ddl.lines().map(|line| {
                    div()
                        .whitespace_nowrap()
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(palette.foreground)
                        .child(line.to_string())
                })),
        )
        .into_any_element()
}

fn record_diagram_viewport(
    viewport: Rc<Cell<Option<(f32, f32, f32, f32)>>>,
    bounds: Bounds<Pixels>,
) {
    viewport.set(Some((
        f32::from(bounds.origin.x),
        f32::from(bounds.origin.y),
        f32::from(bounds.size.width),
        f32::from(bounds.size.height),
    )));
}

fn relationship_canvas(
    tab_id: u64,
    table: &TableTab,
    catalog: &Arc<CatalogSnapshot>,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let layout = table.cached_diagram_layout(catalog);
    let zoom = table.diagram_zoom.clamp(0.25, 2.5);
    let pan = table.diagram_pan;
    let edges = layout.edges.clone();
    let groups = layout.groups.clone();
    let viewport = table.diagram_viewport.clone();
    let pinch_viewport = table.diagram_viewport.clone();
    let focus_index = layout
        .nodes
        .iter()
        .position(|node| node.schema == table.schema && node.table == table.table);
    let canvas_palette = *palette;
    let subtitle = if table.foreign_keys_loading {
        "Loading relationships...".to_string()
    } else {
        format!(
            "{} relationships · drag to pan · Ctrl+scroll to zoom",
            table.foreign_keys.len()
        )
    };
    let canvas_layer = div()
        .id(("table-diagram-background", tab_id))
        .absolute()
        .inset_0()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                cx.stop_propagation();
                this.begin_table_diagram_pan(tab_id, event.position, cx);
            }),
        )
        .child(
            canvas(
                move |bounds, _, _| record_diagram_viewport(viewport.clone(), bounds),
                move |bounds, _, window, _| {
                    paint_grid(window, bounds, pan, zoom, &canvas_palette);
                    paint_groups(window, bounds, pan, zoom, &groups, &canvas_palette);
                    paint_edges(
                        window,
                        bounds,
                        pan,
                        zoom,
                        &edges,
                        focus_index,
                        &canvas_palette,
                    );
                },
            )
            .absolute()
            .size_full(),
        );

    let mut container = div()
        .id(("table-diagram-canvas", tab_id))
        .relative()
        .w_full()
        .h(px(380.0))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.canvas)
        .cursor(if table.diagram_pan_last.is_some() {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .on_scroll(cx.listener(move |this, event: &ScrollEvent, _, cx| {
            let delta = event.delta.pixel_delta(px(20.0));
            if event.modifiers.control || event.modifiers.platform {
                let anchor = this.tab_index(tab_id).and_then(|index| {
                    let TabBody::Table(table) = &this.workspace.tabs[index].body else {
                        return None;
                    };
                    table
                        .diagram_viewport
                        .get()
                        .map(|(origin_x, origin_y, _, _)| {
                            (
                                f32::from(event.position.x) - origin_x,
                                f32::from(event.position.y) - origin_y,
                            )
                        })
                });
                let factor = (f32::from(delta.y) * 0.005).exp();
                this.zoom_table_diagram(tab_id, factor, anchor, cx);
            } else {
                this.pan_table_diagram(tab_id, f32::from(delta.x), f32::from(delta.y), cx);
            }
            cx.stop_propagation();
        }))
        .capture_pinch(cx.listener(move |this, event: &PinchEvent, _, cx| {
            let Some(anchor) = pinch_viewport.get().and_then(|viewport| {
                viewport_point(
                    viewport,
                    f32::from(event.position.x),
                    f32::from(event.position.y),
                )
            }) else {
                return;
            };
            this.zoom_table_diagram(tab_id, (1.0 + event.delta).max(0.25), Some(anchor), cx);
            cx.stop_propagation();
        }))
        .child(canvas_layer);

    for group in &layout.groups {
        container = container.child(render_schema_label(group, zoom, pan, palette));
    }
    for node in &layout.nodes {
        let emphasis = if node.schema == table.schema && node.table == table.table {
            NodeEmphasis::Focused
        } else {
            NodeEmphasis::Related
        };
        container = container.child(render_node_card(
            tab_id, node, emphasis, zoom, pan, palette, mono, cx,
        ));
    }

    container = container
        .child(
            div()
                .absolute()
                .top(px(10.0))
                .left(px(10.0))
                .block_mouse_except_scroll()
                .px_2()
                .py_1()
                .rounded_md()
                .bg(palette.panel.opacity(0.92))
                .border_1()
                .border_color(palette.border)
                .text_xs()
                .text_color(palette.muted)
                .child(format!("Relationship diagram · {subtitle}")),
        )
        .child(
            h_flex()
                .absolute()
                .bottom(px(10.0))
                .right(px(10.0))
                .block_mouse_except_scroll()
                .items_center()
                .gap_1()
                .rounded_lg()
                .border_1()
                .border_color(palette.border)
                .bg(palette.panel)
                .px_2()
                .py_1()
                .child(
                    Button::new(("table-diagram-zoom-out", tab_id))
                        .ghost()
                        .compact()
                        .icon(IconName::Minus)
                        .tooltip("Zoom out (Ctrl/⌘ + -)")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.zoom_table_diagram(tab_id, 1.0 / 1.2, None, cx);
                        })),
                )
                .child(
                    div()
                        .min_w(px(46.0))
                        .text_center()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{:.0}%", zoom * 100.0)),
                )
                .child(
                    Button::new(("table-diagram-zoom-in", tab_id))
                        .ghost()
                        .compact()
                        .icon(IconName::Plus)
                        .tooltip("Zoom in (Ctrl/⌘ + =)")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.zoom_table_diagram(tab_id, 1.2, None, cx);
                        })),
                )
                .child(
                    Button::new(("table-diagram-fit", tab_id))
                        .ghost()
                        .compact()
                        .icon(IconName::Frame)
                        .tooltip("Fit to view (Ctrl/⌘ + 0)")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.fit_table_diagram(tab_id, cx);
                        })),
                ),
        );
    container.into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_diagram(
    tab_id: u64,
    table: &TableTab,
    page: Option<&TablePage>,
    catalog: &Arc<CatalogSnapshot>,
    engine: Engine,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    v_flex()
        .id(("table-diagram", tab_id))
        .flex_1()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .p_5()
        .gap_4()
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.dragging() {
                this.drag_table_diagram_pan(tab_id, event.position, cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.end_table_diagram_pan(tab_id, cx);
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.end_table_diagram_pan(tab_id, cx);
            }),
        )
        .child(relationship_canvas(
            tab_id, table, catalog, palette, mono, cx,
        ))
        .child(
            h_flex()
                .flex_shrink_0()
                .items_start()
                .gap_4()
                .flex_wrap()
                .child(table_sheet(table, page, palette, mono))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(340.0))
                        .gap_4()
                        .child(relationships_panel(tab_id, table, palette, mono, cx))
                        .child(indexes_panel(tab_id, table, palette, mono)),
                ),
        )
        .child(ddl_panel(tab_id, engine, table, page, palette, mono, cx))
        .child(
            div()
                .flex_shrink_0()
                .text_xs()
                .text_color(palette.muted)
                .child("Drag the Results divider or this pane split to resize."),
        )
        .into_any_element()
}
