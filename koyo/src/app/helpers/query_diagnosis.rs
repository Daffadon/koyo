use std::time::Duration;

use koyo_core::models::{ColumnCatalogEntry, Engine};
use koyo_core::sql_script::has_mode_dependent_quotes;

use crate::app::{dollar_quoted_end, single_statement, skip_block_comment, skip_line, skip_quoted};

pub(crate) const DIAGNOSIS_MAX_CONDITIONS: usize = 8;
pub(crate) const DIAGNOSIS_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DiagnosisProbeKind {
    WithoutWhere,
    OnlyCondition(usize),
    WithoutCondition(usize),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiagnosisProbe {
    pub(crate) kind: DiagnosisProbeKind,
    pub(crate) label: String,
    pub(crate) sql: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiagnosisPlan {
    pub(crate) conditions: Vec<String>,
    pub(crate) probes: Vec<DiagnosisProbe>,
    pub(crate) hints: Vec<String>,
    pub(crate) opaque_where: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProbeOutcome {
    Matched,
    Empty,
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiagnosisProbeResult {
    pub(crate) kind: DiagnosisProbeKind,
    pub(crate) label: String,
    pub(crate) sql: String,
    pub(crate) outcome: ProbeOutcome,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DiagnosisReport {
    pub(crate) summary: String,
    pub(crate) probes: Vec<DiagnosisProbeResult>,
    pub(crate) hints: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) enum QueryDiagnosis {
    Running,
    Ready(DiagnosisReport),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenKind {
    Word,
    Number,
    String,
    Symbol(u8),
}

#[derive(Clone, Copy, Debug)]
struct Token {
    kind: TokenKind,
    start: usize,
    end: usize,
    depth: usize,
}

fn is_word_start(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn is_word_continue(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80
}

fn tokenize(sql: &str, engine: Engine) -> Vec<Token> {
    let bytes = sql.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut depth = 0usize;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => index += 1,
            b'-' if bytes.get(index + 1) == Some(&b'-') => index = skip_line(bytes, index + 2),
            b'#' if matches!(engine, Engine::Mysql | Engine::Mariadb) => {
                index = skip_line(bytes, index + 1);
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                index = skip_block_comment(bytes, index + 2);
            }
            b'\'' | b'"' | b'`' => {
                let end = skip_quoted(bytes, index, byte, engine);
                tokens.push(Token {
                    kind: TokenKind::String,
                    start: index,
                    end,
                    depth,
                });
                index = end;
            }
            b'[' if engine == Engine::SqlServer && bytes.get(index + 1) != Some(&b'[') => {
                let end = skip_quoted(bytes, index, b']', engine);
                tokens.push(Token {
                    kind: TokenKind::String,
                    start: index,
                    end,
                    depth,
                });
                index = end;
            }
            b'$' => {
                if let Some(end) = dollar_quoted_end(bytes, index) {
                    tokens.push(Token {
                        kind: TokenKind::String,
                        start: index,
                        end,
                        depth,
                    });
                    index = end;
                } else if bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
                    let start = index;
                    index += 1;
                    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
                        index += 1;
                    }
                    tokens.push(Token {
                        kind: TokenKind::Symbol(b'$'),
                        start,
                        end: index,
                        depth,
                    });
                } else {
                    tokens.push(Token {
                        kind: TokenKind::Symbol(b'$'),
                        start: index,
                        end: index + 1,
                        depth,
                    });
                    index += 1;
                }
            }
            b'(' => {
                tokens.push(Token {
                    kind: TokenKind::Symbol(b'('),
                    start: index,
                    end: index + 1,
                    depth,
                });
                depth += 1;
                index += 1;
            }
            b')' => {
                depth = depth.saturating_sub(1);
                tokens.push(Token {
                    kind: TokenKind::Symbol(b')'),
                    start: index,
                    end: index + 1,
                    depth,
                });
                index += 1;
            }
            _ if is_word_start(byte) => {
                let start = index;
                index += 1;
                while bytes.get(index).is_some_and(|byte| is_word_continue(*byte)) {
                    index += 1;
                }
                tokens.push(Token {
                    kind: TokenKind::Word,
                    start,
                    end: index,
                    depth,
                });
            }
            _ if byte.is_ascii_digit() => {
                let start = index;
                index += 1;
                while bytes
                    .get(index)
                    .is_some_and(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_'))
                {
                    index += 1;
                }
                tokens.push(Token {
                    kind: TokenKind::Number,
                    start,
                    end: index,
                    depth,
                });
            }
            _ => {
                tokens.push(Token {
                    kind: TokenKind::Symbol(byte),
                    start: index,
                    end: index + 1,
                    depth,
                });
                index += 1;
            }
        }
    }
    tokens
}

fn token_text<'a>(sql: &'a str, token: &Token) -> &'a str {
    &sql[token.start..token.end]
}

fn is_word(sql: &str, token: &Token, keyword: &str) -> bool {
    token.kind == TokenKind::Word && token_text(sql, token).eq_ignore_ascii_case(keyword)
}

fn is_symbol(token: &Token, symbol: u8) -> bool {
    token.kind == TokenKind::Symbol(symbol)
}

fn is_boundary_word(sql: &str, token: &Token) -> bool {
    [
        "GROUP",
        "HAVING",
        "WINDOW",
        "ORDER",
        "LIMIT",
        "OFFSET",
        "FETCH",
        "FOR",
        "UNION",
        "INTERSECT",
        "EXCEPT",
        "MINUS",
        "OPTION",
        "RETURNING",
    ]
    .iter()
    .any(|keyword| is_word(sql, token, keyword))
}

fn ensure_read_only(sql: &str, tokens: &[Token]) -> Result<(), String> {
    const BLOCKED: &[&str] = &[
        "INSERT",
        "UPDATE",
        "DELETE",
        "MERGE",
        "TRUNCATE",
        "ALTER",
        "DROP",
        "CREATE",
        "GRANT",
        "REVOKE",
        "CALL",
        "EXEC",
        "EXECUTE",
        "COPY",
        "VACUUM",
        "ANALYZE",
        "ATTACH",
        "DETACH",
        "PRAGMA",
        "REINDEX",
        "CLUSTER",
        "REFRESH",
        "INTO",
        "NEXTVAL",
        "SETVAL",
        "LO_IMPORT",
        "LO_EXPORT",
        "LO_UNLINK",
        "LO_CREATE",
        "LO_FROM_BYTEA",
        "LO_PUT",
        "DBLINK_EXEC",
        "PG_TERMINATE_BACKEND",
        "PG_CANCEL_BACKEND",
        "SET_CONFIG",
    ];
    for token in tokens {
        if token.kind == TokenKind::Word
            && BLOCKED
                .iter()
                .any(|keyword| token_text(sql, token).eq_ignore_ascii_case(keyword))
        {
            return Err("Only read-only SELECT queries can be diagnosed.".into());
        }
    }
    for pair in tokens.windows(2) {
        if pair[0].depth == 0
            && pair[1].depth == 0
            && is_word(sql, &pair[0], "FOR")
            && (is_word(sql, &pair[1], "SHARE")
                || is_word(sql, &pair[1], "UPDATE")
                || is_word(sql, &pair[1], "NO")
                || is_word(sql, &pair[1], "KEY"))
        {
            return Err("Locking SELECT queries can not be diagnosed.".into());
        }
        if pair[0].depth == 0
            && pair[1].depth == 0
            && is_word(sql, &pair[0], "LOCK")
            && is_word(sql, &pair[1], "IN")
        {
            return Err("Locking SELECT queries can not be diagnosed.".into());
        }
    }
    Ok(())
}

fn presence_sql(
    engine: Engine,
    prefix: &str,
    from_clause: &str,
    where_expression: Option<&str>,
) -> String {
    let projection = match engine {
        Engine::SqlServer => "SELECT TOP (1) 1",
        _ => "SELECT 1",
    };
    let suffix = match engine {
        Engine::SqlServer => "",
        Engine::Oracle => " FETCH FIRST 1 ROWS ONLY",
        _ => " LIMIT 1",
    };
    match where_expression {
        Some(expression) => {
            format!("{prefix}{projection} {from_clause}WHERE {expression}\n{suffix}")
        }
        None => format!("{prefix}{projection} {from_clause}\n{suffix}"),
    }
}

pub(crate) fn display_condition(condition: &str) -> String {
    let single_line = condition.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() > 72 {
        let mut truncated = single_line.chars().take(71).collect::<String>();
        truncated.push('…');
        truncated
    } else {
        single_line
    }
}

fn push_hint(hints: &mut Vec<String>, hint: String) {
    if !hints.iter().any(|existing| existing == &hint) {
        hints.push(hint);
    }
}

fn condition_uses_null_equality(condition: &str, engine: Engine) -> bool {
    let tokens = tokenize(condition, engine);
    for (index, token) in tokens.iter().enumerate() {
        if !is_word(condition, token, "NULL") {
            continue;
        }
        if index >= 1 && is_symbol(&tokens[index - 1], b'=') {
            return true;
        }
        if index >= 2
            && ((is_symbol(&tokens[index - 2], b'<') && is_symbol(&tokens[index - 1], b'>'))
                || (is_symbol(&tokens[index - 2], b'!') && is_symbol(&tokens[index - 1], b'=')))
        {
            return true;
        }
        if let Some(next) = tokens.get(index + 1)
            && is_symbol(next, b'=')
        {
            return true;
        }
        if let (Some(first), Some(second)) = (tokens.get(index + 1), tokens.get(index + 2))
            && ((is_symbol(first, b'<') && is_symbol(second, b'>'))
                || (is_symbol(first, b'!') && is_symbol(second, b'=')))
        {
            return true;
        }
    }
    false
}

fn is_numeric_type(data_type: &str) -> bool {
    let lower = data_type.to_ascii_lowercase();
    if lower.contains("interval") || lower.contains("point") {
        return false;
    }
    lower.contains("int")
        || lower.contains("num")
        || lower.contains("dec")
        || lower.contains("real")
        || lower.contains("double")
        || lower.contains("float")
        || lower.contains("money")
        || lower.contains("serial")
        || lower.contains("number")
}

fn quoted_numeric_hint(
    condition: &str,
    engine: Engine,
    columns: &[ColumnCatalogEntry],
) -> Option<String> {
    let tokens = tokenize(condition, engine);
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != TokenKind::String {
            continue;
        }
        let raw = token_text(condition, token);
        if raw.len() < 3 || !raw.starts_with('\'') || !raw.ends_with('\'') {
            continue;
        }
        let inner = &raw[1..raw.len() - 1];
        if inner.contains('\'') || inner.trim().parse::<f64>().is_err() {
            continue;
        }
        let operator_index = if index >= 2
            && ((is_symbol(&tokens[index - 2], b'<') && is_symbol(&tokens[index - 1], b'>'))
                || ((is_symbol(&tokens[index - 2], b'!')
                    || is_symbol(&tokens[index - 2], b'<')
                    || is_symbol(&tokens[index - 2], b'>'))
                    && is_symbol(&tokens[index - 1], b'=')))
        {
            Some(index - 2)
        } else if index >= 1
            && (is_symbol(&tokens[index - 1], b'=')
                || is_symbol(&tokens[index - 1], b'<')
                || is_symbol(&tokens[index - 1], b'>'))
        {
            Some(index - 1)
        } else {
            None
        };
        let Some(operator_index) = operator_index else {
            continue;
        };
        if operator_index == 0 {
            continue;
        }
        let column_token = tokens[operator_index - 1];
        if column_token.kind != TokenKind::Word {
            continue;
        }
        let column_name = token_text(condition, &column_token);
        let matching = columns
            .iter()
            .filter(|column| column.column.eq_ignore_ascii_case(column_name))
            .map(|column| column.data_type.as_str())
            .collect::<Vec<_>>();
        if matching.is_empty() || !matching.iter().all(|data_type| is_numeric_type(data_type)) {
            continue;
        }
        return Some(format!(
            "`{}` compares numeric column `{column_name}` to a quoted string; if the value is numeric, remove the quotes.",
            display_condition(condition)
        ));
    }
    None
}

fn limit_zero(sql: &str, tokens: &[Token], start: usize) -> bool {
    for (index, token) in tokens.iter().enumerate() {
        if token.start < start || token.depth != 0 {
            continue;
        }
        if is_word(sql, token, "LIMIT") {
            if let Some(next) = tokens.get(index + 1)
                && next.depth == 0
                && next.kind == TokenKind::Number
                && token_text(sql, next)
                    .parse::<f64>()
                    .is_ok_and(|value| value == 0.0)
            {
                return true;
            }
        } else if is_word(sql, token, "FETCH") {
            for lookahead in tokens.iter().skip(index + 1).take(4) {
                if lookahead.depth != 0 {
                    continue;
                }
                if lookahead.kind == TokenKind::Number {
                    if token_text(sql, lookahead)
                        .parse::<f64>()
                        .is_ok_and(|value| value == 0.0)
                    {
                        return true;
                    }
                    break;
                }
            }
        }
    }
    false
}

fn top_zero(sql: &str, tokens: &[Token]) -> bool {
    for (index, token) in tokens.iter().enumerate() {
        if token.depth != 0 || !is_word(sql, token, "TOP") {
            continue;
        }
        let mut lookahead = index + 1;
        let parens = tokens
            .get(lookahead)
            .is_some_and(|token| is_symbol(token, b'('));
        if parens {
            lookahead += 1;
        }
        let Some(value) = tokens.get(lookahead) else {
            continue;
        };
        if value.kind == TokenKind::Number
            && value.depth == usize::from(parens)
            && token_text(sql, value)
                .parse::<f64>()
                .is_ok_and(|value| value == 0.0)
            && (!parens
                || tokens
                    .get(lookahead + 1)
                    .is_some_and(|token| is_symbol(token, b')')))
        {
            return true;
        }
    }
    false
}

pub(crate) fn plan_empty_result_diagnosis(
    sql: &str,
    engine: Engine,
    columns: &[ColumnCatalogEntry],
) -> Result<DiagnosisPlan, String> {
    if has_mode_dependent_quotes(sql, engine) {
        return Err(
            "Diagnosis cannot safely parse MySQL backslash-quote escapes because they depend on the server SQL mode."
                .into(),
        );
    }
    let statement = single_statement(sql, engine)
        .ok_or_else(|| "Diagnosis needs a single statement.".to_string())?
        .trim();
    if statement.is_empty() {
        return Err("Enter a query to diagnose.".into());
    }
    let tokens = tokenize(statement, engine);
    let Some(first) = tokens.first() else {
        return Err("Enter a query to diagnose.".into());
    };
    if !(is_word(statement, first, "SELECT") || is_word(statement, first, "WITH")) {
        return Err("Only read-only SELECT queries can be diagnosed.".into());
    }
    ensure_read_only(statement, &tokens)?;

    let select_positions = tokens
        .iter()
        .enumerate()
        .filter(|(_, token)| token.depth == 0 && is_word(statement, token, "SELECT"))
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    if select_positions.is_empty() {
        return Err("Only SELECT queries can be diagnosed.".into());
    }
    if select_positions.len() > 1 {
        return Err("Set operations are not diagnosed yet.".into());
    }
    let select_index = select_positions[0];
    let select_token = tokens[select_index];

    let Some((from_index, from_token)) = tokens
        .iter()
        .enumerate()
        .skip(select_index + 1)
        .find(|(_, token)| token.depth == 0 && is_word(statement, token, "FROM"))
        .map(|(index, token)| (index, *token))
    else {
        return Err("Queries without FROM are not diagnosed yet.".into());
    };

    for token in tokens.iter().skip(select_index + 1) {
        if token.depth != 0 {
            continue;
        }
        if is_word(statement, token, "GROUP") || is_word(statement, token, "HAVING") {
            return Err("GROUP BY and HAVING queries are not diagnosed yet.".into());
        }
        if ["UNION", "INTERSECT", "EXCEPT", "MINUS"]
            .iter()
            .any(|keyword| is_word(statement, token, keyword))
        {
            return Err("Set operations are not diagnosed yet.".into());
        }
    }

    let Some((where_index, where_token)) = tokens
        .iter()
        .enumerate()
        .skip(from_index + 1)
        .find(|(_, token)| token.depth == 0 && is_word(statement, token, "WHERE"))
        .map(|(index, token)| (index, *token))
    else {
        return Err("The query has no WHERE clause to diagnose.".into());
    };

    let where_end = tokens
        .iter()
        .skip(where_index + 1)
        .find(|token| token.depth == 0 && is_boundary_word(statement, token))
        .map_or(statement.len(), |token| token.start);
    let where_expression = statement[where_token.end..where_end].trim();
    if where_expression.is_empty() {
        return Err("The WHERE clause is empty.".into());
    }

    let prefix = &statement[..select_token.start];
    let from_clause = &statement[from_token.start..where_token.start];
    let tail_start = where_end;

    let where_tokens = tokens
        .iter()
        .copied()
        .filter(|token| token.start >= where_token.end && token.end <= where_end)
        .collect::<Vec<_>>();
    let mut split_points = Vec::new();
    let mut has_top_or = false;
    let mut between_pending = false;
    let mut case_depth = 0usize;
    for token in &where_tokens {
        if token.depth != 0 {
            continue;
        }
        if is_word(statement, token, "CASE") {
            case_depth += 1;
            continue;
        }
        if is_word(statement, token, "END") {
            case_depth = case_depth.saturating_sub(1);
            continue;
        }
        if case_depth > 0 {
            continue;
        }
        if is_word(statement, token, "BETWEEN") {
            between_pending = true;
            continue;
        }
        if is_word(statement, token, "AND") {
            if between_pending {
                between_pending = false;
            } else {
                split_points.push((token.start, token.end));
            }
        } else if is_word(statement, token, "OR") {
            has_top_or = true;
        }
    }

    let mut hints = Vec::new();
    let has_paging = tail_start < statement.len()
        && tokens.iter().any(|token| {
            token.start >= tail_start
                && token.depth == 0
                && (is_word(statement, token, "LIMIT")
                    || is_word(statement, token, "OFFSET")
                    || is_word(statement, token, "FETCH"))
        });
    if limit_zero(statement, &tokens, tail_start) || top_zero(statement, &tokens) {
        push_hint(
            &mut hints,
            "The query has a zero row limit (`LIMIT 0`, `TOP 0`, or `FETCH FIRST 0`); it always returns no rows regardless of filters.".into(),
        );
    } else if has_paging {
        push_hint(
            &mut hints,
            "Probes ignore ORDER BY and paging (LIMIT/OFFSET/FETCH); if the filters match rows, paging may be hiding them.".into(),
        );
    }

    let mut opaque_where = false;
    let mut conditions = Vec::new();
    if has_top_or {
        opaque_where = true;
        push_hint(
            &mut hints,
            "The WHERE clause uses OR, so conditions were not split; only removing the whole WHERE clause was probed.".into(),
        );
    } else if split_points.is_empty() {
        conditions.push(where_expression.to_string());
    } else {
        let mut start = where_token.end;
        for (split_start, split_end) in split_points {
            let condition = statement[start..split_start].trim();
            if condition.is_empty() {
                return Err("Could not split the WHERE conditions safely.".into());
            }
            conditions.push(condition.to_string());
            start = split_end;
        }
        let condition = statement[start..where_end].trim();
        if condition.is_empty() {
            return Err("Could not split the WHERE conditions safely.".into());
        }
        conditions.push(condition.to_string());
    }

    if conditions.len() > DIAGNOSIS_MAX_CONDITIONS {
        conditions.truncate(DIAGNOSIS_MAX_CONDITIONS);
        push_hint(
            &mut hints,
            format!("Only the first {DIAGNOSIS_MAX_CONDITIONS} WHERE conditions were probed."),
        );
    }

    let hint_conditions = if opaque_where {
        vec![where_expression]
    } else {
        conditions.iter().map(String::as_str).collect::<Vec<_>>()
    };
    for condition in hint_conditions {
        if condition_uses_null_equality(condition, engine) {
            push_hint(
                &mut hints,
                format!(
                    "`{}` compares with NULL using equality; use IS NULL or IS NOT NULL instead.",
                    display_condition(condition)
                ),
            );
        }
        if let Some(hint) = quoted_numeric_hint(condition, engine, columns) {
            push_hint(&mut hints, hint);
        }
    }

    let mut probes = vec![DiagnosisProbe {
        kind: DiagnosisProbeKind::WithoutWhere,
        label: "Without WHERE".into(),
        sql: presence_sql(engine, prefix, from_clause, None),
    }];
    if !opaque_where && conditions.len() > 1 {
        for (index, condition) in conditions.iter().enumerate() {
            probes.push(DiagnosisProbe {
                kind: DiagnosisProbeKind::OnlyCondition(index),
                label: format!("Only `{}`", display_condition(condition)),
                sql: presence_sql(engine, prefix, from_clause, Some(condition)),
            });
        }
        for (index, condition) in conditions.iter().enumerate() {
            let expression = conditions
                .iter()
                .enumerate()
                .filter(|(other, _)| *other != index)
                .map(|(_, condition)| condition.as_str())
                .collect::<Vec<_>>()
                .join("\nAND\n");
            probes.push(DiagnosisProbe {
                kind: DiagnosisProbeKind::WithoutCondition(index),
                label: format!("Without `{}`", display_condition(condition)),
                sql: presence_sql(engine, prefix, from_clause, Some(&expression)),
            });
        }
    }

    Ok(DiagnosisPlan {
        conditions,
        probes,
        hints,
        opaque_where,
    })
}

pub(crate) fn can_diagnose_empty_result(sql: &str, engine: Engine) -> bool {
    plan_empty_result_diagnosis(sql, engine, &[]).is_ok()
}

fn condition_list(conditions: &[String]) -> String {
    conditions
        .iter()
        .map(|condition| format!("`{}`", display_condition(condition)))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn build_diagnosis_report(
    plan: &DiagnosisPlan,
    probes: Vec<DiagnosisProbeResult>,
) -> DiagnosisReport {
    let base = probes
        .iter()
        .find(|probe| probe.kind == DiagnosisProbeKind::WithoutWhere);
    let summary = match base {
        None => "No probes ran.".to_string(),
        Some(probe) => match &probe.outcome {
            ProbeOutcome::Error(error) => {
                format!("Could not verify the unfiltered query: {error}")
            }
            ProbeOutcome::Empty => {
                "Even without WHERE, the query returns no rows. Check joins, subqueries, table contents, or CTE filters.".into()
            }
            ProbeOutcome::Matched => {
                if plan.opaque_where {
                    "The WHERE clause matches no rows. OR conditions were not split.".into()
                } else {
                    let zero_only = probes
                        .iter()
                        .filter_map(|probe| match (&probe.kind, &probe.outcome) {
                            (DiagnosisProbeKind::OnlyCondition(index), ProbeOutcome::Empty) => {
                                plan.conditions.get(*index).cloned()
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    if !zero_only.is_empty() {
                        if zero_only.len() == 1 {
                            format!(
                                "Likely cause: `{}` matches no rows on its own.",
                                display_condition(&zero_only[0])
                            )
                        } else {
                            format!(
                                "Likely causes: {} each match no rows on their own.",
                                condition_list(&zero_only)
                            )
                        }
                    } else {
                        let unblocked = probes
                            .iter()
                            .filter_map(|probe| match (&probe.kind, &probe.outcome) {
                                (
                                    DiagnosisProbeKind::WithoutCondition(index),
                                    ProbeOutcome::Matched,
                                ) => plan.conditions.get(*index).cloned(),
                                _ => None,
                            })
                            .collect::<Vec<_>>();
                        if !unblocked.is_empty() {
                            if unblocked.len() == 1 {
                                format!(
                                    "Removing `{}` lets rows through.",
                                    display_condition(&unblocked[0])
                                )
                            } else {
                                format!(
                                    "Removing any of {} lets rows through.",
                                    condition_list(&unblocked)
                                )
                            }
                        } else if plan.conditions.len() <= 1 {
                            "The WHERE clause matches no rows.".into()
                        } else {
                            "Each condition matches rows on its own, but together they filter out every row.".into()
                        }
                    }
                }
            }
        },
    };
    DiagnosisReport {
        summary,
        probes,
        hints: plan.hints.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, data_type: &str) -> ColumnCatalogEntry {
        ColumnCatalogEntry {
            schema: "public".into(),
            table: "orders".into(),
            column: name.into(),
            data_type: data_type.into(),
            nullable: true,
            primary_key: false,
        }
    }

    fn columns() -> Vec<ColumnCatalogEntry> {
        vec![
            column("status", "text"),
            column("created_at", "timestamp"),
            column("total", "numeric(10,2)"),
        ]
    }

    fn result(
        kind: DiagnosisProbeKind,
        label: &str,
        outcome: ProbeOutcome,
    ) -> DiagnosisProbeResult {
        DiagnosisProbeResult {
            kind,
            label: label.into(),
            sql: "SELECT 1".into(),
            outcome,
        }
    }

    #[test]
    fn plan_splits_and_orders_probes() {
        let sql = "SELECT * FROM orders WHERE status = 'shiped' AND created_at >= '2025-01-01' AND total > '10' ORDER BY id LIMIT 50;";
        let plan = plan_empty_result_diagnosis(sql, Engine::Postgres, &columns()).expect("plan");
        assert_eq!(
            plan.conditions,
            [
                "status = 'shiped'",
                "created_at >= '2025-01-01'",
                "total > '10'"
            ]
        );
        assert!(!plan.opaque_where);
        assert_eq!(plan.probes.len(), 7);
        assert_eq!(plan.probes[0].kind, DiagnosisProbeKind::WithoutWhere);
        assert!(plan.probes[0].sql.starts_with("SELECT 1 FROM orders"));
        assert!(plan.probes[0].sql.ends_with("LIMIT 1"));
        assert_eq!(plan.probes[1].kind, DiagnosisProbeKind::OnlyCondition(0));
        assert!(plan.probes[1].sql.contains("WHERE status = 'shiped'"));
        assert!(!plan.probes[1].sql.contains("created_at"));
        assert_eq!(plan.probes[4].kind, DiagnosisProbeKind::WithoutCondition(0));
        assert!(plan.probes[4].sql.contains("created_at >="));
        assert!(plan.probes[4].sql.contains("total > '10'"));
        assert!(!plan.probes[4].sql.contains("status = 'shiped'"));
        assert!(
            plan.hints
                .iter()
                .any(|hint| hint.contains("paging") || hint.contains("LIMIT/OFFSET"))
        );
        assert!(
            plan.hints
                .iter()
                .any(|hint| hint.contains("numeric column `total`"))
        );
    }

    #[test]
    fn plan_handles_quotes_comments_and_between() {
        let sql = "SELECT * FROM t WHERE note = 'a AND b' AND (x = 1 OR y = 2) -- keep\n AND z BETWEEN 1 AND 2";
        let plan = plan_empty_result_diagnosis(sql, Engine::Postgres, &[]).expect("plan");
        assert!(!plan.opaque_where);
        assert_eq!(plan.conditions.len(), 3);
        assert_eq!(plan.conditions[0], "note = 'a AND b'");
        assert_eq!(plan.conditions[1], "(x = 1 OR y = 2) -- keep");
        assert_eq!(plan.conditions[2], "z BETWEEN 1 AND 2");
    }

    #[test]
    fn plan_keeps_or_where_opaque() {
        let sql = "SELECT id FROM orders WHERE status = 'open' OR status = 'pending'";
        let plan = plan_empty_result_diagnosis(sql, Engine::Postgres, &columns()).expect("plan");
        assert!(plan.opaque_where);
        assert!(plan.conditions.is_empty());
        assert_eq!(plan.probes.len(), 1);
        assert_eq!(plan.probes[0].kind, DiagnosisProbeKind::WithoutWhere);
        assert!(plan.hints.iter().any(|hint| hint.contains("uses OR")));
    }

    #[test]
    fn plan_single_condition_has_only_baseline_probe() {
        let sql = "SELECT * FROM orders WHERE status = 'missing'";
        let plan = plan_empty_result_diagnosis(sql, Engine::Postgres, &columns()).expect("plan");
        assert_eq!(plan.conditions, ["status = 'missing'"]);
        assert_eq!(plan.probes.len(), 1);
        assert_eq!(plan.probes[0].kind, DiagnosisProbeKind::WithoutWhere);
    }

    #[test]
    fn plan_uses_engine_specific_bounds() {
        let sql = "SELECT * FROM orders WHERE status = 'a' AND total > 1";
        let postgres =
            plan_empty_result_diagnosis(sql, Engine::Postgres, &columns()).expect("postgres");
        assert!(postgres.probes[1].sql.ends_with("LIMIT 1"));
        let mysql = plan_empty_result_diagnosis(sql, Engine::Mysql, &columns()).expect("mysql");
        assert!(mysql.probes[1].sql.ends_with("LIMIT 1"));
        let sqlite = plan_empty_result_diagnosis(sql, Engine::Sqlite, &columns()).expect("sqlite");
        assert!(sqlite.probes[1].sql.ends_with("LIMIT 1"));

        let sqlserver =
            plan_empty_result_diagnosis(sql, Engine::SqlServer, &columns()).expect("sqlserver");
        assert!(sqlserver.probes[1].sql.starts_with("SELECT TOP (1) 1 FROM"));
        assert!(!sqlserver.probes[1].sql.contains("LIMIT"));

        let oracle = plan_empty_result_diagnosis(sql, Engine::Oracle, &columns()).expect("oracle");
        assert!(oracle.probes[1].sql.ends_with("FETCH FIRST 1 ROWS ONLY"));
    }

    #[test]
    fn plan_keeps_with_prefix_and_rejects_unsafe_queries() {
        let cte = "WITH recent AS (SELECT * FROM orders) SELECT * FROM recent WHERE total > 1";
        let plan = plan_empty_result_diagnosis(cte, Engine::Postgres, &columns()).expect("cte");
        assert!(plan.probes[0].sql.starts_with("WITH recent AS"));
        assert!(plan.probes[0].sql.contains("SELECT 1 FROM recent"));

        let multi = "SELECT * FROM t WHERE a = 1; SELECT * FROM t";
        assert!(plan_empty_result_diagnosis(multi, Engine::Postgres, &[]).is_err());
        let update = "UPDATE t SET a = 1 WHERE id = 1";
        assert!(plan_empty_result_diagnosis(update, Engine::Postgres, &[]).is_err());
        let delete = "DELETE FROM t WHERE id = 1 RETURNING *";
        assert!(plan_empty_result_diagnosis(delete, Engine::Postgres, &[]).is_err());
        let side_effect = "SELECT * FROM t WHERE id = nextval('seq')";
        assert!(plan_empty_result_diagnosis(side_effect, Engine::Postgres, &[]).is_err());
        let ambiguous_mysql = "SELECT * FROM orders WHERE status = 'x\\'; DELETE FROM users; -- '";
        assert!(plan_empty_result_diagnosis(ambiguous_mysql, Engine::Mysql, &columns()).is_err());
        let lock = "SELECT * FROM t WHERE id = 1 FOR UPDATE";
        assert!(plan_empty_result_diagnosis(lock, Engine::Postgres, &[]).is_err());
        let share = "SELECT * FROM t WHERE id = 1 FOR SHARE";
        assert!(plan_empty_result_diagnosis(share, Engine::Postgres, &[]).is_err());
        let nested = "SELECT * FROM t WHERE id IN (SELECT id FROM u WHERE x = 1)";
        assert!(plan_empty_result_diagnosis(nested, Engine::Postgres, &[]).is_ok());
        let group = "SELECT status, COUNT(*) FROM orders WHERE total > 1 GROUP BY status";
        assert!(plan_empty_result_diagnosis(group, Engine::Postgres, &columns()).is_err());
        let union = "SELECT id FROM orders WHERE total > 1 UNION SELECT id FROM other WHERE id = 1";
        assert!(plan_empty_result_diagnosis(union, Engine::Postgres, &columns()).is_err());
        let no_where = "SELECT * FROM orders";
        assert!(plan_empty_result_diagnosis(no_where, Engine::Postgres, &columns()).is_err());
        let no_from = "SELECT 1 WHERE 1 = 1";
        assert!(plan_empty_result_diagnosis(no_from, Engine::Postgres, &[]).is_err());
    }

    #[test]
    fn static_numeric_hint_handles_two_character_operators() {
        let hints = |sql: &str| {
            plan_empty_result_diagnosis(sql, Engine::Postgres, &columns())
                .expect("plan")
                .hints
        };
        for sql in [
            "SELECT * FROM orders WHERE total >= '10'",
            "SELECT * FROM orders WHERE total <= '10'",
            "SELECT * FROM orders WHERE total != '10'",
            "SELECT * FROM orders WHERE total <> '10'",
        ] {
            assert!(
                hints(sql)
                    .iter()
                    .any(|hint| hint.contains("numeric column `total`")),
                "{sql}"
            );
        }
        assert!(
            !hints("SELECT * FROM orders WHERE status = '10'")
                .iter()
                .any(|hint| hint.contains("numeric column"))
        );
    }

    #[test]
    fn plan_reports_static_null_and_limit_hints() {
        let sql = "SELECT * FROM orders WHERE status = NULL AND total <> NULL LIMIT 0";
        let plan = plan_empty_result_diagnosis(sql, Engine::Postgres, &columns()).expect("plan");
        assert!(
            plan.hints
                .iter()
                .any(|hint| hint.contains("compares with NULL"))
        );
        assert!(
            plan.hints
                .iter()
                .any(|hint| hint.contains("zero row limit"))
        );
        assert!(!plan.hints.iter().any(|hint| hint.contains("LIMIT/OFFSET")));

        let sql_server = plan_empty_result_diagnosis(
            "SELECT TOP (0) * FROM orders WHERE total > 1",
            Engine::SqlServer,
            &columns(),
        )
        .expect("top plan");
        assert!(
            sql_server
                .hints
                .iter()
                .any(|hint| hint.contains("zero row limit"))
        );
    }

    #[test]
    fn plan_caps_conditions_at_eight() {
        let conditions = (0..10)
            .map(|index| format!("col{index} = {index}"))
            .collect::<Vec<_>>()
            .join(" AND ");
        let sql = format!("SELECT * FROM t WHERE {conditions}");
        let plan = plan_empty_result_diagnosis(&sql, Engine::Postgres, &[]).expect("plan");
        assert_eq!(plan.conditions.len(), DIAGNOSIS_MAX_CONDITIONS);
        assert_eq!(plan.probes.len(), 1 + DIAGNOSIS_MAX_CONDITIONS * 2);
        assert!(
            plan.hints
                .iter()
                .any(|hint| hint.contains("first 8 WHERE conditions"))
        );
    }

    #[test]
    fn report_summarizes_blockers_and_unblocked_conditions() {
        let plan = DiagnosisPlan {
            conditions: vec!["a = 1".into(), "b = 2".into()],
            probes: Vec::new(),
            hints: Vec::new(),
            opaque_where: false,
        };
        let report = build_diagnosis_report(
            &plan,
            vec![
                result(
                    DiagnosisProbeKind::WithoutWhere,
                    "Without WHERE",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::OnlyCondition(0),
                    "Only a",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::OnlyCondition(1),
                    "Only b",
                    ProbeOutcome::Empty,
                ),
            ],
        );
        assert!(report.summary.contains("Likely cause"));
        assert!(report.summary.contains("b = 2"));

        let combined = build_diagnosis_report(
            &plan,
            vec![
                result(
                    DiagnosisProbeKind::WithoutWhere,
                    "Without WHERE",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::OnlyCondition(0),
                    "Only a",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::OnlyCondition(1),
                    "Only b",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::WithoutCondition(0),
                    "Without a",
                    ProbeOutcome::Empty,
                ),
                result(
                    DiagnosisProbeKind::WithoutCondition(1),
                    "Without b",
                    ProbeOutcome::Empty,
                ),
            ],
        );
        assert!(combined.summary.contains("together they filter out"));

        let unblocked = build_diagnosis_report(
            &plan,
            vec![
                result(
                    DiagnosisProbeKind::WithoutWhere,
                    "Without WHERE",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::OnlyCondition(0),
                    "Only a",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::OnlyCondition(1),
                    "Only b",
                    ProbeOutcome::Matched,
                ),
                result(
                    DiagnosisProbeKind::WithoutCondition(0),
                    "Without a",
                    ProbeOutcome::Empty,
                ),
                result(
                    DiagnosisProbeKind::WithoutCondition(1),
                    "Without b",
                    ProbeOutcome::Matched,
                ),
            ],
        );
        assert!(unblocked.summary.contains("Removing"));
        assert!(unblocked.summary.contains("b = 2"));

        let empty_base = build_diagnosis_report(
            &plan,
            vec![result(
                DiagnosisProbeKind::WithoutWhere,
                "Without WHERE",
                ProbeOutcome::Empty,
            )],
        );
        assert!(empty_base.summary.contains("Even without WHERE"));
    }
}
