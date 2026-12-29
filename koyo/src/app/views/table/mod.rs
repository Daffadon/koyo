use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::cell::RefCell;
use std::collections::HashMap;

use super::data_grid::ROW_HEIGHT;
use super::widgets::{button_tooltip, empty_state};
use crate::app::{KoyoApp, Palette, StagedChange, TabBody, TableMode};

fn loading_state(palette: &Palette) -> AnyElement {
    v_flex()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .gap_2()
        .child(Spinner::new().with_size(Size::Large).color(palette.muted))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child("Loading rows..."),
        )
        .into_any_element()
}

mod diagram;
mod filter;
mod grid;

const CELL_WIDTH: f32 = crate::app::DEFAULT_COLUMN_WIDTH;
thread_local! {
    /// Two-axis scroll handles keyed by tab id, so the handle (and with it
    /// the scroll position) survives the re-render GPUI runs every frame.
    /// Kept here instead of in `TableTab` to avoid growing the tab state.
    static TABLE_SCROLL_HANDLES: RefCell<HashMap<u64, ScrollHandle>> =
        RefCell::new(HashMap::new());
    /// Last page offset rendered for each table tab. A page change must reset
    /// the vertical scroll; otherwise the new page opens at the old page's
    /// bottom offset and looks blank.
    static TABLE_PAGE_OFFSETS: RefCell<HashMap<u64, u32>> = RefCell::new(HashMap::new());
}

fn table_scroll_handle(tab_id: u64) -> ScrollHandle {
    TABLE_SCROLL_HANDLES.with(|handles| {
        handles
            .borrow_mut()
            .entry(tab_id)
            .or_insert_with(ScrollHandle::new)
            .clone()
    })
}

/// Reveal the staged insert `add_row` just appended. Inserts keep their
/// insertion order at the top of the grid, so the newest one sits after the
/// older pending inserts.
pub(crate) fn reveal_insert_row(tab_id: u64, insert_index: usize) {
    let handle = table_scroll_handle(tab_id);
    let current = handle.offset();
    handle.set_offset(point(current.x, px(insert_index as f32 * ROW_HEIGHT)));
}

/// Return the tab handle and reset only its vertical offset when the table
/// page changes. Horizontal scroll is preserved so wide tables keep column
/// context while paging.
/// Reset vertical scroll for a new query result (filter, sort, or first page).
pub(crate) fn reset_table_scroll(tab_id: u64) {
    let handle = table_scroll_handle(tab_id);
    let current = handle.offset();
    handle.set_offset(point(current.x, px(0.0)));
}

pub(super) fn page_scroll_handle(tab_id: u64, page_offset: u32) -> ScrollHandle {
    let handle = table_scroll_handle(tab_id);
    let changed = TABLE_PAGE_OFFSETS
        .with(|offsets| offsets.borrow_mut().insert(tab_id, page_offset) != Some(page_offset));
    if changed {
        let current = handle.offset();
        handle.set_offset(point(current.x, px(0.0)));
    }
    handle
}

