use std::ops::Range;

use gpui_kit::*;
use koyo_core::models::{ConnectionProfile, Engine, QueryOutput, QueryResultSet, SchemaObjectKind};
use sqlformat::{Dialect as SqlDialect, FormatOptions, QueryParams};

use super::quote_sql_identifier;
use crate::app::{QueryTab, dollar_quoted_end, skip_block_comment, skip_line, skip_quoted};

pub(crate) fn result_memory_bytes(output: &QueryOutput) -> u64 {
    let mut bytes = output.result_sets.capacity() * std::mem::size_of::<QueryResultSet>();
    for result in &output.result_sets {
        bytes += result.columns.capacity() * std::mem::size_of::<String>();
        for column in &result.columns {
            bytes += column.capacity();
        }
        bytes += result.rows.capacity() * std::mem::size_of::<Vec<Option<String>>>();
        for row in &result.rows {
            bytes += row.capacity() * std::mem::size_of::<Option<String>>();
            for cell in row {
                if let Some(value) = cell {
                    bytes += value.capacity();
                }
            }
        }
    }
    bytes as u64
}

pub(crate) fn format_byte_count(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let bytes_f = bytes as f64;
    if bytes_f < KB {
        format!("{bytes} B")
    } else if bytes_f < MB {
        format!("{:.1} KB", bytes_f / KB)
    } else if bytes_f < GB {
        format!("{:.1} MB", bytes_f / MB)
    } else {
        format!("{:.1} GB", bytes_f / GB)
    }
}

pub(crate) fn query_tab_title(profile: Option<&ConnectionProfile>) -> SharedString {
    let Some(profile) = profile else {
        return "sql".into();
    };
    let name = profile.name.trim();
    if name.is_empty() {
        "sql".into()
    } else {
        format!("sql-{name}").into()
    }
}

pub(crate) fn erd_tab_title(profile: Option<&ConnectionProfile>) -> SharedString {
    let Some(profile) = profile else {
        return "ERD".into();
    };
    let name = profile.name.trim();
    if name.is_empty() {
        "ERD".into()
    } else {
        format!("ERD · {name}").into()
    }
}

pub(crate) fn table_tab_title(
    profile: &ConnectionProfile,
    schema: &str,
    table: &str,
) -> SharedString {
    let name = profile.name.trim();
    if name.is_empty() {
        format!("{schema}.{table}").into()
    } else {
        format!("{name} · {schema}.{table}").into()
    }
}

pub(crate) fn format_sql(engine: Engine, sql: &str) -> String {
    let dialect = match engine {
        Engine::Postgres | Engine::CockroachDb => SqlDialect::PostgreSql,
        Engine::SqlServer => SqlDialect::SQLServer,
        _ => SqlDialect::Generic,
    };
    let options = FormatOptions {
        uppercase: Some(true),
        dialect,
        ..Default::default()
    };
    sqlformat::format(sql, &QueryParams::None, &options)
        .trim_end()
        .to_string()
}

pub(crate) fn starter_sql(engine: Engine) -> String {
    match engine {
        Engine::Postgres => "SELECT current_database(), current_user;".into(),
        Engine::Sqlite => "SELECT sqlite_version();".into(),
        Engine::D1 => "SELECT sqlite_version();".into(),
        Engine::Mysql | Engine::Mariadb => "SELECT DATABASE(), CURRENT_USER();".into(),
        Engine::SqlServer => "SELECT DB_NAME(), SUSER_SNAME();".into(),
        Engine::Oracle => "SELECT SYS_CONTEXT('USERENV', 'DB_NAME'), USER FROM dual;".into(),
        Engine::ClickHouse => "SELECT version();".into(),
        Engine::CockroachDb => "SELECT current_database(), current_user;".into(),
    }
}

