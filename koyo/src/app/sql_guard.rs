//! Cheap SQL safety checks for destructive statements.
//!
//! This is intentionally not a full parser. It catches the common direct
//! forms and engine-specific comment/quoting edge cases, while the
//! confirmation dialog is the safety net.

use koyo_core::models::Engine;
pub(crate) use koyo_core::sql_script::transaction_state_after;
use koyo_core::sql_script::{
    has_mode_dependent_quotes as mysql_mode_dependent, strip_comments_and_literals,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SqlRisk {
    UnfilteredDelete,
    UnfilteredUpdate,
    DestructiveDdl,
    DynamicSql,
    ReplaceOverwrite,
    ModeDependentSql,
}

/// A short title for a risk, used in runner confirmations and preview labels.
pub(crate) fn sql_risk_label(risk: SqlRisk) -> &'static str {
    match risk {
        SqlRisk::UnfilteredDelete => "Unfiltered DELETE",
        SqlRisk::UnfilteredUpdate => "Unfiltered UPDATE",
        SqlRisk::DestructiveDdl => "Destructive DDL",
        SqlRisk::DynamicSql => "Dynamic SQL",
        SqlRisk::ReplaceOverwrite => "REPLACE overwrite",
        SqlRisk::ModeDependentSql => "Mode-dependent SQL",
    }
}

/// Returns true when a statement may change the database schema.
///
/// Deliberately conservative: a false positive costs a catalog reload, while
/// a false negative leaves the explorer stale.
pub(crate) fn sql_may_change_schema(sql: &str, engine: Engine) -> bool {
    if mysql_mode_dependent(sql, engine) {
        return true;
    }
    let cleaned = strip_comments_and_literals(sql, engine);
    let mut depth = 0usize;
    let mut word = String::new();
    let mut first_word = true;
    for ch in cleaned.chars().chain(std::iter::once(' ')) {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            word.push(ch);
            continue;
        }
        if !word.is_empty() {
            if depth == 0 {
                let structural = matches!(
                    word.as_str(),
                    "create" | "alter" | "drop" | "rename" | "truncate" | "attach" | "detach"
                );
                let statement_level = first_word
                    && matches!(
                        word.as_str(),
                        "comment"
                            | "grant"
                            | "revoke"
                            | "refresh"
                            | "call"
                            | "do"
                            | "exec"
                            | "execute"
                    );
                if structural || statement_level {
                    return true;
                }
            }
            first_word = false;
            word.clear();
        }
        match ch {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            ';' => {
                depth = 0;
                first_word = true;
            }
            _ => {}
        }
    }
    false
}

