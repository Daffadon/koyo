use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::form::Field;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable, Size};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use gpui_kit::{InteractiveElement, StatefulInteractiveElement};
use koyo_core::models::{ConnectionProfile, Engine};

use super::sidebar::connections::contains_ignore_ascii_case;
use super::widgets::{
    SETTINGS_FOCUS_SCOPE, button_tooltip, input_box, keyboard_row, modal_header, render_modal,
    search_input,
};
use crate::app::{
    ConnectionDialog, ConnectionField, KoyoApp, PROFILE_COLORS, Palette, engine_label,
    profile_color_swatch, recency_rank,
};

const ENGINES: [Engine; 9] = [
    Engine::Postgres,
    Engine::Sqlite,
    Engine::Mysql,
    Engine::Mariadb,
    Engine::SqlServer,
    Engine::Oracle,
    Engine::D1,
    Engine::CockroachDb,
    Engine::ClickHouse,
];

// Official database marks, embedded at compile time. Every fill is
// `currentColor` so icons follow the button/row text color and theme.
const ICON_POSTGRES: &[u8] = include_bytes!("../../../assets/db-icons/postgresql.svg");
const ICON_SQLITE: &[u8] = include_bytes!("../../../assets/db-icons/sqlite.svg");
const ICON_MYSQL: &[u8] = include_bytes!("../../../assets/db-icons/mysql.svg");
const ICON_MARIADB: &[u8] = include_bytes!("../../../assets/db-icons/mariadb.svg");
const ICON_SQL_SERVER: &[u8] = include_bytes!("../../../assets/db-icons/sqlserver.svg");
const ICON_ORACLE: &[u8] = include_bytes!("../../../assets/db-icons/oracle.svg");
const ICON_CLICKHOUSE: &[u8] = include_bytes!("../../../assets/db-icons/clickhouse.svg");
const ICON_COCKROACH: &[u8] = include_bytes!("../../../assets/db-icons/cockroachdb.svg");

pub(super) fn engine_icon(engine: Engine) -> Icon {
    let svg = match engine {
        Engine::Postgres => ICON_POSTGRES,
        Engine::Sqlite => ICON_SQLITE,
        Engine::Mysql => ICON_MYSQL,
        Engine::Mariadb => ICON_MARIADB,
        Engine::SqlServer => ICON_SQL_SERVER,
        Engine::Oracle => ICON_ORACLE,
        Engine::D1 => return Icon::new(IconName::Globe),
        Engine::ClickHouse => ICON_CLICKHOUSE,
        Engine::CockroachDb => ICON_COCKROACH,
    };
    Icon::default().data(svg)
}

fn connection_field_shell(label: &'static str, error: Option<&str>) -> Field {
    let field = Field::new().w_full().label(label);
    match error {
        Some(error) => field.error(error.to_string()),
        None => field,
    }
}

fn connection_field(
    label: &'static str,
    input: &Entity<InputState>,
    disabled: bool,
    error: Option<&str>,
    palette: &Palette,
) -> Field {
    connection_field_shell(label, error).child(input_box(
        Input::new(input)
            .aria_label(label)
            .w_full()
            .disabled(disabled),
        palette,
    ))
}

enum SavedListEntry<'a> {
    Group {
        key: String,
        label: String,
        count: usize,
        collapsed: bool,
    },
    Profile {
        profile: &'a ConnectionProfile,
        index: usize,
    },
}

