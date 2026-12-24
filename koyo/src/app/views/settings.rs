use gpui_kit::InteractiveElement;
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{Disableable, FocusTrapElement as _, Icon, IconName, Size};
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::widgets::{SETTINGS_FOCUS_SCOPE, control_focus, is_activation_key};
use crate::app::actions::settings::NotificationPreference;
use crate::app::{
    AgentBridgeTool, AgentBridgeTools, BridgeConnectionTool, KoyoApp, NAME, Palette, SHORTCUTS,
    SettingsSection, ThemeChoice, VERSION, config_path, display_keys, executable_checksum,
    keys_for, log_path,
};

fn preference_row(
    id: &'static str,
    title: &'static str,
    detail: &'static str,
    checked: bool,
    enabled: bool,
    preference: NotificationPreference,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            Checkbox::new(id)
                .checked(checked)
                .label(title)
                .accessibility_label(title)
                .disabled(!enabled)
                .on_change(cx.listener(move |this, checked, _, cx| {
                    this.set_notification_preference(preference, *checked, cx);
                })),
        )
        .child(div().text_xs().text_color(palette.muted).child(detail))
        .into_any_element()
}

fn option_row<T: Copy + PartialEq + 'static>(
    title: &'static str,
    detail: &'static str,
    current: T,
    options: &[(T, &str)],
    set: fn(&mut KoyoApp, T, &mut Context<KoyoApp>),
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(div().text_xs().text_color(palette.muted).child(detail))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .children(options.iter().enumerate().map(|(index, (value, label))| {
                    let value = *value;
                    Button::new((title, index))
                        .compact()
                        .label(*label)
                        .when(current == value, |this| this.primary())
                        .when(current != value, |this| this.ghost())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            set(this, value, cx);
                        }))
                })),
        )
        .into_any_element()
}

/// Small palette sample for a theme row: the background fills the card, the
/// sidebar marks the rail, and the strip previews the action gradient.
fn theme_preview(choice: ThemeChoice, palette: &Palette) -> AnyElement {
    let [background, sidebar] = choice.preview_colors();
    let [from, to] = choice.preview_gradient();
    v_flex()
        .w(px(44.0))
        .h(px(28.0))
        .flex_none()
        .overflow_hidden()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(background)
        .child(
            h_flex()
                .flex_1()
                .min_h(px(0.0))
                .child(div().w(px(10.0)).h_full().bg(sidebar)),
        )
        .child(div().w_full().h(px(3.0)).bg(linear_gradient(
            135.0,
            linear_color_stop(from, 0.0),
            linear_color_stop(to, 1.0),
        )))
        .into_any_element()
}

fn category_row(
    app: &KoyoApp,
    section: SettingsSection,
    index: usize,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let selected = app.settings.section == section;
    div()
        .id(("settings-category", index))
        .w_full()
        .h(px(34.0))
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(if selected {
            palette.ring
        } else {
            palette.sidebar
        })
        .when(selected, |this| this.bg(palette.selection))
        .when(!selected, |this| {
            this.hover(|style| style.bg(palette.panel_alt))
        })
        .cursor_pointer()
        .text_sm()
        .text_color(if selected {
            palette.accent
        } else {
            palette.foreground
        })
        .when(selected, |this| this.font_weight(FontWeight::SEMIBOLD))
        .track_focus(&control_focus(
            SETTINGS_FOCUS_SCOPE,
            format!("settings-section-{index}"),
            cx,
        ))
        .tab_stop(true)
        .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
        .aria_label(format!("{} settings", section.label()))
        .aria_selected(selected)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            if is_activation_key(event) {
                cx.stop_propagation();
                this.set_settings_section(section, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.set_settings_section(section, cx);
        }))
        .child(div().flex_1().child(section.label()))
        .when(selected, |this| {
            this.child(Icon::new(IconName::Check).with_size(Size::Small))
        })
        .into_any_element()
}

