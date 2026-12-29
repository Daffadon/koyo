use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::status_bar::StatusBar;
use gpui_kit::component::tab::{Tab as BarTab, TabBar};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{CursorStyle, DragMoveEvent, InteractiveElement, StatefulInteractiveElement};

use super::{erd, query, table, widgets};
use crate::app::{KoyoApp, Palette, Pane, SplitAxis, TabBody, engine_label, profile_color_swatch};

struct PaneSplitDrag;

impl Render for PaneSplitDrag {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

#[derive(Clone)]
struct TabDrag {
    tab_id: u64,
    title: SharedString,
    engine: Option<koyo_core::models::Engine>,
    table: bool,
}

impl Render for TabDrag {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let icon = match self.engine {
            Some(engine) => super::connection::engine_icon(engine),
            None => Icon::new(if self.table {
                IconName::LayoutDashboard
            } else {
                IconName::SquareTerminal
            }),
        };
        h_flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .max_w(px(240.0))
            .rounded_md()
            .border_1()
            .border_color(theme.border)
            .bg(theme.secondary)
            .text_color(theme.foreground)
            .child(
                icon.with_size(Size::Small)
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .min_w(px(0.0))
                    .text_sm()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(self.title.clone()),
            )
    }
}

impl KoyoApp {
    pub(super) fn render_workspace(
        &mut self,
        _window: &mut Window,
        show_sidebar_toggle: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        self.normalize_panes();
        let primary = self.pane_index(Pane::Primary).unwrap_or(0);
        let focused = self.focused_index().unwrap_or(primary);
        let first = self.render_pane(Pane::Primary, primary, show_sidebar_toggle, palette, cx);
        let content = match self.workspace.split {
            Some(SplitAxis::Vertical) => {
                let secondary = self.pane_index(Pane::Secondary).unwrap_or(primary);
                let second = self.render_pane(Pane::Secondary, secondary, false, palette, cx);
                let ratio = self.workspace.split_ratio;
                h_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .on_drag_move::<PaneSplitDrag>(cx.listener(
                        |this, event: &DragMoveEvent<PaneSplitDrag>, _, cx| {
                            let width = f32::from(event.bounds.size.width).max(1.0);
                            let x = f32::from(event.event.position.x - event.bounds.origin.x);
                            this.set_split_ratio(x / width, cx);
                        },
                    ))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.workspace.split_resizing {
                                this.workspace.split_resizing = false;
                                this.persist_state(cx);
                            }
                        }),
                    )
                    .child(
                        div()
                            .flex_grow(ratio)
                            .flex_basis(px(0.0))
                            .w_full()
                            .min_w(px(0.0))
                            .h_full()
                            .child(first),
                    )
                    .child(
                        div()
                            .id("pane-divider-vertical")
                            .w(px(6.0))
                            .h_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::ResizeLeftRight)
                            .on_drag(PaneSplitDrag, |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.new(|_| PaneSplitDrag)
                            })
                            .child(div().w(px(1.0)).h_full().bg(palette.border)),
                    )
                    .child(
                        div()
                            .flex_grow(1.0 - ratio)
                            .flex_basis(px(0.0))
                            .w_full()
                            .min_w(px(0.0))
                            .h_full()
                            .child(second),
                    )
                    .into_any_element()
            }
            Some(SplitAxis::Horizontal) => {
                let secondary = self.pane_index(Pane::Secondary).unwrap_or(primary);
                let second = self.render_pane(Pane::Secondary, secondary, false, palette, cx);
                let ratio = self.workspace.split_ratio;
                v_flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .on_drag_move::<PaneSplitDrag>(cx.listener(
                        |this, event: &DragMoveEvent<PaneSplitDrag>, _, cx| {
                            let height = f32::from(event.bounds.size.height).max(1.0);
                            let y = f32::from(event.event.position.y - event.bounds.origin.y);
                            this.set_split_ratio(y / height, cx);
                        },
                    ))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            if this.workspace.split_resizing {
                                this.workspace.split_resizing = false;
                                this.persist_state(cx);
                            }
                        }),
                    )
                    .child(
                        div()
                            .flex_grow(ratio)
                            .flex_basis(px(0.0))
                            .min_h(px(0.0))
                            .w_full()
                            .child(first),
                    )
                    .child(
                        div()
                            .id("pane-divider-horizontal")
                            .h(px(6.0))
                            .w_full()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor(CursorStyle::ResizeUpDown)
                            .on_drag(PaneSplitDrag, |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.new(|_| PaneSplitDrag)
                            })
                            .child(div().h(px(1.0)).w_full().bg(palette.border)),
                    )
                    .child(
                        div()
                            .flex_grow(1.0 - ratio)
                            .flex_basis(px(0.0))
                            .min_h(px(0.0))
                            .w_full()
                            .child(second),
                    )
                    .into_any_element()
            }
            None => first,
        };

        let Some(tab) = self
            .workspace
            .tabs
            .get(focused)
            .filter(|tab| self.pane_tab_ids(self.workspace.focus).contains(&tab.id))
        else {
            return v_flex().flex_1().min_w(px(0.0)).h_full().child(content);
        };
        let profile = tab.profile.clone();
        let connection = tab.connection.clone();
        let live = connection.is_some();
        let engine = connection
            .as_ref()
            .map(|info| info.profile.engine)
            .or(profile.as_ref().map(|profile| profile.engine));
        let rows = match &tab.body {
            TabBody::Table(table) => table.page.as_ref().map(|page| page.rows.len()).unwrap_or(0),
            TabBody::Erd(_) => 0,
            TabBody::Query(query) => query
                .output
                .as_ref()
                .map(|output| {
                    let returned = output
                        .result_sets
                        .iter()
                        .map(|result| result.rows.len())
                        .sum::<usize>();
                    if returned > 0 {
                        returned
                    } else {
                        output.affected_rows.iter().copied().sum::<u64>() as usize
                    }
                })
                .unwrap_or(0),
        };
        let columns = match &tab.body {
            TabBody::Table(table) => table
                .page
                .as_ref()
                .map(|page| page.columns.len())
                .unwrap_or(0),
            TabBody::Query(_) | TabBody::Erd(_) => 0,
        };

        v_flex()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .child(content)
            .child(
                StatusBar::new()
                    .left(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(if live {
                                palette.success
                            } else {
                                palette.muted
                            }))
                            .child(match (&live, &connection, &profile) {
                                (true, Some(info), _) => format!(
                                    "Connected to {}",
                                    if info.profile.engine.is_sqlite() {
                                        info.profile.sqlite_path.clone()
                                    } else if info.profile.engine.is_d1() {
                                        format!("D1 · {}", info.profile.database)
                                    } else {
                                        format!("{}:{}", info.profile.host, info.profile.port)
                                    }
                                ),
                                (false, _, Some(profile)) => {
                                    format!("Disconnected · {}", profile.name)
                                }
                                _ => "Disconnected".to_string(),
                            }),
                    )
                    .left(if columns > 0 {
                        format!("{columns} columns")
                    } else {
                        engine.map(engine_label).unwrap_or("No session").to_string()
                    })
                    .right(format!("{rows} {}", if rows == 1 { "row" } else { "rows" }))
                    .right("UTF-8"),
            )
    }

    fn render_pane(
        &mut self,
        pane: Pane,
        index: usize,
        show_sidebar_toggle: bool,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = self
            .workspace
            .tabs
            .get(index)
            .filter(|tab| self.pane_tab_ids(pane).contains(&tab.id));
        let tab_id = tab.map(|tab| tab.id);
        let notice = tab.map(|tab| tab.notice.clone()).unwrap_or_default();
        let body = match tab {
            Some(tab) => match tab.body {
                TabBody::Query(_) => query::render(self, index, palette, cx),
                TabBody::Table(_) => table::render(self, index, palette, cx),
                TabBody::Erd(_) => erd::render(self, index, palette, cx),
            },
            None => self.render_empty_editor(pane, palette, cx),
        };
        let (tabs, tab_meta) = self.tab_elements(pane, palette, cx);
        let selected = self.pane_selected(pane);
        let focused = self.workspace.focus == pane;
        let sidebar_open = self.workspace.sidebar_open;
        let ai_open = self.ai.open;
        let split = self.workspace.split;
        let weak_app = cx.entity().downgrade();
        let tab_bar_id: SharedString = match pane {
            Pane::Primary => "primary-tabs".into(),
            Pane::Secondary => "secondary-tabs".into(),
        };
        let tab_scroll = self.tab_scroll(pane).clone();

        v_flex()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .when(split != Some(SplitAxis::Horizontal), |this| this.h_full())
            .when(split == Some(SplitAxis::Horizontal), |this| this.w_full())
            .relative()
            .overflow_hidden()
            .bg(palette.canvas)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    this.focus_pane(pane, cx);
                }),
            )
            .on_drop::<TabDrag>(cx.listener(move |this, drag: &TabDrag, _, cx| {
                this.move_tab_to_pane(drag.tab_id, pane, cx);
            }))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .relative()
                    .overflow_hidden()
                    .border_b_1()
                    .border_color(palette.border)
                    .when(focused, |this| this.bg(palette.panel))
                    .when(show_sidebar_toggle && !sidebar_open, |this| {
                        this.child(widgets::button_tooltip(
                            Button::new("expand-sidebar")
                                .ghost()
                                .compact()
                                .icon(IconName::PanelLeftOpen)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_sidebar(cx);
                                })),
                            "Show sidebar",
                        ))
                    })
                    .child(div().flex_1().min_w(px(0.0)).overflow_hidden().child({
                        let context_app = weak_app.clone();
                        TabBar::new(tab_bar_id)
                            .underline()
                            .menu(true)
                            .track_scroll(&tab_scroll)
                            .max_width(px(260.0))
                            .selected_index(selected)
                            .context_menu(move |ix, menu, _, _| {
                                let Some((tab_id, title)) = tab_meta.get(ix).cloned() else {
                                    return menu;
                                };
                                let ids = tab_meta.iter().map(|(id, _)| *id).collect::<Vec<_>>();
                                let others = ids
                                    .iter()
                                    .copied()
                                    .filter(|id| *id != tab_id)
                                    .collect::<Vec<_>>();
                                let close_app = context_app.clone();
                                let mut menu = menu.item(PopupMenuItem::new("Close").on_click(
                                    move |_, window, cx| {
                                        let _ = close_app.update(cx, |this, cx| {
                                            this.close_tab(tab_id, window, cx);
                                        });
                                    },
                                ));
                                if !others.is_empty() {
                                    let others_app = context_app.clone();
                                    let other_ids = others.clone();
                                    menu =
                                        menu.item(PopupMenuItem::new("Close other tabs").on_click(
                                            move |_, window, cx| {
                                                let _ = others_app.update(cx, |this, cx| {
                                                    this.close_tabs(&other_ids, window, cx);
                                                });
                                            },
                                        ));
                                }
                                let all_app = context_app.clone();
                                let all_ids = ids.clone();
                                menu = menu
                                    .item(PopupMenuItem::new("Close all tabs").on_click(
                                        move |_, window, cx| {
                                            let _ = all_app.update(cx, |this, cx| {
                                                this.close_tabs(&all_ids, window, cx);
                                            });
                                        },
                                    ))
                                    .separator()
                                    .item(PopupMenuItem::new("Copy title").on_click(
                                        move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                title.clone(),
                                            ));
                                        },
                                    ));
                                menu
                            })
                            .children(tabs)
                            .suffix(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .child(widgets::top_bar_tooltip(
                                        Button::new(("pane-new-tab", index))
                                            .ghost()
                                            .compact()
                                            .icon(IconName::Plus)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.focus_pane(pane, cx);
                                                this.new_sql_tab(window, cx);
                                            })),
                                        "New tab",
                                    )),
                            )
                    }))
                    .when(split.is_some() && tab_id.is_some(), |this| {
                        let Some(tab_id) = tab_id else {
                            return this;
                        };
                        let target = match pane {
                            Pane::Primary => Pane::Secondary,
                            Pane::Secondary => Pane::Primary,
                        };
                        let icon = match pane {
                            Pane::Primary => IconName::ArrowRight,
                            Pane::Secondary => IconName::ArrowLeft,
                        };
                        this.child(widgets::top_bar_tooltip(
                            Button::new(format!("move-tab-{pane:?}"))
                                .flex_shrink_0()
                                .ghost()
                                .compact()
                                .icon(icon)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.move_tab_to_pane(tab_id, target, cx);
                                })),
                            "Move active tab to other pane",
                        ))
                    })
                    .when(pane == Pane::Primary, |this| {
                        this.child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap_1()
                                .child(widgets::top_bar_tooltip(
                                    Button::new("toggle-ai")
                                        .when(ai_open, |this| this.secondary())
                                        .when(!ai_open, |this| this.ghost())
                                        .compact()
                                        .icon(IconName::Bot)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.toggle_ai(window, cx);
                                        })),
                                    if ai_open { "Hide AI" } else { "Show AI" },
                                ))
                                .child({
                                    let vertical_app = weak_app.clone();
                                    let horizontal_app = weak_app.clone();
                                    let icon = match split {
                                        Some(SplitAxis::Horizontal) => IconName::PanelBottom,
                                        _ => IconName::PanelLeft,
                                    };
                                    let label = if split.is_some() {
                                        "Change split layout, or close the secondary pane"
                                    } else {
                                        "Split editor"
                                    };
                                    Button::new("split-menu")
                                        .when(split.is_some(), |this| this.secondary())
                                        .when(split.is_none(), |this| this.ghost())
                                        .compact()
                                        .icon(icon)
                                        .accessibility_label(label)
                                        .tooltip(label)
                                        .dropdown_menu(move |menu, _, _| {
                                            let vertical_app = vertical_app.clone();
                                            let horizontal_app = horizontal_app.clone();
                                            menu.item(
                                                PopupMenuItem::new(
                                                    if split == Some(SplitAxis::Vertical) {
                                                        "Close split"
                                                    } else {
                                                        "Split vertically"
                                                    },
                                                )
                                                .on_click(move |_, window, cx| {
                                                    let _ = vertical_app.update(cx, |this, cx| {
                                                        this.toggle_split(
                                                            SplitAxis::Vertical,
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(
                                                    if split == Some(SplitAxis::Horizontal) {
                                                        "Close split"
                                                    } else {
                                                        "Split horizontally"
                                                    },
                                                )
                                                .on_click(move |_, window, cx| {
                                                    let _ =
                                                        horizontal_app.update(cx, |this, cx| {
                                                            this.toggle_split(
                                                                SplitAxis::Horizontal,
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                }),
                                            )
                                        })
                                }),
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
            )
            .when(!notice.is_empty(), |this| {
                this.child(
                    h_flex()
                        .mx_2()
                        .mt_1()
                        .gap_2()
                        .items_center()
                        .rounded_md()
                        .border_1()
                        .border_color(palette.border)
                        .bg(palette.panel)
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(div().flex_1().min_w(px(0.0)).child(notice))
                        .child(
                            Button::new(("notice-dismiss", tab_id.unwrap_or_default()))
                                .ghost()
                                .compact()
                                .icon(IconName::Close)
                                .accessibility_label("Dismiss notice")
                                .tooltip("Dismiss")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(tab_id) = tab_id {
                                        this.dismiss_notice(tab_id, cx);
                                    }
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(body),
            )
            .into_any_element()
    }

    fn render_empty_editor(
        &mut self,
        pane: Pane,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        v_flex()
            .flex_1()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .gap_3()
            .child(
                Icon::new(IconName::SquareTerminal)
                    .with_size(Size::Large)
                    .text_color(palette.muted),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("No tabs open"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child("Select a table in the explorer, or add a new SQL tab."),
            )
            .child(
                Button::new(if pane == Pane::Primary {
                    "empty-new-tab"
                } else {
                    "empty-new-tab-secondary"
                })
                .primary()
                .compact()
                .icon(IconName::Plus)
                .label("New SQL tab")
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.focus_pane(pane, cx);
                    this.new_sql_tab(window, cx);
                })),
            )
            .into_any_element()
    }

    fn tab_elements(
        &self,
        pane: Pane,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> (Vec<BarTab>, Vec<(u64, String)>) {
        let mut elements = Vec::new();
        let mut meta = Vec::new();
        for (order, tab_id) in self.pane_tab_ids(pane).iter().enumerate() {
            let Some(index) = self.tab_index(*tab_id) else {
                continue;
            };
            let tab = &self.workspace.tabs[index];
            let icon = match tab.profile.as_ref() {
                Some(profile) => super::connection::engine_icon(profile.engine),
                None => match tab.body {
                    TabBody::Query(_) => Icon::new(IconName::SquareTerminal),
                    TabBody::Table(_) => Icon::new(IconName::LayoutDashboard),
                    TabBody::Erd(_) => Icon::new(gpui_kit::assets::IconName::Network),
                },
            };
            let title = tab.title.clone();
            let tab_id = tab.id;
            let profile_color = tab
                .profile
                .as_ref()
                .and_then(|profile| profile_color_swatch(&profile.color));
            let read_only = tab
                .connection
                .as_ref()
                .map(|connection| connection.profile.read_only)
                .or_else(|| tab.profile.as_ref().map(|profile| profile.read_only))
                .unwrap_or(false);
            let drag = TabDrag {
                tab_id,
                title: title.clone(),
                engine: tab.profile.as_ref().map(|profile| profile.engine),
                table: matches!(tab.body, TabBody::Table(_)),
            };
            meta.push((tab_id, title.to_string()));
            elements.push(
                BarTab::new()
                    .on_drag(drag, |drag, _, _, cx| {
                        cx.stop_propagation();
                        cx.new(|_| drag.clone())
                    })
                    .on_drop::<TabDrag>(cx.listener(move |this, drag: &TabDrag, _, cx| {
                        cx.stop_propagation();
                        this.reorder_tab(drag.tab_id, tab_id, pane, cx);
                    }))
                    .prefix(
                        h_flex()
                            .id(("tab-drag", tab_id))
                            .items_center()
                            .gap_1()
                            .tooltip(|window, cx| {
                                Tooltip::new("Drag to reorder tabs or move to another pane")
                                    .build(window, cx)
                            })
                            .when_some(profile_color, |this, color| {
                                this.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
                            })
                            .child(icon.with_size(Size::Small)),
                    )
                    .label(title)
                    .suffix(
                        h_flex()
                            .items_center()
                            .gap_1()
                            .when(read_only, |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.warning)
                                        .child("RO"),
                                )
                            })
                            .child(widgets::button_tooltip(
                                Button::new(("tab-close", tab_id))
                                    .ghost()
                                    .compact()
                                    .icon(IconName::Close)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.close_tab(tab_id, window, cx);
                                    })),
                                "Close tab",
                            )),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.switch_tab(pane, order, window, cx);
                    })),
            );
        }
        (elements, meta)
    }
}
