mod connection_url;
mod erd;
mod erd_drawio;
mod export;
mod filter;
mod query_diagnosis;
mod sql;
mod ui;

pub(crate) use connection_url::*;
pub(crate) use erd::*;
pub(crate) use erd_drawio::*;
pub(crate) use export::*;
pub(crate) use filter::*;
pub(crate) use query_diagnosis::*;
pub(crate) use sql::*;
pub(crate) use ui::*;

/// Group items into case-insensitive named groups. Named groups are sorted
/// alphabetically and the ungrouped bucket (empty or whitespace group) is last.
/// Stable iteration order is preserved inside each group. Returns
/// `(stable key, display label, items)`; the key is separate from the label so
/// a user group named "Ungrouped" keeps its own collapse state.
pub(crate) fn group_items<'a, T>(
    items: impl IntoIterator<Item = &'a T>,
    group_of: impl Fn(&'a T) -> &'a str,
) -> Vec<(String, String, Vec<&'a T>)> {
    let mut grouped: std::collections::BTreeMap<(bool, String), (String, Vec<&'a T>)> =
        std::collections::BTreeMap::new();
    for item in items {
        let raw = group_of(item).trim();
        let entry = grouped
            .entry((raw.is_empty(), raw.to_lowercase()))
            .or_insert_with(|| (raw.to_string(), Vec::new()));
        entry.1.push(item);
    }
    grouped
        .into_iter()
        .map(|((ungrouped, normalized), (label, items))| {
            let key = if ungrouped {
                String::new()
            } else {
                format!("g:{normalized}")
            };
            let label = if label.is_empty() {
                "Ungrouped".to_string()
            } else {
                label
            };
            (key, label, items)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use koyo_core::models::{
        ColumnInfo, FilterConnector, FilterKind, FilterOperator, QueryOutput, QueryResultSet,
    };

    use super::{
        default_export_path, dump_file_name, filter_suggestions, format_byte_count, format_sql,
        group_items, insert_filter_suggestion, object_definition_sql, parse_filter_input,
        resolve_export_pages, result_memory_bytes, results_as_csv, results_as_json,
        table_csv_file_name, table_ddl, table_page_as_csv, table_preview_sql,
    };
    use crate::app::ExportScope;
    use koyo_core::models::{Engine, ForeignKeyInfo, SchemaObjectKind};

    #[test]
    fn group_items_sorts_named_groups_and_ungrouped_last() {
        let items = vec![
            ("a", " Team A "),
            ("b", ""),
            ("c", "team a"),
            ("d", "Beta"),
            ("e", "   "),
            ("f", "Ungrouped"),
        ];
        let groups = group_items(items.iter(), |item| item.1);
        let summary = groups
            .iter()
            .map(|(_, label, rows)| {
                (
                    label.as_str(),
                    rows.iter().map(|row| row.0).collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        assert_eq!(
            summary,
            vec![
                ("Beta", vec!["d"]),
                ("Team A", vec!["a", "c"]),
                ("Ungrouped", vec!["f"]),
                ("Ungrouped", vec!["b", "e"]),
            ]
        );
        assert_eq!(groups[2].0, "g:ungrouped");
        assert_eq!(groups[3].0, "");
    }

    fn ddl_column(name: &str, data_type: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            filter_type: data_type.into(),
            filter_kind: FilterKind::Other,
            sortable: true,
            nullable: !primary_key,
            primary_key,
            generated: false,
            identity: false,
        }
    }

    #[test]
    fn result_memory_counts_result_data_and_formats_units() {
        let output = QueryOutput {
            result_sets: vec![QueryResultSet {
                columns: vec!["name".into()],
                rows: vec![vec![Some("Ada".into())], vec![None]],
            }],
            affected_rows: Vec::new(),
            truncated: false,
        };
        let bytes = result_memory_bytes(&output);
        assert!(bytes >= "name".len() as u64 + "Ada".len() as u64);
        assert_eq!(format_byte_count(0), "0 B");
        assert_eq!(format_byte_count(1024), "1.0 KB");
        assert_eq!(format_byte_count(1024 * 1024), "1.0 MB");
    }

    #[test]
    fn csv_quotes_commas_quotes_newlines_and_nulls() {
        let result = QueryResultSet {
            columns: vec!["name".into(), "note, quoted".into()],
            rows: vec![
                vec![Some("Ada".into()), Some("a,b".into())],
                vec![Some("quote\"d".into()), None],
                vec![Some("line\nbreak".into()), Some(String::new())],
            ],
        };

        assert_eq!(
            results_as_csv(&result),
            "name,\"note, quoted\"\nAda,\"a,b\"\n\"quote\"\"d\",\n\"line\nbreak\",\n"
        );
    }

    #[test]
    fn csv_guards_spreadsheet_formulas_but_keeps_numbers() {
        let result = QueryResultSet {
            columns: vec!["value".into()],
            rows: vec![
                vec![Some("=HYPERLINK(\"https://example.test\")".into())],
                vec![Some("-12.5".into())],
                vec![Some("-1+2".into())],
                vec![Some("@cmd".into())],
                vec![Some(" =1+1".into())],
                vec![Some("\n=cmd".into())],
            ],
        };

        assert_eq!(
            results_as_csv(&result),
            "value\n\"'=HYPERLINK(\"\"https://example.test\"\")\"\n-12.5\n\"'-1+2\"\n\"'@cmd\"\n\"' =1+1\"\n\"'\n=cmd\"\n"
        );
    }

    #[test]
    fn csv_formula_guard_keeps_delimiters_inside_quotes() {
        let result = QueryResultSet {
            columns: vec!["value".into()],
            rows: vec![vec![Some("=1,=cmd|' /C calc'!A0,x".into())]],
        };
        assert_eq!(
            results_as_csv(&result),
            "value\n\"'=1,=cmd|' /C calc'!A0,x\"\n"
        );

        let result = QueryResultSet {
            columns: vec!["value".into()],
            rows: vec![vec![Some("=1\n=cmd|' /C calc'!A0\nx".into())]],
        };
        assert_eq!(
            results_as_csv(&result),
            "value\n\"'=1\n=cmd|' /C calc'!A0\nx\"\n"
        );
    }

    #[test]
    fn json_result_keeps_nulls_and_column_names() {
        let result = QueryResultSet {
            columns: vec!["name".into(), "note".into()],
            rows: vec![vec![Some("Ada".into()), None]],
        };
        let json = results_as_json(&result);
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(parsed[0]["name"], "Ada");
        assert!(parsed[0]["note"].is_null());
    }

    #[test]
    fn json_result_keeps_duplicate_column_values() {
        let result = QueryResultSet {
            columns: vec!["id".into(), "id".into()],
            rows: vec![vec![Some("left".into()), Some("right".into())]],
        };
        let json = results_as_json(&result);
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(parsed[0]["id"], "left");
        assert_eq!(parsed[0]["id_2"], "right");
    }

    #[test]
    fn table_csv_writes_header_once_and_guards_formulas() {
        let page = koyo_core::models::TablePage {
            columns: vec![ColumnInfo {
                name: "name".into(),
                data_type: "text".into(),
                filter_type: "text".into(),
                filter_kind: FilterKind::Text,
                sortable: true,
                nullable: true,
                primary_key: false,
                generated: false,
                identity: false,
            }],
            rows: vec![koyo_core::models::GridRow {
                version: String::new(),
                key: Vec::new(),
                values: vec![Some("=cmd".into())],
                truncated: Vec::new(),
            }],
            offset: 0,
            limit: 100,
            total_rows: Some(1),
            has_more: false,
            editable: false,
            next_cursor: None,
        };

        assert_eq!(table_page_as_csv(&page, true), "name\n\"'=cmd\"\n");
        assert_eq!(table_page_as_csv(&page, false), "\"'=cmd\"\n");
    }

    #[test]
    fn table_export_file_name_stays_a_file_name() {
        assert_eq!(table_csv_file_name("main", "people"), "main.people.csv");
        assert_eq!(table_csv_file_name("a/b", "c\\d"), "a_b.c_d.csv");
        assert_eq!(table_csv_file_name("", "people"), "people.csv");
        assert_eq!(table_csv_file_name("", ".."), "table.csv");
    }

    #[test]
    fn table_ddl_includes_columns_primary_key_and_foreign_key() {
        let columns = vec![
            ddl_column("id", "integer", true),
            ddl_column("owner_id", "integer", false),
            ddl_column("name", "text", false),
        ];
        let foreign_keys = vec![ForeignKeyInfo {
            schema: "public".into(),
            table: "orders".into(),
            column: "owner_id".into(),
            referenced_schema: "public".into(),
            referenced_table: "users".into(),
            referenced_column: "id".into(),
            constraint_name: "orders_owner_fk".into(),
        }];
        let ddl = table_ddl(
            Engine::Postgres,
            "public",
            "orders",
            &columns,
            &foreign_keys,
        );
        assert!(ddl.contains("CREATE TABLE \"public\".\"orders\" ("));
        assert!(ddl.contains("\"id\" integer NOT NULL"));
        assert!(ddl.contains("PRIMARY KEY (\"id\"),\n"));
        assert!(ddl.contains(
            "CONSTRAINT \"orders_owner_fk\" FOREIGN KEY (\"owner_id\") REFERENCES \"public\".\"users\" (\"id\")"
        ));

        let incoming = vec![ForeignKeyInfo {
            schema: "public".into(),
            table: "users".into(),
            column: "id".into(),
            referenced_schema: "public".into(),
            referenced_table: "orders".into(),
            referenced_column: "owner_id".into(),
            constraint_name: "users_orders_fk".into(),
        }];
        let ddl = table_ddl(Engine::Postgres, "public", "orders", &columns, &incoming);
        assert!(!ddl.contains("FOREIGN KEY"));
        assert!(!ddl.contains(",\n);"));
    }

    #[test]
    fn table_ddl_quotes_mysql_identifiers_with_backticks() {
        let columns = vec![ddl_column("id", "bigint", true)];
        let ddl = table_ddl(Engine::Mysql, "app", "items", &columns, &[]);
        assert!(ddl.contains("CREATE TABLE `app`.`items` ("));
        assert!(ddl.contains("`id` bigint NOT NULL"));
    }

    #[test]
    fn table_preview_sql_uses_the_right_limit_syntax() {
        assert_eq!(
            table_preview_sql(Engine::Postgres, "public", "users"),
            "SELECT * FROM \"public\".\"users\" LIMIT 100;"
        );
        assert_eq!(
            table_preview_sql(Engine::Mysql, "app", "users"),
            "SELECT * FROM `app`.`users` LIMIT 100;"
        );
        assert_eq!(
            table_preview_sql(Engine::SqlServer, "dbo", "users"),
            "SELECT TOP 100 * FROM [dbo].[users];"
        );
        assert_eq!(
            table_preview_sql(Engine::Oracle, "APP", "USERS"),
            "SELECT * FROM \"APP\".\"USERS\" FETCH FIRST 100 ROWS ONLY;"
        );
    }

    #[test]
    fn dump_file_names_sanitize_the_database_and_follow_the_format() {
        assert_eq!(
            dump_file_name("my db/name", koyo_core::dump::DumpFormat::Sql),
            "my_db_name.sql"
        );
        assert_eq!(
            dump_file_name("shop", koyo_core::dump::DumpFormat::Custom),
            "shop.dump"
        );
        assert_eq!(
            dump_file_name("  ", koyo_core::dump::DumpFormat::Sql),
            "database.sql"
        );
    }

    #[test]
    fn default_export_path_keeps_the_file_name() {
        assert!(default_export_path("main.people.csv").ends_with("main.people.csv"));
    }

    #[test]
    fn export_scope_resolves_and_validates_pages() {
        assert_eq!(
            resolve_export_pages(ExportScope::CurrentPage, 3, "", "", "", 5),
            Ok((3, Some(3)))
        );
        assert_eq!(
            resolve_export_pages(ExportScope::Page, 0, "4", "", "", 5),
            Ok((4, Some(4)))
        );
        assert_eq!(
            resolve_export_pages(ExportScope::Range, 0, "", "2", "4", 5),
            Ok((2, Some(4)))
        );
        assert_eq!(
            resolve_export_pages(ExportScope::All, 0, "", "", "", 5),
            Ok((1, None))
        );
        assert!(resolve_export_pages(ExportScope::Page, 0, "0", "", "", 5).is_err());
        assert!(resolve_export_pages(ExportScope::Range, 0, "", "4", "2", 5).is_err());
        assert!(resolve_export_pages(ExportScope::All, 0, "", "", "", 0).is_ok());
        assert!(resolve_export_pages(ExportScope::Page, 0, "6", "", "", 5).is_err());
    }

    #[test]
    fn csv_without_columns_is_empty() {
        let result = QueryResultSet {
            columns: Vec::new(),
            rows: Vec::new(),
        };

        assert!(results_as_csv(&result).is_empty());
    }

    fn filter_column(name: &str, kind: FilterKind) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            filter_type: "text".into(),
            filter_kind: kind,
            sortable: true,
            nullable: true,
            primary_key: false,
            generated: false,
            identity: false,
        }
    }

    #[test]
    fn filter_completion_suggests_columns_operators_and_inserts() {
        let columns = vec![
            filter_column("name", FilterKind::Text),
            filter_column("age", FilterKind::Number),
            filter_column("active", FilterKind::Boolean),
        ];

        let names = filter_suggestions(&columns, "na", 2);
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].label, "name");

        let operators = filter_suggestions(&columns, "name co", 7);
        assert_eq!(operators[0].label, "contains");

        let multi = filter_suggestions(&columns, "name is ", 8);
        assert_eq!(multi.len(), 2);
        assert_eq!(multi[0].label, "is null");
        assert_eq!(multi[1].label, "is not null");

        let (completed, cursor) = insert_filter_suggestion("name is n", 9, "is not null ");
        assert_eq!(completed, "name is not null ");
        assert_eq!(cursor, completed.len());

        let and_names = filter_suggestions(&columns, "age > 1 AND na", 14);
        assert_eq!(and_names[0].label, "name");

        let or_names = filter_suggestions(&columns, "age > 1 OR na", 13);
        assert_eq!(or_names[0].label, "name");

        let (value, cursor) = insert_filter_suggestion("age > 1 OR na", 13, "name ");
        assert_eq!(value, "age > 1 OR name ");
        assert_eq!(cursor, value.len());

        let booleans = filter_suggestions(&columns, "active ", 7);
        assert_eq!(booleans[0].label, "is true");

        let (value, cursor) = insert_filter_suggestion("name co", 7, "contains ");
        assert_eq!(value, "name contains ");
        assert_eq!(cursor, value.len());
    }

    #[test]
    fn formats_sql_with_uppercase_and_two_space_indent() {
        let formatted = format_sql(Engine::Sqlite, "select id, name from users where id = 1");
        assert_eq!(
            formatted,
            "SELECT\n  id,\n  name\nFROM\n  users\nWHERE\n  id = 1"
        );
    }

    #[test]
    fn filter_input_parses_and_conditions() {
        let columns = vec![
            filter_column("name", FilterKind::Text),
            filter_column("age", FilterKind::Number),
        ];
        let filters = parse_filter_input(&columns, "name contains 'A AND B' AND age >= 30")
            .expect("filter expression");
        assert_eq!(filters.len(), 2);
        assert_eq!(filters[0].column, "name");
        assert_eq!(filters[0].operator, FilterOperator::Contains);
        assert_eq!(filters[0].value.as_deref(), Some("A AND B"));
        assert_eq!(filters[1].operator, FilterOperator::GreaterThanOrEqual);
        assert_eq!(filters[1].value.as_deref(), Some("30"));
        assert_eq!(filters[0].connector, FilterConnector::And);
        assert_eq!(filters[1].connector, FilterConnector::And);
    }

    #[test]
    fn filter_input_supports_or_and_mixed_connectors() {
        let columns = vec![
            filter_column("content", FilterKind::Text),
            filter_column("age", FilterKind::Number),
        ];
        let filters = parse_filter_input(
            &columns,
            "content contains 'nodelinx' OR content contains 'con' AND age >= 30",
        )
        .expect("OR filter expression");
        assert_eq!(filters.len(), 3);
        assert_eq!(filters[0].column, "content");
        assert_eq!(filters[0].connector, FilterConnector::And);
        assert_eq!(filters[1].column, "content");
        assert_eq!(filters[1].connector, FilterConnector::Or);
        assert_eq!(filters[2].column, "age");
        assert_eq!(filters[2].connector, FilterConnector::And);
    }

    #[test]
    fn filter_input_handles_operator_words_in_values_and_empty_quoted_strings() {
        let columns = vec![filter_column("note", FilterKind::Text)];
        let filters = parse_filter_input(&columns, "note = 'value contains is null'")
            .expect("value with operator keywords");
        assert_eq!(filters[0].operator, FilterOperator::Equals);
        assert_eq!(filters[0].value.as_deref(), Some("value contains is null"));

        let empty = parse_filter_input(&columns, "note = ''").expect("empty quoted string");
        assert_eq!(empty[0].operator, FilterOperator::Equals);
        assert_eq!(empty[0].value.as_deref(), Some(""));

        let escaped = parse_filter_input(&columns, "note = \"say \"\"hi\"\"\"")
            .expect("double-quoted string");
        assert_eq!(escaped[0].value.as_deref(), Some("say \"hi\""));
    }

    #[test]
    fn filter_input_handles_non_ascii_identifiers_and_values() {
        let columns = vec![filter_column("naïve", FilterKind::Text)];
        let filters = parse_filter_input(&columns, "naïve = café").expect("unicode filter");
        assert_eq!(filters[0].column, "naïve");
        assert_eq!(filters[0].value.as_deref(), Some("café"));
    }

    #[test]
    fn filter_input_maps_boolean_equality() {
        let columns = vec![filter_column("enabled", FilterKind::Boolean)];
        let filters = parse_filter_input(&columns, "enabled = false").expect("boolean filter");
        assert_eq!(filters[0].operator, FilterOperator::IsFalse);
        assert_eq!(filters[0].value, None);
    }

    #[test]
    fn filter_input_supports_parenthesized_groups() {
        let columns = vec![
            filter_column("content", FilterKind::Text),
            filter_column("age", FilterKind::Number),
        ];
        let filters = parse_filter_input(
            &columns,
            "(content contains 'a' OR age >= 30) AND content = 'ok'",
        )
        .expect("grouped filter");
        assert_eq!(filters.len(), 3);
        assert_eq!(filters[0].open_groups, 1);
        assert_eq!(filters[0].close_groups, 0);
        assert_eq!(filters[0].connector, FilterConnector::And);
        assert_eq!(filters[1].open_groups, 0);
        assert_eq!(filters[1].close_groups, 1);
        assert_eq!(filters[1].connector, FilterConnector::Or);
        assert_eq!(filters[2].connector, FilterConnector::And);
        assert_eq!(filters[2].open_groups, 0);
        assert_eq!(filters[2].close_groups, 0);

        let nested = parse_filter_input(&columns, "((content = 'a' OR content = 'b') AND age > 1)")
            .expect("nested groups");
        assert_eq!(nested[0].open_groups, 2);
        assert_eq!(nested[1].close_groups, 1);
        assert_eq!(nested[2].close_groups, 1);

        for invalid in [
            "(age = 1",
            "age = 1)",
            "()",
            "age = 1 AND",
            "(age = 1) (age = 2)",
        ] {
            assert!(parse_filter_input(&columns, invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn filter_input_rejects_unknown_columns() {
        let columns = vec![filter_column("name", FilterKind::Text)];
        assert!(parse_filter_input(&columns, "missing = 1").is_err());
    }

    #[test]
    fn object_definition_sql_quotes_literals_and_identifiers() {
        let postgres = object_definition_sql(
            Engine::Postgres,
            SchemaObjectKind::Function,
            "app",
            "get'user",
        );
        assert!(postgres.contains("n.nspname = 'app'"));
        assert!(postgres.contains("p.proname = 'get''user'"));
        assert!(postgres.contains("pg_get_functiondef"));

        let mysql = object_definition_sql(
            Engine::Mysql,
            SchemaObjectKind::Trigger,
            "odd`schema",
            "odd`name",
        );
        assert_eq!(mysql, "SHOW CREATE TRIGGER `odd``schema`.`odd``name`;");

        let sqlserver = object_definition_sql(
            Engine::SqlServer,
            SchemaObjectKind::Function,
            "sales]data",
            "total]",
        );
        assert!(sqlserver.contains("OBJECT_ID(N'[sales]]data].[total]]]')"));

        let oracle = object_definition_sql(
            Engine::Oracle,
            SchemaObjectKind::Trigger,
            "APP",
            "MixedCase",
        );
        assert!(oracle.contains("owner = 'APP'"));
        assert!(oracle.contains("name = 'MixedCase'"));
        assert!(oracle.contains("type = 'TRIGGER'"));

        let sqlite =
            object_definition_sql(Engine::Sqlite, SchemaObjectKind::Trigger, "main", "audit");
        assert!(sqlite.contains(r#"FROM "main".sqlite_master"#));
        assert!(sqlite.contains("name = 'audit'"));

        assert!(
            object_definition_sql(Engine::Postgres, SchemaObjectKind::Table, "public", "users")
                .is_empty()
        );
    }
}
