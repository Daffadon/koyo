//! SQL scanning, statement splitting, and transaction-state helpers shared by
//! the query guards and the SQL file runner.

use crate::models::Engine;

/// One executable statement extracted from a SQL script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptStatement {
    pub sql: String,
    /// 1-based line in the source script where the statement begins.
    pub line: usize,
}

/// Split a SQL script into statements for the engine.
///
/// Migration scripts normally separate statements with semicolons, SQL Server
/// scripts with `GO` lines, and Oracle PL/SQL blocks with a `/` line on its own.
/// Semicolons inside strings, quoted identifiers, comments, PostgreSQL dollar
/// quotes, Oracle q-quotes, and routine/trigger bodies do not split.
pub fn split_statements(sql: &str, engine: Engine) -> Vec<ScriptStatement> {
    let bytes = sql.as_bytes();
    match engine {
        Engine::SqlServer => split_line_separated(sql, is_go_line),
        Engine::Oracle => split_oracle(sql),
        _ => {
            let mut statements = Vec::new();
            split_semicolon_region(sql, 0, bytes.len(), engine, &mut statements);
            statements
        }
    }
}

/// MySQL and MariaDB treat backslash as an escape unless the session enables
/// `NO_BACKSLASH_ESCAPES`. A quote preceded by an odd run of backslashes parses
/// differently depending on that mode, so guards and script splitting must not
/// trust either interpretation.
pub fn has_mode_dependent_quotes(sql: &str, engine: Engine) -> bool {
    if !matches!(engine, Engine::Mysql | Engine::Mariadb) {
        return false;
    }
    let bytes = sql.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] != b'\\' {
            index += 1;
            continue;
        }
        let start = index;
        while index < bytes.len() && bytes[index] == b'\\' {
            index += 1;
        }
        if (index - start) % 2 == 1 && matches!(bytes.get(index), Some(b'\'' | b'"')) {
            return true;
        }
    }
    false
}

/// A transaction-wrapped script is only safe when DDL is transactional.
pub fn supports_transactional_script(engine: Engine) -> bool {
    matches!(
        engine,
        Engine::Postgres | Engine::CockroachDb | Engine::Sqlite | Engine::SqlServer
    )
}

