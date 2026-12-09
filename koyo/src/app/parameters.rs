//! Placeholder detection and SQL literal rendering for query parameters.
//!
//! Koyo supports `{{name}}`, `[[name]]`, and PostgreSQL-style `$1` tokens.
//! Values are rendered as engine-specific SQL literals, so the same query text
//! works across every supported database without changing driver bind syntax.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use koyo_core::models::Engine;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ParameterKey {
    Named(String),
    Positional(usize),
}

impl ParameterKey {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Named(name) => name.clone(),
            Self::Positional(position) => format!("${position}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Placeholder {
    pub(crate) key: ParameterKey,
    pub(crate) range: Range<usize>,
}

/// Find placeholder tokens outside strings, quoted identifiers, and comments.
pub(crate) fn find_placeholders(sql: &str, engine: Engine) -> Vec<Placeholder> {
    let bytes = sql.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\'' | b'"' | b'`' => {
                index = skip_quoted(bytes, index, bytes[index], engine);
            }
            b'[' if engine == Engine::SqlServer && bytes.get(index + 1) != Some(&b'[') => {
                index = skip_quoted(bytes, index, b']', engine);
            }
            b'-' if bytes.get(index + 1) == Some(&b'-') => {
                index = skip_line(bytes, index + 2);
            }
            b'#' if matches!(engine, Engine::Mysql | Engine::Mariadb) => {
                index = skip_line(bytes, index + 1);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(bytes, index + 2);
            }
            b'$' => {
                if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
                    let start = index;
                    index += 1;
                    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                        index += 1;
                    }
                    if let Ok(position) = sql[start + 1..index].parse::<usize>()
                        && position > 0
                    {
                        found.push(Placeholder {
                            key: ParameterKey::Positional(position),
                            range: start..index,
                        });
                    }
                } else if let Some(end) = dollar_quoted_end(bytes, index) {
                    index = end;
                } else {
                    index += 1;
                }
            }
            b'{' if bytes.get(index + 1) == Some(&b'{') => {
                if let Some(end) = sql[index + 2..].find("}}") {
                    let content = &sql[index + 2..index + 2 + end];
                    let name = content.trim();
                    if !name.is_empty() {
                        found.push(Placeholder {
                            key: ParameterKey::Named(name.to_string()),
                            range: index..index + 2 + end + 2,
                        });
                    }
                    index += 2 + end + 2;
                } else {
                    index += 1;
                }
            }
            b'[' if bytes.get(index + 1) == Some(&b'[') => {
                if let Some(end) = sql[index + 2..].find("]]") {
                    let content = &sql[index + 2..index + 2 + end];
                    let name = content.trim();
                    if !name.is_empty() {
                        found.push(Placeholder {
                            key: ParameterKey::Named(name.to_string()),
                            range: index..index + 2 + end + 2,
                        });
                    }
                    index += 2 + end + 2;
                } else {
                    index += 1;
                }
            }
            b':' if engine == Engine::Oracle => {
                if matches!(bytes.get(index + 1), Some(b':') | Some(b'=')) {
                    // PostgreSQL-style casts and PL/SQL assignments are not binds.
                    index += 2;
                } else if let Some(end) = oracle_bind_end(bytes, index + 1) {
                    let name = &sql[index + 1..end];
                    found.push(Placeholder {
                        key: ParameterKey::Named(name.to_string()),
                        range: index..end,
                    });
                    index = end;
                } else {
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    found
}

/// One field per distinct token, in first-appearance order.
pub(crate) fn unique_keys(placeholders: &[Placeholder]) -> Vec<ParameterKey> {
    let mut seen = HashSet::new();
    placeholders
        .iter()
        .filter(|placeholder| seen.insert(placeholder.key.clone()))
        .map(|placeholder| placeholder.key.clone())
        .collect()
}

pub(crate) fn substitute(
    sql: &str,
    placeholders: &[Placeholder],
    values: &HashMap<ParameterKey, String>,
    raw: &HashMap<ParameterKey, bool>,
    engine: Engine,
) -> String {
    let mut output = String::with_capacity(sql.len());
    let mut cursor = 0;
    for placeholder in placeholders {
        if placeholder.range.start < cursor {
            continue;
        }
        output.push_str(&sql[cursor..placeholder.range.start]);
        let value = values
            .get(&placeholder.key)
            .map(String::as_str)
            .unwrap_or_default();
        if raw.get(&placeholder.key).copied().unwrap_or(false) {
            output.push_str(value);
        } else {
            output.push_str(&sql_literal(value, engine));
        }
        cursor = placeholder.range.end;
    }
    output.push_str(&sql[cursor..]);
    output
}

/// Render a user value as a SQL literal. Clearly numeric, boolean, and NULL
/// values stay bare; everything else is quoted and escaped for the engine.
pub(crate) fn sql_literal(value: &str, engine: Engine) -> String {
    let trimmed = value.trim();
    if trimmed.eq_ignore_ascii_case("null") {
        return "NULL".into();
    }
    if trimmed.eq_ignore_ascii_case("true") {
        return match engine {
            Engine::SqlServer | Engine::Oracle => "1".into(),
            _ => "TRUE".into(),
        };
    }
    if trimmed.eq_ignore_ascii_case("false") {
        return match engine {
            Engine::SqlServer | Engine::Oracle => "0".into(),
            _ => "FALSE".into(),
        };
    }
    if is_number(trimmed) {
        return trimmed.to_string();
    }

    match engine {
        Engine::Mysql | Engine::Mariadb => {
            format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
        }
        Engine::SqlServer => format!("N'{}'", value.replace('\'', "''")),
        _ => format!("'{}'", value.replace('\'', "''")),
    }
}

fn is_number(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let lower = value.to_ascii_lowercase();
    if lower.contains("inf") || lower.contains("nan") {
        return false;
    }
    value.parse::<f64>().is_ok()
}

fn oracle_bind_end(bytes: &[u8], start: usize) -> Option<usize> {
    let first = *bytes.get(start)?;
    if !(first.is_ascii_alphabetic() || first == b'_' || first.is_ascii_digit()) {
        return None;
    }
    let mut end = start;
    while bytes
        .get(end)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(*byte, b'_' | b'$' | b'#'))
    {
        end += 1;
    }
    Some(end)
}

