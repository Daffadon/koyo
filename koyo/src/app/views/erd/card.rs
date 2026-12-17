use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::{Icon, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{InteractiveElement, StatefulInteractiveElement};

use crate::app::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum NodeEmphasis {
    Focused,
    Related,
    Normal,
    Dimmed,
}

pub(super) fn render_column_row(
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

pub(super) fn render_node_card(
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
        NodeEmphasis::Normal | NodeEmphasis::Dimmed => palette.border,
    };

    let mut card = v_flex()
        .id(SharedString::from(format!(
            "erd-card-{tab_id}-{}-{}",
            node.schema, node.table
        )))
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
        .when(emphasis == NodeEmphasis::Dimmed, |this| this.opacity(0.28))
        .on_hover(cx.listener({
            let schema = node.schema.clone();
            let table = node.table.clone();
            move |this, hovered: &bool, _, cx| {
                this.set_erd_hover(tab_id, (schema.clone(), table.clone()), *hovered, cx);
            }
        }))
        .on_click(cx.listener({
            let schema = node.schema.clone();
            let table = node.table.clone();
            move |this, _, _, cx| {
                this.toggle_erd_table_selection(tab_id, (schema.clone(), table.clone()), cx);
            }
        }))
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

pub(super) fn render_schema_label(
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