fn theme_row(
    app: &KoyoApp,
    choice: ThemeChoice,
    index: usize,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let selected = app.settings.theme_choice == choice;
    div()
        .id(("settings-theme", index))
        .w_full()
        .flex()
        .items_center()
        .gap_3()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(if selected {
            palette.ring
        } else {
            palette.background
        })
        .when(selected, |this| this.bg(palette.selection))
        .when(!selected, |this| {
            this.hover(|style| style.bg(palette.panel_alt))
        })
        .cursor_pointer()
        .track_focus(&control_focus(
            SETTINGS_FOCUS_SCOPE,
            format!("settings-theme-{index}"),
            cx,
        ))
        .tab_stop(true)
        .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
        .aria_label(format!("{} theme", choice.label()))
        .aria_selected(selected)
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            if is_activation_key(event) {
                cx.stop_propagation();
                this.set_theme(choice, cx);
            }
        }))
        .on_click(cx.listener(move |this, _, _, cx| {
            this.set_theme(choice, cx);
        }))
        .child(theme_preview(choice, palette))
        .child(
            v_flex()
                .flex_1()
                .min_w(px(0.0))
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .text_color(palette.foreground)
                        .child(choice.label()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(choice.description()),
                ),
        )
        .when(selected, |this| {
            this.child(
                Icon::new(IconName::Check)
                    .with_size(Size::Small)
                    .text_color(palette.accent),
            )
        })
        .into_any_element()
}

fn appearance_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    v_flex()
        .gap_3()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Theme"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Applies immediately. Koyo remembers your pick on this device."),
                ),
        )
        .children(
            ThemeChoice::ALL
                .into_iter()
                .enumerate()
                .map(|(index, choice)| theme_row(app, choice, index, palette, cx)),
        )
        .into_any_element()
}

fn data_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    v_flex()
        .gap_4()
        .child(option_row(
            "Table page size",
            "Rows loaded per page in newly opened table tabs.",
            app.settings.page_limit,
            &[(50, "50"), (100, "100"), (200, "200")],
            KoyoApp::set_page_limit,
            palette,
            cx,
        ))
        .child(option_row(
            "Query timeout",
            "Cancel a running query after this duration.",
            app.settings.query_timeout_secs,
            &[
                (60, "1 min"),
                (300, "5 min"),
                (600, "10 min"),
                (1800, "30 min"),
            ],
            KoyoApp::set_query_timeout_secs,
            palette,
            cx,
        ))
        .child(option_row(
            "Query history",
            "Newest distinct SQL statements kept. Lowering this trims history now.",
            app.settings.history_limit,
            &[(50, "50"), (100, "100"), (250, "250"), (500, "500")],
            KoyoApp::set_history_limit,
            palette,
            cx,
        ))
        .into_any_element()
}

fn shortcuts_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    v_flex()
        .gap_2()
        .child(div().text_xs().text_color(palette.muted).child(
            "Click Change, then press the new keys. Escape cancels. Reset restores the default. Koyo, editor, and system shortcuts cannot overlap.",
        ))
        .when(!app.settings.shortcut_error.is_empty(), |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(app.settings.shortcut_error.clone()),
            )
        })
        .children(SHORTCUTS.iter().enumerate().map(|(index, spec)| {
            let keys = keys_for(&app.settings.shortcuts, spec);
            let capturing = app.settings.shortcut_capture == Some(spec.id);
            let changed = app.settings.shortcuts.contains_key(spec.id);
            h_flex()
                .id(("shortcut-row", index))
                .items_center()
                .gap_3()
                .min_h(px(34.0))
                .py_1()
                .border_b_1()
                .border_color(palette.border)
                .child(div().flex_1().min_w(px(0.0)).text_sm().child(spec.label))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_center()
                        .text_xs()
                        .font_family(mono.clone())
                        .text_color(if capturing {
                            palette.warning
                        } else {
                            palette.muted
                        })
                        .child(if capturing {
                            "Press keys...".to_string()
                        } else {
                            display_keys(keys)
                        }),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w(px(0.0))
                        .items_center()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new(("shortcut-change", index))
                                .secondary()
                                .compact()
                                .label(if capturing { "Listening" } else { "Change" })
                                .disabled(capturing)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.begin_shortcut_capture(spec.id, window, cx);
                                })),
                        )
                        .child(
                            Button::new(("shortcut-reset", index))
                                .ghost()
                                .compact()
                                .label("Reset")
                                .disabled(!changed)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.reset_shortcut(spec.id, cx);
                                })),
                        ),
                )
        }))
        .into_any_element()
}

