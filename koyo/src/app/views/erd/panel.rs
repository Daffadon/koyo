use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{InteractiveElement, StatefulInteractiveElement};

use super::super::widgets::button_tooltip;
use crate::app::*;

struct ErdRelationRow {
    label: String,
    target: (String, String),
}

fn render_relation_section(
    tab_id: u64,
    key: &'static str,
    title: &'static str,
    mut rows: Vec<ErdRelationRow>,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    rows.sort_by(|left, right| left.label.cmp(&right.label));
    let total = rows.len();
    let mut section = v_flex().gap_0p5().child(
        div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(palette.muted)
            .child(format!("{title} ({total})")),
    );
    if rows.is_empty() {
        return section
            .child(div().text_xs().text_color(palette.muted).child("None"))
            .into_any_element();
    }
    for (index, row) in rows.into_iter().take(6).enumerate() {
        let target = row.target;
        section = section.child(
            h_flex()
                .id(SharedString::from(format!(
                    "erd-rel-{tab_id}-{key}-{index}"
                )))
                .w_full()
                .min_w(px(0.0))
                .items_center()
                .rounded_sm()
                .px_1()
                .py_0p5()
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent_soft))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.select_erd_table(tab_id, Some(target.clone()), cx);
                }))
                .child(
                    div()
                        .min_w(px(0.0))
                        .flex_1()
                        .text_xs()
                        .font_family(mono.clone())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(row.label),
                ),
        );
    }
    if total > 6 {
        section = section.child(
            div()
                .px_1()
                .text_xs()
                .text_color(palette.muted)
                .child(format!("+{} more", total - 6)),
        );
    }
    section.into_any_element()
}

pub(super) fn render_search_results(
    tab_id: u64,
    matches: &[(String, String)],
    query: &str,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let mut panel = v_flex()
        .absolute()
        .top(px(12.0))
        .right(px(12.0))
        .w(px(296.0))
        .block_mouse_except_scroll()
        .gap_1()
        .rounded_lg()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel.opacity(0.96))
        .p_2()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.muted)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(format!(
                    "Tables matching \"{}\" ({})",
                    query.trim(),
                    matches.len()
                )),
        );
    if matches.is_empty() {
        return panel
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child("No matching tables"),
            )
            .into_any_element();
    }
    for (index, (schema, table)) in matches.iter().take(8).enumerate() {
        let label = if schema.is_empty() {
            table.clone()
        } else {
            format!("{schema}.{table}")
        };
        let target = (schema.clone(), table.clone());
        panel = panel.child(
            h_flex()
                .id(SharedString::from(format!("erd-search-{tab_id}-{index}")))
                .w_full()
                .min_w(px(0.0))
                .items_center()
                .rounded_sm()
                .px_1()
                .py_0p5()
                .cursor_pointer()
                .hover(|style| style.bg(palette.accent_soft))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.choose_erd_search_result(tab_id, target.clone(), cx);
                }))
                .child(
                    div()
                        .min_w(px(0.0))
                        .flex_1()
                        .text_xs()
                        .font_family(mono.clone())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                ),
        );
    }
    if matches.len() > 8 {
        panel = panel.child(
            div()
                .px_1()
                .text_xs()
                .text_color(palette.muted)
                .child(format!("+{} more", matches.len() - 8)),
        );
    }
    panel.into_any_element()
}

pub(super) fn render_relationship_panel(
    tab_id: u64,
    graph: &ErdGraph,
    focus: &(String, String),
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let (schema, table) = focus;
    let matches = |candidate_schema: &str, candidate_table: &str| {
        candidate_schema == schema && candidate_table == table
    };
    let outgoing = graph
        .foreign_keys
        .iter()
        .filter(|fk| matches(&fk.schema, &fk.table))
        .map(|fk| ErdRelationRow {
            label: format!(
                "{} → {}.{}",
                fk.column, fk.referenced_table, fk.referenced_column
            ),
            target: (fk.referenced_schema.clone(), fk.referenced_table.clone()),
        })
        .collect::<Vec<_>>();
    let incoming = graph
        .foreign_keys
        .iter()
        .filter(|fk| matches(&fk.referenced_schema, &fk.referenced_table))
        .map(|fk| ErdRelationRow {
            label: format!("{}.{} → {}", fk.table, fk.column, fk.referenced_column),
            target: (fk.schema.clone(), fk.table.clone()),
        })
        .collect::<Vec<_>>();
    let title = if schema.is_empty() {
        table.clone()
    } else {
        format!("{schema}.{table}")
    };
    v_flex()
        .absolute()
        .top(px(48.0))
        .left(px(12.0))
        .w(px(296.0))
        .block_mouse_except_scroll()
        .gap_1()
        .rounded_lg()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel.opacity(0.96))
        .p_2()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w(px(0.0))
                        .flex_1()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .font_family(mono.clone())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(title),
                )
                .child(button_tooltip(
                    Button::new(("erd-clear-selection", tab_id))
                        .ghost()
                        .compact()
                        .label("Clear")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_erd_table(tab_id, None, cx);
                        })),
                    "Clear selection",
                )),
        )
        .child(render_relation_section(
            tab_id,
            "out",
            "References",
            outgoing,
            palette,
            mono,
            cx,
        ))
        .child(render_relation_section(
            tab_id,
            "in",
            "Referenced by",
            incoming,
            palette,
            mono,
            cx,
        ))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child("Click a relation to follow it · click the canvas to clear"),
        )
        .into_any_element()
}