fn sanitized_statements(sql: &str, engine: Engine) -> Vec<Vec<String>> {
    strip_comments_and_literals(sql, engine)
        .split(';')
        .filter_map(|statement| {
            let tokens = statement
                .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
                .filter(|token| !token.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>();
            (!tokens.is_empty()).then_some(tokens)
        })
        .collect()
}

/// Conservative read-only screen for agent SQL. It rejects statements that
/// start with write or session-control keywords and blocks data-modifying
/// tokens inside allowed statements (CTEs, locking clauses, `SELECT INTO`).
/// This is not a database permission boundary; functions with side effects
/// still need a read-only role for hard enforcement.
pub(crate) fn sql_is_read_only(sql: &str, engine: Engine) -> bool {
    if mysql_mode_dependent(sql, engine) {
        return false;
    }
    const READ_ONLY_LEADING: [&str; 7] = [
        "select", "with", "values", "show", "describe", "desc", "table",
    ];
    const FORBIDDEN: [&str; 40] = [
        "insert",
        "update",
        "delete",
        "merge",
        "upsert",
        "truncate",
        "create",
        "alter",
        "drop",
        "rename",
        "grant",
        "revoke",
        "into",
        "nextval",
        "setval",
        "lo_import",
        "lo_export",
        "lo_unlink",
        "lo_create",
        "lo_from_bytea",
        "lo_put",
        "dblink_exec",
        "pg_terminate_backend",
        "pg_cancel_backend",
        "set_config",
        "exec",
        "execute",
        "call",
        "copy",
        "attach",
        "detach",
        "pragma",
        "begin",
        "commit",
        "rollback",
        "savepoint",
        "release",
        "abort",
        "transaction",
        "start",
    ];
    let statements = sanitized_statements(sql, engine);
    if statements.is_empty() {
        return false;
    }
    statements.iter().all(|tokens| {
        let Some(first) = tokens.first() else {
            return false;
        };
        if !READ_ONLY_LEADING.contains(&first.as_str()) {
            return false;
        }
        for (index, token) in tokens.iter().enumerate() {
            if token == "replace" {
                if tokens.get(index + 1).is_some_and(|next| next == "into") {
                    return false;
                }
                continue;
            }
            if FORBIDDEN.contains(&token.as_str()) {
                return false;
            }
        }
        true
    })
}

/// True only for a plain single transaction command, so a read-only
/// connection can still close an already-open transaction.
pub(crate) fn sql_is_transaction_control(sql: &str, engine: Engine) -> bool {
    if mysql_mode_dependent(sql, engine) {
        return false;
    }
    let statements = sanitized_statements(sql, engine);
    !statements.is_empty()
        && statements.iter().all(|tokens| {
            let Some(first) = tokens.first().map(String::as_str) else {
                return false;
            };
            match first {
                "commit" | "rollback" | "abort" => tokens.len() <= 2,
                "end" => engine != Engine::SqlServer && tokens.len() == 1,
                "begin" => {
                    tokens.len() <= 2
                        && tokens.get(1).is_none_or(|next| {
                            matches!(next.as_str(), "transaction" | "tran" | "work")
                        })
                }
                "start" => {
                    tokens.len() == 2 && tokens.get(1).map(String::as_str) == Some("transaction")
                }
                "savepoint" => tokens.len() == 2,
                "release" => {
                    (tokens.len() == 2)
                        || (tokens.len() == 3
                            && tokens.get(1).map(String::as_str) == Some("savepoint"))
                }
                _ => false,
            }
        })
}

/// Transaction boundaries are not tracked for agent SQL, so accepting them
/// would leak session state into the connection pool.
pub(crate) fn sql_has_transaction_control(sql: &str, engine: Engine) -> bool {
    if mysql_mode_dependent(sql, engine) {
        return true;
    }
    sanitized_statements(sql, engine).iter().any(|tokens| {
        let Some(first) = tokens.first().map(String::as_str) else {
            return false;
        };
        let first_control = matches!(
            first,
            "begin" | "commit" | "rollback" | "savepoint" | "release" | "end" | "abort"
        ) || (first == "start"
            && tokens.get(1).map(String::as_str) == Some("transaction"))
            || (first == "set"
                && tokens
                    .iter()
                    .skip(1)
                    .take(3)
                    .any(|token| token == "transaction" || token == "autocommit"));
        first_control
            || tokens
                .iter()
                .any(|token| matches!(token.as_str(), "commit" | "rollback" | "savepoint"))
            || tokens.windows(2).any(|pair| {
                matches!(
                    (pair[0].as_str(), pair[1].as_str()),
                    ("begin", "transaction" | "tran") | ("start", "transaction")
                )
            })
            || tokens.iter().enumerate().any(|(index, token)| {
                token == "set"
                    && tokens
                        .iter()
                        .skip(index + 1)
                        .take(3)
                        .any(|next| next == "transaction" || next == "autocommit")
            })
    })
}

/// Returns the first destructive statement that needs confirmation.
pub(crate) fn sql_risk(sql: &str, engine: Engine) -> Option<SqlRisk> {
    if mysql_mode_dependent(sql, engine) {
        return Some(SqlRisk::ModeDependentSql);
    }
    let cleaned = strip_comments_and_literals(sql, engine);
    for statement in cleaned.split(';') {
        let mut depth = 0usize;
        let mut word = String::new();
        let mut prev_word = String::new();
        let mut deletes: Vec<DeleteState> = Vec::new();
        let mut updates: Vec<UpdateState> = Vec::new();
        let mut in_insert = false;
        let mut allow_upsert_update = false;

        for ch in statement.chars().chain(std::iter::once(' ')) {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                word.push(ch.to_ascii_lowercase());
                continue;
            }
            if !word.is_empty() {
                // `GRANT SELECT, DELETE ON ...` / `GRANT SELECT, UPDATE ON ...`
                if word == "on" {
                    if prev_word == "delete" {
                        deletes.pop();
                    } else if prev_word == "update" {
                        updates.pop();
                    }
                }
                match word.as_str() {
                    "delete" => {
                        let non_dml = matches!(
                            prev_word.as_str(),
                            "on" | "before" | "after" | "of" | "grant" | "revoke" | "or"
                        );
                        if !non_dml {
                            if depth == 0
                                && deletes
                                    .iter()
                                    .any(|delete| delete.depth == 0 && !delete.saw_where)
                            {
                                return Some(SqlRisk::UnfilteredDelete);
                            }
                            if depth == 0
                                && updates
                                    .iter()
                                    .any(|update| update.depth == 0 && !update.saw_where)
                            {
                                return Some(SqlRisk::UnfilteredUpdate);
                            }
                            in_insert = false;
                            allow_upsert_update = false;
                            deletes.push(DeleteState {
                                depth,
                                saw_where: false,
                            });
                        }
                    }
                    "replace"
                        if depth == 0
                            && (prev_word.is_empty() || (in_insert && prev_word == "or")) =>
                    {
                        return Some(SqlRisk::ReplaceOverwrite);
                    }
                    "insert" => {
                        in_insert = true;
                        allow_upsert_update = false;
                    }
                    "conflict" | "duplicate" if in_insert => {
                        allow_upsert_update = true;
                    }
                    "update" => {
                        let non_dml = matches!(
                            prev_word.as_str(),
                            "on" | "before" | "after" | "of" | "grant" | "revoke" | "or" | "for"
                        );
                        if allow_upsert_update {
                            allow_upsert_update = false;
                            in_insert = false;
                        } else if !non_dml {
                            if depth == 0
                                && updates
                                    .iter()
                                    .any(|update| update.depth == 0 && !update.saw_where)
                            {
                                return Some(SqlRisk::UnfilteredUpdate);
                            }
                            if depth == 0
                                && deletes
                                    .iter()
                                    .any(|delete| delete.depth == 0 && !delete.saw_where)
                            {
                                return Some(SqlRisk::UnfilteredDelete);
                            }
                            in_insert = false;
                            updates.push(UpdateState {
                                depth,
                                saw_where: false,
                            });
                        }
                    }
                    "where" => {
                        for delete in deletes.iter_mut().filter(|delete| delete.depth == depth) {
                            delete.saw_where = true;
                        }
                        for update in updates.iter_mut().filter(|update| update.depth == depth) {
                            update.saw_where = true;
                        }
                    }
                    "truncate" | "drop" => return Some(SqlRisk::DestructiveDdl),
                    "exec" | "execute" if depth == 0 => {
                        return Some(SqlRisk::DynamicSql);
                    }
                    "do" if depth == 0 && !in_insert => {
                        return Some(SqlRisk::DynamicSql);
                    }
                    _ => {}
                }
                prev_word.clear();
                prev_word.push_str(&word);
                word.clear();
            }
            match ch {
                '(' => depth += 1,
                ')' => {
                    if let Some(risk) = evaluate_depth(&mut deletes, &mut updates, depth) {
                        return Some(risk);
                    }
                    depth = depth.saturating_sub(1);
                }
                _ => {}
            }
        }

        if deletes.iter().any(|delete| !delete.saw_where) {
            return Some(SqlRisk::UnfilteredDelete);
        }
        if updates.iter().any(|update| !update.saw_where) {
            return Some(SqlRisk::UnfilteredUpdate);
        }
    }
    None
}

fn evaluate_depth(
    deletes: &mut Vec<DeleteState>,
    updates: &mut Vec<UpdateState>,
    depth: usize,
) -> Option<SqlRisk> {
    let mut risk = None;
    deletes.retain(|delete| {
        if delete.depth == depth {
            if !delete.saw_where && risk.is_none() {
                risk = Some(SqlRisk::UnfilteredDelete);
            }
            false
        } else {
            true
        }
    });
    if risk.is_some() {
        return risk;
    }
    updates.retain(|update| {
        if update.depth == depth {
            if !update.saw_where && risk.is_none() {
                risk = Some(SqlRisk::UnfilteredUpdate);
            }
            false
        } else {
            true
        }
    });
    risk
}

#[derive(Clone, Copy)]
struct DeleteState {
    depth: usize,
    saw_where: bool,
}

#[derive(Clone, Copy)]
struct UpdateState {
    depth: usize,
    saw_where: bool,
}

#[cfg(test)]
mod tests;