fn notifications_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    let notifications = &app.settings.notifications;
    let categories = notifications.enabled;
    v_flex()
        .gap_3()
        .child(preference_row(
            "notify-enabled",
            "Show in-app notifications",
            "A short toast in the corner. Turn this off to silence every event.",
            notifications.enabled,
            true,
            NotificationPreference::Enabled,
            palette,
            cx,
        ))
        .child(
            v_flex()
                .gap_3()
                .when(!categories, |this| this.opacity(0.55))
                .child(preference_row(
                    "notify-connections",
                    "Connection changes",
                    "Connected, disconnected, connection lost, and reconnects.",
                    notifications.connections,
                    categories,
                    NotificationPreference::Connections,
                    palette,
                    cx,
                ))
                .child(preference_row(
                    "notify-queries",
                    "Query completion",
                    "Finished queries and query failures. Off by default to avoid noise.",
                    notifications.queries,
                    categories,
                    NotificationPreference::Queries,
                    palette,
                    cx,
                ))
                .child(preference_row(
                    "notify-data",
                    "Table edits",
                    "Applied row changes and failed saves.",
                    notifications.data,
                    categories,
                    NotificationPreference::Data,
                    palette,
                    cx,
                ))
                .child(preference_row(
                    "notify-exports",
                    "CSV exports",
                    "Export started, export ready, and export failures.",
                    notifications.exports,
                    categories,
                    NotificationPreference::Exports,
                    palette,
                    cx,
                )),
        )
        .into_any_element()
}

fn copyable_value_row(
    label: &'static str,
    id: &'static str,
    value: String,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    v_flex()
        .w_full()
        .gap_1()
        .child(div().text_xs().text_color(palette.muted).child(label))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .font_family(mono)
                        .text_xs()
                        .whitespace_normal()
                        .child(value.clone()),
                )
                .child(
                    Button::new(id)
                        .ghost()
                        .compact()
                        .label("Copy")
                        .on_click(cx.listener(move |_, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(value.clone()));
                        })),
                ),
        )
        .into_any_element()
}

fn bridge_tool_row_content(
    name: &'static str,
    detail: &'static str,
    dangerous: bool,
    checked: bool,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
    on_change: impl Fn(&mut KoyoApp, bool, &mut Context<KoyoApp>) + 'static,
) -> AnyElement {
    v_flex()
        .gap_1()
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(
                    Checkbox::new(name)
                        .checked(checked)
                        .label(name)
                        .accessibility_label(name)
                        .on_change(cx.listener(move |this, checked, _, cx| {
                            on_change(this, *checked, cx);
                        })),
                )
                .when(dangerous, |this| {
                    this.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .border_1()
                            .border_color(palette.danger)
                            .text_xs()
                            .text_color(palette.danger)
                            .child("Dangerous"),
                    )
                }),
        )
        .child(
            div()
                .text_xs()
                .text_color(if dangerous {
                    palette.danger
                } else {
                    palette.muted
                })
                .child(detail),
        )
        .into_any_element()
}

fn bridge_tool_row(
    tool: AgentBridgeTool,
    checked: bool,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    bridge_tool_row_content(
        tool.name(),
        tool.detail(),
        tool.dangerous(),
        checked,
        palette,
        cx,
        move |this, checked, cx| this.set_agent_bridge_tool(tool, checked, cx),
    )
}