fn sql_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// SQL that opens a function or trigger definition in a query tab. Views and
/// tables stay on the data grid path.
pub(crate) fn object_definition_sql(
    engine: Engine,
    kind: SchemaObjectKind,
    schema: &str,
    name: &str,
) -> String {
    let schema_literal = sql_literal(schema);
    let name_literal = sql_literal(name);
    match (engine, kind) {
        (Engine::Postgres, SchemaObjectKind::Function) => format!(
            "SELECT pg_get_functiondef(p.oid) AS definition\nFROM pg_proc p\nJOIN pg_namespace n ON n.oid = p.pronamespace\nWHERE n.nspname = {schema_literal}\n  AND p.proname = {name_literal}\nORDER BY p.oid;"
        ),
        (Engine::Postgres, SchemaObjectKind::Trigger) => format!(
            "SELECT pg_get_triggerdef(t.oid) AS definition\nFROM pg_trigger t\nJOIN pg_class c ON c.oid = t.tgrelid\nJOIN pg_namespace n ON n.oid = c.relnamespace\nWHERE n.nspname = {schema_literal}\n  AND t.tgname = {name_literal};"
        ),
        (Engine::Mysql | Engine::Mariadb, SchemaObjectKind::Function) => format!(
            "SHOW CREATE FUNCTION {}.{};",
            quote_sql_identifier(engine, schema),
            quote_sql_identifier(engine, name)
        ),
        (Engine::Mysql | Engine::Mariadb, SchemaObjectKind::Trigger) => format!(
            "SHOW CREATE TRIGGER {}.{};",
            quote_sql_identifier(engine, schema),
            quote_sql_identifier(engine, name)
        ),
        (Engine::SqlServer, SchemaObjectKind::Function | SchemaObjectKind::Trigger) => {
            let object = format!(
                "{}.{}",
                quote_sql_identifier(engine, schema),
                quote_sql_identifier(engine, name)
            );
            format!(
                "SELECT OBJECT_DEFINITION(OBJECT_ID(N{})) AS definition;",
                sql_literal(&object)
            )
        }
        (Engine::Oracle, SchemaObjectKind::Function | SchemaObjectKind::Trigger) => format!(
            "SELECT text AS definition\nFROM all_source\nWHERE owner = {schema_literal}\n  AND name = {name_literal}\n  AND type = '{}'\nORDER BY line;",
            if kind == SchemaObjectKind::Function {
                "FUNCTION"
            } else {
                "TRIGGER"
            }
        ),
        (Engine::Sqlite | Engine::D1, SchemaObjectKind::Trigger) => format!(
            "SELECT sql AS definition\nFROM {}.sqlite_master\nWHERE type = 'trigger'\n  AND name = {name_literal};",
            quote_sql_identifier(engine, schema)
        ),
        (Engine::Sqlite | Engine::D1, SchemaObjectKind::Function) => format!(
            "-- SQLite functions are built in or provided by extensions.\nSELECT name\nFROM pragma_function_list\nWHERE name = {name_literal};"
        ),
        _ => String::new(),
    }
}

/// Tab text counts as unsaved when it differs from the starter SQL that
/// connection setup may still replace.
pub(crate) fn query_has_unsaved_sql(query: &QueryTab, cx: &App) -> bool {
    query.editor.read(cx).value() != query.starter
}

/// Return the statement text only when `sql` contains exactly one statement.
pub(crate) fn single_statement(sql: &str, engine: Engine) -> Option<&str> {
    let ranges = statement_ranges(sql, engine);
    if ranges.len() != 1 {
        return None;
    }
    ranges.first().map(|range| &sql[range.clone()])
}

/// The statement surrounding `cursor`, like DBeaver's "execute SQL statement".
/// Semicolons and blank lines split statements; blank lines match DBeaver's
/// default delimiter for queries written without semicolons. Semicolons
/// inside strings, quoted identifiers, comments, and PostgreSQL dollar quotes
/// do not split. A cursor between statements picks the next one, or the last
/// one when nothing follows.
pub(crate) fn statement_at(sql: &str, cursor: usize, engine: Engine) -> &str {
    let ranges = statement_ranges(sql, engine);
    let cursor = cursor.min(sql.len());
    if let Some(range) = ranges
        .iter()
        .find(|range| range.start <= cursor && cursor <= range.end)
    {
        return &sql[range.clone()];
    }
    if let Some(range) = ranges.iter().find(|range| range.start > cursor) {
        return &sql[range.clone()];
    }
    ranges.last().map(|range| &sql[range.clone()]).unwrap_or("")
}