#[allow(clippy::too_many_arguments)]
fn saved_profile_card(
    app: &KoyoApp,
    dialog: &ConnectionDialog,
    profile: &ConnectionProfile,
    index: usize,
    search: &str,
    busy: bool,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let connect_id = profile.id;
    let edit_id = profile.id;
    let duplicate_id = profile.id;
    let delete_id = profile.id;
    let connected = app.profile_is_connected(profile);
    let connecting = app.profile_is_connecting(profile);
    let endpoint = if profile.engine.is_sqlite() {
        profile.sqlite_path.clone()
    } else if profile.engine.is_d1() {
        format!("D1 · {}", profile.database)
    } else {
        format!("{}@{}:{}", profile.username, profile.host, profile.port)
    };
    let database = if profile.engine.is_sqlite() {
        "SQLite file".to_string()
    } else if profile.engine.is_d1() {
        format!("Account: {}", profile.host)
    } else {
        format!("Database: {}", profile.database)
    };
    // The list is filtered by the selected engine tab; the label only helps
    // when search pulls in other engines.
    let show_engine = !search.is_empty() && profile.engine != dialog.engine;
    let row = v_flex()
        .id(("saved-profile", index))
        .gap_1()
        .px_3()
        .py_2()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .cursor_pointer()
        .hover(|style| style.bg(palette.panel))
        .when(dialog.editing == Some(profile.id), |this| {
            this.bg(palette.panel_alt)
        })
        .on_click(cx.listener(move |this, _, window, cx| {
            if busy {
                return;
            }
            this.edit_profile_in_dialog(edit_id, window, cx);
        }))
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .when_some(profile_color_swatch(&profile.color), |this, color| {
                    this.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(color))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(profile.name.clone()),
                )
                .when(profile.read_only, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.warning)
                            .child("RO"),
                    )
                })
                .when(show_engine, |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(engine_label(profile.engine)),
                    )
                })
                .child(button_tooltip(
                    Button::new(("profile-edit", index))
                        .ghost()
                        .compact()
                        .icon(IconName::Settings2)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.edit_profile_in_dialog(edit_id, window, cx);
                        })),
                    "Edit connection",
                ))
                .child(button_tooltip(
                    Button::new(("profile-duplicate", index))
                        .ghost()
                        .compact()
                        .icon(IconName::Copy)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.duplicate_profile_in_dialog(duplicate_id, window, cx);
                        })),
                    "Duplicate connection",
                ))
                .child(button_tooltip(
                    Button::new(("profile-delete", index))
                        .ghost()
                        .compact()
                        .icon(IconName::Delete)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.delete_profile(delete_id, window, cx);
                        })),
                    "Remove connection",
                )),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .whitespace_normal()
                .child(endpoint),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .whitespace_normal()
                .child(database),
        )
        .child(
            h_flex().justify_end().child(
                Button::new(("profile-connect", index))
                    .primary()
                    .when(connected || connecting, |this| this.secondary())
                    .compact()
                    .icon(if connected {
                        IconName::CircleCheck
                    } else {
                        IconName::Globe
                    })
                    .label(if connecting {
                        "Connecting..."
                    } else if connected {
                        "Connected"
                    } else {
                        "Connect"
                    })
                    .loading(connecting)
                    .disabled(busy || connected || connecting)
                    .tooltip(if connected {
                        "This connection is already active."
                    } else {
                        "Connect to this saved profile."
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.connect_from_dialog(connect_id, window, cx);
                    })),
            ),
        );
    keyboard_row(
        row,
        SETTINGS_FOCUS_SCOPE,
        SharedString::from(format!("saved-profile-{index}")),
        palette,
        cx,
        move |this, window, cx| {
            if !busy {
                this.edit_profile_in_dialog(edit_id, window, cx);
            }
        },
    )
    .into_any_element()
}