fn bridge_connection_tool_row(
    tool: BridgeConnectionTool,
    checked: bool,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    bridge_tool_row_content(
        tool.name(),
        tool.detail(),
        tool.dangerous(),
        checked,
        palette,
        cx,
        move |this, checked, cx| this.set_agent_bridge_connection_tool(tool, checked, cx),
    )
}

fn agent_bridge_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    let bridge = &app.agent_bridge;
    let non_dangerous_tools = AgentBridgeTool::ALL
        .into_iter()
        .filter(|tool| !tool.dangerous())
        .map(|tool| bridge_tool_row(tool, bridge.tools.allows(tool), palette, cx))
        .collect::<Vec<_>>();
    let non_dangerous_connections = BridgeConnectionTool::ALL
        .into_iter()
        .filter(|tool| !tool.dangerous())
        .map(|tool| {
            bridge_connection_tool_row(tool, bridge.tools.allows_connection(tool), palette, cx)
        })
        .collect::<Vec<_>>();
    let dangerous_tools = AgentBridgeTool::ALL
        .into_iter()
        .filter(|tool| tool.dangerous())
        .map(|tool| bridge_tool_row(tool, bridge.tools.allows(tool), palette, cx))
        .collect::<Vec<_>>();
    let dangerous_connections = BridgeConnectionTool::ALL
        .into_iter()
        .filter(|tool| tool.dangerous())
        .map(|tool| {
            bridge_connection_tool_row(tool, bridge.tools.allows_connection(tool), palette, cx)
        })
        .collect::<Vec<_>>();
    v_flex()
        .gap_4()
        .child(
            v_flex()
                .gap_1()
                .child(
                    Checkbox::new("agent-bridge-enabled")
                        .checked(bridge.enabled)
                        .label("Enable Agent Bridge")
                        .accessibility_label("Enable Agent Bridge")
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.set_agent_bridge_enabled(*checked, cx);
                        })),
                )
                .child(div().text_xs().text_color(palette.muted).child(
                    "Off by default. Runs a loopback-only MCP server for the active connection using the tools and token below. Read-only schema and connection-search tools are on by default; dangerous tools that read rows, run SQL, or connect and disconnect saved profiles are off and require confirmation to enable.",
                )),
        )
        .when(!bridge.enabled && bridge.error.is_none(), |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child("Agent Bridge is off. No listener is running."),
            )
        })
        .when_some(bridge.error.clone(), |this, error| {
            this.child(div().text_xs().text_color(palette.danger).child(error))
        })
        .child(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!(
                            "Exposed tools ({} of {})",
                            bridge.tools.enabled_count(),
                            AgentBridgeTools::total_count()
                        )),
                )
                .child(div().text_xs().text_color(palette.muted).child(
                    "Unchecked tools are hidden from tools/list and rejected by tools/call. Changes apply to the running bridge immediately. Dangerous tools require confirmation before enabling.",
                ))
                .children(non_dangerous_tools)
                .children(non_dangerous_connections)
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.danger)
                        .child(format!(
                            "Dangerous tools ({} of {})",
                            bridge.tools.dangerous_enabled_count(),
                            AgentBridgeTools::dangerous_count()
                        )),
                )
                .child(div().text_xs().text_color(palette.muted).child(
                    "Off by default. These tools read row data, run SQL, or open and close saved connections. Enabling one asks for confirmation.",
                ))
                .children(dangerous_tools)
                .children(dangerous_connections),
        )
        .child(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Bearer token"),
                )
                .child(div().text_xs().text_color(palette.muted).child(
                    "Stored encrypted in state.enc. Clients send it as `Authorization: Bearer <token>`.",
                ))
                .when(!bridge.token.is_empty(), |this| {
                    this.child(copyable_value_row(
                        "Current token",
                        "copy-agent-bridge-token",
                        bridge.token.clone(),
                        palette,
                        cx,
                    ))
                })
                .when(bridge.token.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child("No token generated yet. Generate one now, or enabling Agent Bridge will generate one for you."),
                    )
                })
                .child(
                    Button::new("agent-bridge-generate-token")
                        .secondary()
                        .compact()
                        .label(if bridge.token.is_empty() {
                            "Generate token"
                        } else {
                            "Generate new token"
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.generate_agent_bridge_token(cx);
                        })),
                )
                .when(!bridge.token.is_empty(), |this| {
                    this.child(div().text_xs().text_color(palette.muted).child(
                        "Generating a new token immediately invalidates clients using the old one.",
                    ))
                }),
        )
        .when(bridge.enabled, |this| {
            this.when_some(bridge.endpoint.clone(), |this, endpoint| {
                this.child(copyable_value_row(
                    "MCP endpoint",
                    "copy-agent-bridge-endpoint",
                    endpoint,
                    palette,
                    cx,
                ))
            })
            .child(
                div()
                    .text_xs()
                    .text_color(palette.muted)
                    .child("Add the endpoint to your editor's MCP settings and send the bearer token with each request."),
            )
        })
        .into_any_element()
}

