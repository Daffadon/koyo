use gpui_kit::InteractiveElement;
use gpui_kit::StatefulInteractiveElement;
use gpui_kit::assets::IconName as LucideIconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Disableable, Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::models::Engine;

use super::widgets::keyboard_row;
use crate::app::*;

const PREVIEW_MAX_LINES: usize = 200;
const PREVIEW_MAX_CHARS: usize = 24_000;

fn format_script_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn preview_sql(sql: &str) -> (String, bool) {
    let total_lines = sql.lines().count();
    if sql.len() <= PREVIEW_MAX_CHARS && total_lines <= PREVIEW_MAX_LINES {
        return (sql.to_string(), false);
    }
    let mut out = String::new();
    let mut truncated = false;
    for (index, line) in sql.lines().enumerate() {
        if index >= PREVIEW_MAX_LINES || out.len() >= PREVIEW_MAX_CHARS {
            truncated = true;
            break;
        }
        let remaining = PREVIEW_MAX_CHARS - out.len();
        if line.len() > remaining {
            let mut end = remaining;
            while end > 0 && !line.is_char_boundary(end) {
                end -= 1;
            }
            out.push_str(&line[..end]);
            truncated = true;
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    if sql.lines().count() > PREVIEW_MAX_LINES {
        truncated = true;
    }
    (out, truncated)
}

fn direction_badge(direction: ScriptDirection, palette: &Palette) -> Div {
    let (foreground, background) = match direction {
        ScriptDirection::Up => (palette.success, palette.success.opacity(0.14)),
        ScriptDirection::Down => (palette.warning, palette.warning.opacity(0.16)),
        ScriptDirection::None => (palette.muted, palette.panel),
    };
    div()
        .flex_shrink_0()
        .px_2()
        .py(px(1.0))
        .rounded_sm()
        .bg(background)
        .text_color(foreground)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(direction.badge_label())
}

fn status_badge(status: SqlRunStatus, palette: &Palette) -> Option<AnyElement> {
    let (icon, label, color) = match status {
        SqlRunStatus::Idle => return None,
        SqlRunStatus::Queued => (None, "Queued", palette.muted),
        SqlRunStatus::Running => (None, "Running", palette.accent),
        SqlRunStatus::Done => (Some(IconName::Check), "Done", palette.success),
        SqlRunStatus::Failed => (Some(IconName::CircleAlert), "Failed", palette.danger),
        SqlRunStatus::Skipped => (Some(IconName::Minus), "Skipped", palette.muted),
    };
    Some(
        h_flex()
            .flex_shrink_0()
            .items_center()
            .gap_1()
            .text_xs()
            .text_color(color)
            .when(status == SqlRunStatus::Running, |this| {
                this.child(Spinner::new().with_size(Size::Small).color(color))
            })
            .when_some(icon, |this, icon| {
                this.child(Icon::new(icon).with_size(Size::Small).text_color(color))
            })
            .child(label)
            .into_any_element(),
    )
}

fn script_meta(file: &SqlScriptFile) -> String {
    if file.status == SqlRunStatus::Running && file.statements > 0 {
        return format!(
            "Running · {}/{} statements",
            file.progress_statements.min(file.statements),
            file.statements
        );
    }
    format!(
        "{} {} · {}",
        file.statements,
        if file.statements == 1 {
            "statement"
        } else {
            "statements"
        },
        format_script_size(file.size_bytes)
    )
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or(text)
}

pub(super) fn render(
    dialog: &SqlRunnerDialog,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    let running = dialog.running;
    let cancelling = dialog.cancelling;
    let cancel_supported = !matches!(dialog.engine, Engine::Oracle | Engine::D1);
    let files_empty = dialog.files.is_empty();
    let up_count = runnable_indices(&dialog.files, SqlRunAction::Up).len();
    let down_count = runnable_indices(&dialog.files, SqlRunAction::Down).len();
    let run_count = runnable_indices(&dialog.files, SqlRunAction::Run).len();
    let down_risk = dialog.files.iter().any(|file| {
        file.direction == ScriptDirection::Down && file.runnable() && file.risk.is_some()
    });
    let transaction_available_here = transaction_available(dialog.engine, &dialog.files);
    let transaction_checked = dialog.transaction_enabled && transaction_available_here;
    let transaction_copy = if transaction_available_here && !dialog.transaction_enabled {
        "Statements commit as each finishes; a later error can leave earlier changes applied."
            .to_string()
    } else {
        transaction_hint(dialog.engine, &dialog.files)
    };
    let selected = dialog
        .selected
        .and_then(|index| dialog.files.get(index).map(|file| (index, file)));

    let drop_border = palette.ring;
    let drop_background = palette.accent_soft.opacity(0.45);
    let drop_zone = if files_empty {
        v_flex()
            .w_full()
            .items_center()
            .justify_center()
            .gap_3()
            .px_6()
            .py(px(52.0))
            .rounded_md()
            .border_1()
            .border_dashed()
            .border_color(palette.muted.opacity(0.5))
            .bg(palette.panel.opacity(0.35))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .border_color(drop_border)
                    .bg(drop_background)
            })
            .child(
                Icon::new(LucideIconName::FileUp)
                    .with_size(Size::Large)
                    .text_color(palette.accent),
            )
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Drop .sql files here"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .text_center()
                    .child(
                        "Drop one or more .sql files, a folder, or a .zip archive anywhere in this dialog.",
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .text_center()
                    .child(
                        "Files ending in .up.sql and .down.sql become Up and Down actions; other files run as-is.",
                    ),
            )
            .child(
                Button::new("sql-runner-browse-empty")
                    .primary()
                    .icon(Icon::new(LucideIconName::FileUp))
                    .label("Browse files...")
                    .tooltip("Choose one or more .sql files or a .zip archive")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sql_runner_browse(window, cx);
                    })),
            )
            .into_any_element()
    } else {
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap_3()
            .px_4()
            .py_3()
            .rounded_md()
            .border_1()
            .border_dashed()
            .border_color(palette.muted.opacity(0.45))
            .bg(palette.panel.opacity(0.3))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style
                    .border_color(drop_border)
                    .bg(drop_background)
            })
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .min_w(px(0.0))
                    .child(
                        Icon::new(LucideIconName::FileUp)
                            .with_size(Size::Small)
                            .text_color(palette.muted),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child("Drop more .sql files, a folder, or a .zip archive anywhere in this dialog."),
                    ),
            )
            .child(
                Button::new("sql-runner-browse")
                    .secondary()
                    .compact()
                    .icon(Icon::new(LucideIconName::FileUp))
                    .label("Browse...")
                    .disabled(running)
                    .tooltip("Choose one or more .sql files or a .zip archive")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.sql_runner_browse(window, cx);
                    })),
            )
            .into_any_element()
    };

    let file_rows = dialog
        .files
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let is_selected = dialog.selected == Some(index);
            let blocking = file.blocking_issue().map(str::to_string);
            let meta = if let Some(issue) = blocking {
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(issue)
                    .into_any_element()
            } else if file.status == SqlRunStatus::Failed {
                let error = file
                    .error
                    .as_deref()
                    .map(first_line)
                    .unwrap_or("Statement failed.");
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(error.to_string())
                    .into_any_element()
            } else {
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(script_meta(file))
                    .into_any_element()
            };
            let row = div()
                .id(("sql-runner-file", index))
                .w_full()
                .px_3()
                .py_2()
                .flex()
                .items_start()
                .gap_2()
                .cursor_pointer()
                .when(is_selected, |this| this.bg(palette.accent_soft))
                .when(!is_selected, |this| {
                    this.hover(|style| style.bg(palette.panel))
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sql_runner_select_file(index, cx);
                }));
            let focus_key = format!("sql-runner-file-{}", file.relative_path);
            let row = keyboard_row(
                row,
                dialog.tab_id,
                focus_key,
                palette,
                cx,
                move |this, _, cx| this.sql_runner_select_file(index, cx),
            )
            .child(
                div()
                    .pt(px(1.0))
                    .child(direction_badge(file.direction, palette)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(file.relative_path.clone()),
                    )
                    .child(meta)
                    .when_some(file.note.clone(), |this, note| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(palette.warning)
                                .whitespace_normal()
                                .child(note),
                        )
                    }),
            )
            .when(file.risk.is_some(), |this| {
                this.child(
                    div().pt(px(1.0)).child(
                        Icon::new(LucideIconName::TriangleAlert)
                            .with_size(Size::Small)
                            .text_color(palette.warning),
                    ),
                )
            })
            .when_some(status_badge(file.status, palette), |this, badge| {
                this.child(div().pt(px(1.0)).child(badge))
            })
            .when(!running, |this| {
                this.child(
                    Button::new(("sql-runner-remove", index))
                        .ghost()
                        .compact()
                        .icon(IconName::Close)
                        .accessibility_label(format!("Remove {}", file.relative_path))
                        .tooltip("Remove file")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.sql_runner_remove_file(index, cx);
                        })),
                )
            });
            row.into_any_element()
        })
        .collect::<Vec<_>>();

    let files_panel = if files_empty {
        None
    } else {
        Some(
            h_flex()
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .gap_3()
                .overflow_hidden()
                .child(
                    v_flex()
                        .w(px(300.0))
                        .flex_shrink_0()
                        .min_h(px(0.0))
                        .rounded_md()
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.background.opacity(0.6))
                        .overflow_hidden()
                        .child(
                            h_flex()
                                .items_center()
                                .justify_between()
                                .px_3()
                                .py_2()
                                .border_b_1()
                                .border_color(palette.border)
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.muted)
                                        .child(format!("FILES ({})", dialog.files.len())),
                                )
                                .child(
                                    Button::new("sql-runner-clear")
                                        .ghost()
                                        .compact()
                                        .label("Clear")
                                        .disabled(running)
                                        .tooltip("Remove all files")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.sql_runner_clear_files(cx);
                                        })),
                                ),
                        )
                        .child(
                            v_flex()
                                .id("sql-runner-files")
                                .flex_1()
                                .min_h(px(0.0))
                                .overflow_y_scroll()
                                .py_1()
                                .children(file_rows),
                        ),
                )
                .child(render_preview(selected, palette, &mono)),
        )
    };

    let summary = dialog
        .summary
        .as_ref()
        .map(|summary| render_summary(summary, &mono, palette));

    let error_row = (!dialog.error.is_empty()).then(|| {
        h_flex()
            .items_start()
            .gap_2()
            .text_xs()
            .text_color(palette.danger)
            .child(
                div().pt(px(1.0)).child(
                    Icon::new(IconName::CircleAlert)
                        .with_size(Size::Small)
                        .text_color(palette.danger),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .whitespace_normal()
                    .child(dialog.error.clone()),
            )
            .into_any_element()
    });
    let notice_row = (!dialog.notice.is_empty()).then(|| {
        h_flex()
            .items_start()
            .gap_2()
            .text_xs()
            .text_color(palette.muted)
            .child(
                div().pt(px(1.0)).child(
                    Icon::new(IconName::Info)
                        .with_size(Size::Small)
                        .text_color(palette.muted),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .whitespace_normal()
                    .child(dialog.notice.clone()),
            )
            .into_any_element()
    });

    let up_button = Button::new("sql-runner-up")
        .primary()
        .icon(IconName::ArrowUp)
        .label(format!("Run Up ({up_count})"))
        .loading(running && dialog.run_action == Some(SqlRunAction::Up))
        .disabled(running || up_count == 0)
        .tooltip("Run .up.sql migrations in version order")
        .on_click(cx.listener(|this, _, _, cx| {
            this.request_sql_run(SqlRunAction::Up, cx);
        }));
    let down_button = Button::new("sql-runner-down")
        .when(down_risk, |this| this.danger())
        .when(!down_risk && up_count == 0 && run_count == 0, |this| {
            this.primary()
        })
        .when(!down_risk && (up_count > 0 || run_count > 0), |this| {
            this.secondary()
        })
        .icon(IconName::ArrowDown)
        .label(format!("Run Down ({down_count})"))
        .loading(running && dialog.run_action == Some(SqlRunAction::Down))
        .disabled(running || down_count == 0)
        .tooltip("Run .down.sql migrations in reverse version order")
        .on_click(cx.listener(|this, _, _, cx| {
            this.request_sql_run(SqlRunAction::Down, cx);
        }));
    let run_button = Button::new("sql-runner-run")
        .when(up_count == 0, |this| this.primary())
        .when(up_count > 0, |this| this.secondary())
        .icon(IconName::Play)
        .label(format!("Run ({run_count})"))
        .loading(running && dialog.run_action == Some(SqlRunAction::Run))
        .disabled(running || run_count == 0)
        .tooltip("Run plain .sql scripts in name order")
        .on_click(cx.listener(|this, _, _, cx| {
            this.request_sql_run(SqlRunAction::Run, cx);
        }));

    let footer_left = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .gap_1()
        .child(
            Checkbox::new("sql-runner-transaction")
                .checked(transaction_checked)
                .label("Run in a transaction")
                .disabled(running || !transaction_available_here)
                .tooltip(transaction_copy.clone())
                .on_change(cx.listener(|this, checked, _, cx| {
                    this.sql_runner_set_transaction(*checked, cx);
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(if transaction_available_here {
                    palette.muted
                } else {
                    palette.warning
                })
                .whitespace_normal()
                .child(transaction_copy),
        );

    let footer_right = h_flex()
        .flex_shrink_0()
        .items_center()
        .gap_2()
        .when(running, |this| {
            this.child(
                Button::new("sql-runner-cancel-run")
                    .secondary()
                    .icon(IconName::Close)
                    .label(if cancelling {
                        "Cancelling..."
                    } else {
                        "Cancel run"
                    })
                    .disabled(cancelling || !cancel_supported)
                    .tooltip(if cancel_supported {
                        "Stop the running statement and roll back when supported"
                    } else {
                        "This engine cannot cancel a running statement"
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_sql_run(cx);
                    })),
            )
        })
        .when(up_count > 0, |this| this.child(up_button))
        .when(down_count > 0, |this| this.child(down_button))
        .when(run_count > 0, |this| this.child(run_button))
        .child(
            Button::new("sql-runner-close")
                .secondary()
                .label("Close")
                .disabled(running)
                .tooltip(if running {
                    "Cancel the run before closing"
                } else {
                    "Close"
                })
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_sql_runner(window, cx);
                })),
        );

    let subtitle = if dialog.profile_name.trim().is_empty() {
        engine_label(dialog.engine).to_string()
    } else {
        format!(
            "{} · {}",
            dialog.profile_name.trim(),
            engine_label(dialog.engine)
        )
    };

    div()
        .id("sql-runner-overlay")
        .absolute()
        .inset_0()
        .occlude()
        .flex()
        .items_center()
        .justify_center()
        .track_focus(&dialog.focus)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_sql_runner(window, cx);
            }
        }))
        .on_drop::<ExternalPaths>(cx.listener(|this, paths: &ExternalPaths, _, cx| {
            let paths = paths.paths().to_vec();
            this.sql_runner_add_paths(&paths, cx);
        }))
        .child(
            div()
                .id("sql-runner-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.35))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_sql_runner(window, cx);
                })),
        )
        .child(
            v_flex()
                .relative()
                .occlude()
                .w(px(760.0))
                .max_w(relative(0.94))
                .max_h(relative(0.92))
                .when(!files_empty, |this| this.h(px(620.0)))
                .rounded_lg()
                .border_1()
                .border_color(palette.border)
                .bg(palette.background)
                .shadow_lg()
                .overflow_hidden()
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_5()
                        .py_4()
                        .border_b_1()
                        .border_color(palette.border)
                        .child(
                            h_flex()
                                .items_center()
                                .gap_3()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .size(px(34.0))
                                        .rounded_md()
                                        .bg(palette.accent_soft)
                                        .child(
                                            Icon::new(LucideIconName::FileUp)
                                                .with_size(Size::Medium)
                                                .text_color(palette.accent),
                                        ),
                                )
                                .child(
                                    v_flex()
                                        .min_w(px(0.0))
                                        .child(
                                            div()
                                                .text_lg()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child("Run SQL files"),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(palette.muted)
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(subtitle),
                                        ),
                                ),
                        )
                        .child(
                            Button::new("sql-runner-header-close")
                                .ghost()
                                .compact()
                                .icon(IconName::Close)
                                .accessibility_label("Close SQL files")
                                .disabled(running)
                                .tooltip(if running {
                                    "Cancel the run before closing"
                                } else {
                                    "Close"
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_sql_runner(window, cx);
                                })),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_h(px(0.0))
                        .gap_3()
                        .px_5()
                        .py_4()
                        .overflow_hidden()
                        .when_some(summary, |this, summary| this.child(summary))
                        .when_some(error_row, |this, row| this.child(row))
                        .when_some(notice_row, |this, row| this.child(row))
                        .child(drop_zone)
                        .when_some(files_panel, |this, panel| this.child(panel)),
                )
                .child(
                    h_flex()
                        .items_end()
                        .justify_between()
                        .gap_4()
                        .px_5()
                        .py_3()
                        .border_t_1()
                        .border_color(palette.border)
                        .child(footer_left)
                        .child(footer_right),
                ),
        )
        .into_any_element()
}