/// Drop handles for tabs that no longer exist so closing tables does not leak.
pub(super) fn prune_scroll_handles(app: &KoyoApp) {
    TABLE_SCROLL_HANDLES.with(|handles| {
        let mut handles = handles.borrow_mut();
        handles.retain(|tab_id, _| {
            app.workspace
                .tabs
                .iter()
                .any(|tab| tab.id == *tab_id && matches!(tab.body, TabBody::Table(_)))
        });
        if handles.capacity() > handles.len().saturating_mul(4).max(16) {
            handles.shrink_to_fit();
        }
    });
    TABLE_PAGE_OFFSETS.with(|offsets| {
        let mut offsets = offsets.borrow_mut();
        offsets.retain(|tab_id, _| {
            app.workspace
                .tabs
                .iter()
                .any(|tab| tab.id == *tab_id && matches!(tab.body, TabBody::Table(_)))
        });
        if offsets.capacity() > offsets.len().saturating_mul(4).max(16) {
            offsets.shrink_to_fit();
        }
    });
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
    let TabBody::Table(table) = &tab.body else {
        return div().into_any_element();
    };
    let tab_id = tab.id;
    let connected = tab.connection.is_some();
    let loading = table.loading;
    let cancelling = table.cancelling;
    let selected_count = table.selected_keys.len();
    let page = table.page.as_ref();
    let sort = table.sort.clone();
    let engine = tab.engine();
    let cancel_supported = !matches!(
        engine,
        Some(koyo_core::models::Engine::Oracle)
            | Some(koyo_core::models::Engine::D1)
            | Some(koyo_core::models::Engine::ClickHouse)
    );
    let has_staged = !table.staged.is_empty();
    let new_rows = table
        .staged
        .iter()
        .filter(|change| matches!(change, StagedChange::Insert(_)))
        .count();
    let exporting = table.exporting;
    let mode = table.mode;

    let title = format!("{}.{}", table.schema, table.table);
    let title_for_copy = title.clone();
    let read_only_connection = tab
        .connection
        .as_ref()
        .map(|connection| connection.profile.read_only)
        .or_else(|| tab.profile.as_ref().map(|profile| profile.read_only))
        .unwrap_or(false);
    let subtitle = if !connected {
        if tab.connecting {
            "Connecting to this table..."
        } else {
            "Reconnect to edit or filter this table."
        }
    } else if read_only_connection {
        "Read-only connection. Writing is disabled."
    } else if page.is_some_and(|page| page.editable) {
        "Edits are staged until you apply them."
    } else {
        "Read-only table without a primary key."
    };
    let reconnect_profile = tab.profile.as_ref().map(|profile| profile.id);
    let reconnect_label = if reconnect_profile.is_some() {
        "Reconnect"
    } else {
        "Connect"
    };

    let editable = page.is_some_and(|page| page.editable) && connected && !read_only_connection;
    let columns = page.map(|page| page.columns.as_slice()).unwrap_or(&[]);
    let offset = page.map(|page| page.offset).unwrap_or(0);
    let limit = page
        .map(|page| page.limit)
        .unwrap_or(app.settings.page_limit);
    let next_offset = offset.checked_add(limit);
    let has_more = page.is_some_and(|page| page.has_more);
    let total_rows = page
        .and_then(|page| page.total_rows)
        .or(table.total_rows_cache)
        .unwrap_or(0);
    let total_pages = total_rows.div_ceil(u64::from(limit.max(1))).max(1);
    let page_number = offset / limit.max(1) + 1;

    let mode_switch = h_flex()
        .items_center()
        .gap_1()
        .p_1()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel)
        .child(
            Button::new(("table-mode-data", tab_id))
                .when(mode == TableMode::Data, |this| this.primary())
                .when(mode != TableMode::Data, |this| this.ghost())
                .compact()
                .icon(IconName::LayoutDashboard)
                .label("Data")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_table_mode(tab_id, TableMode::Data, cx);
                })),
        )
        .child(
            Button::new(("table-mode-diagram", tab_id))
                .when(mode == TableMode::Diagram, |this| this.primary())
                .when(mode != TableMode::Diagram, |this| this.ghost())
                .compact()
                .icon(IconName::Frame)
                .label("Diagram")
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_table_mode(tab_id, TableMode::Diagram, cx);
                })),
        );

    let selection_bar = (selected_count > 0).then(|| {
        h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .gap_2()
            .child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(palette.panel_alt)
                    .text_xs()
                    .text_color(palette.foreground)
                    .whitespace_nowrap()
                    .child(format!("{selected_count} selected")),
            )
            .child(
                Button::new(("delete-selected", tab_id))
                    .secondary()
                    .compact()
                    .icon(IconName::Delete)
                    .label("Delete selected")
                    .disabled(loading || !connected || !editable)
                    .when(loading || !connected || !editable, |this| {
                        this.text_color(palette.foreground)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.delete_selected_rows(tab_id, cx);
                    })),
            )
            .child(
                Button::new(("clear-selection", tab_id))
                    .ghost()
                    .compact()
                    .icon(IconName::Close)
                    .label("Clear")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.clear_row_selection(tab_id, cx);
                    })),
            )
    });

    let mut actions = h_flex()
        .w_full()
        .flex_wrap()
        .items_center()
        .justify_end()
        .gap_2()
        .when(
            selected_count == 0
                && editable
                && connected
                && !loading
                && page.is_some_and(|page| !page.rows.is_empty()),
            |this| {
                this.child(
                    Button::new(("select-all-rows", tab_id))
                        .ghost()
                        .compact()
                        .icon(IconName::Check)
                        .label("Select all")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_all_rows_selected(tab_id, true, cx);
                        })),
                )
            },
        )
        .when(has_staged, |this| {
            this.child(
                div()
                    .px_2()
                    .py_1()
                    .rounded_sm()
                    .bg(palette.panel_alt)
                    .text_xs()
                    .text_color(palette.warning)
                    .whitespace_nowrap()
                    .child(if new_rows == table.staged.len() {
                        format!(
                            "{} new {}",
                            new_rows,
                            if new_rows == 1 { "row" } else { "rows" }
                        )
                    } else {
                        format!("{} pending", table.staged.len())
                    }),
            )
        });

    // Render loading feedback and Cancel only while a load is running so the
    // idle toolbar does not reserve a gap next to Discard.
    actions = actions
        .when(loading, |this| {
            this.child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(20.0))
                    .h(px(20.0))
                    .child(Spinner::new().with_size(Size::Small).color(palette.muted)),
            )
            .child(if cancel_supported {
                Button::new(("cancel-table", tab_id))
                    .secondary()
                    .compact()
                    .icon(IconName::Square)
                    .label("Cancel")
                    .disabled(cancelling)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cancel_task(tab_id, true, cx);
                    }))
                    .into_any_element()
            } else {
                div()
                    .text_xs()
                    .text_color(palette.warning)
                    .child("Oracle beta cannot cancel")
                    .into_any_element()
            })
        })
        .child(
            Button::new(("discard-changes", tab_id))
                .secondary()
                .compact()
                .icon(IconName::Close)
                .label("Discard")
                .tooltip("Discard staged changes")
                .disabled(!has_staged || loading || !connected)
                .when(!has_staged || loading || !connected, |this| {
                    this.text_color(palette.foreground)
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.discard_changes(tab_id, cx);
                })),
        )
        .child(
            Button::new(("apply-changes", tab_id))
                .primary()
                .compact()
                .icon(IconName::Check)
                .label("Apply changes")
                .tooltip("Apply staged changes (Ctrl/Cmd + S)")
                .disabled(!has_staged || loading || !connected)
                .when(!has_staged || loading || !connected, |this| {
                    this.text_color(palette.foreground)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.apply_changes(tab_id, window, cx);
                })),
        )
        .child(button_tooltip(
            Button::new(("download-table", tab_id))
                .ghost()
                .compact()
                .icon(IconName::ArrowDown)
                .label("CSV")
                .disabled(loading || !connected || page.is_none() || exporting)
                .when(
                    loading || !connected || page.is_none() || exporting,
                    |this| this.text_color(palette.foreground),
                )
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.open_table_export(tab_id, window, cx);
                })),
            "Download table as CSV",
        ))
        .child(button_tooltip(
            Button::new(("refresh-table", tab_id))
                .ghost()
                .compact()
                .icon(IconName::RefreshCw)
                .disabled(loading || !connected)
                .when(loading || !connected, |this| {
                    this.text_color(palette.foreground)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.refresh_current_table(tab_id, window, cx);
                })),
            "Refresh table (F5)",
        ))
        .when(editable, |this| {
            this.child(
                Button::new(("add-row", tab_id))
                    .secondary()
                    .compact()
                    .icon(IconName::Plus)
                    .label("Add row")
                    .disabled(loading || !connected)
                    .when(loading || !connected, |this| {
                        this.text_color(palette.foreground)
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.add_row(tab_id, cx);
                    })),
            )
        });

    let toolbar = v_flex()
        .w_full()
        .gap_2()
        .px_5()
        .py_3()
        .border_b_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .w_full()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.0))
                        .max_w(px(520.0))
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_lg()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(title),
                                )
                                .child(button_tooltip(
                                    Button::new(("copy-table-name", tab_id))
                                        .ghost()
                                        .compact()
                                        .icon(IconName::Copy)
                                        .accessibility_label("Copy table name")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.copy_to_clipboard(
                                                title_for_copy.clone(),
                                                "Copied table name.",
                                                cx,
                                            );
                                        })),
                                    "Copy table name",
                                )),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_xs().text_color(palette.muted).child(subtitle))
                                .when(!connected, |this| {
                                    this.child(
                                        Button::new(("table-reconnect", tab_id))
                                            .link()
                                            .compact()
                                            .label(reconnect_label)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                match reconnect_profile {
                                                    Some(profile_id) => this.connect_profile(
                                                        profile_id,
                                                        Some(tab_id),
                                                        false,
                                                        window,
                                                        cx,
                                                    ),
                                                    None => this.open_connection_dialog(
                                                        Some(tab_id),
                                                        window,
                                                        cx,
                                                    ),
                                                }
                                            })),
                                    )
                                }),
                        ),
                )
                .child(mode_switch),
        )
        .when_some(selection_bar, |this, bar| this.child(bar))
        .child(actions);

    if mode == TableMode::Diagram {
        let mono = cx.theme().mono_font_family.clone();
        return v_flex()
            .size_full()
            .w_full()
            .min_h(px(0.0))
            .child(toolbar)
            .child(diagram::render_diagram(
                tab_id,
                table,
                page,
                &tab.catalog,
                engine.unwrap_or(koyo_core::models::Engine::Postgres),
                palette,
                &mono,
                cx,
            ))
            .into_any_element();
    }

    let filter_bar = filter::render_filter_bar(tab_id, table, connected, palette, cx);
    let column_widths = columns
        .iter()
        .enumerate()
        .map(|(index, _)| {
            table
                .column_widths
                .get(index)
                .copied()
                .unwrap_or(CELL_WIDTH)
        })
        .collect::<Vec<_>>();

    // Keep the current page mounted while the next one loads. The small
    // spinner in the toolbar is enough; a full-size overlay hides the data
    // and makes paging look like the table disappeared.
    let grid = if page.is_none() && loading {
        loading_state(palette)
    } else if let Some(page) = page {
        grid::render_grid(
            tab_id,
            page,
            &table.staged,
            &table.selected_keys,
            editable,
            connected,
            loading,
            &sort,
            &column_widths,
            palette,
            cx,
        )
    } else {
        empty_state(
            "No table data",
            "Choose a table from the explorer.",
            palette,
        )
        .into_any_element()
    };

    let footer_mono = cx.theme().mono_font_family.clone();
    let prev_disabled =
        loading || !connected || (offset == 0 && table.page_cursor_history.is_empty());
    let next_disabled = loading
        || !connected
        || !has_more
        || next_offset.is_none()
        || u64::from(page_number) >= total_pages;

    v_flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(toolbar)
        .child(filter_bar)
        .child(grid)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_5()
                .py_2()
                .border_t_1()
                .border_color(palette.border)
                .bg(palette.background)
                .text_xs()
                .text_color(palette.muted)
                .child(div().font_family(footer_mono.clone()).child(format!(
                    "{total_rows} rows · {} on this page · {} columns",
                    page.map(|page| page.rows.len()).unwrap_or(0),
                    columns.len()
                )))
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .font_family(footer_mono)
                                .child(format!("Page {page_number} of {total_pages}")),
                        )
                        .child(
                            Button::new(("prev-page", tab_id))
                                .ghost()
                                .compact()
                                .icon(IconName::ChevronLeft)
                                .accessibility_label("Previous page")
                                .tooltip("Previous page (Ctrl + Left)")
                                .disabled(prev_disabled)
                                .when(prev_disabled, |this| this.text_color(palette.foreground))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.request_page_step(tab_id, -1, window, cx);
                                })),
                        )
                        .child(
                            Button::new(("next-page", tab_id))
                                .ghost()
                                .compact()
                                .icon(IconName::ChevronRight)
                                .accessibility_label("Next page")
                                .tooltip("Next page (Ctrl + Right)")
                                .disabled(next_disabled)
                                .when(next_disabled, |this| this.text_color(palette.foreground))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.request_page_step(tab_id, 1, window, cx);
                                })),
                        ),
                ),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.dragging() {
                this.resize_active_column(tab_id, f32::from(event.position.x), cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.end_column_resize(tab_id, cx);
            }),
        )
        .into_any_element()
}
