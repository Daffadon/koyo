use super::parse::*;
use super::*;

#[test]
fn completion_window_keeps_small_text_and_bounds_large_text() {
    let rope = Rope::from_str("SELECT 1");
    let (text, offset) = completion_window(&rope, 6);
    assert_eq!(text, "SELECT 1");
    assert_eq!(offset, 6);

    let large = "x".repeat(COMPLETION_WINDOW_BYTES * 2);
    let rope = Rope::from_str(&large);
    let cursor = COMPLETION_WINDOW_BYTES + 100;
    let (text, offset) = completion_window(&rope, cursor);
    assert!(text.len() <= COMPLETION_WINDOW_BYTES);
    assert_eq!(offset, COMPLETION_WINDOW_BYTES / 2);
    assert!(text.starts_with('x'));
}

#[test]
fn schema_filter_narrows_tables_case_insensitively() {
    assert!(table_allowed_for_schema(Some("maintenance"), "maintenance"));
    assert!(table_allowed_for_schema(Some("maintenance"), "MAINTENANCE"));
    assert!(!table_allowed_for_schema(Some("maintenance"), "public"));
    assert!(table_allowed_for_schema(None, "public"));
}

#[test]
fn parses_table_aliases() {
    let refs =
        parse_table_refs("SELECT u.email FROM public.users AS u JOIN orders o ON o.user_id = u.id");
    assert_eq!(
        refs,
        vec![
            TableRef {
                schema: Some("public".into()),
                table: "users".into(),
                alias: Some("u".into()),
            },
            TableRef {
                schema: None,
                table: "orders".into(),
                alias: Some("o".into()),
            },
        ]
    );
}

#[test]
fn parses_table_refs_ignores_comments_and_strings() {
    let refs = parse_table_refs(
        "-- FROM fake_line\nSELECT 'FROM fake_str' /* JOIN fake_block */ FROM real_users u",
    );
    assert_eq!(
        refs,
        vec![TableRef {
            schema: None,
            table: "real_users".into(),
            alias: Some("u".into()),
        }]
    );
}

#[test]
fn parses_alter_table_target_for_column_completion() {
    let refs = parse_table_refs("ALTER TABLE maintenance.maintenances_to_personnels\nDROP COLUMN ");
    assert_eq!(
        refs,
        vec![TableRef {
            schema: Some("maintenance".into()),
            table: "maintenances_to_personnels".into(),
            alias: None,
        }]
    );
}

#[test]
fn resolves_alias_defined_after_the_cursor() {
    let refs = parse_table_refs("SELECT m.\nFROM maintenance.maintenances m");
    let resolved = resolve_table_ref(&refs, "m").expect("alias should resolve");
    assert_eq!(resolved.schema.as_deref(), Some("maintenance"));
    assert_eq!(resolved.table, "maintenances");
}

#[test]
fn numbers_duplicate_table_aliases() {
    let refs = vec![
        TableRef {
            schema: None,
            table: "users".into(),
            alias: None,
        },
        TableRef {
            schema: None,
            table: "users".into(),
            alias: None,
        },
    ];
    assert_eq!(suggest_aliases(&refs[1], &refs), vec!["u2", "u3", "u4"]);
}

#[test]
fn numbers_a_repeated_explicit_alias() {
    let refs = vec![
        TableRef {
            schema: None,
            table: "users".into(),
            alias: Some("u".into()),
        },
        TableRef {
            schema: None,
            table: "users".into(),
            alias: Some("u".into()),
        },
    ];
    assert_eq!(suggest_aliases(&refs[1], &refs), vec!["u2", "u3", "u4"]);
}

#[test]
fn alias_conflicts_with_another_table_are_numbered() {
    let refs = vec![
        TableRef {
            schema: None,
            table: "users".into(),
            alias: Some("t".into()),
        },
        TableRef {
            schema: None,
            table: "orders".into(),
            alias: Some("t".into()),
        },
    ];
    assert_eq!(suggest_aliases(&refs[1], &refs), vec!["t2", "t3", "t4"]);
}

#[test]
fn aliases_stop_at_where_clause() {
    let refs = parse_table_refs("SELECT u.email FROM users u WHERE u.active = 1");
    assert_eq!(
        refs,
        vec![TableRef {
            schema: None,
            table: "users".into(),
            alias: Some("u".into()),
        }]
    );
}

#[test]
fn repeated_table_is_adding_an_alias() {
    let refs = vec![
        TableRef {
            schema: None,
            table: "users".into(),
            alias: Some("u".into()),
        },
        TableRef {
            schema: None,
            table: "users".into(),
            alias: Some("u".into()),
        },
    ];
    assert!(adding_table_alias(&refs));
}

#[test]
fn unique_alias_needs_no_numbered_variant() {
    let refs = vec![TableRef {
        schema: None,
        table: "order_items".into(),
        alias: Some("oi".into()),
    }];
    assert!(suggest_aliases(&refs[0], &refs).is_empty());
    assert_eq!(default_alias("order_items"), "oi");
}

#[test]
fn completion_matches_inside_identifiers() {
    assert!(contains_ignore_case("maintenances_to_items", "items"));
    assert!(contains_ignore_case("INNER JOIN", "join"));
    assert!(!contains_ignore_case("maintenances", "items"));
    assert!(contains_ignore_case("anything", ""));
}