fn render_preview(
    selected: Option<(usize, &SqlScriptFile)>,
    palette: &Palette,
    mono: &SharedString,
) -> AnyElement {
    let Some((_, file)) = selected else {
        return v_flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .items_center()
            .justify_center()
            .rounded_md()
            .border_1()
            .border_color(palette.border)
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child("Select a file to preview its SQL."),
            )
            .into_any_element();
    };
    let (preview, truncated) = preview_sql(&file.sql);
    let blocking = file.blocking_issue();
    let (header_meta, meta_color) = if let Some(issue) = blocking {
        (issue.to_string(), palette.danger)
    } else if file.status == SqlRunStatus::Failed {
        let where_at = file
            .error_line
            .map(|line| format!(" at line {line}"))
            .unwrap_or_default();
        (
            format!("Failed{where_at}. See the error below."),
            palette.danger,
        )
    } else {
        (script_meta(file), palette.muted)
    };
    v_flex()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.background.opacity(0.6))
        .overflow_hidden()
        .child(
            v_flex()
                .gap_1()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .min_w(px(0.0))
                        .child(direction_badge(file.direction, palette))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .child(file.relative_path.clone()),
                        )
                        .when_some(status_badge(file.status, palette), |this, badge| {
                            this.child(badge)
                        }),
                )
                .child(
                    h_flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(meta_color)
                        .child(header_meta)
                        .when_some(file.risk, |this, risk| {
                            this.child(
                                div()
                                    .text_color(palette.warning)
                                    .child(format!("Needs confirmation: {}", sql_risk_label(risk))),
                            )
                        }),
                )
                .when_some(file.note.clone(), |this, note| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.warning)
                            .whitespace_normal()
                            .child(note),
                    )
                }),
        )
        .child(
            v_flex()
                .id("sql-runner-preview")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .p_3()
                .gap_3()
                .when_some(file.error.clone(), |this, error| {
                    let line = file
                        .error_line
                        .map(|line| format!("Statement failed at line {line}."))
                        .unwrap_or_else(|| "Statement failed.".to_string());
                    this.child(
                        v_flex()
                            .gap_1()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(palette.danger.opacity(0.45))
                            .bg(palette.danger.opacity(0.08))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.danger)
                                    .child(line),
                            )
                            .child(
                                div()
                                    .font_family(mono.clone())
                                    .text_xs()
                                    .text_color(palette.foreground)
                                    .whitespace_normal()
                                    .child(error),
                            ),
                    )
                })
                .when(blocking.is_some(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.danger)
                            .whitespace_normal()
                            .child(blocking.unwrap_or_default().to_string()),
                    )
                })
                .child(
                    div()
                        .font_family(mono.clone())
                        .text_xs()
                        .text_color(palette.foreground)
                        .whitespace_normal()
                        .child(if preview.trim().is_empty() {
                            "No SQL content.".to_string()
                        } else {
                            preview
                        }),
                )
                .when(truncated, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child("Preview truncated. The run uses the full file."),
                    )
                }),
        )
        .into_any_element()
}