fn connections_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    let ttl_secs = app.settings.idle_pool_ttl_secs;
    let ttl_label = if ttl_secs < 60 {
        format!("{ttl_secs} seconds")
    } else {
        format!("{} minutes", ttl_secs / 60)
    };
    v_flex()
        .gap_3()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Connections without tabs"),
        )
        .child(div().text_xs().text_color(palette.muted).child(format!(
            "{} connection{} without a tab. Up to {} stay open and close after {} without use.",
            app.workspace.parked_connections.len(),
            if app.workspace.parked_connections.len() == 1 {
                ""
            } else {
                "s"
            },
            app.settings.idle_pool_size,
            ttl_label,
        )))
        .child(
            Button::new("disconnect-idle")
                .secondary()
                .compact()
                .label("Disconnect unused")
                .disabled(app.workspace.parked_connections.is_empty())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.disconnect_idle_connections(cx);
                })),
        )
        .into_any_element()
}

fn about_body(app: &KoyoApp, palette: &Palette, cx: &mut Context<KoyoApp>) -> AnyElement {
    let checksum = executable_checksum();
    let log_path = log_path();
    let config_path = config_path();
    let mono = cx.theme().mono_font_family.clone();
    let update = &app.settings.update;

    let info_row = |label: &'static str, value: String, copy: Option<String>| {
        v_flex()
            .w_full()
            .gap_1()
            .child(div().text_xs().text_color(palette.muted).child(label))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .font_family(mono.clone())
                            .text_xs()
                            .whitespace_normal()
                            .child(value),
                    )
                    .when_some(copy, |this, copy| {
                        this.child(
                            Button::new(SharedString::from(format!("copy-about-{label}")))
                                .ghost()
                                .compact()
                                .label("Copy")
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                                })),
                        )
                    }),
            )
    };

    v_flex()
        .gap_4()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(NAME),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Native database client for PostgreSQL, SQLite, MySQL, MariaDB, SQL Server, Oracle, and Cloudflare D1."),
                ),
        )
        .child(info_row("Version", VERSION.to_string(), None))
        .child(
            v_flex()
                .w_full()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Updates"),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Check the GitHub release feed. Downloads are verified against SHA256SUMS."),
                )
                .when(!update.message.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.success)
                            .child(update.message.clone()),
                    )
                })
                .when(!update.error.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.danger)
                            .child(update.error.clone()),
                    )
                })
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("check-updates")
                                .secondary()
                                .label(if update.checking {
                                    "Checking..."
                                } else {
                                    "Check for updates"
                                })
                                .loading(update.checking)
                                .disabled(update.checking || update.downloading)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.check_for_updates(cx);
                                })),
                        )
                        .when(update.available(), |this| {
                            this.child(
                                Button::new("install-update")
                                    .primary()
                                    .label(if update.downloading {
                                        "Downloading..."
                                    } else if update.installable() {
                                        "Download and install"
                                    } else {
                                        "Open release page"
                                    })
                                    .loading(update.downloading)
                                    .disabled(update.downloading)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.download_update(cx);
                                    })),
                            )
                        }),
                ),
        )
        .child(info_row(
            "Executable SHA-256",
            checksum.clone(),
            Some(checksum),
        ))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child("Compare this with the koyo-* binary line in the release SHA256SUMS."),
        )
        .child(info_row(
            "Log file",
            log_path.display().to_string(),
            Some(log_path.display().to_string()),
        ))
        .child(info_row(
            "Config directory",
            config_path.display().to_string(),
            Some(config_path.display().to_string()),
        ))
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .child("Errors and panics append here. The log rotates to koyo.log.1 at 5 MB."),
        )
        .into_any_element()
}

