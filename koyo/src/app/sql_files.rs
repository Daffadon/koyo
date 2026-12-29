//! Loading, classifying, and ordering uploaded SQL scripts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

use koyo_core::models::Engine;
use koyo_core::sql_script;
use zip::ZipArchive;

use super::sql_guard::{SqlRisk, sql_has_transaction_control, sql_may_change_schema, sql_risk};

pub(crate) const MAX_SCRIPT_FILES: usize = 200;
pub(crate) const MAX_SCRIPT_FILE_BYTES: usize = 2 * 1024 * 1024;
pub(crate) const MAX_SCRIPT_TOTAL_BYTES: usize = 20 * 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 2_000;
const MAX_FOLDER_DEPTH: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScriptDirection {
    Up,
    Down,
    None,
}

impl ScriptDirection {
    pub(crate) fn badge_label(self) -> &'static str {
        match self {
            Self::Up => "UP",
            Self::Down => "DOWN",
            Self::None => "SQL",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SqlRunAction {
    Up,
    Down,
    Run,
}

impl SqlRunAction {
    pub(crate) fn noun(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Run => "Run",
        }
    }

    pub(crate) fn target(self) -> &'static str {
        match self {
            Self::Up => "up migrations",
            Self::Down => "down migrations",
            Self::Run => "SQL files",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SqlRunStatus {
    #[default]
    Idle,
    Queued,
    Running,
    Done,
    Failed,
    Skipped,
}

#[derive(Clone, Debug)]
pub(crate) struct SqlScriptFile {
    pub(crate) relative_path: String,
    pub(crate) base_name: String,
    pub(crate) direction: ScriptDirection,
    pub(crate) version: Option<String>,
    pub(crate) order_value: u128,
    pub(crate) sql: String,
    pub(crate) size_bytes: usize,
    pub(crate) statements: usize,
    pub(crate) risk: Option<SqlRisk>,
    pub(crate) may_change_schema: bool,
    /// Problem found while loading, such as invalid UTF-8 or no statements.
    pub(crate) load_issue: Option<String>,
    /// Problem derived from the rest of the uploaded set, such as duplicate
    /// directions or mismatched up/down names.
    pub(crate) issue: Option<String>,
    /// Non-blocking hint, such as a missing pair.
    pub(crate) note: Option<String>,
    pub(crate) status: SqlRunStatus,
    pub(crate) progress_statements: usize,
    pub(crate) error: Option<String>,
    pub(crate) error_line: Option<usize>,
}

impl SqlScriptFile {
    pub(crate) fn blocking_issue(&self) -> Option<&str> {
        self.load_issue.as_deref().or(self.issue.as_deref())
    }

    pub(crate) fn runnable(&self) -> bool {
        self.blocking_issue().is_none() && self.statements > 0 && !self.sql.trim().is_empty()
    }

    pub(crate) fn reset_run_state(&mut self) {
        self.status = SqlRunStatus::Idle;
        self.progress_statements = 0;
        self.error = None;
        self.error_line = None;
    }
}

#[derive(Clone, Debug)]
struct ScriptIdentity {
    relative_path: String,
    base_name: String,
    direction: ScriptDirection,
    version: Option<String>,
    order_value: u128,
}

fn classify_path(path: &str) -> ScriptIdentity {
    let normalized = path.replace('\\', "/");
    let file_name = normalized
        .rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or(&normalized);
    let lower = file_name.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".sql")
        .map(|_| &file_name[..file_name.len().saturating_sub(4)])
        .unwrap_or(file_name);
    let lower_stem = stem.to_ascii_lowercase();
    let (base_name, direction) = if lower_stem.ends_with(".up") {
        (
            stem[..stem.len().saturating_sub(3)].to_string(),
            ScriptDirection::Up,
        )
    } else if lower_stem.ends_with(".down") {
        (
            stem[..stem.len().saturating_sub(5)].to_string(),
            ScriptDirection::Down,
        )
    } else {
        (stem.to_string(), ScriptDirection::None)
    };
    let digits = base_name
        .as_bytes()
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    let (version, order_value) = if digits > 0 {
        (
            Some(base_name[..digits].to_string()),
            base_name[..digits].parse::<u128>().unwrap_or(u128::MAX),
        )
    } else {
        (None, u128::MAX)
    };
    ScriptIdentity {
        relative_path: normalized,
        base_name,
        direction,
        version,
        order_value,
    }
}

fn enrich_script(
    relative_path: String,
    sql: String,
    size_bytes: usize,
    engine: Engine,
    load_issue: Option<String>,
) -> SqlScriptFile {
    let identity = classify_path(&relative_path);
    let statements = sql_script::split_statements(&sql, engine).len();
    let risk = sql_risk(&sql, engine);
    let may_change_schema = sql_may_change_schema(&sql, engine);
    let load_issue = match load_issue {
        Some(issue) => Some(issue),
        None if statements == 0 => Some("No executable SQL statements.".to_string()),
        None => None,
    };
    SqlScriptFile {
        relative_path: identity.relative_path,
        base_name: identity.base_name,
        direction: identity.direction,
        version: identity.version,
        order_value: identity.order_value,
        sql,
        size_bytes,
        statements,
        risk,
        may_change_schema,
        load_issue,
        issue: None,
        note: None,
        status: SqlRunStatus::Idle,
        progress_statements: 0,
        error: None,
        error_line: None,
    }
}

fn decode_sql(bytes: Vec<u8>) -> (String, Option<String>) {
    match String::from_utf8(bytes) {
        Ok(text) => {
            let text = text.strip_prefix('\u{feff}').unwrap_or(&text).to_string();
            (text, None)
        }
        Err(_) => (String::new(), Some("File is not valid UTF-8.".to_string())),
    }
}

fn push_script(
    scripts: &mut Vec<SqlScriptFile>,
    relative_path: String,
    bytes: Vec<u8>,
    engine: Engine,
) -> Result<(), String> {
    if scripts.len() >= MAX_SCRIPT_FILES {
        return Err(format!(
            "Too many SQL files. The limit is {MAX_SCRIPT_FILES} per run."
        ));
    }
    let size = bytes.len();
    if size > MAX_SCRIPT_FILE_BYTES {
        return Err(format!(
            "{} is larger than the {} MB per-file limit.",
            relative_path,
            MAX_SCRIPT_FILE_BYTES / (1024 * 1024)
        ));
    }
    let total: usize = scripts.iter().map(|file| file.size_bytes).sum();
    if total.saturating_add(size) > MAX_SCRIPT_TOTAL_BYTES {
        return Err(format!(
            "The uploaded SQL files exceed the {} MB total limit.",
            MAX_SCRIPT_TOTAL_BYTES / (1024 * 1024)
        ));
    }
    let (sql, load_issue) = decode_sql(bytes);
    scripts.push(enrich_script(relative_path, sql, size, engine, load_issue));
    Ok(())
}

fn read_sql_file(
    scripts: &mut Vec<SqlScriptFile>,
    relative_path: &str,
    path: &Path,
    engine: Engine,
) -> Result<(), String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    if metadata.len() > MAX_SCRIPT_FILE_BYTES as u64 {
        return Err(format!(
            "{} is larger than the {} MB per-file limit.",
            path.display(),
            MAX_SCRIPT_FILE_BYTES / (1024 * 1024)
        ));
    }
    let bytes =
        fs::read(path).map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    push_script(scripts, relative_path.to_string(), bytes, engine)
}

fn collect_folder_files(
    dir: &Path,
    prefix: &str,
    depth: usize,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    if depth > MAX_FOLDER_DEPTH {
        return Err("The folder is nested too deeply.".into());
    }
    let mut entries = fs::read_dir(dir)
        .map_err(|error| format!("Could not read folder {}: {error}", dir.display()))?
        .filter_map(|entry| entry.ok())
        .collect::<Vec<_>>();
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let file_type = match entry.file_type() {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        let relative = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        if file_type.is_dir() {
            collect_folder_files(&entry.path(), &relative, depth + 1, out)?;
        } else if file_type.is_file()
            && entry
                .path()
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("sql"))
        {
            if out.len() >= MAX_SCRIPT_FILES {
                return Err(format!(
                    "Too many SQL files. The limit is {MAX_SCRIPT_FILES} per run."
                ));
            }
            out.push((relative, entry.path()));
        }
    }
    Ok(())
}