pub(crate) fn skip_quoted(bytes: &[u8], mut index: usize, quote: u8, engine: Engine) -> usize {
    index += 1;
    while index < bytes.len() {
        if bytes[index] == b'\\'
            && quote == b'\''
            && matches!(engine, Engine::Mysql | Engine::Mariadb)
        {
            index = (index + 2).min(bytes.len());
        } else if bytes[index] == quote {
            if bytes.get(index + 1) == Some(&quote) {
                index += 2;
            } else {
                return index + 1;
            }
        } else {
            index += 1;
        }
    }
    bytes.len()
}

pub(crate) fn skip_line(bytes: &[u8], mut index: usize) -> usize {
    while index < bytes.len() && bytes[index] != b'\n' {
        index += 1;
    }
    index
}

pub(crate) fn skip_block_comment(bytes: &[u8], mut index: usize) -> usize {
    while index + 1 < bytes.len() {
        if bytes[index] == b'*' && bytes[index + 1] == b'/' {
            return index + 2;
        }
        index += 1;
    }
    bytes.len()
}

pub(crate) fn dollar_quoted_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut tag_end = start + 1;
    while bytes
        .get(tag_end)
        .is_some_and(|byte| byte.is_ascii_alphanumeric() || *byte == b'_')
    {
        tag_end += 1;
    }
    if bytes.get(tag_end) != Some(&b'$') {
        return None;
    }
    let tag = &bytes[start + 1..tag_end];
    let opening_end = tag_end + 1;
    let mut index = opening_end;
    while index + tag.len() + 1 < bytes.len() {
        if bytes[index] == b'$'
            && &bytes[index + 1..index + 1 + tag.len()] == tag
            && bytes.get(index + 1 + tag.len()) == Some(&b'$')
        {
            return Some(index + tag.len() + 2);
        }
        index += 1;
    }
    Some(bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(sql: &str, engine: Engine) -> Vec<ParameterKey> {
        unique_keys(&find_placeholders(sql, engine))
    }

    #[test]
    fn finds_all_placeholder_styles_and_deduplicates() {
        assert_eq!(
            keys(
                "SELECT * FROM t WHERE a = {{a}} AND b = $1 AND c = [[c]] AND d = {{a}}",
                Engine::Postgres
            ),
            vec![
                ParameterKey::Named("a".into()),
                ParameterKey::Positional(1),
                ParameterKey::Named("c".into()),
            ]
        );
    }

    #[test]
    fn ignores_literals_comments_and_dollar_quotes() {
        assert!(
            keys(
                "SELECT '{{a}}', \"[[b]]\", `$1`, [c], -- {{d}}\n/* $2 */ $$ {{e}} $$",
                Engine::Postgres
            )
            .is_empty()
        );
        assert_eq!(
            keys(
                "SELECT $$ body {{x}} $$, $tag$ $1 $tag$, {{real}}",
                Engine::Postgres
            ),
            vec![ParameterKey::Named("real".into())]
        );
        assert!(keys("SELECT [{{a}}] FROM [dbo].[t]", Engine::SqlServer).is_empty());
        assert!(
            keys("SELECT 1 # {{ignored}}\n, {{kept}}", Engine::Mysql)
                == vec![ParameterKey::Named("kept".into())]
        );
    }

    #[test]
    fn oracle_colon_binds_are_placeholders() {
        assert_eq!(
            keys(
                "SELECT * FROM t WHERE id = :id AND name = :name AND n = :1 AND lbl = :2",
                Engine::Oracle
            ),
            vec![
                ParameterKey::Named("id".into()),
                ParameterKey::Named("name".into()),
                ParameterKey::Named("1".into()),
                ParameterKey::Named("2".into()),
            ]
        );

        // Assignments, casts, quoted text, and comments are not binds.
        assert_eq!(
            keys(
                "BEGIN n := :real; -- :ignored\n v := 't:lit'; END;",
                Engine::Oracle
            ),
            vec![ParameterKey::Named("real".into())]
        );
        assert!(keys("SELECT x::int FROM t WHERE y = ':notbind'", Engine::Oracle).is_empty());
        // Other engines keep colon text alone.
        assert!(keys("SELECT x::int FROM t WHERE id = :id", Engine::Postgres).is_empty());
    }

    #[test]
    fn substitutes_literals_and_raw_values() {
        let sql = "SELECT * FROM t WHERE name = {{name}} AND id = $1 AND limit = [[n]]";
        let placeholders = find_placeholders(sql, Engine::Postgres);
        let values = HashMap::from([
            (ParameterKey::Named("name".into()), "O'Brien".to_string()),
            (ParameterKey::Positional(1), "42".to_string()),
            (ParameterKey::Named("n".into()), "10".to_string()),
        ]);
        let raw = HashMap::from([(ParameterKey::Named("n".into()), true)]);
        assert_eq!(
            substitute(sql, &placeholders, &values, &raw, Engine::Postgres),
            "SELECT * FROM t WHERE name = 'O''Brien' AND id = 42 AND limit = 10"
        );
    }

    #[test]
    fn renders_engine_literals() {
        assert_eq!(sql_literal("true", Engine::SqlServer), "1");
        assert_eq!(sql_literal("FALSE", Engine::Oracle), "0");
        assert_eq!(sql_literal("null", Engine::Postgres), "NULL");
        assert_eq!(sql_literal("1.5e3", Engine::Mysql), "1.5e3");
        assert_eq!(sql_literal("a\\b'c", Engine::Mysql), "'a\\\\b''c'");
        assert_eq!(sql_literal("plain", Engine::SqlServer), "N'plain'");
        assert_eq!(sql_literal("O'Brien", Engine::Sqlite), "'O''Brien'");
    }
}
