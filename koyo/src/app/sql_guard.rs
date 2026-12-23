//! Cheap SQL safety checks for destructive statements.
//!
//! This is intentionally not a full parser. It catches the common direct
//! forms and engine-specific comment/quoting edge cases, while the
//! confirmation dialog is the safety net.

use koyo_core::models::Engine;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SqlRisk {
    UnfilteredDelete,
    UnfilteredUpdate,
    DestructiveDdl,
    DynamicSql,
}

/// Advance the app's transaction warning from the SQL text. The database
/// engine remains authoritative, but this catches BEGIN/COMMIT/ROLLBACK and
/// MySQL autocommit toggles without an extra round trip.
pub(crate) fn transaction_state_after(current: bool, sql: &str, engine: Engine) -> bool {
    let cleaned = strip_comments_and_literals(sql, engine);
    let mut open = current;
    for statement in cleaned.split(';') {
        let words = statement.split_ascii_whitespace().collect::<Vec<_>>();
        let Some(first) = words.first().copied() else {
            continue;
        };
        match first {
            "begin" => open = true,
            "start" if words.get(1) == Some(&"transaction") => open = true,
            "rollback" if words.get(1) == Some(&"to") => {}
            "commit" | "rollback" | "end" | "abort" => open = false,
            "insert" | "update" | "delete" | "merge" if engine == Engine::Oracle => open = true,
            "create" | "alter" | "drop" | "truncate" | "grant" | "revoke"
                if engine == Engine::Oracle =>
            {
                // Oracle DDL commits before and after the statement.
                open = false;
            }
            "set" if engine == Engine::Oracle && words.get(1) == Some(&"transaction") => {
                open = true;
            }
            "set" => {
                if words.contains(&"global") {
                    continue;
                }
                if let Some(position) = words.iter().position(|word| *word == "autocommit") {
                    match words.get(position + 1).copied() {
                        Some("0" | "off" | "false") => open = true,
                        Some("1" | "on" | "true") => open = false,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    open
}

/// Returns true when a statement may change the database schema.
///
/// Deliberately conservative: a false positive costs a catalog reload, while
/// a false negative leaves the explorer stale.
pub(crate) fn sql_may_change_schema(sql: &str, engine: Engine) -> bool {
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
    const READ_ONLY_LEADING: [&str; 7] = [
        "select", "with", "values", "show", "describe", "desc", "table",
    ];
    const FORBIDDEN: [&str; 24] = [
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
        "exec",
        "execute",
        "call",
        "copy",
        "attach",
        "detach",
        "pragma",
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

/// Transaction boundaries are not tracked for agent SQL, so accepting them
/// would leak session state into the connection pool.
pub(crate) fn sql_has_transaction_control(sql: &str, engine: Engine) -> bool {
    sanitized_statements(sql, engine).iter().any(|tokens| {
        let Some(first) = tokens.first().map(String::as_str) else {
            return false;
        };
        matches!(
            first,
            "begin" | "commit" | "rollback" | "savepoint" | "release" | "end" | "abort"
        ) || (first == "start" && tokens.get(1).map(String::as_str) == Some("transaction"))
            || (first == "set"
                && tokens
                    .iter()
                    .skip(1)
                    .take(3)
                    .any(|token| token == "transaction" || token == "autocommit"))
    })
}

/// Returns the first destructive statement that needs confirmation.
pub(crate) fn sql_risk(sql: &str, engine: Engine) -> Option<SqlRisk> {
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
                            in_insert = false;
                            allow_upsert_update = false;
                            deletes.push(DeleteState {
                                depth,
                                saw_where: false,
                            });
                        }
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

/// Keep ASCII words and statement structure; replace strings, identifiers, and
/// ordinary comments with spaces so keywords inside them cannot trigger the
/// guard. Dialect rules prevent comment or escape mismatches across engines.
fn strip_comments_and_literals(sql: &str, engine: Engine) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut exec_comment_depth = 0usize;
    let is_mysql = matches!(engine, Engine::Mysql | Engine::Mariadb);
    let is_postgres = engine == Engine::Postgres;
    let bracket_idents = matches!(engine, Engine::SqlServer | Engine::Sqlite | Engine::D1);
    let backtick_idents = matches!(
        engine,
        Engine::Mysql | Engine::Mariadb | Engine::Sqlite | Engine::D1
    );

    while i < bytes.len() {
        match bytes[i] {
            b'-' if bytes.get(i + 1) == Some(&b'-')
                && (!is_mysql || bytes.get(i + 2).is_some_and(u8::is_ascii_whitespace)) =>
            {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                out.push('\n');
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                let mariadb_exec_comment = engine == Engine::Mariadb
                    && bytes.get(i + 2) == Some(&b'M')
                    && bytes.get(i + 3) == Some(&b'!');
                if is_mysql && (bytes.get(i + 2) == Some(&b'!') || mariadb_exec_comment) {
                    // MySQL executes `/*!40101 ... */`; MariaDB also executes `/*M!100100 ... */`.
                    i += if mariadb_exec_comment { 4 } else { 3 };
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                    exec_comment_depth += 1;
                    out.push(' ');
                } else {
                    i += 2;
                    let mut depth = 1usize;
                    while i < bytes.len() && depth > 0 {
                        if is_postgres && bytes[i] == b'/' && bytes.get(i + 1) == Some(&b'*') {
                            depth += 1;
                            i += 2;
                        } else if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                            depth -= 1;
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                    out.push(' ');
                }
            }
            b'*' if exec_comment_depth > 0 && bytes.get(i + 1) == Some(&b'/') => {
                exec_comment_depth -= 1;
                i += 2;
                out.push(' ');
            }
            b'#' if is_mysql => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                out.push('\n');
            }
            b'e' | b'E'
                if is_postgres
                    && bytes.get(i + 1) == Some(&b'\'')
                    && (i == 0
                        || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                i += 2;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == b'\'' {
                        if bytes.get(i + 1) == Some(&b'\'') {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                out.push(' ');
            }
            quote @ (b'\'' | b'"') => {
                i += 1;
                while i < bytes.len() {
                    if is_mysql && quote == b'\'' && bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                    } else if bytes[i] == quote {
                        if bytes.get(i + 1) == Some(&quote) {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                out.push(' ');
            }
            b'`' if backtick_idents => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'`' {
                        if bytes.get(i + 1) == Some(&b'`') {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                out.push(' ');
            }
            b'[' if bracket_idents => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b']' {
                        if bytes.get(i + 1) == Some(&b']') {
                            i += 2;
                        } else {
                            i += 1;
                            break;
                        }
                    } else {
                        i += 1;
                    }
                }
                out.push(' ');
            }
            b'$' if is_postgres
                && (i == 0
                    || (bytes[i - 1].is_ascii()
                        && !bytes[i - 1].is_ascii_alphanumeric()
                        && bytes[i - 1] != b'_'
                        && bytes[i - 1] != b'$')) =>
            {
                if let Some((tag, after_tag)) = dollar_quote_tag(bytes, i) {
                    let closing = format!("${tag}$");
                    if let Some(relative_end) = sql[after_tag..].find(&closing) {
                        i = after_tag + relative_end + closing.len();
                        out.push(' ');
                    } else {
                        i += 1;
                        out.push(' ');
                    }
                } else {
                    i += 1;
                    out.push(' ');
                }
            }
            b'q' | b'Q'
                if engine == Engine::Oracle
                    && bytes.get(i + 1) == Some(&b'\'')
                    && (i == 0
                        || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                i = oracle_q_quote_end(bytes, i).unwrap_or(bytes.len());
                out.push(' ');
            }
            b';' | b'(' | b')' | b'\n' | b'\r' | b'\t' | b' ' => {
                out.push(bytes[i] as char);
                i += 1;
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'_' => {
                out.push(byte.to_ascii_lowercase() as char);
                i += 1;
            }
            _ => {
                i += 1;
                out.push(' ');
            }
        }
    }

    out
}

fn oracle_q_quote_end(bytes: &[u8], start: usize) -> Option<usize> {
    let closing = match *bytes.get(start + 2)? {
        b'[' => b']',
        b'{' => b'}',
        b'<' => b'>',
        b'(' => b')',
        other => other,
    };
    let mut i = start + 3;
    while i < bytes.len() {
        if bytes[i] == closing && bytes.get(i + 1) == Some(&b'\'') {
            return Some(i + 2);
        }
        i += 1;
    }
    Some(bytes.len())
}

fn dollar_quote_tag(bytes: &[u8], start: usize) -> Option<(&str, usize)> {
    let mut end = start + 1;
    while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
        end += 1;
    }
    if bytes.get(end) != Some(&b'$') {
        return None;
    }
    if end > start + 1
        && !(bytes[start + 1].is_ascii_alphabetic()
            || bytes[start + 1] == b'_'
            || !bytes[start + 1].is_ascii())
    {
        return None;
    }
    let tag = std::str::from_utf8(&bytes[start + 1..end]).ok()?;
    Some((tag, end + 1))
}

#[cfg(test)]
mod tests;