fn normalize_archive_path(name: &str) -> Option<String> {
    let name = name.replace('\\', "/");
    let mut parts = Vec::new();
    for part in name.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        parts.push(part);
    }
    if parts.is_empty() {
        return None;
    }
    let first = parts[0];
    if first.contains(':') || parts.iter().any(|part| *part == "__MACOSX") {
        return None;
    }
    Some(parts.join("/"))
}

fn strip_common_root(entries: Vec<(String, Vec<u8>)>) -> Vec<(String, Vec<u8>)> {
    if entries.len() <= 1 {
        return entries;
    }
    let mut common: Option<Vec<String>> = None;
    for (path, _) in &entries {
        let parts = path.split('/').collect::<Vec<_>>();
        if parts.len() <= 1 {
            return entries;
        }
        let dirs = parts[..parts.len() - 1]
            .iter()
            .map(|part| (*part).to_string())
            .collect::<Vec<_>>();
        match &mut common {
            Some(existing) => {
                let same = existing
                    .iter()
                    .zip(dirs.iter())
                    .take_while(|(left, right)| left == right)
                    .count();
                existing.truncate(same);
            }
            None => common = Some(dirs),
        }
    }
    let Some(common) = common.filter(|prefix| !prefix.is_empty()) else {
        return entries;
    };
    let prefix = format!("{}/", common.join("/"));
    entries
        .into_iter()
        .map(|(path, bytes)| {
            let stripped = path
                .strip_prefix(&prefix)
                .map(str::to_string)
                .unwrap_or(path);
            (stripped, bytes)
        })
        .collect()
}

