use gpui_kit::component::TitleBar;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{IconName, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{CursorStyle, InteractiveElement};

use super::{connection, query, sql_runner, table, widgets};
use crate::app::*;
use crate::{
    ApplyTableChanges, CloseTab, CompleteFilter, DeleteLine, DuplicateLine, FitDiagram,
    FocusErdSearch, FormatQuery, MoveLineDown, MoveLineUp, MoveTabLeft, MoveTabRight,
    NewConnection, NewTab, NextTab, NextTablePage, OpenSettings, PreviousTab, PreviousTablePage,
    QuickOpen, RefreshTable, RunQuery, ToggleAi, ToggleComment, ToggleSidebar, ZoomDiagramIn,
    ZoomDiagramOut,
};

const AI_DIVIDER_WIDTH: f32 = 6.0;
const SIDEBAR_DIVIDER_WIDTH: f32 = 6.0;

/// Which full-page view fills the area under the title bar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MainView {
    Workspace,
    Settings,
}

impl Render for KoyoApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.normalize_panes();
        query::prune_scroll_handles(self);
        table::prune_scroll_handles(self);
        widgets::prune_control_focus(self, window);
        self.apply_pending_starters(window, cx);

        let main_view = if self.settings.open {
            MainView::Settings
        } else {
            MainView::Workspace
        };

        let palette = palette(self.settings.theme_choice, cx);
        let aurora = (self.settings.theme_choice == ThemeChoice::Kimi).then(|| {
            div()
                .absolute()
                .inset_0()
                .child(img(kimi_aurora()).size_full().object_fit(ObjectFit::Cover))
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(gpui_kit::hsla(0.0, 0.0, 0.0, 0.18)),
                )
        });
        let show_custom_titlebar = !cfg!(target_os = "linux")
            || matches!(window.window_decorations(), Decorations::Client { .. });
        let dialog = if let Some(dialog) = self.workspace.dialog.as_ref() {
            Some(connection::render_dialog(self, dialog, &palette, cx))
        } else {
            None
        };
        let cell_edit = if let Some(edit) = self.workspace.cell_edit.as_ref() {
            Some(widgets::render_cell_editor(edit, &palette, cx))
        } else {
            None
        };
        let confirm = if let Some(pending) = self.workspace.confirm.as_ref() {
            Some(widgets::render_confirm(
                pending,
                &self.workspace.confirm_focus,
                &palette,
                cx,
            ))
        } else {
            None
        };
        let parameters = self
            .workspace
            .parameters
            .as_ref()
            .map(|dialog| widgets::render_parameters(dialog, &palette, cx));
        let export = self
            .workspace
            .export
            .as_ref()
            .map(|dialog| super::export::render_export(dialog, &palette, cx));
        let dump = self
            .workspace
            .dump
            .as_ref()
            .map(|dialog| super::dump::render_dump(dialog, &palette, cx));
        let sql_runner = self
            .workspace
            .sql_runner
            .as_ref()
            .map(|dialog| sql_runner::render(dialog, &palette, cx));
        let quick_open = self
            .workspace
            .quick_open
            .as_ref()
            .map(|_| widgets::render_quick_open(self, &palette, cx));
        let ai = (self.ai.open && main_view == MainView::Workspace).then(|| {
            let divider = div()
                .id("ai-divider")
                .w(px(AI_DIVIDER_WIDTH))
                .h_full()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .cursor(CursorStyle::ResizeLeftRight)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.ai.resizing = true;
                        let window_width = f32::from(window.viewport_size().width);
                        this.set_ai_width(
                            window_width - f32::from(event.position.x) - AI_DIVIDER_WIDTH / 2.0,
                            cx,
                        );
                    }),
                )
                .child(div().w(px(1.0)).h_full().bg(palette.comet_border_vertical))
                .into_any_element();
            let panel = super::ai::render(self, &palette, self.ai.width, cx);
            (divider, panel)
        });

        let sidebar_open = self.workspace.sidebar_open;
        let titlebar = TitleBar::new()
            .bg(palette.sidebar_gradient)
            .border_color(palette.sidebar_border)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .h_full()
                    .child(widgets::logo_mark(20.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(NAME),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .ml_2()
                            // The title bar is a window-drag hit area. Occluding each
                            // control keeps the OS from routing its press to the
                            // caption, which on Windows swallowed the click.
                            .child(
                                div().occlude().child(widgets::button_tooltip(
                                    Button::new("titlebar-connection")
                                        .ghost()
                                        .compact()
                                        .icon(IconName::Plus)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_dialog(None, window, cx);
                                        })),
                                    "New connection (Ctrl/⌘ + N)",
                                )),
                            )
                            .child(
                                div().occlude().child(widgets::button_tooltip(
                                    Button::new("titlebar-settings")
                                        .ghost()
                                        .compact()
                                        .icon(IconName::Settings2)
                                        .accessibility_label("Open settings")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_settings(window, cx);
                                        })),
                                    "Settings (Ctrl/⌘ + ,)",
                                )),
                            )
                            .when(main_view == MainView::Workspace, |this| {
                                this.child(
                                    div().occlude().child(widgets::button_tooltip(
                                        Button::new("titlebar-sidebar")
                                            .ghost()
                                            .compact()
                                            .icon(if sidebar_open {
                                                IconName::PanelLeftClose
                                            } else {
                                                IconName::PanelLeftOpen
                                            })
                                            .accessibility_label(if sidebar_open {
                                                "Hide sidebar"
                                            } else {
                                                "Show sidebar"
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_sidebar(cx);
                                            })),
                                        if sidebar_open {
                                            "Hide sidebar"
                                        } else {
                                            "Show sidebar"
                                        },
                                    )),
                                )
                            }),
                    ),
            );

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&self.root_focus)
            .key_context("Koyo")
            .bg(palette.canvas)
            .text_color(palette.foreground)
            .when_some(aurora, |this, aurora| this.child(aurora))
            .when(show_custom_titlebar, |this| this.child(titlebar))
            .child({
                let page = div().flex().flex_1().min_h(px(0.0));
                let content = match main_view {
                    MainView::Workspace => page
                        .when(self.workspace.sidebar_open, |this| {
                            this.child(self.render_sidebar(&palette, !show_custom_titlebar, cx))
                                .child(
                                    div()
                                        .id("sidebar-divider")
                                        .w(px(SIDEBAR_DIVIDER_WIDTH))
                                        .h_full()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor(CursorStyle::ResizeLeftRight)
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                                cx.stop_propagation();
                                                this.workspace.sidebar_resizing = true;
                                                this.set_sidebar_width(
                                                    f32::from(event.position.x)
                                                        - SIDEBAR_DIVIDER_WIDTH / 2.0,
                                                    cx,
                                                );
                                            }),
                                        )
                                        .child(
                                            div()
                                                .w(px(1.0))
                                                .h_full()
                                                .bg(palette.comet_border_vertical),
                                        ),
                                )
                        })
                        .child(self.render_workspace(window, !show_custom_titlebar, &palette, cx))
                        .when_some(ai, |this, (divider, panel)| {
                            this.child(divider).child(panel)
                        }),
                    MainView::Settings => {
                        page.child(super::settings::render_settings(self, &palette, cx))
                    }
                };
                content
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                        if !event.dragging()
                            && (this.ai.resizing
                                || this.workspace.sidebar_resizing
                                || this.workspace.split_resizing)
                        {
                            this.ai.resizing = false;
                            this.workspace.sidebar_resizing = false;
                            this.workspace.split_resizing = false;
                            this.persist_state(cx);
                            return;
                        }
                        if this.workspace.sidebar_resizing {
                            this.set_sidebar_width(
                                f32::from(event.position.x) - SIDEBAR_DIVIDER_WIDTH / 2.0,
                                cx,
                            );
                        } else if this.ai.resizing {
                            let window_width = f32::from(window.viewport_size().width);
                            this.set_ai_width(
                                window_width - f32::from(event.position.x) - AI_DIVIDER_WIDTH / 2.0,
                                cx,
                            );
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.ai.resizing
                                || this.workspace.sidebar_resizing
                                || this.workspace.split_resizing
                            {
                                this.ai.resizing = false;
                                this.workspace.sidebar_resizing = false;
                                this.workspace.split_resizing = false;
                                this.persist_state(cx);
                            }
                        }),
                    )
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape"
                    && !this.workspace_shortcuts_blocked()
                    && this.clear_focused_erd_table(cx)
                {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleComment, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.toggle_sql_comment(window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLineUp, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.move_line_up(window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveLineDown, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.move_line_down(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DuplicateLine, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.duplicate_line(window, cx);
            }))
            .on_action(cx.listener(|this, _: &DeleteLine, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.delete_line(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewTab, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.new_sql_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &CloseTab, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.close_active_tab(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTab, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.cycle_tab(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTab, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.cycle_tab(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &RunQuery, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.run_active_query(window, cx);
            }))
            .on_action(cx.listener(|this, _: &FormatQuery, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.format_active_query(window, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveTabLeft, _, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.move_active_tab(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &MoveTabRight, _, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.move_active_tab(1, cx);
            }))
            .on_action(cx.listener(|this, _: &RefreshTable, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.refresh_active_table(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ApplyTableChanges, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.apply_active_table_changes(window, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousTablePage, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.step_active_table_page(-1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &NextTablePage, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.step_active_table_page(1, window, cx);
            }))
            .on_action(cx.listener(|this, _: &CompleteFilter, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                if !this.complete_active_filter(window, cx) {
                    cx.propagate();
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                if this.modal_shortcuts_blocked() {
                    return;
                }
                this.toggle_sidebar(cx);
            }))
            .on_action(cx.listener(|this, _: &QuickOpen, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.open_quick_open(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ToggleAi, window, cx| {
                if this.modal_shortcuts_blocked() {
                    return;
                }
                this.toggle_ai(window, cx);
            }))
            .on_action(cx.listener(|this, _: &NewConnection, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.open_connection_dialog(None, window, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| {
                if this.settings.open {
                    this.close_settings(window, cx);
                } else if !this.workspace_shortcuts_blocked() {
                    this.open_settings(window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &FocusErdSearch, window, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.focus_active_erd_search(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomDiagramIn, _, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.zoom_active_diagram(1.2, cx);
            }))
            .on_action(cx.listener(|this, _: &ZoomDiagramOut, _, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.zoom_active_diagram(1.0 / 1.2, cx);
            }))
            .on_action(cx.listener(|this, _: &FitDiagram, _, cx| {
                if this.workspace_shortcuts_blocked() {
                    return;
                }
                this.fit_active_diagram(cx);
            }))
            .when_some(dialog, |this, dialog| this.child(dialog))
            .when_some(cell_edit, |this, editor| this.child(editor))
            .when_some(export, |this, export| this.child(export))
            .when_some(dump, |this, dump| this.child(dump))
            .when_some(sql_runner, |this, runner| this.child(runner))
            .when_some(quick_open, |this, quick_open| this.child(quick_open))
            .when_some(parameters, |this, parameters| this.child(parameters))
            .when_some(confirm, |this, confirm| this.child(confirm))
    }
}
