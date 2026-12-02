use gpui_kit::component::Sizable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{IconName, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{KoyoApp, Palette};

mod connections;
mod history;
mod list;
mod status;
mod toolbar;
mod tree;

use connections::{ConnectionEntry, merge_connection_entries};
use history::history_matches;
use status::render_status_bar;
use toolbar::{render_explorer_header, render_explorer_search};
use tree::render_schema_tree;

pub(super) fn with_window(
    app: &Entity<KoyoApp>,
    cx: &mut App,
    f: impl FnOnce(&mut KoyoApp, &mut Window, &mut Context<KoyoApp>),
) {
    let window_handle = app.read(cx).window_handle;
    let _ = cx.update_window(window_handle, |_, window, cx| {
        let _ = app.update(cx, |this, cx| f(this, window, cx));
    });
}

impl KoyoApp {
    fn render_sidebar_without_tab(
        &self,
        palette: &Palette,
        include_header: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let history = &self.settings.history;
        let history_search = self
            .settings
            .history_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let history_indices = history
            .iter()
            .enumerate()
            .filter(|(_, entry)| history_matches(entry, &history_search))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let candidates = self
            .workspace
            .tabs
            .iter()
            .filter_map(|tab| {
                let profile = tab
                    .profile
                    .as_ref()
                    .or_else(|| tab.connection.as_ref().map(|info| &info.profile))?;
                Some(ConnectionEntry {
                    profile,
                    session_id: tab.connection.as_ref().map(|info| info.session_id),
                    connecting: tab.connecting,
                })
            })
            .chain(
                self.workspace
                    .parked_connections
                    .iter()
                    .map(|parked| ConnectionEntry {
                        profile: &parked.profile,
                        session_id: Some(parked.connection.session_id),
                        connecting: false,
                    }),
            )
            .collect::<Vec<_>>();
        let saved_order = self
            .profiles
            .iter()
            .map(|profile| profile.id)
            .collect::<Vec<_>>();
        let connection_rows = merge_connection_entries(candidates, &saved_order);
        let history_panel =
            self.render_history_panel(0, history, &history_search, &history_indices, palette, cx);

        v_flex()
            .w(px(self.workspace.sidebar_width))
            .h_full()
            .flex_shrink_0()
            .bg(palette.sidebar_gradient)
            .when(include_header, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(palette.sidebar_border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(super::widgets::logo_mark(28.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Koyo"),
                                ),
                        )
                        .child(super::widgets::button_tooltip(
                            Button::new("sidebar-settings-empty")
                                .ghost()
                                .compact()
                                .icon(IconName::Settings2)
                                .accessibility_label("Open settings")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_settings(window, cx);
                                })),
                            "Settings",
                        )),
                )
            })
            .child(self.render_connections(palette, 0, &connection_rows, None, cx))
            .when_some(history_panel, |this, panel| this.child(panel))
            .child(render_status_bar(None, false, palette))
            .into_any_element()
    }

    pub(super) fn render_sidebar(
        &self,
        palette: &Palette,
        include_header: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(tab) = self
            .sidebar_index()
            .and_then(|index| self.workspace.tabs.get(index))
        else {
            return self.render_sidebar_without_tab(palette, include_header, cx);
        };
        let tab_id = tab.id;
        let profile = tab.profile.clone();
        let connection = tab.connection.clone();
        let live = connection.is_some();
        let search = self
            .workspace
            .explorer_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let history = &self.settings.history;
        let history_search = self
            .settings
            .history_filter
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let history_indices = history
            .iter()
            .enumerate()
            .filter(|(_, entry)| history_matches(entry, &history_search))
            .map(|(index, _)| index)
            .collect::<Vec<_>>();
        let reconnect_profile = if !live {
            profile.as_ref().map(|profile| profile.id)
        } else {
            None
        };

        let mut candidates =
            Vec::with_capacity(self.workspace.tabs.len() + self.workspace.parked_connections.len());
        for tab in &self.workspace.tabs {
            let Some(profile) = tab
                .profile
                .as_ref()
                .or_else(|| tab.connection.as_ref().map(|info| &info.profile))
            else {
                continue;
            };
            candidates.push(ConnectionEntry {
                profile,
                session_id: tab.connection.as_ref().map(|info| info.session_id),
                connecting: tab.connecting,
            });
        }
        for parked in &self.workspace.parked_connections {
            candidates.push(ConnectionEntry {
                profile: &parked.profile,
                session_id: Some(parked.connection.session_id),
                connecting: false,
            });
        }
        let saved_order = self
            .profiles
            .iter()
            .map(|profile| profile.id)
            .collect::<Vec<_>>();
        let connection_rows = merge_connection_entries(candidates, &saved_order);
        let selected_profile = connection
            .as_ref()
            .map(|info| info.profile.id)
            .or_else(|| profile.as_ref().map(|profile| profile.id));
        // A live session is the only thing that can back the explorer; stale
        // catalogs from a disconnected tab must not keep the tree alive.
        let has_explorer = !connection_rows.is_empty() && live;

        let history_panel = self.render_history_panel(
            tab_id,
            history,
            &history_search,
            &history_indices,
            palette,
            cx,
        );

        v_flex()
            .w(px(self.workspace.sidebar_width))
            .h_full()
            .flex_shrink_0()
            .bg(palette.sidebar_gradient)
            .when(include_header, |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .px_4()
                        .py_3()
                        .border_b_1()
                        .border_color(palette.sidebar_border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(super::widgets::logo_mark(28.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child("Koyo"),
                                ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap_1()
                                .child(super::widgets::button_tooltip(
                                    Button::new("manage-connections")
                                        .ghost()
                                        .compact()
                                        .icon(IconName::Plus)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_connection_dialog(None, window, cx);
                                        })),
                                    "New connection",
                                ))
                                .child(super::widgets::button_tooltip(
                                    Button::new("settings")
                                        .ghost()
                                        .compact()
                                        .icon(IconName::Settings2)
                                        .accessibility_label("Open settings")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.open_settings(window, cx);
                                        })),
                                    "Settings",
                                ))
                                .child(super::widgets::button_tooltip(
                                    Button::new("collapse-sidebar")
                                        .ghost()
                                        .compact()
                                        .icon(IconName::PanelLeftClose)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_sidebar(cx);
                                        })),
                                    "Hide sidebar",
                                )),
                        ),
                )
            })
            .child(self.render_connections(palette, tab_id, &connection_rows, selected_profile, cx))
            .when(!connection_rows.is_empty(), |this| {
                this.child(render_explorer_header(
                    tab_id,
                    live,
                    has_explorer,
                    palette,
                    cx,
                ))
            })
            .when(has_explorer, |this| {
                this.child(render_explorer_search(
                    &self.workspace.explorer_filter,
                    palette,
                ))
            })
            .when(has_explorer, |this| {
                this.child(render_schema_tree(tab, tab_id, palette, &search, cx))
            })
            .when(!has_explorer && !connection_rows.is_empty(), |this| {
                this.child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .p_4()
                        .child(
                            gpui_kit::component::Icon::new(IconName::HardDrive)
                                .with_size(Size::Large)
                                .text_color(palette.muted),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .text_center()
                                .child(if profile.is_some() {
                                    "Session disconnected. Reconnect to browse."
                                } else {
                                    "Connect to browse schemas and table data."
                                }),
                        )
                        .child(
                            Button::new("reconnect")
                                .primary()
                                .compact()
                                .label(if profile.is_some() {
                                    "Reconnect"
                                } else {
                                    "Connect"
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    match reconnect_profile {
                                        Some(profile_id) => this.connect_profile(
                                            profile_id,
                                            Some(tab_id),
                                            false,
                                            window,
                                            cx,
                                        ),
                                        None => {
                                            this.open_connection_dialog(Some(tab_id), window, cx)
                                        }
                                    }
                                })),
                        ),
                )
            })
            .when_some(history_panel, |this, panel| this.child(panel))
            .child(render_status_bar(connection.as_ref(), live, palette))
            .into_any_element()
    }
}