fn collect_archive<R: Read + Seek>(
    archive_name: &str,
    archive: &mut ZipArchive<R>,
    scripts: &mut Vec<SqlScriptFile>,
    warnings: &mut Vec<String>,
    engine: Engine,
) -> Result<(), String> {
    if archive.len() > MAX_ARCHIVE_ENTRIES {
        return Err(format!(
            "{archive_name} has too many entries. The limit is {MAX_ARCHIVE_ENTRIES}."
        ));
    }
    let mut entries = Vec::new();
    let mut non_sql = 0usize;
    let existing_total: usize = scripts.iter().map(|file| file.size_bytes).sum();
    let mut read_total = 0usize;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| format!("Could not read {archive_name}: {error}"))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry
            .name()
            .map_err(|error| format!("Could not read an entry name in {archive_name}: {error}"))?
            .into_owned();
        let base_name = raw_name.rsplit(['/', '\\']).next().unwrap_or(&raw_name);
        if raw_name.contains("__MACOSX") || base_name.starts_with("._") {
            continue;
        }
        let Some(name) = normalize_archive_path(&raw_name) else {
            warnings.push(format!("Skipped unsafe archive path {raw_name}."));
            continue;
        };
        if !name.to_ascii_lowercase().ends_with(".sql") {
            non_sql += 1;
            continue;
        }
        if entry.size() > MAX_SCRIPT_FILE_BYTES as u64 {
            return Err(format!(
                "{name} in {archive_name} is larger than the {} MB per-file limit.",
                MAX_SCRIPT_FILE_BYTES / (1024 * 1024)
            ));
        }
        if existing_total
            .saturating_add(read_total)
            .saturating_add(entry.size() as usize)
            > MAX_SCRIPT_TOTAL_BYTES
        {
            return Err(format!(
                "The uploaded SQL files exceed the {} MB total limit.",
                MAX_SCRIPT_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        let mut bytes = Vec::new();
        entry
            .by_ref()
            .take((MAX_SCRIPT_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("Could not read {name} from {archive_name}: {error}"))?;
        if bytes.len() > MAX_SCRIPT_FILE_BYTES {
            return Err(format!(
                "{name} in {archive_name} is larger than the {} MB per-file limit.",
                MAX_SCRIPT_FILE_BYTES / (1024 * 1024)
            ));
        }
        read_total = read_total.saturating_add(bytes.len());
        if existing_total.saturating_add(read_total) > MAX_SCRIPT_TOTAL_BYTES {
            return Err(format!(
                "The uploaded SQL files exceed the {} MB total limit.",
                MAX_SCRIPT_TOTAL_BYTES / (1024 * 1024)
            ));
        }
        entries.push((name, bytes));
    }
    if non_sql > 0 {
        warnings.push(format!(
            "Ignored {non_sql} non-SQL {} in {archive_name}.",
            if non_sql == 1 { "entry" } else { "entries" }
        ));
    }
    if entries.is_empty() {
        warnings.push(format!("No .sql files found in {archive_name}."));
        return Ok(());
    }
    for (path, bytes) in strip_common_root(entries) {
        push_script(scripts, path, bytes, engine)?;
    }
    Ok(())
}

fn collect_zip_path(
    path: &Path,
    relative_name: &str,
    scripts: &mut Vec<SqlScriptFile>,
    warnings: &mut Vec<String>,
    engine: Engine,
) -> Result<(), String> {
    let metadata =
        fs::metadata(path).map_err(|error| format!("Could not read {relative_name}: {error}"))?;
    if metadata.len() > MAX_ARCHIVE_BYTES {
        return Err(format!(
            "{relative_name} is larger than the {} MB archive limit.",
            MAX_ARCHIVE_BYTES / (1024 * 1024)
        ));
    }
    let file =
        fs::File::open(path).map_err(|error| format!("Could not open {relative_name}: {error}"))?;
    let mut archive = ZipArchive::new(file)
        .map_err(|error| format!("Could not read {relative_name} as a zip archive: {error}"))?;
    collect_archive(relative_name, &mut archive, scripts, warnings, engine)
}

/// Load `.sql` files, folders, and `.zip` archives for the dialog.
///
/// Errors are reserved for limit violations and unreadable selected archives.
/// Unsupported files and non-SQL archive entries become warnings.
pub(crate) fn load_paths(
    paths: &[PathBuf],
    engine: Engine,
) -> Result<(Vec<SqlScriptFile>, Vec<String>), String> {
    let mut scripts = Vec::new();
    let mut warnings = Vec::new();
    for path in paths {
        let metadata = match fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) => {
                let name = path
                    .file_name()
                    .map(|name| name.to_string_lossy().to_string())
                    .unwrap_or_else(|| path.display().to_string());
                warnings.push(format!("Could not read {name}: {error}."));
                continue;
            }
        };
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| path.display().to_string());
        if metadata.is_dir() {
            let mut found = Vec::new();
            collect_folder_files(path, "", 0, &mut found)?;
            if found.is_empty() {
                warnings.push(format!("No .sql files found in {name}."));
            }
            for (relative, file_path) in found {
                read_sql_file(&mut scripts, &relative, &file_path, engine)?;
            }
            continue;
        }
        let extension = path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        match extension.as_str() {
            "sql" => read_sql_file(&mut scripts, &name, path, engine)?,
            "zip" => collect_zip_path(path, &name, &mut scripts, &mut warnings, engine)?,
            _ => warnings.push(format!(
                "Skipped {name}: only .sql files, folders, and .zip archives are supported."
            )),
        }
    }
    Ok((scripts, warnings))
}

