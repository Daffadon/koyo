use gpui_kit::component::input::InputState;
use gpui_kit::*;
use koyo_core::models::Engine;

use crate::app::{ConnectionDialog, Tab};

pub(crate) const PROFILE_COLORS: [(&str, &str); 5] = [
    ("red", "Red"),
    ("amber", "Amber"),
    ("green", "Green"),
    ("blue", "Blue"),
    ("purple", "Purple"),
];

pub(crate) fn profile_color_swatch(color: &str) -> Option<gpui_kit::Hsla> {
    match color.trim().to_ascii_lowercase().as_str() {
        "red" => Some(gpui_kit::rgb(0xE5484D).into()),
        "amber" => Some(gpui_kit::rgb(0xF5A524).into()),
        "green" => Some(gpui_kit::rgb(0x30A46C).into()),
        "blue" => Some(gpui_kit::rgb(0x3E8BFF).into()),
        "purple" => Some(gpui_kit::rgb(0x8E4EC6).into()),
        _ => None,
    }
}

pub(crate) fn set_input(
    input: &Entity<InputState>,
    value: &str,
    window: &mut Window,
    cx: &mut App,
) {
    input.update(cx, |input, cx| {
        input.set_value(value.to_string(), window, cx);
    });
}

fn set_placeholder(input: &Entity<InputState>, value: &str, window: &mut Window, cx: &mut App) {
    input.update(cx, |input, cx| {
        input.set_placeholder(value, window, cx);
    });
}

pub(crate) fn apply_defaults(
    dialog: &mut ConnectionDialog,
    engine: Engine,
    window: &mut Window,
    cx: &mut App,
) {
    let (host, port, database, database_placeholder, username, tls_disabled, sqlite_path) =
        match engine {
            Engine::Postgres => (
                "localhost",
                5432,
                "postgres",
                "postgres",
                "postgres",
                false,
                "",
            ),
            Engine::Mysql | Engine::Mariadb => {
                ("localhost", 3306, "", "database name", "root", false, "")
            }
            Engine::SqlServer => (
                "localhost",
                1433,
                "master",
                "database name",
                "sa",
                false,
                "",
            ),
            Engine::Oracle => (
                "localhost",
                1521,
                "FREEPDB1",
                "service name",
                "system",
                false,
                "",
            ),
            Engine::Sqlite => ("", 0, "", "database name", "", true, ""),
            Engine::D1 => ("", 0, "", "database ID", "", false, ""),
            Engine::ClickHouse => (
                "localhost",
                8123,
                "default",
                "database name",
                "default",
                true,
                "",
            ),
            Engine::CockroachDb => (
                "localhost",
                26257,
                "defaultdb",
                "database name",
                "root",
                false,
                "",
            ),
        };
    set_input(&dialog.url, "", window, cx);
    set_input(&dialog.host, host, window, cx);
    set_input(&dialog.port, &port.to_string(), window, cx);
    set_placeholder(&dialog.port, &port.to_string(), window, cx);
    set_input(&dialog.database, database, window, cx);
    set_placeholder(&dialog.database, database_placeholder, window, cx);
    set_input(&dialog.username, username, window, cx);
    set_input(&dialog.sqlite_path, sqlite_path, window, cx);
    set_input(&dialog.password, "", window, cx);
    dialog.ssl_disable = tls_disabled;
    if engine.is_d1() {
        set_placeholder(&dialog.host, "Account ID", window, cx);
        set_placeholder(&dialog.password, "API token", window, cx);
    } else {
        set_placeholder(&dialog.host, "localhost", window, cx);
        set_placeholder(&dialog.password, "Password", window, cx);
    }
}

pub(crate) fn this_notice(tab: &mut Tab, message: impl Into<String>) {
    tab.notice = message.into();
}