fn render_summary(summary: &SqlRunSummary, mono: &SharedString, palette: &Palette) -> AnyElement {
    let failed = summary.failure_message.is_some();
    let cancelled = summary.cancelled;
    let (color, icon, title) = if cancelled {
        (
            palette.warning,
            IconName::CircleAlert,
            format!("{} cancelled", summary.action.noun()),
        )
    } else if failed {
        let title = match summary.failure_file.as_deref() {
            Some(file) if file != "COMMIT" && file != "Transaction" => {
                format!("{} failed: {file}", summary.action.noun())
            }
            _ => format!("{} failed", summary.action.noun()),
        };
        (palette.danger, IconName::CircleAlert, title)
    } else {
        (
            palette.success,
            IconName::CircleCheck,
            format!("{} complete", summary.action.noun()),
        )
    };

    let mut detail = v_flex().flex_1().min_w(px(0.0)).gap_1();
    detail = detail.child(
        h_flex()
            .items_center()
            .gap_2()
            .child(Icon::new(icon).with_size(Size::Small).text_color(color))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(color)
                    .child(title),
            ),
    );
    if let Some(message) = summary.failure_message.as_ref() {
        if let Some(statement) = summary.failure_statement {
            let line = summary
                .failure_line
                .map(|line| format!(" at line {line}"))
                .unwrap_or_default();
            detail = detail.child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child(format!("Statement {statement}{line}")),
            );
        }
        detail = detail.child(
            div()
                .id("sql-runner-summary-error")
                .max_h(px(96.0))
                .overflow_y_scroll()
                .font_family(mono.clone())
                .text_xs()
                .text_color(palette.foreground)
                .whitespace_normal()
                .child(message.clone()),
        );
    }
    let state_copy = if cancelled {
        if summary.transaction_open {
            Some(
                "The transaction is still open. Commit or roll back in a query tab before running more SQL.",
            )
        } else if summary.rolled_back {
            Some("The transaction was rolled back; no changes from this run were committed.")
        } else if summary.partial {
            Some("The run stopped after some statements ran; those changes may already be applied.")
        } else {
            Some("The run was cancelled before any changes were committed.")
        }
    } else if failed {
        if summary.transaction_open {
            Some(
                "The transaction is still open. Commit or roll back in a query tab before running more SQL.",
            )
        } else if summary.rolled_back && !summary.partial {
            Some("The transaction was rolled back; no changes from this run were committed.")
        } else if summary.partial {
            Some(
                "Some statements ran before the failure and may already be applied. Review the database before retrying.",
            )
        } else {
            Some("The run stopped at the first error.")
        }
    } else if summary.transaction_used {
        Some("Committed in a single transaction.")
    } else {
        Some("Each statement committed as it finished.")
    };
    if let Some(copy) = state_copy {
        detail = detail.child(
            div()
                .text_xs()
                .text_color(if failed || summary.transaction_open {
                    palette.warning
                } else {
                    palette.muted
                })
                .whitespace_normal()
                .child(copy),
        );
    }
    detail = detail.child(div().text_xs().text_color(palette.muted).child(format!(
        "{} {} · {} {} affected · {} ms",
        summary.statements,
        if summary.statements == 1 {
            "statement"
        } else {
            "statements"
        },
        summary.affected_rows,
        if summary.affected_rows == 1 {
            "row"
        } else {
            "rows"
        },
        summary.duration_ms
    )));

    h_flex()
        .items_start()
        .w_full()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(color.opacity(0.45))
        .bg(color.opacity(0.08))
        .child(detail)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::preview_sql;

    #[test]
    fn preview_keeps_short_sql_and_truncates_long_input() {
        let (short, truncated) = preview_sql("SELECT 1;");
        assert_eq!(short, "SELECT 1;");
        assert!(!truncated);

        let long = (1..=250)
            .map(|line| format!("SELECT {line};"))
            .collect::<Vec<_>>()
            .join("\n");
        let (preview, truncated) = preview_sql(&long);
        assert!(truncated);
        assert!(preview.lines().count() <= 200);
        assert!(preview.starts_with("SELECT 1;"));
    }

    #[test]
    fn preview_truncates_at_char_boundary() {
        let long = "é".repeat(30_000);
        let (preview, truncated) = preview_sql(&long);
        assert!(truncated);
        assert!(preview.len() <= 24_000);
        assert!(preview.chars().all(|character| character == 'é'));
    }
}