fn order_key(file: &SqlScriptFile) -> (bool, u128, String, String) {
    (
        file.version.is_none(),
        file.order_value,
        file.base_name.to_ascii_lowercase(),
        file.relative_path.to_ascii_lowercase(),
    )
}

fn script_order_cmp(left: &SqlScriptFile, right: &SqlScriptFile) -> std::cmp::Ordering {
    order_key(left).cmp(&order_key(right))
}

fn direction_rank(direction: ScriptDirection) -> u8 {
    match direction {
        ScriptDirection::Up => 0,
        ScriptDirection::None => 1,
        ScriptDirection::Down => 2,
    }
}

/// Order files for display: migration units by version/name, with Up before
/// Down for the same unit.
pub(crate) fn sort_script_files(files: &mut [SqlScriptFile]) {
    files.sort_by(|left, right| {
        script_order_cmp(left, right)
            .then_with(|| direction_rank(left.direction).cmp(&direction_rank(right.direction)))
            .then_with(|| left.relative_path.cmp(&right.relative_path))
    });
}

fn migration_unit_key(file: &SqlScriptFile) -> String {
    match file.version {
        Some(_) => format!("v:{}", file.order_value),
        None => format!("n:{}", file.base_name.to_ascii_lowercase()),
    }
}

fn add_issue(file: &mut SqlScriptFile, message: &str) {
    match &mut file.issue {
        Some(existing) if existing == message => {}
        Some(existing) => {
            existing.push(' ');
            existing.push_str(message);
        }
        None => file.issue = Some(message.to_string()),
    }
}