/// Advance the app's transaction warning from the SQL text. The database
/// engine remains authoritative, but this catches BEGIN/COMMIT/ROLLBACK and
/// MySQL autocommit toggles without an extra round trip.
pub fn transaction_state_after(current: bool, sql: &str, engine: Engine) -> bool {
    if engine.is_clickhouse() {
        return false;
    }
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
            "create" | "alter" | "drop" | "truncate" | "rename" | "grant" | "revoke"
                if matches!(engine, Engine::Mysql | Engine::Mariadb)
                    && !words.iter().any(|word| *word == "temporary") =>
            {
                // MySQL and MariaDB implicitly commit DDL.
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

/// Keep ASCII words and statement structure; replace strings, identifiers, and
/// ordinary comments with spaces so keywords inside them cannot trigger the
/// guard. Dialect rules prevent comment or escape mismatches across engines.
pub fn strip_comments_and_literals(sql: &str, engine: Engine) -> String {
    let bytes = sql.as_bytes();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;
    let mut exec_comment_depth = 0usize;
    let is_mysql = matches!(engine, Engine::Mysql | Engine::Mariadb);
    let is_postgres = matches!(engine, Engine::Postgres | Engine::CockroachDb);
    let is_clickhouse = engine == Engine::ClickHouse;
    let bracket_idents = matches!(engine, Engine::SqlServer | Engine::Sqlite | Engine::D1);
    let backtick_idents = matches!(
        engine,
        Engine::Mysql | Engine::Mariadb | Engine::Sqlite | Engine::D1 | Engine::ClickHouse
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
                    if ((is_mysql && quote == b'\'')
                        || (is_clickhouse && matches!(quote, b'\'' | b'"')))
                        && bytes[i] == b'\\'
                    {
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

#[derive(Default)]
struct ScanState {
    /// The current statement has executable content, not only whitespace/comments.
    has_content: bool,
    /// Byte offset of the first executable token, for accurate error lines.
    first_content: Option<usize>,
    word: String,
    leading_words: Vec<String>,
    block_mode: bool,
    block_depth: usize,
    pending_end: bool,
}

impl ScanState {
    fn mark_content(&mut self, index: usize) {
        self.has_content = true;
        if self.first_content.is_none() {
            self.first_content = Some(index);
        }
    }

    fn reset(&mut self) {
        self.has_content = false;
        self.first_content = None;
        self.word.clear();
        self.leading_words.clear();
        self.block_mode = false;
        self.block_depth = 0;
        self.pending_end = false;
    }

    fn finish_word(&mut self, engine: Engine) {
        if self.word.is_empty() {
            return;
        }
        let word = std::mem::take(&mut self.word);
        if self.block_mode && self.pending_end {
            self.pending_end = false;
            match word.as_str() {
                "if" | "loop" | "while" | "repeat" => return,
                "case" => {
                    self.block_depth = self.block_depth.saturating_sub(1);
                    return;
                }
                _ => {
                    self.block_depth = self.block_depth.saturating_sub(1);
                }
            }
        }
        if self.leading_words.len() < 8 {
            self.leading_words.push(word.clone());
        }
        if !self.block_mode
            && matches!(
                engine,
                Engine::Sqlite | Engine::D1 | Engine::Mysql | Engine::Mariadb
            )
            && self.leading_words.first().map(String::as_str) == Some("create")
            && self
                .leading_words
                .iter()
                .any(|token| matches!(token.as_str(), "procedure" | "function" | "trigger"))
        {
            self.block_mode = true;
            self.block_depth = 0;
        }
        if self.block_mode {
            match word.as_str() {
                "begin" | "case" => self.block_depth += 1,
                "end" => self.pending_end = true,
                _ => {}
            }
        }
    }

    fn flush_pending_end(&mut self) {
        if self.pending_end {
            self.pending_end = false;
            self.block_depth = self.block_depth.saturating_sub(1);
        }
    }
}

fn split_semicolon_region(
    sql: &str,
    start: usize,
    end: usize,
    engine: Engine,
    statements: &mut Vec<ScriptStatement>,
) {
    let bytes = sql.as_bytes();
    let mut i = start;
    let mut stmt_start = start;
    let mut state = ScanState::default();
    let is_mysql = matches!(engine, Engine::Mysql | Engine::Mariadb);
    let is_postgres = matches!(engine, Engine::Postgres | Engine::CockroachDb);
    let is_clickhouse = engine == Engine::ClickHouse;
    let backtick_idents = matches!(
        engine,
        Engine::Mysql | Engine::Mariadb | Engine::Sqlite | Engine::D1 | Engine::ClickHouse
    );
    let bracket_idents = matches!(engine, Engine::Sqlite | Engine::D1 | Engine::SqlServer);
    let supports_blocks = matches!(
        engine,
        Engine::Sqlite | Engine::D1 | Engine::Mysql | Engine::Mariadb
    );

    while i < end {
        match bytes[i] {
            b'-' if bytes.get(i + 1) == Some(&b'-')
                && (!is_mysql || bytes.get(i + 2).is_some_and(u8::is_ascii_whitespace)) =>
            {
                state.finish_word(engine);
                i += 2;
                while i < end && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'#' if is_mysql => {
                state.finish_word(engine);
                i += 1;
                while i < end && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                state.finish_word(engine);
                i += 2;
                let mut depth = 1usize;
                while i < end && depth > 0 {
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
            }
            b'e' | b'E'
                if is_postgres
                    && bytes.get(i + 1) == Some(&b'\'')
                    && (i == 0
                        || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                state.finish_word(engine);
                state.mark_content(i);
                i = skip_escape_string(bytes, i + 2, end);
            }
            quote @ (b'\'' | b'"') => {
                state.finish_word(engine);
                state.mark_content(i);
                i = skip_quoted(
                    bytes,
                    i + 1,
                    end,
                    quote,
                    (is_mysql && quote == b'\'')
                        || (is_clickhouse && matches!(quote, b'\'' | b'"')),
                );
            }
            b'`' if backtick_idents => {
                state.finish_word(engine);
                state.mark_content(i);
                i = skip_quoted(bytes, i + 1, end, b'`', false);
            }
            b'[' if bracket_idents => {
                state.finish_word(engine);
                state.mark_content(i);
                i = skip_quoted(bytes, i + 1, end, b']', false);
            }
            b'$' if is_postgres
                && (i == 0
                    || (bytes[i - 1].is_ascii()
                        && !bytes[i - 1].is_ascii_alphanumeric()
                        && bytes[i - 1] != b'_'
                        && bytes[i - 1] != b'$')) =>
            {
                state.finish_word(engine);
                if let Some((tag, after_tag)) = dollar_quote_tag(bytes, i) {
                    let closing = format!("${tag}$");
                    if let Some(relative_end) = sql[after_tag..end].find(&closing) {
                        state.mark_content(i);
                        i = after_tag + relative_end + closing.len();
                    } else {
                        state.mark_content(i);
                        i = end;
                    }
                } else {
                    state.mark_content(i);
                    i += 1;
                }
            }
            b'q' | b'Q'
                if engine == Engine::Oracle
                    && bytes.get(i + 1) == Some(&b'\'')
                    && (i == 0
                        || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_')) =>
            {
                state.finish_word(engine);
                state.mark_content(i);
                i = oracle_q_quote_end(bytes, i).unwrap_or(end).min(end);
            }
            b';' => {
                state.finish_word(engine);
                state.flush_pending_end();
                let suppress = supports_blocks && state.block_mode && state.block_depth > 0;
                if suppress {
                    state.mark_content(i);
                    i += 1;
                    continue;
                }
                push_statement(sql, stmt_start, i, &state, statements);
                state.reset();
                i += 1;
                stmt_start = i;
            }
            byte if byte.is_ascii_whitespace() => {
                state.finish_word(engine);
                i += 1;
            }
            byte if byte.is_ascii_alphanumeric() || byte == b'_' => {
                state.mark_content(i);
                state.word.push(byte.to_ascii_lowercase() as char);
                i += 1;
            }
            _ => {
                state.finish_word(engine);
                state.mark_content(i);
                i += 1;
            }
        }
    }
    state.finish_word(engine);
    push_statement(sql, stmt_start, end, &state, statements);
}

fn skip_quoted(
    bytes: &[u8],
    mut i: usize,
    end: usize,
    close: u8,
    backslash_escapes: bool,
) -> usize {
    while i < end {
        if backslash_escapes && bytes[i] == b'\\' {
            i = (i + 2).min(end);
        } else if bytes[i] == close {
            if bytes.get(i + 1) == Some(&close) {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    end
}

fn skip_escape_string(bytes: &[u8], mut i: usize, end: usize) -> usize {
    while i < end {
        if bytes[i] == b'\\' {
            i = (i + 2).min(end);
        } else if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\'') {
                i += 2;
            } else {
                return i + 1;
            }
        } else {
            i += 1;
        }
    }
    end
}

fn push_statement(
    sql: &str,
    start: usize,
    end: usize,
    state: &ScanState,
    statements: &mut Vec<ScriptStatement>,
) {
    if !state.has_content {
        return;
    }
    let Some((trimmed_start, trimmed)) = trim_range(sql, start, end) else {
        return;
    };
    let content_start = state.first_content.unwrap_or(trimmed_start);
    statements.push(ScriptStatement {
        sql: trimmed.to_string(),
        line: line_number(sql, content_start),
    });
}

fn trim_range(sql: &str, start: usize, end: usize) -> Option<(usize, &str)> {
    let text = sql.get(start..end)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lead = text.len() - text.trim_start().len();
    Some((start + lead, trimmed))
}

fn line_number(sql: &str, byte_index: usize) -> usize {
    sql.as_bytes()
        .get(..byte_index.min(sql.len()))
        .map(|prefix| prefix.iter().filter(|byte| **byte == b'\n').count() + 1)
        .unwrap_or(1)
}

fn split_line_separated(sql: &str, is_separator: fn(&str) -> bool) -> Vec<ScriptStatement> {
    let bytes = sql.as_bytes();
    let mut statements = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;

    // A leading separator line is ignored like an empty batch.
    if let Some((line_end, next_start)) = separator_at_line_start(sql, 0, is_separator) {
        if line_end == bytes.len() {
            return statements;
        }
        start = next_start;
        i = next_start;
    }

    while i < bytes.len() {
        match bytes[i] {
            b'\'' | b'"' | b'`' => {
                i = skip_quoted(bytes, i + 1, bytes.len(), bytes[i], false);
            }
            b'[' => i = skip_quoted(bytes, i + 1, bytes.len(), b']', false),
            b'-' if bytes.get(i + 1) == Some(&b'-') => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'/' if bytes.get(i + 1) == Some(&b'*') => {
                i += 2;
                let mut depth = 1usize;
                while i < bytes.len() && depth > 0 {
                    if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
            }
            b'\n' => {
                let next = i + 1;
                if let Some((line_end, next_start)) =
                    separator_at_line_start(sql, next, is_separator)
                {
                    flush_trimmed(sql, start, i, &mut statements);
                    start = next_start;
                    i = next_start;
                    if line_end == bytes.len() {
                        break;
                    }
                } else {
                    i += 1;
                }
            }
            _ => i += 1,
        }
    }
    flush_trimmed(sql, start, bytes.len(), &mut statements);
    statements
}

fn separator_at_line_start(
    sql: &str,
    line_start: usize,
    is_separator: fn(&str) -> bool,
) -> Option<(usize, usize)> {
    let bytes = sql.as_bytes();
    let mut line_end = line_start;
    while line_end < bytes.len() && bytes[line_end] != b'\n' {
        line_end += 1;
    }
    let line = sql.get(line_start..line_end)?;
    if !is_separator(line) {
        return None;
    }
    let next_start = if line_end < bytes.len() {
        line_end + 1
    } else {
        bytes.len()
    };
    Some((line_end, next_start))
}

fn flush_trimmed(sql: &str, start: usize, end: usize, statements: &mut Vec<ScriptStatement>) {
    let Some((trimmed_start, trimmed)) = trim_range(sql, start, end) else {
        return;
    };
    if trimmed.chars().all(|character| character.is_whitespace()) {
        return;
    }
    statements.push(ScriptStatement {
        sql: trimmed.to_string(),
        line: line_number(sql, trimmed_start),
    });
}

fn is_go_line(line: &str) -> bool {
    let mut code = line.trim();
    if let Some(comment) = code.find("--") {
        code = code[..comment].trim_end();
    }
    code.eq_ignore_ascii_case("go")
}

fn is_slash_line(line: &str) -> bool {
    line.trim() == "/"
}

fn split_oracle(sql: &str) -> Vec<ScriptStatement> {
    let mut statements = Vec::new();
    let chunks = split_line_separated(sql, is_slash_line);
    for chunk in chunks {
        if oracle_chunk_is_plsql(&chunk.sql) {
            statements.push(chunk);
            continue;
        }
        let Some(start) = find_chunk_start(sql, chunk.line) else {
            continue;
        };
        let bytes = sql.as_bytes();
        let len = chunk.sql.len();
        // `trimmed` text is already trimmed; its end is `start + len`.
        let end = start.saturating_add(len).min(bytes.len());
        let mut inner = Vec::new();
        split_semicolon_region(sql, start, end, Engine::Oracle, &mut inner);
        statements.extend(inner);
    }
    statements
}

/// The chunk text is a trimmed slice of the original, so locate its byte start
/// from the reported line. A line-based lookup keeps this independent of any
/// whitespace that was stripped from the ends.
fn find_chunk_start(sql: &str, line: usize) -> Option<usize> {
    let mut current_line = 1usize;
    let mut index = 0usize;
    let bytes = sql.as_bytes();
    while current_line < line && index < bytes.len() {
        if bytes[index] == b'\n' {
            current_line += 1;
        }
        index += 1;
    }
    if current_line != line {
        return None;
    }
    while index < bytes.len() && bytes[index].is_ascii_whitespace() {
        index += 1;
    }
    Some(index)
}

fn oracle_chunk_is_plsql(chunk: &str) -> bool {
    let cleaned = strip_comments_and_literals(chunk, Engine::Oracle);
    let words = cleaned
        .split_whitespace()
        .take(8)
        .map(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '_'))
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let Some(first) = words.first().copied() else {
        return false;
    };
    if matches!(first, "declare" | "begin") {
        return true;
    }
    if first == "create" {
        let routine = ["procedure", "function", "trigger", "package", "type"];
        return words.iter().skip(1).any(|word| routine.contains(word));
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_plain_statements_and_tracks_lines() {
        let sql = "CREATE TABLE a (id int);\n\nINSERT INTO a VALUES (1);";
        let statements = split_statements(sql, Engine::Postgres);
        assert_eq!(statements.len(), 2);
        assert_eq!(statements[0].sql, "CREATE TABLE a (id int)");
        assert_eq!(statements[0].line, 1);
        assert_eq!(statements[1].sql, "INSERT INTO a VALUES (1)");
        assert_eq!(statements[1].line, 3);
    }

    #[test]
    fn ignores_semicolons_in_strings_comments_and_identifiers() {
        let sql =
            "-- header; note\nSELECT 'a;b', \"odd;name\", `x;y`;\n/* block; comment */ SELECT 2;";
        let statements = split_statements(sql, Engine::Mysql);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("SELECT 'a;b'"));
        assert!(statements[1].sql.contains("SELECT 2"));
    }

    #[test]
    fn skips_comment_only_statements() {
        let sql = "-- only a comment\n/* another */\n;;";
        assert!(split_statements(sql, Engine::Sqlite).is_empty());
    }

    #[test]
    fn reports_the_first_executable_line_under_a_comment_header() {
        let sql = "-- header\n-- second line\nSELECT 1;";
        let statements = split_statements(sql, Engine::Postgres);
        assert_eq!(statements.len(), 1);
        assert_eq!(statements[0].line, 3);
    }

    #[test]
    fn postgres_dollar_quotes_hold_semicolons() {
        let sql = "CREATE FUNCTION f() RETURNS void AS $$ BEGIN PERFORM 1; END $$ LANGUAGE plpgsql;\nSELECT 2;";
        let statements = split_statements(sql, Engine::Postgres);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("PERFORM 1; END"));
        assert_eq!(statements[1].sql, "SELECT 2");
    }

    #[test]
    fn sql_server_go_batches_split_without_touching_strings() {
        let sql = "SELECT 'GO\nGO' AS value\nGO\nCREATE TABLE t (id int)\ngo\n";
        let statements = split_statements(sql, Engine::SqlServer);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("SELECT 'GO"));
        assert!(statements[0].sql.contains("GO' AS value"));
        assert_eq!(statements[1].sql, "CREATE TABLE t (id int)");
        assert_eq!(statements[1].line, 4);
    }

    #[test]
    fn sqlite_trigger_body_stays_one_statement() {
        let sql = "CREATE TRIGGER tr AFTER INSERT ON t BEGIN UPDATE t SET n = CASE WHEN n IS NULL THEN 1 ELSE n + 1 END; END;\nSELECT 1;";
        let statements = split_statements(sql, Engine::Sqlite);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("AFTER INSERT"));
        assert!(statements[0].sql.contains("END; END"));
        assert_eq!(statements[1].sql, "SELECT 1");
    }

    #[test]
    fn mysql_procedure_with_if_block_stays_one_statement() {
        let sql =
            "CREATE PROCEDURE p() BEGIN IF 1=1 THEN SELECT 1; END IF; SELECT 2; END; SELECT 3;";
        let statements = split_statements(sql, Engine::Mysql);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("END IF; SELECT 2; END"));
        assert_eq!(statements[1].sql, "SELECT 3");
    }

    #[test]
    fn oracle_plsql_blocks_split_on_slash() {
        let sql = "BEGIN NULL; END;\n/\nSELECT 1 FROM dual;\nSELECT 2 FROM dual;";
        let statements = split_statements(sql, Engine::Oracle);
        assert_eq!(statements.len(), 3);
        assert_eq!(statements[0].sql, "BEGIN NULL; END;");
        assert_eq!(statements[1].sql, "SELECT 1 FROM dual");
        assert_eq!(statements[2].sql, "SELECT 2 FROM dual");
        assert_eq!(statements[2].line, 4);
    }

    #[test]
    fn oracle_plsql_create_keeps_inner_semicolons() {
        let sql = "CREATE OR REPLACE PROCEDURE p AS\nBEGIN\n  NULL;\nEND;\n/\nSELECT 1 FROM dual;";
        let statements = split_statements(sql, Engine::Oracle);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("NULL;"));
        assert_eq!(statements[1].sql, "SELECT 1 FROM dual");
    }

    #[test]
    fn mysql_backslash_escapes_and_hash_comments() {
        let sql = "# semicolons ; here\nSELECT 'it\\'s; fine';\nSELECT 2;";
        let statements = split_statements(sql, Engine::Mysql);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].sql.contains("it\\'s; fine"));
        assert_eq!(statements[1].sql, "SELECT 2");
    }

    #[test]
    fn detects_mode_dependent_mysql_quotes() {
        assert!(has_mode_dependent_quotes(
            "SELECT 'x\\'; DELETE FROM users;",
            Engine::Mysql
        ));
        assert!(!has_mode_dependent_quotes(
            "SELECT 'x\\\\'; DELETE FROM users;",
            Engine::Mysql
        ));
        assert!(!has_mode_dependent_quotes(
            "SELECT 'x\\'; DELETE FROM users;",
            Engine::Postgres
        ));
    }

    #[test]
    fn clickhouse_and_cockroach_script_semantics() {
        let clickhouse = split_statements("SELECT 'it\\'s; fine';\nSELECT 2;", Engine::ClickHouse);
        assert_eq!(clickhouse.len(), 2);
        assert!(clickhouse[0].sql.contains("it\\'s; fine"));

        let cockroach = split_statements("SELECT 'a;b';\nSELECT 2;", Engine::CockroachDb);
        assert_eq!(cockroach.len(), 2);
        assert_eq!(cockroach[1].sql, "SELECT 2");

        assert!(supports_transactional_script(Engine::CockroachDb));
        assert!(!supports_transactional_script(Engine::ClickHouse));
        assert!(!transaction_state_after(
            false,
            "BEGIN; SELECT 1;",
            Engine::ClickHouse
        ));
        assert!(transaction_state_after(
            false,
            "BEGIN;",
            Engine::CockroachDb
        ));
    }

    #[test]
    fn transaction_state_helper_handles_engine_specific_rules() {
        assert!(transaction_state_after(false, "BEGIN;", Engine::Postgres));
        assert!(!transaction_state_after(true, "COMMIT;", Engine::Postgres));
        assert!(transaction_state_after(true, "SELECT 1;", Engine::Postgres));
        assert!(!transaction_state_after(
            true,
            "SET autocommit = 1;",
            Engine::Mysql
        ));
        assert!(transaction_state_after(
            false,
            "BEGIN;\nUPDATE t SET x = 1;",
            Engine::Oracle
        ));
        assert!(!transaction_state_after(true, "COMMIT;", Engine::Oracle));
        assert!(!transaction_state_after(
            true,
            "CREATE TABLE t (id int);",
            Engine::Mysql
        ));
        assert!(transaction_state_after(
            true,
            "CREATE TEMPORARY TABLE t (id int);",
            Engine::Mysql
        ));
    }
}
