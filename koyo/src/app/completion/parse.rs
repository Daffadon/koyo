use std::collections::BTreeSet;

use lsp_types::CompletionItem;

use super::MAX_COMPLETION_ITEMS;
use lsp_types::Position;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct TableRef {
    pub(super) schema: Option<String>,
    pub(super) table: String,
    pub(super) alias: Option<String>,
}

pub(super) fn table_ref_label(table_ref: &TableRef) -> String {
    match &table_ref.schema {
        Some(schema) => format!("{schema}.{}", table_ref.table),
        None => table_ref.table.clone(),
    }
}

pub(super) fn table_allowed_for_schema(schema_filter: Option<&str>, schema: &str) -> bool {
    schema_filter.is_none_or(|filter| schema.eq_ignore_ascii_case(filter))
}

pub(super) fn clean_identifier(value: &str) -> String {
    value
        .trim()
        .trim_matches('"')
        .trim_matches('`')
        .trim_matches('[')
        .trim_matches(']')
        .to_string()
}

pub(super) fn tokenize_sql(text: &str) -> Vec<String> {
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

pub(super) fn parse_table_refs(text: &str) -> Vec<TableRef> {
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

pub(super) fn split_table_name(value: &str) -> (Option<String>, String) {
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

pub(super) fn is_alias_token(token: &str) -> bool {
    token != ","
        && !is_clause_keyword(token)
        && token.chars().all(|character| {
            character.is_alphanumeric() || matches!(character, '_' | '$' | '"' | '`' | '[' | ']')
        })
}

pub(super) fn is_clause_keyword(token: &str) -> bool {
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

pub(super) fn resolve_table_ref(refs: &[TableRef], qualifier: &str) -> Option<TableRef> {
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

pub(super) fn same_table(left: &TableRef, right: &TableRef) -> bool {
    left.table.eq_ignore_ascii_case(&right.table)
}

pub(super) fn default_alias(table: &str) -> String {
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

pub(super) fn adding_table_alias(refs: &[TableRef]) -> bool {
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

pub(super) fn suggest_aliases(last: &TableRef, refs: &[TableRef]) -> Vec<String> {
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

pub(super) fn position_for_offset(text: &str, offset: usize) -> Position {
    let prefix = &text[..offset];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let line_start = prefix.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let character = prefix[line_start..].encode_utf16().count() as u32;
    Position::new(line, character)
}

pub(super) fn contains_ignore_case(value: &str, query: &str) -> bool {
    let value = value.as_bytes();
    let query = query.as_bytes();
    query.is_empty()
        || (query.len() <= value.len()
            && value
                .windows(query.len())
                .any(|window| window.eq_ignore_ascii_case(query)))
}

pub(super) fn push_item(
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

pub(super) const SQL_KEYWORDS: &[&str] = &[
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
