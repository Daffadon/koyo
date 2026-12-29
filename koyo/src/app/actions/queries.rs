use gpui_kit::component::input::EditorState;
use gpui_kit::prelude::*;
use koyo_core::models::{Engine, QueryOutput, SchemaObjectKind};

use crate::app::*;

fn table_cell_text(table: &TableTab, row_index: usize, column_index: usize) -> Option<String> {
    let page = table.page.as_ref()?;
    let row = page.rows.get(row_index)?;
    let column = page.columns.get(column_index)?;
    let staged = table.staged.iter().find_map(|change| match change {
        StagedChange::Update { key, values, .. } if key == &row.key => Some(values),
        _ => None,
    });
    if let Some(value) = staged.and_then(|values| values.get(&column.name)) {
        return value.clone();
    }
    row.values.get(column_index).cloned().flatten()
}

fn table_row_text(table: &TableTab, row_index: usize) -> String {
    let Some(page) = table.page.as_ref() else {
        return String::new();
    };
    (0..page.columns.len())
        .map(|column_index| table_cell_text(table, row_index, column_index).unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\t")
}

fn definition_from_output(
    engine: Engine,
    kind: SchemaObjectKind,
    output: &QueryOutput,
) -> Option<String> {
    if matches!(engine, Engine::Sqlite | Engine::D1) && kind == SchemaObjectKind::Function {
        return None;
    }
    let result = output.result_sets.first()?;
    let column = result.columns.iter().position(|name| {
        let name = name.to_lowercase();
        name == "definition"
            || name == "sql"
            || name.contains("create function")
            || name.contains("create trigger")
            || name.contains("sql original statement")
    })?;
    let parts = result
        .rows
        .iter()
        .filter_map(|row| row.get(column).and_then(Option::as_deref))
        .collect::<Vec<_>>();
    if parts.is_empty() {
        return None;
    }
    Some(if engine == Engine::Oracle {
        parts.join("\n")
    } else {
        parts.join("\n\n")
    })
}

/// Run the selection when there is one, otherwise the statement under the
/// cursor.
fn runnable_sql(editor: &EditorState, engine: Engine) -> String {
    let selected = editor.selected_value();
    if !selected.trim().is_empty() {
        return selected.to_string();
    }
    let value = editor.value();
    statement_at(&value, editor.cursor(), engine).to_string()
}

pub(crate) fn sql_risk_copy(risk: SqlRisk) -> (&'static str, &'static str) {
    match risk {
        SqlRisk::UnfilteredDelete => (
            "Run DELETE without WHERE?",
            "This statement has no WHERE clause and can delete every row from its target table. Run it?",
        ),
        SqlRisk::UnfilteredUpdate => (
            "Run UPDATE without WHERE?",
            "This statement has no WHERE clause and can update every row in its target table. Run it?",
        ),
        SqlRisk::DestructiveDdl => (
            "Run destructive DDL?",
            "TRUNCATE or DROP can permanently remove data. Run it?",
        ),
        SqlRisk::ReplaceOverwrite => (
            "REPLACE overwrite",
            "REPLACE deletes conflicting rows before inserting. Run this statement?",
        ),
        SqlRisk::ModeDependentSql => (
            "Mode-dependent SQL",
            "This MySQL statement contains backslash-quote escapes that parse differently depending on the session SQL mode. Review it carefully.",
        ),
        SqlRisk::DynamicSql => (
            "Run dynamic SQL?",
            "EXECUTE and DO blocks can hide destructive statements. Run it?",
        ),
    }
}

mod diagnosis;
mod editing;
mod execution;
mod history;
mod results;
mod saved;
mod view;

#[cfg(test)]
mod tests {
    use super::definition_from_output;
    use koyo_core::models::{Engine, QueryOutput, QueryResultSet, SchemaObjectKind};

    fn output(columns: &[&str], rows: &[&[Option<&str>]]) -> QueryOutput {
        QueryOutput {
            result_sets: vec![QueryResultSet {
                columns: columns.iter().map(|name| (*name).into()).collect(),
                rows: rows
                    .iter()
                    .map(|row| row.iter().map(|value| value.map(str::to_string)).collect())
                    .collect(),
            }],
            affected_rows: Vec::new(),
            truncated: false,
        }
    }

    #[test]
    fn extracts_postgres_function_definition() {
        let output = output(
            &["definition"],
            &[&[Some(
                "CREATE FUNCTION get_child_locs() RETURNS void AS $$ BEGIN END $$;",
            )]],
        );
        assert_eq!(
            definition_from_output(Engine::Postgres, SchemaObjectKind::Function, &output)
                .as_deref(),
            Some("CREATE FUNCTION get_child_locs() RETURNS void AS $$ BEGIN END $$;")
        );
    }

    #[test]
    fn extracts_mysql_show_create_column() {
        let output = output(
            &["Function", "sql_mode", "Create Function"],
            &[&[
                Some("f"),
                Some(""),
                Some("CREATE FUNCTION f() RETURNS int RETURN 1"),
            ]],
        );
        assert_eq!(
            definition_from_output(Engine::Mysql, SchemaObjectKind::Function, &output).as_deref(),
            Some("CREATE FUNCTION f() RETURNS int RETURN 1")
        );
    }

    #[test]
    fn joins_oracle_source_lines() {
        let output = output(
            &["DEFINITION"],
            &[
                &[Some("FUNCTION f RETURN NUMBER IS")],
                &[Some("BEGIN RETURN 1; END;")],
            ],
        );
        assert_eq!(
            definition_from_output(Engine::Oracle, SchemaObjectKind::Function, &output).as_deref(),
            Some("FUNCTION f RETURN NUMBER IS\nBEGIN RETURN 1; END;")
        );
    }

    #[test]
    fn leaves_sqlite_function_names_alone() {
        let output = output(&["name"], &[&[Some("f")]]);
        assert_eq!(
            definition_from_output(Engine::Sqlite, SchemaObjectKind::Function, &output),
            None
        );
    }
}