/// Recompute duplicate/conflict issues and pair notes after files change.
pub(crate) fn validate_script_files(files: &mut [SqlScriptFile]) {
    for file in files.iter_mut() {
        file.issue = None;
        file.note = None;
    }
    let mut groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, file) in files.iter().enumerate() {
        if matches!(file.direction, ScriptDirection::Up | ScriptDirection::Down) {
            groups
                .entry(migration_unit_key(file))
                .or_default()
                .push(index);
        }
    }
    for indices in groups.values() {
        let up = indices
            .iter()
            .copied()
            .filter(|index| files[*index].direction == ScriptDirection::Up)
            .collect::<Vec<_>>();
        let down = indices
            .iter()
            .copied()
            .filter(|index| files[*index].direction == ScriptDirection::Down)
            .collect::<Vec<_>>();
        let names = indices
            .iter()
            .map(|index| files[*index].base_name.to_ascii_lowercase())
            .collect::<BTreeSet<_>>();
        if !up.is_empty() && !down.is_empty() && names.len() > 1 {
            for index in indices {
                add_issue(
                    &mut files[*index],
                    "Up and down files for this migration use different names.",
                );
            }
        }
        if up.len() > 1 {
            for index in &up {
                add_issue(
                    &mut files[*index],
                    "Multiple .up.sql files use this migration version.",
                );
            }
        }
        if down.len() > 1 {
            for index in &down {
                add_issue(
                    &mut files[*index],
                    "Multiple .down.sql files use this migration version.",
                );
            }
        }
        if up.len() == 1 && down.is_empty() && files[up[0]].issue.is_none() {
            files[up[0]].note =
                Some("No .down.sql pair; Down is unavailable for this migration.".into());
        }
        if down.len() == 1 && up.is_empty() && files[down[0]].issue.is_none() {
            files[down[0]].note =
                Some("No matching .up.sql; Down can still run for recovery.".into());
        }
    }
}

/// Indices to execute for an Up, Down, or plain Run action, in run order.
pub(crate) fn runnable_indices(files: &[SqlScriptFile], action: SqlRunAction) -> Vec<usize> {
    let direction = match action {
        SqlRunAction::Up => ScriptDirection::Up,
        SqlRunAction::Down => ScriptDirection::Down,
        SqlRunAction::Run => ScriptDirection::None,
    };
    let mut indices = files
        .iter()
        .enumerate()
        .filter(|(_, file)| file.direction == direction && file.runnable())
        .map(|(index, _)| index)
        .collect::<Vec<_>>();
    match action {
        SqlRunAction::Up | SqlRunAction::Run => {
            indices.sort_by(|left, right| script_order_cmp(&files[*left], &files[*right]));
        }
        SqlRunAction::Down => {
            indices.sort_by(|left, right| script_order_cmp(&files[*right], &files[*left]));
        }
    }
    indices
}

