use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{CursorStyle, InteractiveElement, StatefulInteractiveElement};
use koyo_core::models::{GridRow, TablePage, TableSort};
use std::collections::BTreeSet;
use std::rc::Rc;

use super::super::data_grid::{self, ROW_HEIGHT, ROW_RAIL_WIDTH};
use super::super::widgets::{control_focus, is_activation_key, keyboard_row, value_text};
use super::{CELL_WIDTH, page_scroll_handle};
use crate::app::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn render_grid(
    tab_id: u64,
    page: &TablePage,
    staged: &[StagedChange],
    selected_keys: &BTreeSet<Vec<Option<String>>>,
    editable: bool,
    connected: bool,
    loading: bool,
    sort: &Option<TableSort>,
    column_widths: &[f32],
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let column_widths = Rc::new(column_widths.to_vec());
    let columns_width = column_widths.iter().sum::<f32>();
    // Header affordances must not dim while a sort/page load is in flight;
    // only staged edits and missing connections make a column unsortable.
    let header_locked = !staged.is_empty();
    // `Palette` is `Copy`; the virtual list row closure must be `'static`.
    let palette = *palette;
    // Monospace data is part of the read of the grid; take it once here so the
    // virtual row closure and the header share the same face.
    let mono = cx.theme().mono_font_family.clone();
    let scroll_handle = page_scroll_handle(tab_id, page.offset);
    let header = h_flex()
        .w(px(columns_width))
        .min_w(px(columns_width))
        .flex_shrink_0()
        .children(
            page.columns
                .iter()
                .enumerate()
                .map(|(column_index, column)| {
                    let name = column.name.clone();
                    let data_type = column.data_type.clone();
                    let sortable = column.sortable && !header_locked && connected;
                    let active_sort = sort.as_ref().and_then(|sort| {
                        sort.keys()
                            .enumerate()
                            .find(|(_, (name, _))| *name == column.name)
                            .map(|(index, (_, descending))| (index, descending))
                    });
                    h_flex()
                        .id(SharedString::from(format!("thead-{tab_id}-{column_index}")))
                        .relative()
                        .w(px(column_widths
                            .get(column_index)
                            .copied()
                            .unwrap_or(CELL_WIDTH)))
                        .flex_shrink_0()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py_2()
                        .border_l_1()
                        .border_r_1()
                        .border_color(palette.muted.opacity(0.35))
                        .overflow_hidden()
                        .aria_label(format!(
                            "{} column{}",
                            column.name,
                            if sortable {
                                ", press Enter to sort; Shift-click to add another sort column"
                            } else {
                                ""
                            }
                        ))
                        .when(sortable, |this| this.cursor_pointer())
                        .when(!sortable, |this| this.opacity(0.65))
                        .hover(|style| style.bg(palette.panel_alt))
                        .track_focus(&control_focus(
                            tab_id,
                            format!("thead-{tab_id}-{column_index}"),
                            cx,
                        ))
                        .tab_stop(true)
                        .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                            if is_activation_key(event) && sortable {
                                let resized = this.take_column_resized(tab_id);
                                if !resized {
                                    this.request_sort(
                                        tab_id,
                                        column_index,
                                        event.keystroke.modifiers.shift,
                                        cx,
                                    );
                                }
                            }
                        }))
                        .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                            let resized = this.take_column_resized(tab_id);
                            if sortable && !resized {
                                this.request_sort(
                                    tab_id,
                                    column_index,
                                    event.modifiers().shift,
                                    cx,
                                );
                            }
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                this.end_column_resize(tab_id, cx);
                            }),
                        )
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.foreground)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .font_family(mono.clone())
                                        .text_color(palette.muted)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(data_type),
                                ),
                        )
                        .when_some(active_sort, |this, (index, descending)| {
                            this.child(
                                h_flex()
                                    .items_center()
                                    .gap_0p5()
                                    .when(index > 0, |this| {
                                        this.child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.muted)
                                                .child(format!("{}", index + 1)),
                                        )
                                    })
                                    .child(
                                        gpui_kit::component::Icon::new(if descending {
                                            IconName::ArrowDown
                                        } else {
                                            IconName::ArrowUp
                                        })
                                        .with_size(Size::Small)
                                        .text_color(palette.accent),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "column-resize-{tab_id}-{column_index}"
                                )))
                                .absolute()
                                .top_0()
                                .bottom_0()
                                .right_0()
                                .w(px(6.0))
                                .occlude()
                                .cursor(CursorStyle::ResizeLeftRight)
                                .aria_label(format!("Resize column {}", column.name))
                                .track_focus(&control_focus(
                                    tab_id,
                                    format!("column-resize-{column_index}"),
                                    cx,
                                ))
                                .tab_stop(true)
                                .focus(|style| style.bg(palette.accent_soft))
                                .on_key_down(cx.listener(
                                    move |this, event: &KeyDownEvent, _, cx| {
                                        match event.keystroke.key.as_str() {
                                            "left" => this.nudge_column_width(
                                                tab_id,
                                                column_index,
                                                -16.0,
                                                cx,
                                            ),
                                            "right" => this.nudge_column_width(
                                                tab_id,
                                                column_index,
                                                16.0,
                                                cx,
                                            ),
                                            _ if is_activation_key(event) => {
                                                this.autosize_column(tab_id, column_index, cx);
                                            }
                                            _ => {}
                                        }
                                    },
                                ))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                                        cx.stop_propagation();
                                        if event.click_count >= 2 {
                                            this.autosize_column(tab_id, column_index, cx);
                                        } else {
                                            this.begin_column_resize(
                                                tab_id,
                                                column_index,
                                                f32::from(event.position.x),
                                                cx,
                                            );
                                        }
                                    }),
                                )
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.stop_propagation();
                                }))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(move |this, _, _, cx| {
                                        this.end_column_resize(tab_id, cx);
                                    }),
                                ),
                        )
                }),
        )
        .into_any_element();

    let insert_count = staged
        .iter()
        .filter(|change| matches!(change, StagedChange::Insert(_)))
        .count();
    let row_count = page.rows.len() + insert_count;

    let empty = v_flex()
        .py_4()
        .pr_4()
        .pl(px(ROW_RAIL_WIDTH + 16.0))
        .text_xs()
        .text_color(palette.muted)
        .child("No rows in this table.")
        .into_any_element();

    data_grid::render(
        ("table-header-clip", tab_id),
        ("table-body", tab_id),
        columns_width,
        header,
        empty,
        row_count,
        &scroll_handle,
        mono.clone(),
        palette,
        |row_index, frozen_left| {
            render_virtual_row(
                tab_id,
                page,
                staged,
                selected_keys,
                row_index,
                editable,
                connected,
                loading,
                palette,
                &mono,
                column_widths.as_slice(),
                frozen_left,
                cx,
            )
        },
    )
}