fn statement_ranges(sql: &str, engine: Engine) -> Vec<Range<usize>> {
    let bytes = sql.as_bytes();
    let mut ranges = Vec::new();
    let mut start = 0;
    let mut index = 0;
    let mut depth = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => index = skip_quoted(bytes, index, bytes[index], engine),
            b'[' if engine == Engine::SqlServer && bytes.get(index + 1) != Some(&b'[') => {
                index = skip_quoted(bytes, index, b']', engine);
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => index = skip_line(bytes, index + 2),
            b'#' if matches!(engine, Engine::Mysql | Engine::Mariadb) => {
                index = skip_line(bytes, index + 1);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(bytes, index + 2);
            }
            b'$' => {
                if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
                    index += 1;
                } else if let Some(end) = dollar_quoted_end(bytes, index) {
                    index = end;
                } else {
                    index += 1;
                }
            }
            b';' => {
                push_statement(sql, start..index, &mut ranges);
                start = index + 1;
                index += 1;
            }
            b'(' => {
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                index += 1;
            }
            b'\n' => {
                let mut next = index + 1;
                while matches!(bytes.get(next), Some(b' ' | b'\t' | b'\r')) {
                    next += 1;
                }
                if depth == 0 && bytes.get(next) == Some(&b'\n') {
                    push_statement(sql, start..index, &mut ranges);
                    start = next + 1;
                    index = next + 1;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    push_statement(sql, start..bytes.len(), &mut ranges);
    ranges
}

fn push_statement(sql: &str, range: Range<usize>, ranges: &mut Vec<Range<usize>>) {
    let text = &sql[range.clone()];
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let start = range.start + (text.len() - text.trim_start().len());
    ranges.push(start..start + trimmed.len());
}

#[cfg(test)]
mod tests {
    use super::*;
    use koyo_core::models::SslMode;
    use uuid::Uuid;

    fn profile(name: &str) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: name.into(),
            group: String::new(),
            engine: Engine::Postgres,
            host: "127.0.0.1".into(),
            port: 5432,
            database: "koyo".into(),
            username: "koyo".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        }
    }

    #[::core::prelude::v1::test]
    fn title_uses_the_profile_name() {
        assert_eq!(query_tab_title(Some(&profile("Local"))), "sql-Local");
        assert_eq!(query_tab_title(Some(&profile("  "))), "sql");
        assert_eq!(query_tab_title(None), "sql");
    }

    #[::core::prelude::v1::test]
    fn table_title_includes_the_profile() {
        let profile = profile("Local");
        assert_eq!(
            table_tab_title(&profile, "public", "users"),
            "Local · public.users"
        );
    }

    #[::core::prelude::v1::test]
    fn statement_at_cursor_picks_the_enclosing_statement() {
        let sql = "SELECT 1;\nSELECT ';' AS s;\nSELECT 3;";
        assert_eq!(statement_at(sql, 0, Engine::Sqlite), "SELECT 1");
        let second = sql.find("SELECT ';'").unwrap();
        assert_eq!(
            statement_at(sql, second + 9, Engine::Sqlite),
            "SELECT ';' AS s"
        );
        assert_eq!(statement_at(sql, sql.len(), Engine::Sqlite), "SELECT 3");
    }

    #[::core::prelude::v1::test]
    fn statement_at_cursor_skips_comments_and_dollar_quotes() {
        let sql = "-- header;\nSELECT $$a;b$$;\n\nSELECT 2;";
        let first = sql.find("SELECT $$").unwrap();
        assert_eq!(
            statement_at(sql, first + 10, Engine::Postgres),
            "-- header;\nSELECT $$a;b$$"
        );
        let gap = sql.find("\n\n").unwrap() + 1;
        assert_eq!(statement_at(sql, gap, Engine::Postgres), "SELECT 2");
        assert_eq!(statement_at("  ", 0, Engine::Sqlite), "");
    }

    #[::core::prelude::v1::test]
    fn statement_at_cursor_splits_on_blank_lines_without_semicolons() {
        let sql = "select * from inv.item_actions\n\nselect * from inv.item_types";
        assert_eq!(
            statement_at(sql, 8, Engine::Postgres),
            "select * from inv.item_actions"
        );
        let second = sql.find("select * from inv.item_types").unwrap();
        assert_eq!(
            statement_at(sql, second + 5, Engine::Postgres),
            "select * from inv.item_types"
        );
        assert_eq!(
            statement_at(sql, sql.len(), Engine::Postgres),
            "select * from inv.item_types"
        );

        let crlf = "select 1\r\n\r\nselect 2";
        assert_eq!(statement_at(crlf, crlf.len(), Engine::Postgres), "select 2");
    }

    #[::core::prelude::v1::test]
    fn blank_lines_inside_strings_do_not_split() {
        let sql = "SELECT 'a\n\nb' AS value";
        assert_eq!(statement_at(sql, sql.len(), Engine::Postgres), sql);
    }

    #[::core::prelude::v1::test]
    fn blank_lines_inside_parentheses_do_not_split() {
        let sql = "SELECT * FROM t WHERE id IN (\n\n1, 2)";
        assert_eq!(statement_at(sql, sql.len(), Engine::Postgres), sql);
    }
}
