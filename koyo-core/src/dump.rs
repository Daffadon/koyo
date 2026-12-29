//! Database dump options and command building for engines with external dump
//! tools. SQLite dumps are generated directly by Koyo (`database::dump_sqlite`).
//!
//! Passwords travel through environment variables (`PGPASSWORD`/`MYSQL_PWD`)
//! instead of the argument list so they do not show up in process listings.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::models::{ConnectionProfile, Engine, SslMode};

/// Overrides the `pg_dump` executable.
pub const PG_DUMP_ENV: &str = "KOYO_PG_DUMP";
/// Overrides the `mysqldump`/`mariadb-dump` executable.
pub const MYSQLDUMP_ENV: &str = "KOYO_MYSQLDUMP";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DumpFormat {
    #[default]
    Sql,
    Custom,
}

impl DumpFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Sql => "sql",
            Self::Custom => "dump",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DumpScope {
    #[default]
    All,
    SchemaOnly,
    DataOnly,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DumpOptions {
    pub format: DumpFormat,
    pub scope: DumpScope,
    /// Emits drop statements for plain SQL dumps. Ignored for data-only dumps
    /// and archive formats.
    pub clean: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DumpBackend {
    PgDump,
    MySqlDump,
    SqliteNative,
}

pub fn dump_backend(engine: Engine) -> Option<DumpBackend> {
    match engine {
        Engine::Postgres => Some(DumpBackend::PgDump),
        Engine::Mysql | Engine::Mariadb => Some(DumpBackend::MySqlDump),
        Engine::Sqlite => Some(DumpBackend::SqliteNative),
        Engine::SqlServer
        | Engine::Oracle
        | Engine::D1
        | Engine::ClickHouse
        | Engine::CockroachDb => None,
    }
}

pub fn supports_database_dump(engine: Engine) -> bool {
    dump_backend(engine).is_some()
}

pub fn supports_custom_format(engine: Engine) -> bool {
    matches!(engine, Engine::Postgres)
}

/// Build a configured dump command for the profile's engine. Returns an error
/// for engines without an external tool (SQLite) or without dump support.
pub fn dump_command(
    profile: &ConnectionProfile,
    password: &str,
    output: &Path,
    options: DumpOptions,
) -> Result<Command, String> {
    match dump_backend(profile.engine) {
        Some(DumpBackend::PgDump) => pg_dump_command(profile, password, output, options),
        Some(DumpBackend::MySqlDump) => mysqldump_command(profile, password, output, options),
        Some(DumpBackend::SqliteNative) => Err("SQLite dumps are written directly by Koyo.".into()),
        None => Err("Database dump is not supported for this engine.".into()),
    }
}

pub fn pg_dump_command(
    profile: &ConnectionProfile,
    password: &str,
    output: &Path,
    options: DumpOptions,
) -> Result<Command, String> {
    if !profile.engine.is_postgres() {
        return Err("pg_dump is only available for PostgreSQL connections.".into());
    }
    if profile.database.trim().is_empty() {
        return Err("The connection profile has no database to dump.".into());
    }
    let mut args: Vec<OsString> = Vec::new();
    args.push("--no-password".into());
    if !profile.host.trim().is_empty() {
        args.extend(["--host".into(), profile.host.as_str().into()]);
    }
    if profile.port != 0 {
        args.extend(["--port".into(), profile.port.to_string().into()]);
    }
    if !profile.username.trim().is_empty() {
        args.extend(["--username".into(), profile.username.as_str().into()]);
    }
    args.extend(["--dbname".into(), profile.database.as_str().into()]);
    args.extend(["--file".into(), output.as_os_str().to_os_string()]);
    args.push(
        match options.format {
            DumpFormat::Sql => "--format=plain",
            DumpFormat::Custom => "--format=custom",
        }
        .into(),
    );
    match options.scope {
        DumpScope::All => {}
        DumpScope::SchemaOnly => args.push("--schema-only".into()),
        DumpScope::DataOnly => args.push("--data-only".into()),
    }
    if options.clean && options.scope != DumpScope::DataOnly && options.format == DumpFormat::Sql {
        args.push("--clean".into());
        args.push("--if-exists".into());
    }

    let mut command = Command::new(pg_dump_program());
    command.args(args);
    command.env_remove("PGPASSWORD");
    if !password.is_empty() {
        command.env("PGPASSWORD", password);
    }
    command.env(
        "PGSSLMODE",
        match profile.ssl_mode {
            SslMode::VerifyFull => "verify-full",
            SslMode::Disable => "disable",
        },
    );
    Ok(command)
}

pub fn mysqldump_command(
    profile: &ConnectionProfile,
    password: &str,
    output: &Path,
    options: DumpOptions,
) -> Result<Command, String> {
    if !matches!(profile.engine, Engine::Mysql | Engine::Mariadb) {
        return Err("mysqldump is only available for MySQL and MariaDB connections.".into());
    }
    if profile.database.trim().is_empty() {
        return Err("The connection profile has no database to dump.".into());
    }
    if options.format == DumpFormat::Custom {
        return Err("Custom archive format is only supported for PostgreSQL.".into());
    }

    let mut args: Vec<OsString> = vec![
        "--protocol=TCP".into(),
        "--no-tablespaces".into(),
        "--single-transaction".into(),
    ];
    if !profile.host.trim().is_empty() {
        args.extend(["--host".into(), profile.host.as_str().into()]);
    }
    if profile.port != 0 {
        args.extend(["--port".into(), profile.port.to_string().into()]);
    }
    if !profile.username.trim().is_empty() {
        args.extend(["--user".into(), profile.username.as_str().into()]);
    }
    args.extend(["--result-file".into(), output.as_os_str().to_os_string()]);
    match profile.engine {
        Engine::Mariadb => match profile.ssl_mode {
            SslMode::VerifyFull => {
                args.extend(["--ssl".into(), "--ssl-verify-server-cert".into()]);
            }
            SslMode::Disable => args.push("--skip-ssl".into()),
        },
        _ => match profile.ssl_mode {
            SslMode::VerifyFull => args.push("--ssl-mode=VERIFY_IDENTITY".into()),
            SslMode::Disable => args.push("--ssl-mode=DISABLED".into()),
        },
    }
    match options.scope {
        DumpScope::All => {}
        DumpScope::SchemaOnly => args.push("--no-data".into()),
        DumpScope::DataOnly => args.push("--no-create-info".into()),
    }
    if options.scope != DumpScope::DataOnly {
        args.push(
            if options.clean {
                "--add-drop-table"
            } else {
                "--skip-add-drop-table"
            }
            .into(),
        );
    }
    args.push(profile.database.as_str().into());

    let mut command = Command::new(mysqldump_program(profile.engine));
    command.args(args);
    command.env_remove("MYSQL_PWD");
    if !password.is_empty() {
        command.env("MYSQL_PWD", password);
    }
    Ok(command)
}

/// Resolve the `pg_dump` executable: explicit override, then common Windows
/// install locations, then `PATH`.
pub fn pg_dump_program() -> OsString {
    if let Some(path) = std::env::var_os(PG_DUMP_ENV).filter(|path| !path.is_empty()) {
        return path;
    }
    #[cfg(windows)]
    if let Some(path) = windows_install_pg_dump() {
        return path.into_os_string();
    }
    if let Some(path) = find_in_path(&["pg_dump"]) {
        return path.into_os_string();
    }
    OsString::from(tool_file_name("pg_dump"))
}

/// Resolve the MySQL-family dump executable: explicit override, then `PATH`.
/// MariaDB prefers `mariadb-dump` and falls back to `mysqldump`.
pub fn mysqldump_program(engine: Engine) -> OsString {
    if let Some(path) = std::env::var_os(MYSQLDUMP_ENV).filter(|path| !path.is_empty()) {
        return path;
    }
    let names: &[&str] = if engine == Engine::Mariadb {
        &["mariadb-dump", "mysqldump"]
    } else {
        &["mysqldump"]
    };
    if let Some(path) = find_in_path(names) {
        return path.into_os_string();
    }
    OsString::from(tool_file_name(names[0]))
}

fn tool_file_name(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    let directories: Vec<PathBuf> = std::env::split_paths(&path).collect();
    find_in_dirs(&directories, names)
}

fn find_in_dirs(directories: &[PathBuf], names: &[&str]) -> Option<PathBuf> {
    for directory in directories {
        for name in names {
            let candidate = directory.join(tool_file_name(name));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(windows)]
fn windows_install_pg_dump() -> Option<PathBuf> {
    ["ProgramFiles", "ProgramFiles(x86)"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .find_map(|base| find_tool_in_versioned_dirs(&base.join("PostgreSQL"), &["pg_dump"]))
}

/// Pick the newest `<root>/<version>/bin/<tool>` candidate.
#[cfg(any(windows, test))]
fn find_tool_in_versioned_dirs(root: &Path, names: &[&str]) -> Option<PathBuf> {
    let mut candidates: Vec<(Vec<u64>, PathBuf)> = std::fs::read_dir(root)
        .ok()?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let directory = entry.path();
            if !directory.is_dir() {
                return None;
            }
            let found = names.iter().find_map(|name| {
                let candidate = directory.join("bin").join(tool_file_name(name));
                candidate.is_file().then_some(candidate)
            })?;
            let version = entry
                .file_name()
                .to_string_lossy()
                .split('.')
                .map(|part| part.parse::<u64>().unwrap_or(0))
                .collect();
            Some((version, found))
        })
        .collect();
    candidates.sort_by(|left, right| right.0.cmp(&left.0));
    candidates.into_iter().next().map(|(_, path)| path)
}

#[cfg(test)]
mod tests {
    use super::{
        DumpBackend, DumpFormat, DumpOptions, DumpScope, MYSQLDUMP_ENV, PG_DUMP_ENV, dump_backend,
        find_in_dirs, find_tool_in_versioned_dirs, mysqldump_command, pg_dump_command,
        supports_custom_format, tool_file_name,
    };
    use crate::models::{ConnectionProfile, Engine, SslMode};
    use std::ffi::OsStr;
    use std::path::Path;
    use uuid::Uuid;

    fn profile(engine: Engine) -> ConnectionProfile {
        ConnectionProfile {
            id: Uuid::new_v4(),
            name: "local".into(),
            group: String::new(),
            engine,
            host: "db.example.test".into(),
            port: 5433,
            database: "shop".into(),
            username: "ada".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        }
    }

    fn arg_strings(command: &std::process::Command) -> Vec<String> {
        command
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }

    fn env_value(command: &std::process::Command, name: &str) -> Option<Option<String>> {
        command.get_envs().find_map(|(key, value)| {
            (key == OsStr::new(name))
                .then(|| value.map(|value| value.to_string_lossy().into_owned()))
        })
    }

    #[test]
    fn builds_plain_pg_dump_with_clean_and_password_env() {
        let command = pg_dump_command(
            &profile(Engine::Postgres),
            "s3cret",
            Path::new("/tmp/shop.sql"),
            DumpOptions {
                format: DumpFormat::Sql,
                scope: DumpScope::All,
                clean: true,
            },
        )
        .expect("postgres command");
        let args = arg_strings(&command);
        assert!(args.contains(&"--no-password".to_string()));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--host", "db.example.test"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--port", "5433"]));
        assert!(args.windows(2).any(|pair| pair == ["--username", "ada"]));
        assert!(args.windows(2).any(|pair| pair == ["--dbname", "shop"]));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--file", "/tmp/shop.sql"])
        );
        assert!(args.contains(&"--format=plain".to_string()));
        assert!(args.contains(&"--clean".to_string()));
        assert!(args.contains(&"--if-exists".to_string()));
        assert!(!args.iter().any(|arg| arg.contains("s3cret")));
        assert_eq!(
            env_value(&command, "PGPASSWORD"),
            Some(Some("s3cret".into()))
        );
        assert_eq!(
            env_value(&command, "PGSSLMODE"),
            Some(Some("verify-full".into()))
        );
    }

    #[test]
    fn custom_archive_uses_schema_scope_and_ignores_clean() {
        let mut profile = profile(Engine::Postgres);
        profile.ssl_mode = SslMode::Disable;
        let command = pg_dump_command(
            &profile,
            "",
            Path::new("/tmp/shop.dump"),
            DumpOptions {
                format: DumpFormat::Custom,
                scope: DumpScope::SchemaOnly,
                clean: true,
            },
        )
        .expect("custom command");
        let args = arg_strings(&command);
        assert!(args.contains(&"--format=custom".to_string()));
        assert!(args.contains(&"--schema-only".to_string()));
        assert!(!args.contains(&"--clean".to_string()));
        assert!(!args.contains(&"--if-exists".to_string()));
        assert_eq!(env_value(&command, "PGPASSWORD"), Some(None));
        assert_eq!(
            env_value(&command, "PGSSLMODE"),
            Some(Some("disable".into()))
        );
    }

    #[test]
    fn data_only_ignores_clean_for_postgres() {
        let command = pg_dump_command(
            &profile(Engine::Postgres),
            "",
            Path::new("/tmp/data.sql"),
            DumpOptions {
                format: DumpFormat::Sql,
                scope: DumpScope::DataOnly,
                clean: true,
            },
        )
        .expect("data-only command");
        let args = arg_strings(&command);
        assert!(args.contains(&"--data-only".to_string()));
        assert!(!args.contains(&"--clean".to_string()));
    }

    #[test]
    fn mysqldump_builds_mysql_and_mariadb_commands() {
        let mysql = mysqldump_command(
            &profile(Engine::Mysql),
            "s3cret",
            Path::new("/tmp/shop.sql"),
            DumpOptions {
                format: DumpFormat::Sql,
                scope: DumpScope::All,
                clean: true,
            },
        )
        .expect("mysql command");
        let args = arg_strings(&mysql);
        assert!(args.contains(&"--protocol=TCP".to_string()));
        assert!(args.contains(&"--no-tablespaces".to_string()));
        assert!(args.contains(&"--single-transaction".to_string()));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--host", "db.example.test"])
        );
        assert!(args.windows(2).any(|pair| pair == ["--port", "5433"]));
        assert!(args.windows(2).any(|pair| pair == ["--user", "ada"]));
        assert!(
            args.windows(2)
                .any(|pair| pair == ["--result-file", "/tmp/shop.sql"])
        );
        assert!(args.contains(&"--ssl-mode=VERIFY_IDENTITY".to_string()));
        assert!(args.contains(&"--add-drop-table".to_string()));
        assert_eq!(args.last().map(String::as_str), Some("shop"));
        assert_eq!(env_value(&mysql, "MYSQL_PWD"), Some(Some("s3cret".into())));

        let mut mariadb_profile = profile(Engine::Mariadb);
        mariadb_profile.ssl_mode = SslMode::Disable;
        let mariadb = mysqldump_command(
            &mariadb_profile,
            "",
            Path::new("/tmp/shop.sql"),
            DumpOptions {
                format: DumpFormat::Sql,
                scope: DumpScope::SchemaOnly,
                clean: false,
            },
        )
        .expect("mariadb command");
        let args = arg_strings(&mariadb);
        assert!(args.contains(&"--skip-ssl".to_string()));
        assert!(args.contains(&"--no-data".to_string()));
        assert!(args.contains(&"--skip-add-drop-table".to_string()));
        assert_eq!(env_value(&mariadb, "MYSQL_PWD"), Some(None));
    }

    #[test]
    fn rejects_unsupported_combinations() {
        assert!(
            mysqldump_command(
                &profile(Engine::Mysql),
                "",
                Path::new("/tmp/shop.dump"),
                DumpOptions {
                    format: DumpFormat::Custom,
                    ..DumpOptions::default()
                },
            )
            .is_err()
        );

        let mut empty = profile(Engine::Postgres);
        empty.database.clear();
        assert!(
            pg_dump_command(
                &empty,
                "",
                Path::new("/tmp/shop.sql"),
                DumpOptions::default(),
            )
            .is_err()
        );

        assert_eq!(dump_backend(Engine::Postgres), Some(DumpBackend::PgDump));
        assert_eq!(
            dump_backend(Engine::Sqlite),
            Some(DumpBackend::SqliteNative)
        );
        assert_eq!(dump_backend(Engine::Oracle), None);
        assert_eq!(dump_backend(Engine::ClickHouse), None);
        assert_eq!(dump_backend(Engine::CockroachDb), None);
        assert!(supports_custom_format(Engine::Postgres));
        assert!(!supports_custom_format(Engine::Mysql));
        assert_ne!(PG_DUMP_ENV, MYSQLDUMP_ENV);
    }

    #[test]
    fn finds_tools_in_path_directories_and_versioned_installs() {
        let root = std::env::temp_dir().join(format!("koyo-dump-test-{}", Uuid::new_v4()));
        let dirs = root.join("path-bin");
        std::fs::create_dir_all(&dirs).expect("create path bin");
        let tool = dirs.join(tool_file_name("mariadb-dump"));
        std::fs::write(&tool, b"stub").expect("write stub");
        assert_eq!(
            find_in_dirs(&[dirs], &["mariadb-dump", "mysqldump"]),
            Some(tool)
        );

        for version in ["15", "17", "16"] {
            let bin = root.join("postgres").join(version).join("bin");
            std::fs::create_dir_all(&bin).expect("create version bin");
            std::fs::write(bin.join(tool_file_name("pg_dump")), b"stub").expect("write stub");
        }
        let found = find_tool_in_versioned_dirs(&root.join("postgres"), &["pg_dump"])
            .expect("found pg_dump");
        assert_eq!(
            found,
            root.join("postgres")
                .join("17")
                .join("bin")
                .join(tool_file_name("pg_dump"))
        );
        let _ = std::fs::remove_dir_all(root);
    }
}
