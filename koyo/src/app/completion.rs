use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use anyhow::Result;
use gpui_kit::base::input::{CompletionProvider, Rope};
use gpui_kit::{App, Task, Window};
use koyo_core::models::{ColumnCatalogEntry, SchemaObject, SchemaObjectKind, TableSummary};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Position, Range as LspRange, TextEdit,
};

const MAX_COMPLETION_ITEMS: usize = 300;

/// Snapshot of the connected database's names, handed to the editor's
/// completion provider. Refreshed whenever the explorer metadata reloads.
#[derive(Default)]
pub(crate) struct CompletionCatalog {
    schemas: BTreeSet<String>,
    tables: BTreeSet<(String, String)>,
    columns: BTreeSet<(String, String, String)>,
}

impl CompletionCatalog {
    pub(crate) fn replace(
        &mut self,
        tables: &[TableSummary],
        objects: &[SchemaObject],
        columns: &[ColumnCatalogEntry],
    ) {
        self.schemas = objects
            .iter()
            .map(|object| object.schema.clone())
            .chain(tables.iter().map(|table| table.schema.clone()))
            .chain(columns.iter().map(|column| column.schema.clone()))
            .collect();
        self.tables = objects
            .iter()
            .filter(|object| {
                matches!(
                    object.kind,
                    SchemaObjectKind::Table | SchemaObjectKind::View
                )
            })
            .map(|object| (object.schema.clone(), object.name.clone()))
            .chain(
                tables
                    .iter()
                    .map(|table| (table.schema.clone(), table.name.clone())),
            )
            .collect();
        self.columns = columns
            .iter()
            .map(|column| {
                (
                    column.schema.clone(),
                    column.table.clone(),
                    column.column.clone(),
                )
            })
            .collect();
    }

    pub(crate) fn clear(&mut self) {
        self.schemas.clear();
        self.tables.clear();
        self.columns.clear();
    }
}

const COMPLETION_WINDOW_BYTES: usize = 128 * 1024;

/// Copy at most a window around the cursor. Large scripts otherwise pay a
/// full-text copy and tokenize for every completion trigger.
fn completion_window(text: &Rope, offset: usize) -> (String, usize) {
    let len_bytes = text.char_to_byte_idx(text.len_chars());
    let offset = offset.min(len_bytes);
    if len_bytes <= COMPLETION_WINDOW_BYTES {
        return (text.to_string(), offset);
    }
    let half = COMPLETION_WINDOW_BYTES / 2;
    let start_byte = offset.saturating_sub(half);
    let start = text.char_to_byte_idx(text.byte_to_char_idx(start_byte));
    let end_byte = (start + COMPLETION_WINDOW_BYTES).min(len_bytes);
    let end = text.char_to_byte_idx(text.byte_to_char_idx(end_byte));
    (text.slice(start..end).to_string(), offset - start)
}

pub(crate) struct SqlCompletionProvider {
    catalog: Rc<RefCell<CompletionCatalog>>,
}

impl SqlCompletionProvider {
    pub(crate) fn new(catalog: Rc<RefCell<CompletionCatalog>>) -> Self {
        Self { catalog }
    }
}