pub(crate) fn files_have_transaction_control(files: &[SqlScriptFile], engine: Engine) -> bool {
    files
        .iter()
        .filter(|file| file.runnable())
        .any(|file| sql_has_transaction_control(&file.sql, engine))
}

/// True when the transaction checkbox can actually wrap the uploaded files.
pub(crate) fn transaction_available(engine: Engine, files: &[SqlScriptFile]) -> bool {
    sql_script::supports_transactional_script(engine)
        && !files_have_transaction_control(files, engine)
}

pub(crate) fn transaction_hint(engine: Engine, files: &[SqlScriptFile]) -> String {
    if !sql_script::supports_transactional_script(engine) {
        return match engine {
            Engine::ClickHouse => {
                "ClickHouse does not support transactions; statements commit as they finish.".into()
            }
            Engine::Mysql | Engine::Mariadb => {
                "DDL commits immediately on MySQL/MariaDB; a failed script can leave partial changes.".into()
            }
            Engine::Oracle => {
                "DDL commits immediately on Oracle; a failed script can leave partial changes.".into()
            }
            Engine::D1 => {
                "D1 commits each HTTP statement; outer transactions are unavailable.".into()
            }
            _ => "Outer transactions are unavailable for this engine.".into(),
        };
    }
    if files_have_transaction_control(files, engine) {
        return "Outer transaction is off because a file contains transaction control (BEGIN/COMMIT).".into();
    }
    "Wraps every statement in one transaction; any error rolls back the batch.".into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use uuid::Uuid;
    use zip::write::SimpleFileOptions;

    fn file(path: &str, sql: &str) -> SqlScriptFile {
        enrich_script(
            path.to_string(),
            sql.to_string(),
            sql.len(),
            Engine::Postgres,
            None,
        )
    }

    fn names(files: &[SqlScriptFile], action: SqlRunAction) -> Vec<String> {
        runnable_indices(files, action)
            .into_iter()
            .map(|index| files[index].relative_path.clone())
            .collect()
    }

    #[test]
    fn detects_up_down_and_plain_names() {
        let up = classify_path("000001_create_users.up.sql");
        assert_eq!(up.direction, ScriptDirection::Up);
        assert_eq!(up.base_name, "000001_create_users");
        assert_eq!(up.version.as_deref(), Some("000001"));
        assert_eq!(up.order_value, 1);

        let down = classify_path("nested/000002_drop_users.DOWN.SQL");
        assert_eq!(down.direction, ScriptDirection::Down);
        assert_eq!(down.base_name, "000002_drop_users");
        assert_eq!(down.relative_path, "nested/000002_drop_users.DOWN.SQL");

        let plain = classify_path("seed_users.sql");
        assert_eq!(plain.direction, ScriptDirection::None);
        assert_eq!(plain.base_name, "seed_users");
        assert_eq!(plain.version, None);
    }

    #[test]
    fn pairs_migrations_and_orders_up_then_reverse_down() {
        let mut files = vec![
            file("000002_second.up.sql", "SELECT 2;"),
            file("000001_first.down.sql", "SELECT 1;"),
            file("000001_first.up.sql", "SELECT 1;"),
            file("000002_second.down.sql", "SELECT 2;"),
        ];
        validate_script_files(&mut files);
        assert!(files.iter().all(|file| file.blocking_issue().is_none()));
        assert!(files.iter().all(|file| file.note.is_none()));
        assert_eq!(
            names(&files, SqlRunAction::Up),
            vec![
                "000001_first.up.sql".to_string(),
                "000002_second.up.sql".to_string()
            ]
        );
        assert_eq!(
            names(&files, SqlRunAction::Down),
            vec![
                "000002_second.down.sql".to_string(),
                "000001_first.down.sql".to_string()
            ]
        );
        assert!(names(&files, SqlRunAction::Run).is_empty());
    }

    #[test]
    fn annotates_missing_pairs_and_blocks_conflicts() {
        let mut files = vec![
            file("000001_one.up.sql", "SELECT 1;"),
            file("000002_two.down.sql", "SELECT 2;"),
        ];
        validate_script_files(&mut files);
        assert!(files[0].note.as_deref().unwrap().contains("No .down.sql"));
        assert!(
            files[1]
                .note
                .as_deref()
                .unwrap()
                .contains("No matching .up.sql")
        );

        let mut duplicate = vec![
            file("000001_one.up.sql", "SELECT 1;"),
            file("000001_one.up.sql", "SELECT 2;"),
        ];
        validate_script_files(&mut duplicate);
        assert!(duplicate[0].blocking_issue().is_some());
        assert!(runnable_indices(&duplicate, SqlRunAction::Up).is_empty());

        let mut mismatch = vec![
            file("000001_one.up.sql", "SELECT 1;"),
            file("000001_other.down.sql", "SELECT 1;"),
        ];
        validate_script_files(&mut mismatch);
        assert!(mismatch.iter().all(|file| file.blocking_issue().is_some()));
    }

    #[test]
    fn plain_scripts_keep_their_own_run_order() {
        let mut files = vec![
            file("010_seed.sql", "INSERT INTO t VALUES (1);"),
            file("002_index.sql", "CREATE INDEX i ON t (id);"),
        ];
        validate_script_files(&mut files);
        assert_eq!(
            names(&files, SqlRunAction::Run),
            vec!["002_index.sql".to_string(), "010_seed.sql".to_string()]
        );
    }

    #[test]
    fn transaction_option_respects_engine_and_scripts() {
        let plain = vec![file("0001_init.sql", "CREATE TABLE t (id int);")];
        assert!(transaction_available(Engine::Postgres, &plain));
        assert!(transaction_available(Engine::Sqlite, &plain));
        assert!(transaction_available(Engine::SqlServer, &plain));
        assert!(!transaction_available(Engine::Mysql, &plain));
        assert!(!transaction_available(Engine::Oracle, &plain));
        assert!(!transaction_available(Engine::D1, &plain));
        assert!(transaction_available(Engine::CockroachDb, &plain));
        assert!(!transaction_available(Engine::ClickHouse, &plain));
        assert!(
            transaction_hint(Engine::ClickHouse, &plain).contains("does not support transactions")
        );

        let explicit = vec![file(
            "0001_init.sql",
            "BEGIN; CREATE TABLE t (id int); COMMIT;",
        )];
        assert!(!transaction_available(Engine::Postgres, &explicit));
        assert!(transaction_hint(Engine::Postgres, &explicit).contains("transaction control"));
        assert!(transaction_hint(Engine::Mysql, &plain).contains("commits immediately"));
    }

    #[test]
    fn loads_nested_folder_files_and_flags_invalid_utf8() {
        let root = std::env::temp_dir().join(format!("koyo-sql-files-{}", Uuid::new_v4()));
        let nested = root.join("migrations");
        std::fs::create_dir_all(&nested).expect("create temp dir");
        std::fs::write(nested.join("000002_b.up.sql"), b"SELECT 2;").expect("write sql");
        std::fs::write(nested.join("000001_a.up.sql"), b"SELECT 1;").expect("write sql");
        std::fs::write(nested.join("broken.sql"), [0xff, 0xfe]).expect("write invalid");
        std::fs::write(nested.join("notes.txt"), b"ignored").expect("write txt");

        let (scripts, _) = load_paths(&[root.clone()], Engine::Postgres).expect("load folder");
        assert_eq!(scripts.len(), 3);
        let broken = scripts
            .iter()
            .find(|file| file.relative_path.ends_with("broken.sql"))
            .expect("invalid file");
        assert!(broken.blocking_issue().is_some());
        assert!(!broken.runnable());
        let up = scripts
            .iter()
            .find(|file| file.relative_path.ends_with("000001_a.up.sql"))
            .expect("up file");
        assert_eq!(up.direction, ScriptDirection::Up);

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn empty_and_invalid_utf8_files_are_not_runnable() {
        let empty = file("empty.sql", " -- only a comment\n");
        assert!(empty.blocking_issue().is_some());
        assert!(!empty.runnable());

        let invalid = enrich_script(
            "bad.sql".into(),
            String::new(),
            4,
            Engine::Postgres,
            Some("File is not valid UTF-8.".into()),
        );
        assert!(invalid.blocking_issue().is_some());
        assert!(!invalid.runnable());
    }

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, bytes) in entries {
            writer
                .start_file(*name, SimpleFileOptions::default())
                .expect("start file");
            writer.write_all(bytes).expect("write zip");
        }
        writer.finish().expect("finish zip").into_inner()
    }

    #[test]
    fn zip_archive_strips_common_root_and_keeps_order() {
        let bytes = zip_bytes(&[
            ("migrations/000002_b.up.sql", b"SELECT 2;"),
            ("migrations/000001_a.up.sql", b"SELECT 1;"),
            ("migrations/README.txt", b"notes"),
            ("__MACOSX/migrations/._x.sql", b"junk"),
        ]);
        let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
        let mut scripts = Vec::new();
        let mut warnings = Vec::new();
        collect_archive(
            "slice.zip",
            &mut archive,
            &mut scripts,
            &mut warnings,
            Engine::Postgres,
        )
        .expect("collect");
        assert_eq!(
            scripts
                .iter()
                .map(|file| file.relative_path.as_str())
                .collect::<Vec<_>>(),
            vec!["000002_b.up.sql", "000001_a.up.sql"]
        );
        assert!(warnings.iter().any(|warning| warning.contains("non-SQL")));
        sort_script_files(&mut scripts);
        assert_eq!(scripts[0].relative_path, "000001_a.up.sql");
    }

    #[test]
    fn zip_archive_rejects_size_limits() {
        let big = vec![b'x'; MAX_SCRIPT_FILE_BYTES + 1];
        let bytes = zip_bytes(&[("huge.sql", &big)]);
        let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
        let mut scripts = Vec::new();
        let mut warnings = Vec::new();
        let error = collect_archive(
            "huge.zip",
            &mut archive,
            &mut scripts,
            &mut warnings,
            Engine::Postgres,
        )
        .expect_err("too big");
        assert!(error.contains("larger than"));
    }

    #[test]
    fn zip_archive_rejects_total_size_before_reading_all_entries() {
        let chunk = vec![b'x'; MAX_SCRIPT_FILE_BYTES];
        let entries = (0..11)
            .map(|index| (format!("{index}.sql"), chunk.as_slice()))
            .collect::<Vec<_>>();
        let refs = entries
            .iter()
            .map(|(name, bytes)| (name.as_str(), *bytes))
            .collect::<Vec<_>>();
        let bytes = zip_bytes(&refs);
        let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
        let mut scripts = Vec::new();
        let mut warnings = Vec::new();
        let error = collect_archive(
            "total.zip",
            &mut archive,
            &mut scripts,
            &mut warnings,
            Engine::Postgres,
        )
        .expect_err("total too big");
        assert!(error.contains("total limit"));
    }

    #[test]
    fn unsafe_archive_paths_are_skipped() {
        let bytes = zip_bytes(&[("../escape.sql", b"SELECT 1;"), ("ok.sql", b"SELECT 2;")]);
        let mut archive = ZipArchive::new(Cursor::new(bytes)).expect("open zip");
        let mut scripts = Vec::new();
        let mut warnings = Vec::new();
        collect_archive(
            "paths.zip",
            &mut archive,
            &mut scripts,
            &mut warnings,
            Engine::Postgres,
        )
        .expect("collect");
        assert_eq!(scripts.len(), 1);
        assert_eq!(scripts[0].relative_path, "ok.sql");
        assert!(warnings.iter().any(|warning| warning.contains("unsafe")));
    }
}
