use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::Editor;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::tab::{Tab as BarTab, TabBar};
use gpui_kit::component::{ActiveTheme, Disableable, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, resizable_panel, v_flex, v_resizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{InteractiveElement, StatefulInteractiveElement};
use koyo_core::models::Engine;
use std::cell::RefCell;
use std::collections::HashMap;

use super::widgets::empty_state;
use crate::app::{
    KoyoApp, Palette, ResultView, TabBody, can_diagnose_empty_result, format_byte_count,
    profile_color_swatch,
};

mod diagnosis;
mod grid;
mod json;

const COLLAPSED_RESULTS_HEIGHT: f32 = 38.0;

thread_local! {
    /// Two-axis result-grid handles. The JSON view owns its scroll state in
    /// the selectable text view.
    static RESULT_GRID_SCROLL_HANDLES: RefCell<HashMap<(u64, usize), ScrollHandle>> =
        RefCell::new(HashMap::new());
}

pub(super) fn result_grid_scroll_handle(tab_id: u64, result_index: usize) -> ScrollHandle {
    RESULT_GRID_SCROLL_HANDLES.with(|handles| {
        handles
            .borrow_mut()
            .entry((tab_id, result_index))
            .or_insert_with(ScrollHandle::new)
            .clone()
    })
}

/// Drop handles for closed tabs and for result sets the query no longer has.
pub(super) fn prune_scroll_handles(app: &KoyoApp) {
    RESULT_GRID_SCROLL_HANDLES.with(|handles| {
        let mut handles = handles.borrow_mut();
        handles.retain(|(tab_id, result_index), _| {
            app.workspace
                .tabs
                .iter()
                .find(|tab| tab.id == *tab_id)
                .and_then(|tab| match &tab.body {
                    TabBody::Query(query) => query.output.as_ref(),
                    TabBody::Table(_) | TabBody::Erd(_) => None,
                })
                .is_some_and(|output| *result_index < output.result_sets.len())
        });
        if handles.capacity() > handles.len().saturating_mul(4).max(16) {
            handles.shrink_to_fit();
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
    let TabBody::Query(query) = &tab.body else {
        return div().into_any_element();
    };
    let tab_id = tab.id;
    let connected = tab.connection.is_some();
    let read_only_connection = tab
        .connection
        .as_ref()
        .map(|connection| connection.profile.read_only)
        .or_else(|| tab.profile.as_ref().map(|profile| profile.read_only))
        .unwrap_or(false);
    let profile_color = tab
        .connection
        .as_ref()
        .and_then(|connection| profile_color_swatch(&connection.profile.color))
        .or_else(|| {
            tab.profile
                .as_ref()
                .and_then(|profile| profile_color_swatch(&profile.color))
        });
    let reconnect_profile = tab.profile.as_ref().map(|profile| profile.id);
    let engine = tab.engine();
    let mono = cx.theme().mono_font_family.clone();
    let running = query.running;
    let cancelling = query.cancelling;
    let cancel_supported = !matches!(
        engine,
        Some(Engine::Oracle) | Some(Engine::D1) | Some(Engine::ClickHouse)
    );
    let error = query.error.clone();
    let duration = query.duration_ms;
    let memory = query.memory_bytes;
    let transaction_open = tab
        .connection
        .as_ref()
        .is_some_and(|connection| app.session_transaction_open(connection.session_id));
    let results_collapsed = query.results_collapsed;
    let result_view = query.result_view;
    let output = query.output.as_ref();
    let query_engine = engine.unwrap_or(Engine::Sqlite);
    let diagnosis_supported = output.is_some_and(|output| {
        output.result_sets.len() == 1
            && output
                .result_sets
                .first()
                .is_some_and(|result| result.rows.is_empty())
    }) && query
        .last_sql
        .as_deref()
        .is_some_and(|sql| can_diagnose_empty_result(sql, query_engine));
    let diagnosis_can_check = diagnosis_supported && connected && !running && !transaction_open;
    let diagnosis_block_reason = if !diagnosis_supported || diagnosis_can_check {
        None
    } else if !connected {
        Some("Reconnect to run diagnosis probes.")
    } else if running {
        Some("Wait for the query to finish.")
    } else if transaction_open {
        Some("Close the open transaction before running diagnosis probes.")
    } else {
        None
    };
    let active_result = output
        .map(|output| {
            query
                .active_result
                .min(output.result_sets.len().saturating_sub(1))
        })
        .unwrap_or(0);
    let result_widths = query
        .result_column_widths
        .get(active_result)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let run_button = Button::new(("run-query", tab_id))
        .primary()
        // Constant label: changing it between "Run query" and "Running"
        // resized the toolbar on every execution.
        .label("Run query")
        .icon(IconName::Play)
        .loading(running)
        .disabled(!connected || running)
        .tooltip("Run query (Ctrl/⌘ + Enter); selection runs alone")
        .tooltip_show_delay(std::time::Duration::from_millis(120))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.run_query(tab_id, window, cx);
        }));

    let result_tabs = output
        .filter(|output| output.result_sets.len() > 1)
        .map(|output| {
            let tabs = output
                .result_sets
                .iter()
                .enumerate()
                .map(|(index, result)| {
                    BarTab::new()
                        .label(format!("Result {} · {}", index + 1, result.rows.len()))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_active_result(tab_id, index, cx);
                        }))
                })
                .collect::<Vec<_>>();
            TabBar::new(("result-tabs", tab_id))
                .segmented()
                .selected_index(active_result)
                .children(tabs)
        });

    let result_body = match (error.is_empty(), output) {
        (false, _) => v_flex()
            .id(("query-error", tab_id))
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .p_5()
            .overflow_y_scroll()
            .child(
                h_flex()
                    .items_stretch()
                    .w_full()
                    .max_w(px(900.0))
                    .bg(palette.panel)
                    .border_1()
                    .border_color(palette.border)
                    .child(div().w(px(2.0)).flex_shrink_0().bg(palette.danger))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w(px(0.0))
                            .gap_2()
                            .p_4()
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        gpui_kit::component::Icon::new(IconName::CircleAlert)
                                            .with_size(Size::Small)
                                            .text_color(palette.danger),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(palette.danger)
                                            .child("Query failed"),
                                    ),
                            )
                            .child(
                                div()
                                    .font_family(mono)
                                    .text_sm()
                                    .text_color(palette.foreground)
                                    .whitespace_normal()
                                    .child(error.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.muted)
                                    .whitespace_normal()
                                    .child("Fix the statement and run it again."),
                            ),
                    ),
            )
            .into_any_element(),
        (true, Some(output)) => {
            if output.result_sets.is_empty() {
                let affected = output.affected_rows.iter().copied().sum::<u64>();
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Statement complete"),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(format!("{affected} rows affected")),
                    )
                    .into_any_element()
            } else if let Some(result) = output.result_sets.get(active_result) {
                if result_view == ResultView::Table
                    && output.result_sets.len() == 1
                    && result.rows.is_empty()
                    && (diagnosis_supported || query.diagnosis.is_some())
                {
                    diagnosis::render_empty_result(
                        query,
                        tab_id,
                        diagnosis_can_check,
                        diagnosis_block_reason,
                        palette,
                        cx,
                    )
                } else if result_view == ResultView::Json {
                    json::result_json(
                        result,
                        &query.cached_json_result,
                        query.json_pretty,
                        tab_id,
                        active_result,
                        palette,
                        &mono,
                        cx,
                    )
                } else {
                    grid::result_grid(
                        result,
                        tab_id,
                        active_result,
                        result_widths,
                        palette,
                        &mono,
                        cx,
                    )
                }
            } else {
                empty_state("No results", "Run a statement to see rows.", palette)
                    .into_any_element()
            }
        }
        (true, None) => empty_state(
            "Results",
            if connected {
                "Results from your next statement appear here."
            } else {
                "Connect to run a statement and see results."
            },
            palette,
        )
        .into_any_element(),
    };

    let weak_app = cx.entity().downgrade();
    let results_header = h_flex()
        .relative()
        .items_center()
        .justify_between()
        .px_5()
        .py_2()
        .border_b_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .id(("results-toggle", tab_id))
                .items_center()
                .gap_2()
                .rounded_md()
                .cursor_pointer()
                .hover(|style| style.bg(palette.panel))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.toggle_results(tab_id, cx);
                }))
                .child(
                    gpui_kit::component::Icon::new(if results_collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .with_size(Size::Small),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Results"),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_3()
                .text_xs()
                .text_color(palette.muted)
                .child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new(("result-view-table", tab_id))
                                .when(result_view == ResultView::Table, |this| this.secondary())
                                .when(result_view != ResultView::Table, |this| this.ghost())
                                .compact()
                                .label("Table")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_result_view(tab_id, ResultView::Table, cx);
                                })),
                        )
                        .child(
                            Button::new(("result-view-json", tab_id))
                                .when(result_view == ResultView::Json, |this| this.secondary())
                                .when(result_view != ResultView::Json, |this| this.ghost())
                                .compact()
                                .label("JSON")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_result_view(tab_id, ResultView::Json, cx);
                                })),
                        )
                        .when(result_view == ResultView::Json, |this| {
                            this.child(
                                Checkbox::new(("json-pretty", tab_id))
                                    .checked(query.json_pretty)
                                    .label("Prettify")
                                    .on_change(cx.listener(move |this, checked, _, cx| {
                                        this.set_json_pretty(tab_id, *checked, cx);
                                    })),
                            )
                        }),
                )
                .when(result_view == ResultView::Json && diagnosis_supported, |this| {
                    let has_diagnosis = query.diagnosis.is_some();
                    let label = if has_diagnosis {
                        "View diagnosis"
                    } else {
                        "Why is this empty?"
                    };
                    this.child(
                        Button::new(("diagnose-empty-result-json", tab_id))
                            .secondary()
                            .compact()
                            .label(label)
                            .accessibility_label(label)
                            .tooltip("Switch to Table view and probe which WHERE condition filtered out every row")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_result_view(tab_id, ResultView::Table, cx);
                                if !has_diagnosis {
                                    this.start_empty_result_diagnosis(tab_id, cx);
                                }
                            })),
                    )
                })
                .when_some(duration, |this, duration| {
                    this.child(match memory {
                        Some(memory) => {
                            format!("{duration} ms · {}", format_byte_count(memory))
                        }
                        None => format!("{duration} ms"),
                    })
                })
                .when(
                    output.is_some_and(|output| !output.result_sets.is_empty()),
                    |this| {
                        let csv_app = weak_app.clone();
                        let json_app = weak_app.clone();
                        let download_app = weak_app.clone();
                        let collapse_app = weak_app.clone();
                        this.child(
                            Button::new(("result-options", tab_id))
                                .ghost()
                                .compact()
                                .icon(IconName::Ellipsis)
                                .accessibility_label("All result options")
                                .tooltip("All result options")
                                .dropdown_menu(move |menu, _, _| {
                                    let csv_app = csv_app.clone();
                                    let json_app = json_app.clone();
                                    let download_app = download_app.clone();
                                    let collapse_app = collapse_app.clone();
                                    menu.item(
                                        PopupMenuItem::new("Copy as CSV").on_click(move |_, _, cx| {
                                            let _ = csv_app.update(cx, |this, cx| {
                                                this.copy_active_result(tab_id, cx);
                                            });
                                        }),
                                    )
                                    .item(
                                        PopupMenuItem::new("Copy as JSON").on_click(move |_, _, cx| {
                                            let _ = json_app.update(cx, |this, cx| {
                                                this.copy_active_result_json(tab_id, cx);
                                            });
                                        }),
                                    )
                                    .item(
                                        PopupMenuItem::new("Download as CSV...").on_click(
                                            move |_, window, cx| {
                                                let _ = download_app.update(cx, |this, cx| {
                                                    this.download_active_result(tab_id, window, cx);
                                                });
                                            },
                                        ),
                                    )
                                    .separator()
                                    .item(
                                        PopupMenuItem::new(if results_collapsed {
                                            "Expand results"
                                        } else {
                                            "Collapse results"
                                        })
                                        .on_click(move |_, _, cx| {
                                            let _ = collapse_app.update(cx, |this, cx| {
                                                this.toggle_results(tab_id, cx);
                                            });
                                        }),
                                    )
                                }),
                        )
                    },
                )
                .when(output.is_some_and(|output| output.truncated), |this| {
                    this.child(
                        Button::new(("result-truncated", tab_id))
                            .ghost()
                            .compact()
                            .icon(IconName::Info)
                            .label("Truncated")
                            .tooltip(
                                "The result hit Koyo's row or memory cap. Copy includes the rows that were returned.",
                            ),
                    )
                })
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(1.5))
                        .bg(palette.comet_border),
                ),
        );

    let mut results_panel = v_flex()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .child(results_header);
    if !results_collapsed {
        results_panel = results_panel
            .when_some(result_tabs, |this, tabs| this.child(tabs))
            .child(
                v_flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(result_body),
            );
    }

    v_flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_5()
                .py_2()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .when_some(profile_color, |this, color| {
                            this.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
                        })
                        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(if connected {
                            palette.success
                        } else {
                            palette.muted
                        }))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("SQL editor"),
                        )
                        .when(read_only_connection, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.warning)
                                    .child("Read-only"),
                            )
                        })
                        .when(transaction_open, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(palette.warning)
                                    .child("Transaction open"),
                            )
                        }),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(if cancel_supported {
                            Button::new(("cancel-query", tab_id))
                                .secondary()
                                .compact()
                                .icon(IconName::Square)
                                .label("Cancel")
                                .disabled(cancelling)
                                .when(!running, |this| this.invisible())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_task(tab_id, false, cx);
                                }))
                                .into_any_element()
                        } else {
                            div()
                                .text_xs()
                                .text_color(palette.warning)
                                .when(!running, |this| this.invisible())
                                .child("Oracle beta cannot cancel")
                                .into_any_element()
                        })
                        .when(
                            connected
                                && transaction_open
                                && !matches!(engine, Some(Engine::ClickHouse)),
                            |this| {
                                this.child(
                                    Button::new(("commit-transaction", tab_id))
                                        .secondary()
                                        .compact()
                                        .label("Commit")
                                        .tooltip("Commit the open transaction")
                                        .disabled(running)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.commit_transaction(tab_id, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("rollback-transaction", tab_id))
                                        .ghost()
                                        .compact()
                                        .label("Rollback")
                                        .tooltip("Roll back the open transaction")
                                        .disabled(running)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.rollback_transaction(tab_id, cx);
                                        })),
                                )
                            },
                        )
                        .when(
                            connected
                                && !read_only_connection
                                && !transaction_open
                                && !matches!(
                                    engine,
                                    Some(Engine::Oracle)
                                        | Some(Engine::D1)
                                        | Some(Engine::ClickHouse)
                                ),
                            |this| {
                                this.child(
                                    Button::new(("begin-transaction", tab_id))
                                        .secondary()
                                        .compact()
                                        .label("Begin")
                                        .tooltip("Start a transaction on this connection")
                                        .disabled(running)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.begin_transaction(tab_id, cx);
                                        })),
                                )
                            },
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .child("Ctrl / ⌘ + Enter to run"),
                        )
                        .child(
                            Button::new(("explain-query", tab_id))
                                .secondary()
                                .compact()
                                .label("Explain")
                                .tooltip(if matches!(engine, Some(Engine::Oracle)) {
                                    "Explain is not supported for Oracle beta yet"
                                } else {
                                    "Show the query plan for the selected statement"
                                })
                                .tooltip_show_delay(std::time::Duration::from_millis(120))
                                .disabled(
                                    !connected || running || matches!(engine, Some(Engine::Oracle)),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.explain_query(tab_id, cx);
                                })),
                        )
                        .child(
                            Button::new(("format-sql", tab_id))
                                .secondary()
                                .compact()
                                .label("Format")
                                .tooltip("Format SQL (Ctrl/⌘+Shift+F); selection formats alone")
                                .tooltip_show_delay(std::time::Duration::from_millis(120))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.format_query(tab_id, window, cx);
                                })),
                        )
                        .child(run_button),
                ),
        )
        .when(!connected, |this| {
            this.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_5()
                    .py_2()
                    .bg(palette.panel)
                    .border_b_1()
                    .border_color(palette.border)
                    .text_xs()
                    .text_color(palette.muted)
                    .child(
                        gpui_kit::component::Icon::new(IconName::CircleAlert)
                            .with_size(Size::Small),
                    )
                    .child(if tab.profile.is_some() {
                        "Session disconnected."
                    } else {
                        "Connect a database to run SQL."
                    })
                    .child(
                        Button::new(("query-reconnect", tab_id))
                            .link()
                            .compact()
                            .label(if tab.profile.is_some() {
                                "Reconnect"
                            } else {
                                "Connect"
                            })
                            .on_click(cx.listener(
                                move |this, _, window, cx| match reconnect_profile {
                                    Some(profile_id) => this.connect_profile(
                                        profile_id,
                                        Some(tab_id),
                                        false,
                                        window,
                                        cx,
                                    ),
                                    None => this.open_connection_dialog(Some(tab_id), window, cx),
                                },
                            )),
                    ),
            )
        })
        .child(
            div().flex_1().min_h(px(0.0)).overflow_hidden().child(
                v_resizable(("query-split", tab_id))
                    .child(
                        resizable_panel()
                            .size(px(320.0))
                            .size_range(px(100.0)..Pixels::MAX)
                            .when(!results_collapsed, |panel| panel.flex_none())
                            .child(
                                div()
                                    .size_full()
                                    .min_h(px(0.0))
                                    .bg(palette.editor)
                                    .capture_key_down(cx.listener(
                                        move |this, event: &KeyDownEvent, window, cx| {
                                            let modifiers = event.keystroke.modifiers;
                                            if event.keystroke.key == "tab"
                                                && !modifiers.control
                                                && !modifiers.platform
                                                && !modifiers.alt
                                                && !modifiers.shift
                                            {
                                                cx.stop_propagation();
                                                this.accept_completion_or_indent(window, cx);
                                            } else if event.keystroke.key == "backspace"
                                                && modifiers.control
                                                && !cfg!(target_os = "macos")
                                                && this.handle_ctrl_backspace(window, cx)
                                            {
                                                cx.stop_propagation();
                                            } else if event.keystroke.key == "enter"
                                                && (modifiers.control || modifiers.platform)
                                            {
                                                cx.stop_propagation();
                                                this.run_query(tab_id, window, cx);
                                            }
                                        },
                                    ))
                                    .child(
                                        Editor::new(&query.editor)
                                            .aria_label("SQL editor")
                                            .h_full()
                                            .bordered(false),
                                    ),
                            ),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(120.0)..Pixels::MAX)
                            .when(results_collapsed, |panel| {
                                panel
                                    .size(px(COLLAPSED_RESULTS_HEIGHT))
                                    .size_range(
                                        px(COLLAPSED_RESULTS_HEIGHT)..px(COLLAPSED_RESULTS_HEIGHT),
                                    )
                                    .flex_none()
                            })
                            .child(results_panel),
                    ),
            ),
        )
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            if event.dragging() {
                this.resize_active_result_column(tab_id, f32::from(event.position.x), cx);
            }
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, _, _, cx| {
                this.end_result_column_resize(tab_id, cx);
            }),
        )
        .into_any_element()
}