impl CompletionProvider for SqlCompletionProvider {
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text.chars().last().is_some_and(|character| {
            character.is_alphanumeric() || character == '_' || character == '.'
        })
    }

    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let manual = trigger.trigger_kind == lsp_types::CompletionTriggerKind::INVOKED;
        let (text, offset) = completion_window(text, offset);
        let offset = offset.min(text.len());
        let offset = text.floor_char_boundary(offset);
        let before = &text[..offset];
        let token_start = before
            .char_indices()
            .rev()
            .find(|(_, character)| {
                !(character.is_alphanumeric() || *character == '_' || *character == '.')
            })
            .map(|(index, character)| index + character.len_utf8())
            .unwrap_or(0);
        let token = &before[token_start..];
        let qualifier = token
            .rsplit_once('.')
            .map(|(qualifier, _)| clean_identifier(qualifier));
        let query = token.rsplit('.').next().unwrap_or(token);
        let matches = |value: &str| contains_ignore_case(value, query);

        // Parse the whole statement, not just text before the cursor: a
        // qualified reference on an earlier line still needs the FROM alias
        // that appears below it.
        let refs = parse_table_refs(&text);
        let qualified_ref = qualifier
            .as_deref()
            .and_then(|qualifier| resolve_table_ref(&refs, qualifier));
        let replacement_start =
            token_start + token.rfind('.').map(|dot| dot + 1).unwrap_or_default();
        let token_pos = position_for_offset(&text, token_start);
        let replacement_pos = position_for_offset(&text, replacement_start);
        let cursor_pos = position_for_offset(&text, offset);

        let catalog = self.catalog.borrow();
        let schema_filter = qualifier.as_deref().and_then(|qualifier| {
            catalog
                .schemas
                .iter()
                .find(|schema| schema.eq_ignore_ascii_case(qualifier))
                .cloned()
        });
        // `schema.` narrows table suggestions to that schema. A real table
        // alias or table reference still wins and keeps column completion.
        let schema_table_mode = qualified_ref.is_none() && schema_filter.is_some();
        let mut items = Vec::new();
        let mut seen = BTreeSet::new();
        let column_context = qualified_ref
            .clone()
            .or_else(|| manual.then(|| refs.last().cloned()).flatten());
        let show_context_columns = manual && query.is_empty() && column_context.is_some();

        if qualifier.is_none() {
            for keyword in SQL_KEYWORDS {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(keyword) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: (*keyword).to_string(),
                            kind: Some(CompletionItemKind::KEYWORD),
                            detail: Some("SQL syntax".to_string()),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // When the cursor is still on a table reference with no alias,
        // existing aliases belong to other tables. Showing them here invites
        // the user to create a duplicate; only alias candidates are relevant.
        let adding_alias = adding_table_alias(&refs);
        if qualifier.is_none() && !adding_alias {
            for alias in refs.iter().filter_map(|table_ref| table_ref.alias.as_ref()) {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(alias) {
                    let table = refs
                        .iter()
                        .find(|table_ref| table_ref.alias.as_deref() == Some(alias))
                        .map(table_ref_label)
                        .unwrap_or_default();
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: alias.clone(),
                            kind: Some(CompletionItemKind::VARIABLE),
                            detail: Some(format!("{table} alias")),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        if qualifier.is_none()
            && let Some(last) = refs.last()
        {
            for alias in suggest_aliases(last, &refs) {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(&alias) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: alias,
                            kind: Some(CompletionItemKind::VARIABLE),
                            detail: Some(format!("{} table alias", last.table)),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        if qualifier.is_none() && !show_context_columns {
            for schema in &catalog.schemas {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(schema) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: schema.clone(),
                            kind: Some(CompletionItemKind::MODULE),
                            detail: Some("schema".to_string()),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        if qualified_ref.is_none() && !show_context_columns {
            for (schema, table) in &catalog.tables {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if !table_allowed_for_schema(schema_filter.as_deref(), schema) {
                    continue;
                }
                let qualified = format!("{schema}.{table}");
                if matches(table) || matches(&qualified) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: qualified.clone(),
                            kind: Some(CompletionItemKind::CLASS),
                            detail: Some(format!("{schema} table")),
                            // Replace the whole qualified token. Relying on
                            // the menu's default prefix range duplicates the
                            // schema when the user already typed `schema.`.
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: LspRange::new(token_pos, cursor_pos),
                                new_text: qualified,
                            })),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // On manual completion with no prefix, show columns for the table in
        // the current statement instead of every table in the database.
        if !schema_table_mode
            && (column_context.is_some()
                || (!query.is_empty() && qualifier.is_none())
                || token.ends_with('.'))
        {
            for (schema, table, column) in &catalog.columns {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if let Some(table_ref) = &column_context {
                    if table_ref
                        .schema
                        .as_ref()
                        .is_some_and(|ref_schema| !schema.eq_ignore_ascii_case(ref_schema))
                        || !table.eq_ignore_ascii_case(&table_ref.table)
                    {
                        continue;
                    }
                }
                if matches(column) {
                    let detail = format!("{schema}.{table}");
                    let text_edit = qualified_ref.as_ref().map(|_| {
                        CompletionTextEdit::Edit(TextEdit {
                            range: LspRange::new(replacement_pos, cursor_pos),
                            new_text: column.clone(),
                        })
                    });
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: column.clone(),
                            kind: Some(CompletionItemKind::FIELD),
                            detail: Some(detail),
                            text_edit,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        Task::ready(Ok(CompletionResponse::Array(items)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TableRef {
    schema: Option<String>,
    table: String,
    alias: Option<String>,
}

fn table_ref_label(table_ref: &TableRef) -> String {
    match &table_ref.schema {
        Some(schema) => format!("{schema}.{}", table_ref.table),
        None => table_ref.table.clone(),
    }
}

fn table_allowed_for_schema(schema_filter: Option<&str>, schema: &str) -> bool {
    schema_filter.is_none_or(|filter| schema.eq_ignore_ascii_case(filter))
}

fn clean_identifier(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('`')
        .trim_matches('[')
        .trim_matches(']')
        .to_string()
}

fn tokenize_sql(text: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '-' && chars.peek() == Some(&'-') {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    break;
                }
            }
            continue;
        }
        if character == '/' && chars.peek() == Some(&'*') {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
            continue;
        }
        if character == '\'' {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            while let Some(next) = chars.next() {
                if next == '\'' {
                    if chars.peek() == Some(&'\'') {
                        chars.next();
                    } else {
                        break;
                    }
                }
            }
            continue;
        }
        if character.is_alphanumeric()
            || matches!(character, '_' | '.' | '$' | '"' | '`' | '[' | ']')
        {
            current.push(character);
        } else {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current));
            }
            if character == ',' {
                tokens.push(",".to_string());
            }
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn parse_table_refs(text: &str) -> Vec<TableRef> {
    let tokens = tokenize_sql(text);
    let mut refs = Vec::new();
    let mut index = 0;
    while index < tokens.len() {
        let keyword = tokens[index].to_ascii_uppercase();
        if keyword == "ALTER"
            && tokens
                .get(index + 1)
                .is_some_and(|token| token.eq_ignore_ascii_case("TABLE"))
        {
            index += 2;
            if tokens.get(index).is_some_and(|token| {
                token.eq_ignore_ascii_case("ONLY") || token.eq_ignore_ascii_case("IF")
            }) {
                index += 1;
                if tokens
                    .get(index)
                    .is_some_and(|token| token.eq_ignore_ascii_case("EXISTS"))
                {
                    index += 1;
                }
            }
            if let Some(token) = tokens.get(index) {
                let raw = clean_identifier(token);
                if !raw.is_empty() {
                    let (schema, table) = split_table_name(&raw);
                    refs.push(TableRef {
                        schema,
                        table,
                        alias: None,
                    });
                }
            }
            index += 1;
            continue;
        }
        if !matches!(keyword.as_str(), "FROM" | "JOIN" | "UPDATE") {
            index += 1;
            continue;
        }
        index += 1;
        while index < tokens.len() {
            if tokens[index] == "," {
                index += 1;
                continue;
            }
            if is_clause_keyword(&tokens[index]) {
                break;
            }
            let raw = clean_identifier(&tokens[index]);
            if raw.is_empty() {
                break;
            }
            let (schema, table) = split_table_name(&raw);
            index += 1;
            let alias = if index < tokens.len() && tokens[index].eq_ignore_ascii_case("AS") {
                index += 1;
                if index < tokens.len() {
                    let alias = clean_identifier(&tokens[index]);
                    index += 1;
                    (!alias.is_empty()).then_some(alias)
                } else {
                    None
                }
            } else if index < tokens.len() && is_alias_token(&tokens[index]) {
                let alias = clean_identifier(&tokens[index]);
                index += 1;
                (!alias.is_empty()).then_some(alias)
            } else {
                None
            };
            refs.push(TableRef {
                schema,
                table,
                alias,
            });
            if keyword == "FROM" && index < tokens.len() && tokens[index] == "," {
                index += 1;
                continue;
            }
            break;
        }
    }
    refs
}

fn split_table_name(value: &str) -> (Option<String>, String) {
    match value.rsplit_once('.') {
        Some((schema, table)) => (
            Some(
                schema
                    .rsplit('.')
                    .next()
                    .unwrap_or(schema)
                    .trim_matches(['"', '`', '[', ']'])
                    .to_string(),
            ),
            table.trim_matches(['"', '`', '[', ']']).to_string(),
        ),
        None => (None, value.to_string()),
    }
}

fn is_alias_token(token: &str) -> bool {
    token != ","
        && !is_clause_keyword(token)
        && token.chars().all(|character| {
            character.is_alphanumeric() || matches!(character, '_' | '$' | '"' | '`' | '[' | ']')
        })
}

fn is_clause_keyword(token: &str) -> bool {
    matches!(
        token.to_ascii_uppercase().as_str(),
        "SELECT"
            | "FROM"
            | "WHERE"
            | "GROUP"
            | "ORDER"
            | "HAVING"
            | "LIMIT"
            | "OFFSET"
            | "JOIN"
            | "LEFT"
            | "RIGHT"
            | "FULL"
            | "INNER"
            | "CROSS"
            | "OUTER"
            | "ON"
            | "USING"
            | "UNION"
            | "EXCEPT"
            | "INTERSECT"
            | "SET"
            | "VALUES"
            | "RETURNING"
            | "INSERT"
            | "INTO"
            | "UPDATE"
            | "DELETE"
            | "CREATE"
            | "ALTER"
            | "DROP"
            | "WITH"
    )
}

fn resolve_table_ref(refs: &[TableRef], qualifier: &str) -> Option<TableRef> {
    refs.iter()
        .rev()
        .find(|table_ref| {
            table_ref
                .alias
                .as_deref()
                .is_some_and(|alias| alias.eq_ignore_ascii_case(qualifier))
                || table_ref.table.eq_ignore_ascii_case(qualifier)
                || table_ref_label(table_ref).eq_ignore_ascii_case(qualifier)
        })
        .cloned()
}

fn same_table(left: &TableRef, right: &TableRef) -> bool {
    left.table.eq_ignore_ascii_case(&right.table)
}

fn default_alias(table: &str) -> String {
    let alias = table
        .split('_')
        .filter_map(|part| part.chars().next())
        .map(|character| character.to_ascii_lowercase())
        .collect::<String>();
    if alias.is_empty() {
        "t".to_string()
    } else {
        alias
    }
}

fn adding_table_alias(refs: &[TableRef]) -> bool {
    let Some(last) = refs.last() else {
        return false;
    };
    let previous = &refs[..refs.len().saturating_sub(1)];
    last.alias.is_none()
        || previous.iter().any(|table_ref| same_table(table_ref, last))
        || last.alias.as_ref().is_some_and(|alias| {
            previous
                .iter()
                .any(|table_ref| table_ref.alias.as_deref() == Some(alias))
        })
}

fn suggest_aliases(last: &TableRef, refs: &[TableRef]) -> Vec<String> {
    let last_index = refs.len().saturating_sub(1);
    let mut used = refs[..last_index]
        .iter()
        .filter_map(|table_ref| table_ref.alias.as_ref())
        .map(|alias| alias.to_ascii_lowercase())
        .collect::<BTreeSet<_>>();
    if let Some(alias) = &last.alias {
        if !used.contains(&alias.to_ascii_lowercase()) {
            return Vec::new();
        }
        used.insert(alias.to_ascii_lowercase());
    }
    let prior_same = refs[..last_index]
        .iter()
        .filter(|table_ref| same_table(table_ref, last))
        .count();
    let base = last
        .alias
        .clone()
        .unwrap_or_else(|| default_alias(&last.table));
    let start = prior_same + 1;
    let mut aliases = Vec::new();
    for number in start..=start + 8 {
        let candidate = if number == 1 {
            base.clone()
        } else {
            format!("{base}{number}")
        };
        if used.contains(&candidate.to_ascii_lowercase()) {
            continue;
        }
        aliases.push(candidate);
        if aliases.len() == 3 {
            break;
        }
    }
    aliases
}

fn position_for_offset(text: &str, offset: usize) -> Position {
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let line_start = prefix.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let character = prefix[line_start..].encode_utf16().count() as u32;
    Position::new(line, character)
}

fn contains_ignore_case(value: &str, query: &str) -> bool {
    let value = value.as_bytes();
    let query = query.as_bytes();
    query.is_empty()
        || (query.len() <= value.len()
            && value
                .windows(query.len())
                .any(|window| window.eq_ignore_ascii_case(query)))
}

fn push_item(
    items: &mut Vec<CompletionItem>,
    seen: &mut BTreeSet<(String, String)>,
    item: CompletionItem,
) {
    if items.len() >= MAX_COMPLETION_ITEMS {
        return;
    }
    let key = (item.label.clone(), item.detail.clone().unwrap_or_default());
    if seen.insert(key) {
        items.push(item);
    }
}

const SQL_KEYWORDS: &[&str] = &[
    "SELECT",
    "FROM",
    "WHERE",
    "JOIN",
    "INNER JOIN",
    "LEFT JOIN",
    "RIGHT JOIN",
    "FULL JOIN",
    "CROSS JOIN",
    "ON",
    "AS",
    "AND",
    "OR",
    "NOT",
    "NULL",
    "IS NULL",
    "IS NOT NULL",
    "LIKE",
    "IN",
    "BETWEEN",
    "EXISTS",
    "DISTINCT",
    "GROUP BY",
    "ORDER BY",
    "HAVING",
    "LIMIT",
    "OFFSET",
    "UNION",
    "UNION ALL",
    "WITH",
    "CASE",
    "WHEN",
    "THEN",
    "ELSE",
    "END",
    "INSERT INTO",
    "VALUES",
    "UPDATE",
    "SET",
    "DELETE FROM",
    "CREATE TABLE",
    "ALTER TABLE",
    "DROP TABLE",
    "COUNT",
    "SUM",
    "AVG",
    "MIN",
    "MAX",
    "COALESCE",
    "CAST",
    "ASC",
    "DESC",
    "EXPLAIN",
    "ANALYZE",
    "PRAGMA",
    "VACUUM",
    "ATTACH",
    "DETACH",
    "BEGIN",
    "COMMIT",
    "ROLLBACK",
    "SAVEPOINT",
    "TRUNCATE",
    "GRANT",
    "REVOKE",
    "CREATE",
    "ALTER",
    "DROP",
    "CREATE INDEX",
    "CREATE VIEW",
    "PRIMARY KEY",
    "FOREIGN KEY",
    "REFERENCES",
    "UNIQUE",
    "CHECK",
    "DEFAULT",
    "CASCADE",
    "RESTRICT",
    "RETURNING",
    "CONFLICT",
    "DO NOTHING",
    "DO UPDATE",
    "TOP",
    "FETCH FIRST",
    "NULLS FIRST",
    "NULLS LAST",
    "OVER",
    "PARTITION BY",
    "ROW_NUMBER",
    "RANK",
    "DENSE_RANK",
    "LAG",
    "LEAD",
    "NOW",
    "CURRENT_DATE",
    "CURRENT_TIMESTAMP",
    "DATE_TRUNC",
    "EXTRACT",
    "SUBSTRING",
    "TRIM",
    "LOWER",
    "UPPER",
    "LENGTH",
    "REPLACE",
    "CONCAT",
    "MERGE",
    "MATCHED",
    "USING",
    "START WITH",
    "CONNECT BY",
    "DECODE",
    "NVL",
    "ROWNUM",
    "DUAL",
];

#[cfg(test)]
mod tests {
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
        let refs = parse_table_refs(
            "SELECT u.email FROM public.users AS u JOIN orders o ON o.user_id = u.id",
        );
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
        let refs =
            parse_table_refs("ALTER TABLE maintenance.maintenances_to_personnels\nDROP COLUMN ");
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
}