pub(super) fn render_settings(
    app: &KoyoApp,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let section = app.settings.section;
    let body = match section {
        SettingsSection::Appearance => appearance_body(app, palette, cx),
        SettingsSection::Data => data_body(app, palette, cx),
        SettingsSection::Shortcuts => shortcuts_body(app, palette, cx),
        SettingsSection::Notifications => notifications_body(app, palette, cx),
        SettingsSection::Connections => connections_body(app, palette, cx),
        SettingsSection::AgentBridge => agent_bridge_body(app, palette, cx),
        SettingsSection::About => about_body(app, palette, cx),
    };

    let sidebar = v_flex()
        .w(px(190.0))
        .h_full()
        .flex_none()
        .gap_1()
        .p_3()
        .bg(palette.sidebar_gradient)
        .border_r_1()
        .border_color(palette.sidebar_border)
        .child(
            div()
                .pb_2()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child("Settings"),
        )
        .children(
            SettingsSection::ALL
                .into_iter()
                .enumerate()
                .map(|(index, entry)| category_row(app, entry, index, palette, cx)),
        );

    let content = v_flex()
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .child(
            h_flex()
                .items_start()
                .justify_between()
                .gap_3()
                .px_5()
                .pt_4()
                .pb_3()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(section.label()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .child(section.description()),
                        ),
                )
                .child(
                    Button::new("settings-close")
                        .ghost()
                        .compact()
                        .icon(IconName::Close)
                        .accessibility_label("Close settings")
                        .tooltip("Close")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_settings(window, cx);
                        })),
                ),
        )
        .child(
            v_flex()
                .id("settings-body")
                .flex_1()
                .min_h(px(0.0))
                .gap_3()
                .px_5()
                .pb_4()
                .overflow_y_scroll()
                .child(body),
        )
        .child(
            h_flex()
                .justify_between()
                .items_center()
                .px_5()
                .py_3()
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Changes save automatically."),
                )
                .child(
                    Button::new("settings-done")
                        .primary()
                        .label("Done")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_settings(window, cx);
                        })),
                ),
        );

    h_flex()
        .id("settings-page")
        .flex_1()
        .min_w(px(0.0))
        .h_full()
        .overflow_hidden()
        .bg(palette.background)
        .track_focus(&app.settings.focus)
        .focus_trap("settings-focus-trap", &app.settings.focus)
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if let Some(action) = this.settings.shortcut_capture {
                if event.keystroke.key == "escape" {
                    this.cancel_shortcut_capture(cx);
                } else {
                    let keys = event.keystroke.unparse(cx.platform_info().os);
                    this.set_shortcut(action, keys, cx);
                }
                cx.stop_propagation();
            } else if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_settings(window, cx);
            }
        }))
        .child(sidebar)
        .child(content)
        .into_any_element()
}