pub(super) fn render_dialog(
    app: &KoyoApp,
    dialog: &ConnectionDialog,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let busy = dialog.busy;
    let testing = busy && dialog.test_abort.is_some();
    let saving = busy && dialog.test_abort.is_none();
    let search = app
        .workspace
        .profile_filter
        .read(cx)
        .value()
        .trim()
        .to_lowercase();
    let matches_search = |value: &str| {
        if value.is_ascii() {
            contains_ignore_ascii_case(value, &search)
        } else {
            value.to_lowercase().contains(&search)
        }
    };
    let mut visible = app
        .profiles
        .iter()
        .filter(|profile| {
            if search.is_empty() {
                profile.engine == dialog.engine
            } else {
                matches_search(&profile.name)
                    || matches_search(&profile.group)
                    || matches_search(&profile.host)
                    || matches_search(&profile.database)
                    || matches_search(&profile.username)
                    || matches_search(&profile.sqlite_path)
            }
        })
        .collect::<Vec<_>>();
    visible.sort_by_cached_key(|profile| recency_rank(&app.settings.recent_profiles, profile.id));
    let editing_name = dialog
        .editing
        .and_then(|id| app.profiles.iter().find(|profile| profile.id == id))
        .map(|profile| profile.name.clone());
    let has_groups = visible
        .iter()
        .any(|profile| !profile.group.trim().is_empty());
    let mut saved_entries = Vec::new();
    if has_groups {
        let mut row_index = 0usize;
        for (key, label, profiles) in
            crate::app::group_items(visible.iter().copied(), |profile| profile.group.as_str())
        {
            let collapsed = dialog.collapsed_groups.contains(&key);
            saved_entries.push(SavedListEntry::Group {
                key,
                label,
                count: profiles.len(),
                collapsed,
            });
            if !collapsed {
                for profile in profiles {
                    saved_entries.push(SavedListEntry::Profile {
                        profile,
                        index: row_index,
                    });
                    row_index += 1;
                }
            }
        }
    } else {
        for (index, profile) in visible.iter().enumerate() {
            saved_entries.push(SavedListEntry::Profile {
                profile: *profile,
                index,
            });
        }
    }

    let engine_picker =
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(ENGINES.iter().enumerate().map(|(index, engine)| {
                let engine = *engine;
                Button::new(("engine-choice", index))
                    .compact()
                    .icon(engine_icon(engine))
                    .label(engine_label(engine))
                    .when(engine == dialog.engine, |this| this.primary())
                    .when(engine != dialog.engine, |this| this.ghost())
                    .disabled(busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_engine(engine, window, cx);
                    }))
            }));

    let saved = v_flex()
        .w(px(350.0))
        .h_full()
        .flex_shrink_0()
        .border_r_1()
        .border_color(palette.border)
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .px_4()
                .py_3()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.muted)
                        .child("SAVED CONNECTIONS"),
                )
                .child(
                    div()
                        .px_2()
                        .py_1()
                        .rounded_full()
                        .bg(palette.panel)
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{}", visible.len())),
                ),
        )
        .child(
            v_flex()
                .gap_1()
                .px_2()
                .pb_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Search saved connections"),
                )
                .child(search_input(
                    &app.workspace.profile_filter,
                    "Search saved connections",
                    palette,
                )),
        )
        .child(
            v_flex()
                .id("saved-profiles")
                .flex_1()
                .overflow_y_scroll()
                .p_2()
                .gap_1()
                .when(visible.is_empty(), |this| {
                    this.child(div().p_3().text_xs().text_color(palette.muted).child(
                        if search.is_empty() {
                            format!("No saved {} connections yet.", engine_label(dialog.engine))
                        } else {
                            format!("No saved connections match \"{search}\".")
                        },
                    ))
                })
                .children(saved_entries.into_iter().map(|entry| match entry {
                    SavedListEntry::Group {
                        key,
                        label,
                        count,
                        collapsed,
                    } => {
                        let toggle_key = key.clone();
                        let row_key = SharedString::from(format!("saved-group-{key}"));
                        let header = h_flex()
                            .id(row_key.clone())
                            .items_center()
                            .gap_1()
                            .px_2()
                            .pt_2()
                            .pb_1()
                            .cursor_pointer()
                            .hover(|style| style.bg(palette.panel))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_group_collapsed(toggle_key.clone(), cx);
                            }))
                            .child(
                                Icon::new(if collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .with_size(Size::Small)
                                .text_color(palette.muted),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(palette.muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(palette.muted)
                                    .child(format!("{count}")),
                            );
                        keyboard_row(
                            header,
                            SETTINGS_FOCUS_SCOPE,
                            row_key,
                            palette,
                            cx,
                            move |this, _, cx| {
                                this.toggle_group_collapsed(key.clone(), cx);
                            },
                        )
                        .into_any_element()
                    }
                    SavedListEntry::Profile { profile, index } => {
                        saved_profile_card(app, dialog, profile, index, &search, busy, palette, cx)
                    }
                })),
        )
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .px_4()
                .py_3()
                .border_t_1()
                .border_color(palette.border)
                .child(
                    Icon::new(IconName::CircleCheck)
                        .with_size(Size::Small)
                        .text_color(palette.success),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child("Passwords stay in the operating-system credential store."),
                ),
        );

    let form =
        v_flex()
            .id("connection-form")
            .flex_1()
            .h_full()
            .overflow_y_scroll()
            .p_4()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(
                        if dialog.editing.is_some() {
                            "Edit connection"
                        } else {
                            "New connection"
                        },
                    ))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .when_some(editing_name, |this, name| {
                                this.child(div().text_xs().text_color(palette.muted).child(name))
                            })
                            .when(dialog.editing.is_some(), |this| {
                                this.child(
                                    Button::new("dialog-new-connection")
                                        .secondary()
                                        .compact()
                                        .icon(IconName::Plus)
                                        .label("New connection")
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.new_profile_in_dialog(window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            .child(connection_field(
                "Connection name",
                &dialog.name,
                busy,
                dialog.field_error(ConnectionField::Name),
                palette,
            ))
            .child(
                connection_field("Group (optional)", &dialog.group, busy, None, palette).description(
                    "Group related connections into folders, for example Project A.",
                ),
            )
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child("Connection color"),
                    )
                    .child(
                        h_flex().items_center().gap_2().child(
                            Button::new("profile-color-none")
                                .compact()
                                .when(dialog.color.is_empty(), |this| this.primary())
                                .when(!dialog.color.is_empty(), |this| this.ghost())
                                .label("None")
                                .disabled(busy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_dialog_color("", cx);
                                })),
                        )
                        .children(PROFILE_COLORS.iter().map(|(value, label)| {
                            let value = *value;
                            Button::new(SharedString::from(format!("profile-color-{value}")))
                                .compact()
                                .when(dialog.color == value, |this| this.primary())
                                .when(dialog.color != value, |this| this.ghost())
                                .label(*label)
                                .disabled(busy)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_dialog_color(value, cx);
                                }))
                        })),
                    )
                    .child(
                        Checkbox::new("profile-read-only")
                            .checked(dialog.read_only)
                            .label("Read-only connection (block writes, scripts, and table edits)")
                            .disabled(busy)
                            .on_change(cx.listener(|this, checked, _, cx| {
                                this.set_dialog_read_only(*checked, cx);
                            })),
                    )
                    .when(dialog.read_only, |this| {
                        this.child(div().text_xs().text_color(palette.warning).child(
                            "Only read-only SELECT queries can run. Writes and staged table edits are refused.",
                        ))
                    }),
            )
            .when(
                dialog.engine != Engine::Sqlite && !dialog.engine.is_d1(),
                |this| {
                    this.child(
                        connection_field(
                            "Connection URL (optional)",
                            &dialog.url,
                            busy,
                            dialog.field_error(ConnectionField::Url),
                            palette,
                        )
                        .description(
                            "Paste a postgres://, mysql://, mariadb://, sqlserver://, oracle://, clickhouse://, or cockroachdb:// URL. It overrides the fields below.",
                        ),
                    )
                },
            )
            .when(dialog.engine == Engine::Sqlite, |this| {
                this.child(
                    connection_field_shell(
                        "Database file",
                        dialog.field_error(ConnectionField::SqlitePath),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div().flex_1().min_w(px(0.0)).child(input_box(
                                    Input::new(&dialog.sqlite_path)
                                        .aria_label("Database file")
                                        .w_full()
                                        .disabled(busy),
                                    palette,
                                )),
                            )
                            .child(
                                Button::new("browse-sqlite")
                                    .secondary()
                                    .label("Browse")
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.browse_sqlite(window, cx);
                                    })),
                            ),
                    ),
                )
            })
            .when(dialog.engine.is_d1(), |this| {
                this.child(connection_field(
                    "Account ID",
                    &dialog.host,
                    busy,
                    dialog.field_error(ConnectionField::Host),
                    palette,
                ))
                .child(connection_field(
                    "Database ID",
                    &dialog.database,
                    busy,
                    dialog.field_error(ConnectionField::Database),
                    palette,
                ))
                .child(
                    connection_field_shell(
                        "API token",
                        dialog.field_error(ConnectionField::Password),
                    )
                    .description(
                        "Needs D1 read and edit permission. Stored in the operating-system credential store.",
                    )
                    .child(input_box(
                        Input::new(&dialog.password)
                            .aria_label("API token")
                            .w_full()
                            .disabled(busy),
                        palette,
                    )),
                )
                .child(div().text_xs().text_color(palette.warning).child(
                    "D1 tables open read-only. Run INSERT, UPDATE, and DELETE from the SQL tab.",
                ))
            })
            .when(
                dialog.engine != Engine::Sqlite && !dialog.engine.is_d1(),
                |this| {
                this.child(
                    h_flex()
                        .items_start()
                        .gap_3()
                        .child(div().flex_1().min_w(px(0.0)).child(connection_field(
                            "Host",
                            &dialog.host,
                            busy,
                            dialog.field_error(ConnectionField::Host),
                            palette,
                        )))
                        .child(div().w(px(120.0)).child(connection_field(
                            "Port",
                            &dialog.port,
                            busy,
                            dialog.field_error(ConnectionField::Port),
                            palette,
                        ))),
                )
                .child(
                    h_flex()
                        .items_start()
                        .gap_3()
                        .child(div().flex_1().min_w(px(0.0)).child(connection_field(
                            if dialog.engine == Engine::Oracle {
                                "Service name"
                            } else {
                                "Database"
                            },
                            &dialog.database,
                            busy,
                            dialog.field_error(ConnectionField::Database),
                            palette,
                        )))
                        .child(div().flex_1().min_w(px(0.0)).child(connection_field(
                            "Username",
                            &dialog.username,
                            busy,
                            dialog.field_error(ConnectionField::Username),
                            palette,
                        ))),
                )
                .child(
                    connection_field_shell(
                        "Password",
                        dialog.field_error(ConnectionField::Password),
                    )
                    .description(if dialog.editing.is_some() {
                        "Blank keeps the saved password while the connection target stays the same."
                    } else {
                        "Can be blank for passwordless authentication."
                    })
                    .child(input_box(
                        Input::new(&dialog.password)
                            .aria_label("Password")
                            .w_full()
                            .disabled(busy),
                        palette,
                    )),
                )
                .child(
                    Checkbox::new("disable-tls")
                        .checked(dialog.ssl_disable)
                        .label("Disable TLS (trusted local connections only)")
                        .disabled(busy)
                        .on_change(cx.listener(|this, checked, _, cx| {
                            this.set_ssl_disable(*checked, cx);
                        })),
                )
                .when(dialog.ssl_disable, |this| {
                    this.child(div().text_xs().text_color(palette.warning).child(
                        "Traffic will not be encrypted. Use only on trusted local networks.",
                    ))
                })
            })
            .when(
                !dialog.error.is_empty() && dialog.error_field.is_none(),
                |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(palette.danger)
                            .child(dialog.error.clone()),
                    )
                },
            )
            .when_some(dialog.test_result.clone(), |this, (success, message)| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(if success {
                            palette.success
                        } else {
                            palette.danger
                        })
                        .child(message),
                )
            })
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .pt_2()
                    .child(
                        Button::new("dialog-cancel")
                            .secondary()
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_connection_dialog(window, cx);
                            })),
                    )
                    .child(
                        Button::new("dialog-test")
                            .outline()
                            .label(if testing {
                                "Testing..."
                            } else {
                                "Test connection"
                            })
                            .loading(testing)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.test_dialog_connection(window, cx);
                            })),
                    )
                    .child(
                        Button::new("dialog-save")
                            .primary()
                            .label(if saving {
                                "Connecting..."
                            } else {
                                "Save and connect"
                            })
                            .loading(saving)
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save_dialog(window, cx);
                            })),
                    ),
            );

    let header = modal_header(
        "Connections",
        "Choose a saved profile or add a database.",
        false,
        palette,
        Button::new("dialog-close")
            .ghost()
            .compact()
            .icon(IconName::Close)
            .accessibility_label("Close connection dialog")
            .tooltip("Close")
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_connection_dialog(window, cx);
            }))
            .into_any_element(),
    );
    let engine_row = div()
        .px_5()
        .py_3()
        .border_b_1()
        .border_color(palette.border)
        .child(engine_picker);

    render_modal(
        "connection-overlay",
        "connection-backdrop",
        palette,
        cx,
        |this: &mut KoyoApp, window: &mut Window, cx: &mut Context<KoyoApp>| {
            this.close_connection_dialog(window, cx)
        },
        |overlay| overlay,
        |card| {
            card.w(px(980.0))
                .h(px(660.0))
                .max_h(relative(0.92))
                .child(header)
                .child(engine_row)
                .child(h_flex().flex_1().min_h(px(0.0)).child(saved).child(form))
        },
    )
}