/// Render one virtual row. Staged inserts come first so a new row is visible
/// without scrolling; database rows follow.
#[allow(clippy::too_many_arguments)]
fn render_virtual_row(
    tab_id: u64,
    page: &TablePage,
    staged: &[StagedChange],
    selected_keys: &BTreeSet<Vec<Option<String>>>,
    row_index: usize,
    editable: bool,
    connected: bool,
    loading: bool,
    palette: Palette,
    mono: &SharedString,
    column_widths: &[f32],
    frozen_left: Pixels,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let insert_count = staged
        .iter()
        .filter(|change| matches!(change, StagedChange::Insert(_)))
        .count();
    if row_index < insert_count {
        let insert = staged
            .iter()
            .filter_map(|change| match change {
                StagedChange::Insert(insert) => Some(insert),
                _ => None,
            })
            .nth(row_index);
        if let Some(insert) = insert {
            return render_insert_row(
                tab_id,
                page,
                insert,
                palette,
                mono,
                column_widths,
                frozen_left,
                cx,
            );
        }
    }

    let data_index = row_index.saturating_sub(insert_count);
    let Some(row) = page.rows.get(data_index) else {
        return div().h(px(ROW_HEIGHT)).into_any_element();
    };
    render_data_row(
        tab_id,
        page,
        staged,
        selected_keys,
        data_index,
        row,
        editable,
        connected,
        loading,
        palette,
        mono,
        column_widths,
        frozen_left,
        cx,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_data_row(
    tab_id: u64,
    page: &TablePage,
    staged: &[StagedChange],
    selected_keys: &BTreeSet<Vec<Option<String>>>,
    row_index: usize,
    row: &GridRow,
    editable: bool,
    connected: bool,
    loading: bool,
    palette: Palette,
    mono: &SharedString,
    column_widths: &[f32],
    frozen_left: Pixels,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let key = &row.key;
    let selected = selected_keys.contains(key);
    let key_truncated = key_is_truncated(page, row);
    let deleted = staged.iter().any(|change| match change {
        StagedChange::Delete {
            key: staged_key, ..
        } => staged_key == key,
        _ => false,
    });
    let update_values = staged.iter().find_map(|change| match change {
        StagedChange::Update {
            key: staged_key,
            values,
            ..
        } if staged_key == key => Some(values),
        _ => None,
    });
    let app = cx.entity();

    let mut row_view = h_flex()
        .relative()
        .id(SharedString::from(format!(
            "table-row-{tab_id}-{row_index}"
        )))
        .flex_shrink_0()
        .h(px(ROW_HEIGHT))
        .border_b_1()
        .border_color(palette.border)
        .font_family(mono.clone())
        .when(deleted, |this| {
            this.bg(palette.danger.opacity(0.1))
                .text_color(palette.danger)
        })
        .when(!deleted && selected, |this| this.bg(palette.accent_soft))
        .when(!deleted && !selected && update_values.is_some(), |this| {
            this.bg(palette.warning.opacity(0.06))
        })
        .when(!deleted && !selected && update_values.is_none(), |this| {
            // Quiet row wash; the stronger cell hover still wins over it.
            this.hover(|style| style.bg(palette.panel))
        })
        .child(div().w(px(ROW_RAIL_WIDTH)).flex_shrink_0());

    for (column_index, column) in page.columns.iter().enumerate() {
        let edited = update_values.is_some_and(|values| values.contains_key(&column.name));
        let value = update_values
            .and_then(|values| values.get(&column.name).cloned())
            .unwrap_or_else(|| row.values.get(column_index).cloned().flatten());
        let can_edit = editable
            && !deleted
            && !key_truncated
            && !column.generated
            && !column.identity
            && !row.truncated.get(column_index).copied().unwrap_or(false);
        let tooltip_value = value.as_ref().filter(|value| !value.is_empty()).cloned();
        let keyboard_can_edit = can_edit;
        let cell = keyboard_row(
            div()
                .id(SharedString::from(format!(
                    "cell-{tab_id}-{row_index}-{column_index}"
                )))
                .w(px(column_widths
                    .get(column_index)
                    .copied()
                    .unwrap_or(CELL_WIDTH)))
                .flex_shrink_0()
                .px_2()
                .py_1()
                .border_l_1()
                .border_r_1()
                .border_color(palette.border)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .aria_label(format!(
                    "{} cell row {} column {}",
                    if edited { "Edited" } else { "Table" },
                    row_index + 1,
                    column_index + 1
                ))
                .when(edited, |this| {
                    this.bg(palette.warning.opacity(0.18))
                        .border_color(palette.warning.opacity(0.55))
                })
                .when(can_edit, |this| {
                    this.cursor_pointer()
                        .hover(|style| style.bg(palette.panel_alt))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if can_edit {
                        this.open_cell_editor(tab_id, row_index, column_index, window, cx);
                    }
                }))
                .child(value_text(&value, &palette)),
            tab_id,
            format!("table-cell-{row_index}-{column_index}"),
            &palette,
            cx,
            move |this, window, cx| {
                if keyboard_can_edit {
                    this.open_cell_editor(tab_id, row_index, column_index, window, cx);
                } else {
                    this.copy_table_cell(tab_id, row_index, column_index, cx);
                }
            },
        );
        let cell = if let Some(full) = tooltip_value {
            cell.tooltip(move |window, cx| {
                Tooltip::new(full.clone())
                    .max_w(px(420.0))
                    .max_h(px(280.0))
                    .overflow_hidden()
                    .build(window, cx)
            })
        } else {
            cell
        };
        let menu_app = app.clone();
        row_view = row_view.child(
            cell.context_menu(move |menu, _, _| {
                let value_app = menu_app.clone();
                let row_app = menu_app.clone();
                let menu_app = menu_app.clone();
                let mut menu = menu
                    .item(PopupMenuItem::new("Copy value").on_click(move |_, _, cx| {
                        let _ = value_app.update(cx, |this, cx| {
                            this.copy_table_cell(tab_id, row_index, column_index, cx);
                        });
                    }))
                    .item(PopupMenuItem::new("Copy row").on_click(move |_, _, cx| {
                        let _ = row_app.update(cx, |this, cx| {
                            this.copy_table_row(tab_id, row_index, cx);
                        });
                    }));
                if editable && connected {
                    let delete_row =
                        PopupMenuItem::new(if deleted { "Restore row" } else { "Delete row" });
                    let delete_row = if deleted {
                        delete_row
                    } else {
                        delete_row.danger()
                    };
                    menu = menu.separator().item(delete_row.on_click(move |_, _, cx| {
                        menu_app.update(cx, |this, cx| {
                            this.toggle_row_delete(tab_id, row_index, cx);
                        });
                    }));
                }
                menu
            })
            .occlude(true),
        );
    }

    let selectable = editable && connected && !loading && !deleted && !key_truncated;
    let app = cx.entity();
    let selection = Checkbox::new(SharedString::from(format!(
        "select-row-{tab_id}-{row_index}"
    )))
    .checked(selected)
    .with_size(Size::XSmall)
    .disabled(!selectable)
    .accessibility_label(format!(
        "Select row {}",
        page.offset as usize + row_index + 1
    ))
    .on_change(move |checked, _, cx| {
        app.update(cx, |this, cx| {
            this.set_row_selected(tab_id, row_index, *checked, cx);
        });
    });
    let row_number = page.offset as usize + row_index + 1;
    row_view = row_view.child(keyboard_row(
        div()
            .id(SharedString::from(format!(
                "table-row-rail-{tab_id}-{row_index}"
            )))
            .absolute()
            .top_0()
            .bottom_0()
            .left(frozen_left)
            .w(px(ROW_RAIL_WIDTH))
            .flex()
            .items_center()
            .justify_between()
            .px_1p5()
            .occlude()
            .bg(palette.background)
            .text_xs()
            .text_color(palette.muted)
            .border_r_1()
            .border_color(palette.border)
            .aria_label(format!(
                "{} row {}",
                if deleted { "Deleted" } else { "Copy" },
                row_number
            ))
            .when(selected, |this| this.bg(palette.accent_soft))
            .when(deleted, |this| {
                this.bg(palette.danger.opacity(0.1))
                    .text_color(palette.danger)
            })
            .child(selection)
            .child(
                div()
                    .id(SharedString::from(format!(
                        "table-row-number-{tab_id}-{row_index}"
                    )))
                    .flex()
                    .items_center()
                    .gap_1()
                    .cursor_pointer()
                    .hover(|style| style.text_color(palette.foreground))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_table_row(tab_id, row_index, cx);
                    }))
                    .child(row_number.to_string())
                    .when(deleted, |this| {
                        this.child(
                            gpui_kit::component::Icon::new(IconName::Delete).with_size(Size::Small),
                        )
                    }),
            ),
        tab_id,
        format!("table-row-rail-{row_index}"),
        &palette,
        cx,
        move |this, _, cx| {
            this.copy_table_row(tab_id, row_index, cx);
        },
    ));

    row_view.into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_insert_row(
    tab_id: u64,
    page: &TablePage,
    insert: &StagedInsert,
    palette: Palette,
    mono: &SharedString,
    column_widths: &[f32],
    frozen_left: Pixels,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let local_id = insert.local_id;
    let mut row_view = h_flex()
        .relative()
        .flex_shrink_0()
        .h(px(ROW_HEIGHT))
        .border_b_1()
        .border_color(palette.border)
        .bg(palette.accent_soft)
        .font_family(mono.clone())
        .child(div().w(px(ROW_RAIL_WIDTH)).flex_shrink_0());

    for (column_index, column) in page.columns.iter().enumerate() {
        let generated = column.generated || column.identity;
        let value = insert.values.get(&column.name).cloned();
        let (label, color) = if generated {
            ("Generated".to_string(), palette.muted)
        } else {
            match &value {
                None => ("Default".to_string(), palette.muted),
                Some(None) => ("NULL".to_string(), palette.muted),
                Some(Some(value)) if value.is_empty() => ("empty".to_string(), palette.foreground),
                Some(Some(value)) => (value.clone(), palette.foreground),
            }
        };
        row_view = row_view.child(
            div()
                .id(SharedString::from(format!(
                    "insert-cell-{local_id}-{column_index}"
                )))
                .w(px(column_widths
                    .get(column_index)
                    .copied()
                    .unwrap_or(CELL_WIDTH)))
                .flex_shrink_0()
                .px_2()
                .py_1()
                .border_l_1()
                .border_r_1()
                .border_color(palette.border)
                .overflow_hidden()
                .whitespace_nowrap()
                .when(!generated, |this| {
                    this.cursor_pointer()
                        .hover(|style| style.bg(palette.panel_alt))
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if !generated {
                        this.open_insert_cell_editor(tab_id, local_id, column_index, window, cx);
                    }
                }))
                .child(
                    div()
                        .text_sm()
                        .text_color(color)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(label),
                ),
        );
    }

    row_view = row_view.child(
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .left(frozen_left)
            .w(px(ROW_RAIL_WIDTH))
            .flex()
            .items_center()
            .justify_end()
            .px_1p5()
            .bg(palette.accent_soft)
            .text_xs()
            .text_color(palette.accent)
            .border_r_1()
            .border_color(palette.border)
            .child("new"),
    );

    row_view.into_any_element()
}
