use crate::common::{
    self, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT, TableMeta, ensure_writable, find_column,
    quote_identifier,
};
use crate::models::{
    ApplySummary, ColumnCatalogEntry, ColumnInfo, ForeignKeyInfo, GridChange, MetadataGroup,
    MetadataItem, QueryOutput, QueryResultSet, SchemaObject, SchemaObjectKind, TableFilter,
    TableIndexInfo, TablePage, TableSort, TableSummary,
};
use rusqlite::{
    Connection, InterruptHandle, OptionalExtension, TransactionBehavior, params_from_iter,
    types::ValueRef,
};
use std::collections::BTreeMap;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::dump::{DumpOptions, DumpScope};

#[derive(Clone)]
pub struct SqliteSession {
    connection: Arc<Mutex<Connection>>,
    pub interrupt: Arc<InterruptHandle>,
}

pub async fn connect(path: &str) -> Result<(SqliteSession, String), String> {
    let path = path.trim().to_string();
    if path.is_empty() {
        return Err("SQLite database file is required.".into());
    }
    blocking(move || {
        let connection = Connection::open(&path)
            .map_err(|error| format!("Could not open SQLite database: {error}"))?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .map_err(|error| format!("Could not set SQLite busy timeout: {error}"))?;
        connection
            .execute_batch("PRAGMA foreign_keys = ON")
            .map_err(|error| format!("Could not enable SQLite foreign keys: {error}"))?;
        let interrupt = Arc::new(connection.get_interrupt_handle());
        Ok((
            SqliteSession {
                connection: Arc::new(Mutex::new(connection)),
                interrupt,
            },
            rusqlite::version().to_string(),
        ))
    })
    .await
}

pub async fn ping(session: &SqliteSession) -> Result<(), String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        connection
            .query_row("SELECT 1", [], |_| Ok(()))
            .map_err(|error| error.to_string())
    })
    .await
}

pub(crate) async fn has_open_transaction(session: &SqliteSession) -> Result<bool, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        Ok(!connection.is_autocommit())
    })
    .await
}

pub async fn list_tables(session: &SqliteSession) -> Result<Vec<TableSummary>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        list_tables_sync(&connection)
    })
    .await
}

pub async fn list_columns(session: &SqliteSession) -> Result<Vec<ColumnCatalogEntry>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let mut tables = connection
            .prepare(
                "SELECT name FROM sqlite_master
                 WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
                 ORDER BY name",
            )
            .map_err(|error| error.to_string())?;
        let names = tables
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        drop(tables);
        let mut columns = Vec::new();
        let mut statement = connection
            .prepare(
                "SELECT name, type, \"notnull\", pk\n                 FROM pragma_table_xinfo(?1)\n                 WHERE hidden != 1 ORDER BY cid",
            )
            .map_err(|error| error.to_string())?;
        for table in names {
            let rows = statement
                .query_map([&table], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        row.get::<_, i64>(2)? != 0,
                        row.get::<_, i64>(3)? > 0,
                    ))
                })
                .map_err(|error| error.to_string())?;
            for column in rows {
                let (column, data_type, not_null, primary_key) =
                    column.map_err(|error| error.to_string())?;
                columns.push(ColumnCatalogEntry {
                    schema: "main".to_string(),
                    table: table.clone(),
                    column,
                    data_type,
                    nullable: !not_null && !primary_key,
                    primary_key,
                });
            }
        }
        Ok(columns)
    })
    .await
}

pub async fn list_schema_objects(session: &SqliteSession) -> Result<Vec<SchemaObject>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let mut statement = connection
            .prepare(
                "SELECT m.name, m.type
                 FROM sqlite_schema m
                 WHERE m.type IN ('table', 'view', 'trigger')
                   AND m.name NOT LIKE 'sqlite_%'
                 ORDER BY m.type, m.name",
            )
            .map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        rows.into_iter()
            .map(|(name, kind)| {
                let kind = match kind.as_str() {
                    "table" => SchemaObjectKind::Table,
                    "view" => SchemaObjectKind::View,
                    "trigger" => SchemaObjectKind::Trigger,
                    other => return Err(format!("Unexpected SQLite object type: {other}")),
                };
                Ok(SchemaObject {
                    schema: "main".into(),
                    name,
                    kind,
                })
            })
            .collect()
    })
    .await
}

pub async fn list_foreign_keys(
    session: &SqliteSession,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    if schema != "main" {
        return Err("SQLite only supports the main schema.".into());
    }
    let connection = session.connection.clone();
    let table = table.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        list_foreign_keys_sync(&connection, &table)
    })
    .await
}

pub async fn list_all_foreign_keys(session: &SqliteSession) -> Result<Vec<ForeignKeyInfo>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        list_all_foreign_keys_sync(&connection)
    })
    .await
}

fn list_all_foreign_keys_sync(connection: &Connection) -> Result<Vec<ForeignKeyInfo>, String> {
    let mut statement = connection
        .prepare(
            "SELECT m.name, f.id, f.\"table\", f.\"from\",
                    COALESCE(
                        f.\"to\",
                        (
                            SELECT i.name
                            FROM pragma_table_info(f.\"table\") i
                            WHERE i.pk = f.seq + 1
                        ),
                        ''
                    )
             FROM sqlite_schema m
             JOIN pragma_foreign_key_list(m.name) f
             WHERE m.type = 'table'
               AND m.name NOT LIKE 'sqlite_%'
             ORDER BY m.name, f.id, f.seq",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .map(
            |(table, id, referenced_table, column, referenced_column)| ForeignKeyInfo {
                schema: "main".into(),
                constraint_name: format!("fk_{table}_{id}"),
                table,
                column,
                referenced_schema: "main".into(),
                referenced_table,
                referenced_column,
            },
        )
        .collect())
}

pub async fn list_indexes(
    session: &SqliteSession,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    if schema != "main" {
        return Err("SQLite only supports the main schema.".into());
    }
    let connection = session.connection.clone();
    let table = table.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        list_indexes_sync(&connection, &table)
    })
    .await
}

fn list_indexes_sync(connection: &Connection, table: &str) -> Result<Vec<TableIndexInfo>, String> {
    let mut statement = connection
        .prepare("SELECT name, \"unique\", origin FROM pragma_index_list(?1) ORDER BY name")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([table], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)? != 0,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    let mut indexes = Vec::new();
    for (name, unique, origin) in rows {
        let mut columns_statement = connection
            .prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
            .map_err(|error| error.to_string())?;
        let columns = columns_statement
            .query_map([&name], |row| row.get::<_, Option<String>>(0))
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|column| column.unwrap_or_else(|| "(expression)".into()))
            .collect();
        indexes.push(TableIndexInfo {
            name,
            columns,
            unique,
            primary: origin == "pk",
        });
    }
    Ok(indexes)
}

pub async fn list_database_metadata(session: &SqliteSession) -> Result<Vec<MetadataGroup>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let version: String = connection
            .query_row("SELECT sqlite_version()", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        let encoding: String = connection
            .query_row("PRAGMA encoding", [], |row| row.get(0))
            .map_err(|error| error.to_string())?;
        let file: String = connection
            .query_row(
                "SELECT file FROM pragma_database_list WHERE name = 'main'",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        let file = if file.is_empty() {
            "in-memory".to_string()
        } else {
            file
        };
        Ok(vec![MetadataGroup {
            name: "System Info".into(),
            items: vec![
                MetadataItem {
                    name: "Version".into(),
                    detail: version,
                },
                MetadataItem {
                    name: "Database File".into(),
                    detail: file,
                },
                MetadataItem {
                    name: "Encoding".into(),
                    detail: encoding,
                },
            ],
        }])
    })
    .await
}

#[cfg(test)]
pub async fn load_page(
    session: &SqliteSession,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
) -> Result<TablePage, String> {
    load_page_with_cursor(
        session,
        schema,
        table,
        offset,
        limit,
        filters,
        sort,
        count_total,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn load_page_with_cursor(
    session: &SqliteSession,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    if schema != "main" {
        return Err("SQLite only supports the main schema.".into());
    }
    let connection = session.connection.clone();
    let table = table.to_string();
    let filters = filters.to_vec();
    let sort = sort.cloned();
    blocking(move || {
        let connection = lock(&connection)?;
        load_page_sync(
            &connection,
            &table,
            offset,
            limit,
            &filters,
            sort.as_ref(),
            count_total,
            after.as_deref(),
        )
    })
    .await
}

pub async fn apply_changes(
    session: &SqliteSession,
    schema: &str,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    if schema != "main" {
        return Err("SQLite only supports the main schema.".into());
    }
    let connection = session.connection.clone();
    let table = table.to_string();
    blocking(move || {
        let mut connection = lock(&connection)?;
        apply_changes_sync(&mut connection, &table, changes)
    })
    .await
}

pub async fn run_sql(session: &SqliteSession, sql: &str) -> Result<QueryOutput, String> {
    let connection = session.connection.clone();
    let sql = sql.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        run_sql_sync(&connection, &sql)
    })
    .await
}

async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| format!("SQLite worker failed: {error}"))?
}

pub async fn dump_sql(
    session: &SqliteSession,
    output: &Path,
    options: DumpOptions,
) -> Result<(), String> {
    let connection = session.connection.clone();
    let output = output.to_path_buf();
    blocking(move || {
        let connection = lock(&connection)?;
        write_sql_dump(&connection, &output, options)
    })
    .await
}

fn write_sql_dump(
    connection: &Connection,
    output: &Path,
    options: DumpOptions,
) -> Result<(), String> {
    let started = connection.is_autocommit();
    if started {
        connection
            .execute_batch("BEGIN DEFERRED")
            .map_err(|error| error.to_string())?;
    }
    let result = write_sql_dump_to(connection, output, options);
    if started {
        let finish = if result.is_ok() { "COMMIT" } else { "ROLLBACK" };
        let _ = connection.execute_batch(finish);
    }
    result
}

fn write_sql_dump_to(
    connection: &Connection,
    output: &Path,
    options: DumpOptions,
) -> Result<(), String> {
    let file_name = output
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("dump");
    let temporary = output.with_file_name(format!(".{file_name}-{}.tmp", uuid::Uuid::new_v4()));
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o600);
    }
    let file = open
        .open(&temporary)
        .map_err(|error| format!("Could not create the dump file: {error}"))?;
    let mut writer = BufWriter::new(file);
    let write_result = write_dump_contents(connection, &mut writer, options).and_then(|()| {
        writer
            .flush()
            .map_err(|error| format!("Could not write the dump file: {error}"))
    });
    drop(writer);
    if let Err(error) = write_result {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    if let Err(error) = std::fs::rename(&temporary, output) {
        let _ = std::fs::remove_file(&temporary);
        return Err(format!("Could not replace the dump file: {error}"));
    }
    Ok(())
}

fn write_dump_contents<W: Write>(
    connection: &Connection,
    writer: &mut W,
    options: DumpOptions,
) -> Result<(), String> {
    writeln!(writer, "PRAGMA foreign_keys=OFF;").map_err(write_err)?;
    writeln!(writer, "BEGIN TRANSACTION;").map_err(write_err)?;
    let objects = dump_objects(connection)?;
    let with_schema = options.scope != DumpScope::DataOnly;
    if with_schema && options.clean {
        for (kind, keyword) in [
            ("trigger", "TRIGGER"),
            ("view", "VIEW"),
            ("index", "INDEX"),
            ("table", "TABLE"),
        ] {
            for object in objects.iter().filter(|object| object.kind == kind) {
                writeln!(
                    writer,
                    "DROP {keyword} IF EXISTS {};",
                    quote_identifier(&object.name)
                )
                .map_err(write_err)?;
            }
        }
    }

    let tables: Vec<&DumpObject> = objects
        .iter()
        .filter(|object| object.kind == "table")
        .collect();
    if with_schema {
        for table in &tables {
            write_statement(writer, &table.sql)?;
        }
    }
    if options.scope != DumpScope::SchemaOnly {
        for table in &tables {
            write_table_rows(writer, connection, &table.name)?;
        }
    }
    if with_schema {
        for object in objects.iter().filter(|object| object.kind != "table") {
            write_statement(writer, &object.sql)?;
        }
    }
    writeln!(writer, "COMMIT;").map_err(write_err)?;
    writeln!(writer, "PRAGMA foreign_keys=ON;").map_err(write_err)?;
    Ok(())
}

struct DumpObject {
    kind: String,
    name: String,
    sql: String,
}

fn dump_objects(connection: &Connection) -> Result<Vec<DumpObject>, String> {
    let mut statement = connection
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%'
               AND type IN ('table', 'index', 'trigger', 'view')
               AND name NOT IN (SELECT name FROM pragma_table_list WHERE type = 'shadow')
             ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 WHEN 'view' THEN 2 ELSE 3 END, name",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok(DumpObject {
                kind: row.get(0)?,
                name: row.get(1)?,
                sql: row.get(2)?,
            })
        })
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

fn table_dump_columns(connection: &Connection, table: &str) -> Result<Vec<String>, String> {
    let mut statement = connection
        .prepare("SELECT name FROM pragma_table_xinfo(?1) WHERE hidden = 0 ORDER BY cid")
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([table], |row| row.get::<_, String>(0))
        .map_err(|error| error.to_string())?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

fn write_table_rows<W: Write>(
    writer: &mut W,
    connection: &Connection,
    table: &str,
) -> Result<(), String> {
    let columns = table_dump_columns(connection, table)?;
    if columns.is_empty() {
        return Ok(());
    }
    let quoted_table = quote_identifier(table);
    let quoted_columns = columns
        .iter()
        .map(|column| quote_identifier(column))
        .collect::<Vec<_>>()
        .join(", ");
    let mut statement = connection
        .prepare(&format!("SELECT {quoted_columns} FROM {quoted_table}"))
        .map_err(|error| error.to_string())?;
    let mut rows = statement.query([]).map_err(|error| error.to_string())?;
    let prefix = format!("INSERT INTO {quoted_table} ({quoted_columns}) VALUES (");
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        write!(writer, "{prefix}").map_err(write_err)?;
        for index in 0..columns.len() {
            if index > 0 {
                write!(writer, ", ").map_err(write_err)?;
            }
            let value = row.get_ref(index).map_err(|error| error.to_string())?;
            write_sqlite_value(writer, value)?;
        }
        writeln!(writer, ");").map_err(write_err)?;
    }
    Ok(())
}

fn write_sqlite_value<W: Write>(writer: &mut W, value: ValueRef<'_>) -> Result<(), String> {
    match value {
        ValueRef::Null => write!(writer, "NULL").map_err(write_err),
        ValueRef::Integer(value) => write!(writer, "{value}").map_err(write_err),
        ValueRef::Real(value) => {
            write!(writer, "{}", sqlite_real_literal(value)).map_err(write_err)
        }
        ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
            Ok(text) if !text.contains('\0') => {
                write!(writer, "'{}'", text.replace('\'', "''")).map_err(write_err)
            }
            _ => write!(writer, "CAST(X'{}' AS TEXT)", hex_literal(bytes)).map_err(write_err),
        },
        ValueRef::Blob(bytes) => write!(writer, "X'{}'", hex_literal(bytes)).map_err(write_err),
    }
}

fn sqlite_real_literal(value: f64) -> String {
    if value.is_nan() {
        return "NULL".into();
    }
    if value.is_infinite() {
        return if value.is_sign_positive() {
            "9e999".into()
        } else {
            "-9e999".into()
        };
    }
    let mut text = format!("{value}");
    if !text.contains(['.', 'e', 'E']) {
        text.push_str(".0");
    }
    text
}

fn hex_literal(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02X}");
    }
    output
}

fn write_statement<W: Write>(writer: &mut W, sql: &str) -> Result<(), String> {
    let sql = sql.trim();
    if sql.is_empty() {
        return Ok(());
    }
    write!(writer, "{sql}").map_err(write_err)?;
    if !sql.ends_with(';') {
        write!(writer, ";").map_err(write_err)?;
    }
    writeln!(writer).map_err(write_err)?;
    Ok(())
}

fn write_err(error: std::io::Error) -> String {
    format!("Could not write the dump file: {error}")
}

fn lock(
    connection: &Arc<Mutex<Connection>>,
) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
    connection
        .lock()
        .map_err(|_| "SQLite connection lock was poisoned.".to_string())
}

fn list_tables_sync(connection: &Connection) -> Result<Vec<TableSummary>, String> {
    let mut statement = connection
        .prepare(
            "SELECT m.name, i.name, i.type, i.\"notnull\", i.pk, i.hidden
             FROM sqlite_schema m
             JOIN pragma_table_xinfo(m.name) i
             WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' AND i.hidden != 1
             ORDER BY m.name, i.cid",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, xinfo_column(row, 1, 2, 3, 4, 5)?))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;

    let mut tables: Vec<(String, Vec<ColumnInfo>)> = Vec::new();
    for (table, column) in rows {
        match tables.last_mut() {
            Some((name, columns)) if *name == table => columns.push(column),
            _ => tables.push((table, vec![column])),
        }
    }
    Ok(tables
        .into_iter()
        .map(|(name, columns)| TableSummary {
            schema: "main".into(),
            editable: TableMeta::new(columns, None).editable(),
            name,
        })
        .collect())
}

fn list_foreign_keys_sync(
    connection: &Connection,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let mut keys = Vec::new();
    let mut outgoing = connection
        .prepare(
            "SELECT f.id, f.\"table\", f.\"from\",
                    COALESCE(
                        f.\"to\",
                        (
                            SELECT i.name
                            FROM pragma_table_info(f.\"table\") i
                            WHERE i.pk = f.seq + 1
                        ),
                        ''
                    )
             FROM pragma_foreign_key_list(?1) f
             ORDER BY f.id, f.seq",
        )
        .map_err(|error| error.to_string())?;
    let rows = outgoing
        .query_map([table], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    for (id, referenced_table, column, referenced_column) in rows {
        keys.push(ForeignKeyInfo {
            schema: "main".into(),
            table: table.to_string(),
            column,
            referenced_schema: "main".into(),
            referenced_table,
            referenced_column,
            constraint_name: format!("fk_{table}_{id}"),
        });
    }
    let mut inbound = connection
        .prepare(
            "SELECT m.name, f.id, f.\"table\", f.\"from\",
                    COALESCE(
                        f.\"to\",
                        (
                            SELECT i.name
                            FROM pragma_table_info(f.\"table\") i
                            WHERE i.pk = f.seq + 1
                        ),
                        ''
                    )
             FROM sqlite_schema m
             JOIN pragma_foreign_key_list(m.name) f
             WHERE m.type = 'table'
               AND m.name NOT LIKE 'sqlite_%'
               AND m.name <> ?1
               AND f.\"table\" = ?1
             ORDER BY m.name, f.id, f.seq",
        )
        .map_err(|error| error.to_string())?;
    let inbound_rows = inbound
        .query_map([table], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    for (source_table, id, referenced_table, column, referenced_column) in inbound_rows {
        keys.push(ForeignKeyInfo {
            schema: "main".into(),
            constraint_name: format!("fk_{source_table}_{id}"),
            table: source_table,
            column,
            referenced_schema: "main".into(),
            referenced_table,
            referenced_column,
        });
    }
    Ok(keys)
}

fn load_page_sync(
    connection: &Connection,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<&[Option<String>]>,
) -> Result<TablePage, String> {
    let meta = load_meta(connection, table)?;
    if meta.columns.is_empty() {
        return Err("Table has no visible columns.".into());
    }

    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let fetch_limit = limit + 1;
    let selected = meta
        .columns
        .iter()
        .map(page_column_expression)
        .collect::<Vec<_>>()
        .join(", ");
    let mut params = Vec::new();
    let filter_predicate = build_filter_predicate(&meta, filters, &mut params)?;
    let order = build_order_by(&meta, table, sort)?;
    let mut count_sql = format!("SELECT count(*) FROM {}", quote_identifier(table));
    if let Some(predicate) = &filter_predicate {
        count_sql.push_str(" WHERE ");
        count_sql.push_str(predicate);
    }
    let total_rows = if count_total {
        Some(
            connection
                .query_row(&count_sql, params_from_iter(params.iter()), |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(|error| error.to_string())?
                .max(0) as u64,
        )
    } else {
        None
    };
    let order_columns =
        common::keyset_order_columns_sqlite(&meta.columns, &meta.primary_indices, sort)?;
    let keyset_predicate = match (order_columns.as_deref(), after) {
        (Some(order_columns), Some(cursor)) => common::build_keyset_predicate(
            &meta.columns,
            order_columns,
            cursor,
            &mut params,
            common::KeysetDialect {
                quote: quote_identifier,
                bind: |params: &mut Vec<String>, value: &str| {
                    params.push(value.to_string());
                    "?".to_string()
                },
                wrap: |_column: &ColumnInfo, placeholder: &str| placeholder.to_string(),
            },
        )?,
        _ => None,
    };
    let keyset_active = keyset_predicate.is_some();
    let predicate =
        common::combine_predicates(filter_predicate.as_deref(), keyset_predicate.as_deref());

    let mut sql = format!("SELECT {selected} FROM {}", quote_identifier(table));
    if let Some(predicate) = predicate {
        sql.push_str(" WHERE ");
        sql.push_str(&predicate);
    }
    sql.push_str(&format!(" ORDER BY {order} LIMIT {fetch_limit}"));
    if !keyset_active {
        sql.push_str(&format!(" OFFSET {offset}"));
    }

    let mut statement = connection
        .prepare(&sql)
        .map_err(|error| error.to_string())?;
    let mut rows = statement
        .query(params_from_iter(params.iter()))
        .map_err(|error| error.to_string())?;
    let mut page_rows = Vec::with_capacity(fetch_limit as usize);
    let mut budget = QueryBudget::new();
    while let Some(row) = rows.next().map_err(|error| error.to_string())? {
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for index in 0..meta.columns.len() {
            let value = cell_text(row, index)?;
            let (value, clipped) = budget.page_cell_flagged(value);
            values.push(value);
            truncated.push(clipped);
        }
        page_rows.push(common::grid_row(
            &meta,
            values,
            truncated,
            String::new(),
            &mut budget,
        ));
    }

    let has_more = page_rows.len() > limit as usize;
    page_rows.truncate(limit as usize);
    let next_cursor = common::page_next_cursor(order_columns.as_deref(), &page_rows);
    let editable = meta.editable();
    Ok(TablePage {
        columns: meta.columns,
        rows: page_rows,
        offset,
        limit,
        total_rows,
        has_more,
        editable,
        next_cursor,
    })
}

fn apply_changes_sync(
    connection: &mut Connection,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    let meta = load_meta(connection, table)?;
    if !meta.editable() {
        return Err("Grid editing requires a table with a primary key.".into());
    }
    if !connection.is_autocommit() {
        return Err(
            "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
        );
    }
    let mut applied = 0;
    let transaction = connection
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    for change in changes {
        match change {
            GridChange::Insert { values } => {
                let (sql, params) = build_insert(table, &meta, values)?;
                let count = transaction
                    .execute(&sql, params_from_iter(params.iter()))
                    .map_err(|error| error.to_string())?;
                common::ensure_one_row(count as u64)?;
            }
            GridChange::Update {
                values,
                original,
                truncated,
                ..
            } => {
                let (sql, params) = build_update(table, &meta, values, original, &truncated)?;
                let count = transaction
                    .execute(&sql, params_from_iter(params.iter()))
                    .map_err(|error| error.to_string())?;
                common::ensure_one_row(count as u64)?;
            }
            GridChange::Delete {
                original,
                truncated,
                ..
            } => {
                let (sql, params) = build_delete(table, &meta, original, &truncated)?;
                let count = transaction
                    .execute(&sql, params_from_iter(params.iter()))
                    .map_err(|error| error.to_string())?;
                common::ensure_one_row(count as u64)?;
            }
        }
        applied += 1;
    }
    transaction
        .commit()
        .map_err(|error| format!("COMMIT_OUTCOME_UNKNOWN: {error}"))?;
    Ok(ApplySummary { applied })
}

fn run_sql_sync(connection: &Connection, sql: &str) -> Result<QueryOutput, String> {
    let mut statement = connection.prepare(sql).map_err(|error| match error {
        rusqlite::Error::MultipleStatement => {
            "SQLite runs one statement at a time; remove extra statements.".to_string()
        }
        error => error.to_string(),
    })?;
    let column_count = statement.column_count();
    let columns = statement
        .column_names()
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let readonly = statement.readonly();
    let mut result_sets = Vec::new();
    let mut affected_rows = Vec::new();
    let mut budget = QueryBudget::new();
    let mut truncated = false;

    if column_count > 0 {
        let columns = columns
            .into_iter()
            .map(|column| budget.column(column))
            .collect();
        let mut rows = statement.query([]).map_err(|error| error.to_string())?;
        let mut result_rows = Vec::new();
        while let Some(row) = rows.next().map_err(|error| error.to_string())? {
            if result_rows.len() == QUERY_ROW_LIMIT || budget.exhausted() {
                truncated = true;
                break;
            }
            let mut values = Vec::with_capacity(column_count);
            for index in 0..column_count {
                values.push(budget.cell(cell_text(row, index)?));
            }
            result_rows.push(values);
        }
        result_sets.push(QueryResultSet {
            columns,
            rows: result_rows,
        });
    } else {
        let count = statement.execute([]).map_err(|error| error.to_string())?;
        affected_rows.push(count as u64);
    }
    drop(statement);
    if column_count > 0 && !readonly {
        let count = connection.changes();
        if count > 0 {
            affected_rows.push(count);
        }
    }
    Ok(QueryOutput {
        result_sets,
        affected_rows,
        truncated: truncated || budget.truncated(),
    })
}

fn load_meta(connection: &Connection, table: &str) -> Result<TableMeta, String> {
    let mut statement = connection
        .prepare(
            "SELECT name, type, \"notnull\", pk, hidden
             FROM pragma_table_xinfo(?1)
             WHERE hidden != 1
             ORDER BY cid",
        )
        .map_err(|error| error.to_string())?;
    let rows = statement
        .query_map([table], |row| xinfo_column(row, 0, 1, 2, 3, 4))
        .map_err(|error| error.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())?;
    if rows.is_empty() {
        return Err("Relation has no visible columns.".into());
    }
    let relation_kind: Option<String> = connection
        .query_row(
            "SELECT type FROM sqlite_schema WHERE name = ?1 AND type IN ('table', 'view')",
            [table],
            |row| row.get(0),
        )
        .optional()
        .map_err(|error| error.to_string())?;
    let relation_kind = relation_kind
        .filter(|kind| kind == "view")
        .map(|_| "view".to_string());
    Ok(TableMeta::new(rows, relation_kind))
}

fn xinfo_column(
    row: &rusqlite::Row<'_>,
    name_index: usize,
    type_index: usize,
    not_null_index: usize,
    pk_index: usize,
    hidden_index: usize,
) -> rusqlite::Result<ColumnInfo> {
    let name: String = row.get(name_index)?;
    let declared: Option<String> = row.get(type_index)?;
    let declared = declared
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "ANY".into());
    let not_null: bool = row.get(not_null_index)?;
    let pk: i64 = row.get(pk_index)?;
    let hidden: i64 = row.get(hidden_index)?;
    Ok(ColumnInfo {
        name,
        filter_type: declared.clone(),
        data_type: declared.clone(),
        filter_kind: common::filter_kind(&declared),
        sortable: true,
        nullable: !not_null && pk == 0,
        primary_key: pk > 0,
        generated: hidden == 2 || hidden == 3,
        identity: false,
    })
}

fn binary_literal(value: &Option<String>) -> Result<String, String> {
    let Some(hex) = common::ensure_binary_hex(value)? else {
        return Ok("NULL".to_string());
    };
    Ok(format!("x'{hex}'"))
}

fn is_binary(column: &ColumnInfo) -> bool {
    let declared = column.filter_type.to_ascii_uppercase();
    declared.contains("BLOB") || declared.contains("BINARY") || declared.contains("BYTEA")
}

fn page_column_expression(column: &ColumnInfo) -> String {
    let identifier = quote_identifier(&column.name);
    let limit = common::MAX_CELL_CHARS;
    if is_binary(column) {
        let byte_limit = limit / 2;
        format!(
            "CASE WHEN length({identifier}) > {byte_limit} THEN hex(substr({identifier}, 1, {byte_limit})) || ' [truncated]' ELSE hex({identifier}) END"
        )
    } else {
        let text = format!("CAST({identifier} AS TEXT)");
        format!(
            "CASE WHEN length({text}) > {limit} THEN substr({text}, 1, {limit}) || ' [truncated]' ELSE {text} END"
        )
    }
}

fn build_filter_predicate(
    meta: &TableMeta,
    filters: &[TableFilter],
    params: &mut Vec<String>,
) -> Result<Option<String>, String> {
    common::build_filter_predicate(
        &meta.columns,
        filters,
        params,
        common::FilterDialect {
            quote: quote_identifier,
            bind: |params: &mut Vec<String>, value: &str| {
                params.push(value.to_string());
                "?".to_string()
            },
            contains: |identifier: &str, placeholder: &str| {
                format!("instr(lower(CAST({identifier} AS TEXT)), lower({placeholder})) > 0")
            },
            boolean: |identifier: &str, is_true: bool| {
                if is_true {
                    format!("({identifier} IS 1 OR lower(CAST({identifier} AS TEXT)) = 'true')")
                } else {
                    format!("({identifier} IS 0 OR lower(CAST({identifier} AS TEXT)) = 'false')")
                }
            },
            wrap: |_column: &ColumnInfo, placeholder: &str| placeholder.to_string(),
        },
    )
}

pub(crate) fn build_order_by(
    meta: &TableMeta,
    table: &str,
    sort: Option<&TableSort>,
) -> Result<String, String> {
    let order_column =
        |name: &str| format!("{}.{}", quote_identifier(table), quote_identifier(name));
    let mut sort_columns: Vec<&ColumnInfo> = Vec::new();
    let mut terms = Vec::with_capacity(meta.columns.len() + 1);
    if let Some(sort) = sort {
        for (name, descending) in sort.keys() {
            let column = find_column(&meta.columns, name)?;
            if !column.sortable {
                return Err(format!("Column {} cannot be sorted.", column.name));
            }
            if sort_columns
                .iter()
                .any(|existing| existing.name == column.name)
            {
                continue;
            }
            sort_columns.push(column);
            terms.push(format!(
                "{} {}",
                order_column(&column.name),
                if descending { "DESC" } else { "ASC" }
            ));
        }
    }
    for (index, column) in meta.columns.iter().enumerate() {
        if meta.primary_indices.contains(&index)
            && sort_columns
                .iter()
                .all(|existing| existing.name != column.name)
        {
            terms.push(format!("{} ASC", order_column(&column.name)));
        }
    }
    if meta.primary_indices.is_empty() {
        if meta.relation_kind.as_deref() == Some("view") {
            if let Some(column) = meta.columns.iter().find(|column| {
                column.sortable
                    && sort_columns
                        .iter()
                        .all(|existing| existing.name != column.name)
            }) {
                terms.push(format!("{} ASC", order_column(&column.name)));
            }
        } else {
            terms.push("rowid".into());
        }
    }
    if terms.is_empty() {
        return Err("Relation has no sortable columns.".into());
    }
    Ok(terms.join(", "))
}

fn build_insert(
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
) -> Result<(String, Vec<Option<String>>), String> {
    let mut names = Vec::with_capacity(values.len());
    let mut placeholders = Vec::with_capacity(values.len());
    let mut params = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = find_column(&meta.columns, &name)?;
        ensure_writable(column)?;
        names.push(quote_identifier(&name));
        if is_binary(column) {
            placeholders.push(binary_literal(&value)?);
        } else {
            placeholders.push("?".to_string());
            params.push(value);
        }
    }
    let sql = if names.is_empty() {
        format!("INSERT INTO {} DEFAULT VALUES", quote_identifier(table))
    } else {
        format!(
            "INSERT INTO {} ({}) VALUES ({})",
            quote_identifier(table),
            names.join(", "),
            placeholders.join(", ")
        )
    };
    Ok((sql, params))
}

fn build_update(
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
    original: Vec<Option<String>>,
    truncated: &[bool],
) -> Result<(String, Vec<Option<String>>), String> {
    if values.is_empty() {
        return Err("Update contains no changed values.".into());
    }
    if original.len() != meta.columns.len() {
        return Err("Update is missing the original row values.".into());
    }
    let mut params = Vec::with_capacity(values.len() + meta.columns.len());
    let mut assignments = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = find_column(&meta.columns, &name)?;
        ensure_writable(column)?;
        let expression = if is_binary(column) {
            binary_literal(&value)?
        } else {
            params.push(value);
            "?".to_string()
        };
        assignments.push(format!("{} = {expression}", quote_identifier(&name)));
    }
    let predicate = original_predicate(meta, original, truncated, &mut params)?;
    Ok((
        format!(
            "UPDATE {} SET {} WHERE {predicate}",
            quote_identifier(table),
            assignments.join(", ")
        ),
        params,
    ))
}

fn build_delete(
    table: &str,
    meta: &TableMeta,
    original: Vec<Option<String>>,
    truncated: &[bool],
) -> Result<(String, Vec<Option<String>>), String> {
    if original.len() != meta.columns.len() {
        return Err("Delete is missing the original row values.".into());
    }
    let mut params = Vec::with_capacity(meta.columns.len());
    let predicate = original_predicate(meta, original, truncated, &mut params)?;
    Ok((
        format!("DELETE FROM {} WHERE {predicate}", quote_identifier(table)),
        params,
    ))
}

fn original_predicate(
    meta: &TableMeta,
    original: Vec<Option<String>>,
    truncated: &[bool],
    params: &mut Vec<Option<String>>,
) -> Result<String, String> {
    common::ensure_untruncated_primary_keys(&meta.primary_indices, truncated)?;
    let mut predicates = Vec::with_capacity(meta.columns.len());
    for index in &meta.primary_indices {
        params.push(original[*index].clone());
        let column = &meta.columns[*index];
        let identifier = quote_identifier(&column.name);
        let expression = if is_binary(column) {
            format!("hex({identifier})")
        } else {
            format!("CAST({identifier} AS TEXT)")
        };
        predicates.push(format!("{expression} IS ?"));
    }
    for (index, column) in meta.columns.iter().enumerate() {
        if meta.primary_indices.contains(&index) || truncated.get(index).copied().unwrap_or(false) {
            continue;
        }
        params.push(original[index].clone());
        let expression = if is_binary(column) {
            format!("hex({})", quote_identifier(&column.name))
        } else {
            format!("CAST({} AS TEXT)", quote_identifier(&column.name))
        };
        predicates.push(format!("{expression} IS ?"));
    }
    if predicates.is_empty() {
        return Err("Row cannot be matched because all comparable columns were truncated.".into());
    }
    Ok(predicates.join(" AND "))
}

fn cell_text(row: &rusqlite::Row<'_>, index: usize) -> Result<Option<String>, String> {
    match row.get_ref(index).map_err(|error| error.to_string())? {
        ValueRef::Null => Ok(None),
        ValueRef::Integer(value) => Ok(Some(value.to_string())),
        ValueRef::Real(value) => Ok(Some(value.to_string())),
        ValueRef::Text(value) => Ok(Some(String::from_utf8_lossy(value).into_owned())),
        ValueRef::Blob(value) => Ok(Some(format!("\\x{}", common::hex_encode(value)))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{
        FilterConnector, FilterOperator, GridChange, SchemaObjectKind, TableFilter, TableSort,
    };
    use std::collections::BTreeMap;

    fn memory_session() -> SqliteSession {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL, note TEXT);
                 INSERT INTO items (name, note) VALUES ('Alice', 'one'), ('Bob', NULL), ('Charlie', 'three');",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        }
    }

    #[tokio::test]
    async fn pings_an_open_connection() {
        ping(&memory_session()).await.expect("ping sqlite");
    }

    #[tokio::test]
    async fn keyset_pagination_stays_stable_when_rows_are_deleted() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                 INSERT INTO items (id, name) VALUES
                   (1, 'one'), (2, 'two'), (3, 'three'), (4, 'four'), (5, 'five');",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let first = load_page_with_cursor(&session, "main", "items", 0, 2, &[], None, true, None)
            .await
            .expect("first page");
        assert_eq!(first.rows.len(), 2);
        assert_eq!(first.rows[0].values[0].as_deref(), Some("1"));
        assert_eq!(first.rows[1].values[0].as_deref(), Some("2"));
        let cursor = first.next_cursor.expect("cursor");
        assert_eq!(cursor, vec![Some("2".into())]);

        // Deleting a row before the cursor would shift OFFSET paging, but the
        // keyset predicate continues after the last seen id.
        session
            .connection
            .lock()
            .expect("lock")
            .execute("DELETE FROM items WHERE id = 3", [])
            .expect("delete row");

        let second = load_page_with_cursor(
            &session,
            "main",
            "items",
            2,
            2,
            &[],
            None,
            false,
            Some(cursor),
        )
        .await
        .expect("second page");
        let ids = second
            .rows
            .iter()
            .map(|row| row.values[0].clone().unwrap_or_default())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["4", "5"]);
        assert!(!second.has_more);
    }

    #[tokio::test]
    async fn keyset_pagination_supports_descending_sort() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT NOT NULL);
                 INSERT INTO items (id, name) VALUES
                   (1, 'a'), (2, 'b'), (3, 'c'), (4, 'd');",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };
        let sort = TableSort {
            column: "id".into(),
            descending: true,
            additional: Vec::new(),
        };
        let first = load_page_with_cursor(
            &session,
            "main",
            "items",
            0,
            2,
            &[],
            Some(&sort),
            true,
            None,
        )
        .await
        .expect("first page");
        assert_eq!(first.rows[0].values[0].as_deref(), Some("4"));
        assert_eq!(first.rows[1].values[0].as_deref(), Some("3"));
        let cursor = first.next_cursor.expect("cursor");
        assert_eq!(cursor, vec![Some("3".into())]);
        let second = load_page_with_cursor(
            &session,
            "main",
            "items",
            2,
            2,
            &[],
            Some(&sort),
            false,
            Some(cursor),
        )
        .await
        .expect("second page");
        let ids = second
            .rows
            .iter()
            .map(|row| row.values[0].clone().unwrap_or_default())
            .collect::<Vec<_>>();
        assert_eq!(ids, vec!["2", "1"]);
        assert!(!second.has_more);
    }

    #[tokio::test]
    async fn stops_reading_at_the_query_row_cap() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE numbers (value INTEGER);
                 WITH RECURSIVE count(value) AS (
                     SELECT 1 UNION ALL SELECT value + 1 FROM count WHERE value < 1001
                 ) INSERT INTO numbers SELECT value FROM count;",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let output = run_sql(&session, "SELECT value FROM numbers ORDER BY value")
            .await
            .expect("run query");
        assert!(output.truncated);
        assert_eq!(output.result_sets[0].rows.len(), QUERY_ROW_LIMIT);
    }

    #[tokio::test]
    async fn caps_oversized_primary_key_cells() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        let huge = "x".repeat(crate::common::MAX_CELL_CHARS + 10_000);
        connection
            .execute("CREATE TABLE huge (id TEXT PRIMARY KEY, note TEXT)", [])
            .expect("create sqlite table");
        connection
            .execute("INSERT INTO huge (id, note) VALUES (?1, 'n')", [&huge])
            .expect("insert sqlite row");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let page = load_page(&session, "main", "huge", 0, 10, &[], None, true)
            .await
            .expect("page huge table");
        let row = &page.rows[0];
        assert!(row.truncated[0]);
        assert!(
            row.values[0]
                .as_ref()
                .is_some_and(|value| value.ends_with(" [truncated]"))
        );
        assert_eq!(row.key[0], row.values[0]);
    }

    #[tokio::test]
    async fn pages_views_without_rowid() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT);
                 INSERT INTO items (id, name) VALUES (1, 'Alice'), (2, 'Bob');
                 CREATE VIEW item_names AS SELECT id, name FROM items;",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let page = load_page(&session, "main", "item_names", 0, 10, &[], None, true)
            .await
            .expect("page view");
        assert_eq!(page.rows.len(), 2);
        assert_eq!(
            page.rows[0].values,
            vec![Some("1".into()), Some("Alice".into())]
        );
        assert!(!page.editable);
    }

    #[tokio::test]
    async fn sorts_integer_primary_key_numerically() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT);
                 INSERT INTO items (id, name) VALUES
                   (1, 'one'), (12, 'twelve'), (13, 'thirteen'),
                   (14, 'fourteen'), (2, 'two'), (3, 'three');",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let page = load_page(
            &session,
            "main",
            "items",
            0,
            100,
            &[],
            Some(&TableSort {
                column: "id".into(),
                descending: false,
                additional: Vec::new(),
            }),
            true,
        )
        .await
        .expect("load sorted page");
        let ids = page
            .rows
            .iter()
            .map(|row| row.values[0].as_deref())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            vec![
                Some("1"),
                Some("2"),
                Some("3"),
                Some("12"),
                Some("13"),
                Some("14")
            ]
        );
    }

    #[tokio::test]
    async fn lists_schema_objects_and_foreign_keys() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE parents (id INTEGER PRIMARY KEY);
                 CREATE TABLE children (
                     id INTEGER PRIMARY KEY,
                     parent_id INTEGER REFERENCES parents(id),
                     manager_id INTEGER REFERENCES children(id)
                 );
                 CREATE UNIQUE INDEX children_parent_idx ON children(parent_id);
                 CREATE VIEW parent_names AS SELECT id FROM parents;
                 CREATE TRIGGER parents_insert AFTER INSERT ON parents
                 BEGIN SELECT 1; END;",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let objects = list_schema_objects(&session)
            .await
            .expect("list schema objects");
        assert!(objects.iter().any(|object| object.schema == "main"
            && object.name == "parents"
            && object.kind == SchemaObjectKind::Table));
        assert!(
            objects.iter().any(
                |object| object.name == "parent_names" && object.kind == SchemaObjectKind::View
            )
        );
        assert!(
            objects.iter().any(|object| object.name == "parents_insert"
                && object.kind == SchemaObjectKind::Trigger)
        );
        assert!(
            !objects
                .iter()
                .any(|object| object.kind == SchemaObjectKind::Function)
        );

        let keys = list_foreign_keys(&session, "main", "children")
            .await
            .expect("list foreign keys");
        assert_eq!(keys.len(), 2);
        assert!(keys.iter().any(|key| key.column == "parent_id"
            && key.referenced_table == "parents"
            && key.referenced_column == "id"));
        assert!(keys.iter().any(|key| key.column == "manager_id"
            && key.referenced_table == "children"
            && key.referenced_column == "id"));

        let indexes = list_indexes(&session, "main", "children")
            .await
            .expect("list indexes");
        assert!(
            indexes
                .iter()
                .any(|index| index.name == "children_parent_idx"
                    && index.unique
                    && index.columns == vec!["parent_id".to_string()])
        );

        let groups = list_database_metadata(&session)
            .await
            .expect("list database metadata");
        assert!(!groups.iter().any(|group| group.name == "Schemas"));
        assert!(groups.iter().all(|group| !group.items.is_empty()));
        let info = groups
            .iter()
            .find(|group| group.name == "System Info")
            .expect("system info group");
        assert!(
            info.items
                .iter()
                .any(|item| item.name == "Version" && !item.detail.is_empty())
        );
        assert!(info.items.iter().any(|item| item.name == "Encoding"));
        assert!(
            info.items
                .iter()
                .any(|item| item.name == "Database File" && item.detail == "in-memory")
        );
    }

    #[tokio::test]
    async fn lists_columns_for_completion() {
        let session = memory_session();
        let columns = list_columns(&session).await.expect("list columns");
        assert!(columns.iter().any(|column| {
            column.schema == "main" && column.table == "items" && column.column == "name"
        }));
    }

    #[tokio::test]
    async fn lists_column_metadata_and_all_foreign_keys() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE users (
                     id INTEGER PRIMARY KEY,
                     email TEXT NOT NULL
                 );
                 CREATE TABLE orders (
                     id INTEGER PRIMARY KEY,
                     user_id INTEGER NOT NULL REFERENCES users(id)
                 );",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };

        let columns = list_columns(&session).await.expect("list columns");
        let user_id = columns
            .iter()
            .find(|column| column.table == "users" && column.column == "id")
            .expect("users.id column");
        assert!(user_id.primary_key);
        assert!(!user_id.nullable);
        assert!(user_id.data_type.eq_ignore_ascii_case("INTEGER"));
        let email = columns
            .iter()
            .find(|column| column.table == "users" && column.column == "email")
            .expect("users.email column");
        assert!(!email.nullable);
        assert!(!email.primary_key);

        let keys = list_all_foreign_keys(&session)
            .await
            .expect("list all foreign keys");
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].table, "orders");
        assert_eq!(keys[0].column, "user_id");
        assert_eq!(keys[0].referenced_table, "users");
        assert_eq!(keys[0].referenced_column, "id");
    }

    #[tokio::test]
    async fn filters_sorts_and_rejects_stale_edits() {
        let session = memory_session();
        let tables = list_tables(&session).await.expect("list tables");
        assert_eq!(tables.len(), 1);
        assert!(tables[0].editable);

        let page = load_page(
            &session,
            "main",
            "items",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "name".into(),
                operator: FilterOperator::Contains,
                value: Some("li".into()),
                open_groups: 0,
                close_groups: 0,
            }],
            Some(&TableSort {
                column: "name".into(),
                descending: false,
                additional: Vec::new(),
            }),
            true,
        )
        .await
        .expect("load filtered page");
        assert_eq!(page.rows.len(), 2);
        assert_eq!(page.total_rows, Some(2));
        assert_eq!(page.rows[0].values[1].as_deref(), Some("Alice"));
        assert_eq!(page.rows[1].values[1].as_deref(), Some("Charlie"));

        let original = page.rows[0].values.clone();
        let key = page.rows[0].key.clone();
        let mut values = BTreeMap::new();
        values.insert("name".to_string(), Some("Alicia".to_string()));
        apply_changes(
            &session,
            "main",
            "items",
            vec![GridChange::Update {
                key: key.clone(),
                version: String::new(),
                values,
                original: original.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("apply update");

        let stale = apply_changes(
            &session,
            "main",
            "items",
            vec![GridChange::Update {
                key,
                version: String::new(),
                values: BTreeMap::from([("name".to_string(), Some("Stale".to_string()))]),
                original,
                truncated: Vec::new(),
            }],
        )
        .await;
        assert!(stale.is_err(), "stale update must roll back");
    }

    #[tokio::test]
    async fn refuses_grid_edits_inside_an_open_transaction() {
        let session = memory_session();
        run_sql(&session, "BEGIN").await.expect("begin transaction");
        let error = apply_changes(&session, "main", "items", Vec::new())
            .await
            .expect_err("open transaction must block grid edits");
        assert!(error.contains("Commit or roll back"), "{error}");
        run_sql(&session, "ROLLBACK").await.expect("rollback");
    }

    #[tokio::test]
    async fn deletes_one_row_using_original_values() {
        let session = memory_session();
        let page = load_page(&session, "main", "items", 0, 100, &[], None, true)
            .await
            .expect("load page");
        let row = page
            .rows
            .iter()
            .find(|row| row.values[1].as_deref() == Some("Bob"))
            .expect("find row with NULL note");

        apply_changes(
            &session,
            "main",
            "items",
            vec![GridChange::Delete {
                key: row.key.clone(),
                version: String::new(),
                original: row.values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("apply delete");

        let page = load_page(&session, "main", "items", 0, 100, &[], None, true)
            .await
            .expect("reload page");
        assert_eq!(page.rows.len(), 2);
        assert!(
            page.rows
                .iter()
                .all(|row| row.values[1].as_deref() != Some("Bob"))
        );
    }

    #[tokio::test]
    async fn updates_rows_with_whole_real_and_blob_values() {
        let connection = Connection::open_in_memory().expect("open in-memory sqlite");
        connection
            .execute_batch(
                "CREATE TABLE measures (id INTEGER PRIMARY KEY, amount REAL, payload BLOB, note TEXT);
                 INSERT INTO measures VALUES (1, 1.0 / 3.0, x'00ff', 'old');",
            )
            .expect("create sqlite fixture");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };
        let page = load_page(&session, "main", "measures", 0, 100, &[], None, true)
            .await
            .expect("load page");
        assert_eq!(
            page.rows[0].values[1].as_deref(),
            Some("0.33333333333333332")
        );
        assert_eq!(page.rows[0].values[2].as_deref(), Some("00FF"));

        apply_changes(
            &session,
            "main",
            "measures",
            vec![GridChange::Update {
                key: page.rows[0].key.clone(),
                version: String::new(),
                values: BTreeMap::from([
                    ("note".to_string(), Some("new".to_string())),
                    ("payload".to_string(), Some("DEADBEEF".to_string())),
                ]),
                original: page.rows[0].values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("apply update");

        let (kind, hex): (String, String) = {
            let connection = lock(&session.connection).expect("lock sqlite");
            connection
                .query_row(
                    "SELECT typeof(payload), hex(payload) FROM measures WHERE id = 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("read updated blob")
        };
        assert_eq!(kind, "blob");
        assert_eq!(hex, "DEADBEEF");

        let invalid = apply_changes(
            &session,
            "main",
            "measures",
            vec![GridChange::Update {
                key: page.rows[0].key.clone(),
                version: String::new(),
                values: BTreeMap::from([("payload".to_string(), Some("xyz".to_string()))]),
                original: page.rows[0].values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await;
        assert!(invalid.is_err(), "invalid binary input must be rejected");

        let page = load_page(&session, "main", "measures", 0, 100, &[], None, true)
            .await
            .expect("reload page");
        assert_eq!(page.rows[0].values[3].as_deref(), Some("new"));
    }

    #[tokio::test]
    async fn opens_file_database() {
        let path = std::env::temp_dir().join(format!("koyo-{}.db", uuid::Uuid::new_v4()));
        let (session, version) = connect(path.to_str().expect("utf-8 path"))
            .await
            .expect("open file");
        assert!(!version.is_empty());
        {
            let connection = lock(&session.connection).expect("lock sqlite");
            let foreign_keys: i64 = connection
                .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
                .expect("read foreign_keys pragma");
            assert_eq!(foreign_keys, 1);
            connection
                .execute_batch("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT)")
                .expect("create file table");
        }
        let tables = list_tables(&session).await.expect("list file tables");
        assert_eq!(tables[0].name, "notes");
        drop(session);
        let _ = std::fs::remove_file(path);
    }

    #[tokio::test]
    async fn runs_one_sqlite_statement() {
        let session = memory_session();
        let output = run_sql(&session, "SELECT id, name FROM items ORDER BY id")
            .await
            .expect("run select");
        assert_eq!(output.result_sets.len(), 1);
        assert_eq!(output.result_sets[0].columns, vec!["id", "name"]);
        assert_eq!(output.result_sets[0].rows.len(), 3);
        assert_eq!(output.result_sets[0].rows[0][1].as_deref(), Some("Alice"));

        let output = run_sql(&session, "INSERT INTO items (name) VALUES ('Zoe')")
            .await
            .expect("run insert");
        assert_eq!(output.affected_rows, vec![1]);
        assert!(run_sql(&session, "SELECT 1; SELECT 2").await.is_err());
    }

    #[tokio::test]
    async fn caps_oversized_query_cells() {
        let session = memory_session();
        let output = run_sql(&session, "SELECT zeroblob(100000)")
            .await
            .expect("run large select");
        assert!(output.truncated);
        let cell = output.result_sets[0].rows[0][0].as_deref().expect("cell");
        assert!(cell.ends_with(" [truncated]"));
        assert!(cell.len() <= crate::common::MAX_CELL_CHARS + " [truncated]".len());
    }
}

#[cfg(test)]
mod truncation_predicate_tests {
    use super::*;
    use crate::models::{FilterConnector, FilterKind, FilterOperator};

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            filter_type: "TEXT".into(),
            filter_kind: FilterKind::Text,
            sortable: true,
            nullable: true,
            primary_key,
            generated: false,
            identity: false,
        }
    }

    #[test]
    fn update_and_delete_skip_truncated_columns() {
        let meta = TableMeta::new(vec![column("id", true), column("secret", false)], None);
        let original = vec![Some("1".into()), Some("partial [truncated]".into())];
        let truncated = [false, true];

        let (update, update_params) = build_update(
            "items",
            &meta,
            BTreeMap::from([("secret".into(), Some("new".into()))]),
            original.clone(),
            &truncated,
        )
        .expect("update");
        let (delete, delete_params) =
            build_delete("items", &meta, original, &truncated).expect("delete");

        assert!(!update.contains("\"secret\" IS ?"));
        assert!(!delete.contains("\"secret\""));
        assert!(delete.contains("CAST(\"id\" AS TEXT) IS ?"));
        assert_eq!(update_params.len(), 2);
        assert_eq!(delete_params.len(), 1);
    }

    #[test]
    fn update_and_delete_reject_truncated_primary_keys() {
        let meta = TableMeta::new(vec![column("id", true), column("note", false)], None);
        let original = vec![Some("huge [truncated]".into()), Some("ok".into())];
        let truncated = [true, false];

        assert!(
            build_update(
                "items",
                &meta,
                BTreeMap::from([("note".into(), Some("new".into()))]),
                original.clone(),
                &truncated,
            )
            .is_err()
        );
        assert!(build_delete("items", &meta, original, &truncated).is_err());
    }

    #[tokio::test]
    async fn not_equals_filter_excludes_null_rows() {
        let connection = Connection::open_in_memory().expect("open");
        connection
            .execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, note TEXT);
                 INSERT INTO items VALUES (1, 'one'), (2, NULL), (3, 'two');",
            )
            .expect("seed");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };
        let page = load_page(
            &session,
            "main",
            "items",
            0,
            10,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "note".into(),
                operator: FilterOperator::NotEquals,
                value: Some("one".into()),
                open_groups: 0,
                close_groups: 0,
            }],
            None,
            true,
        )
        .await
        .expect("load");
        assert_eq!(page.rows.len(), 1);
        assert_eq!(page.rows[0].values[1].as_deref(), Some("two"));
    }

    #[tokio::test]
    async fn inbound_foreign_keys_and_trigger_named_like_view_work() {
        let connection = Connection::open_in_memory().expect("open");
        connection
            .execute_batch(
                "CREATE TABLE parents (id INTEGER PRIMARY KEY);
                 CREATE TABLE children (id INTEGER PRIMARY KEY, parent_id INTEGER REFERENCES parents(id));
                 CREATE VIEW parent_view AS SELECT id FROM parents;
                 CREATE TRIGGER parent_view INSTEAD OF INSERT ON parent_view BEGIN SELECT 1; END;",
            )
            .expect("seed");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };
        let parent_fks = list_foreign_keys(&session, "main", "parents")
            .await
            .expect("inbound fks");
        assert_eq!(parent_fks.len(), 1);
        assert_eq!(parent_fks[0].table, "children");
        assert_eq!(parent_fks[0].referenced_table, "parents");

        let page = load_page(&session, "main", "parent_view", 0, 10, &[], None, true)
            .await
            .expect("load view");
        assert!(!page.editable);
    }

    #[test]
    fn sql_dump_covers_schema_rows_values_and_scopes() {
        let connection = Connection::open_in_memory().expect("open");
        connection
            .execute_batch(
                "CREATE TABLE notes (
                     id INTEGER PRIMARY KEY,
                     body TEXT,
                     weight REAL,
                     data BLOB,
                     body_upper TEXT GENERATED ALWAYS AS (upper(body)) STORED
                 );
                 INSERT INTO notes (id, body, weight, data)
                 VALUES (1, 'O''Brien', 2.0, X'00FF'), (2, NULL, 1.5, NULL);
                 CREATE INDEX notes_body ON notes(body);
                 CREATE VIEW note_titles AS SELECT body FROM notes;
                 CREATE TRIGGER notes_insert AFTER INSERT ON notes BEGIN SELECT 1; END;",
            )
            .expect("seed");

        let mut full = Vec::new();
        write_dump_contents(
            &connection,
            &mut full,
            DumpOptions {
                format: crate::dump::DumpFormat::Sql,
                scope: DumpScope::All,
                clean: true,
            },
        )
        .expect("dump full");
        let full = String::from_utf8(full).expect("utf8 dump");
        assert!(full.contains("DROP TABLE IF EXISTS \"notes\";"));
        assert!(full.contains("CREATE TABLE notes"));
        assert!(full.contains(
            "INSERT INTO \"notes\" (\"id\", \"body\", \"weight\", \"data\") VALUES (1, 'O''Brien', 2.0, X'00FF');"
        ));
        assert!(full.contains(
            "INSERT INTO \"notes\" (\"id\", \"body\", \"weight\", \"data\") VALUES (2, NULL, 1.5, NULL);"
        ));
        assert!(full.contains("CREATE INDEX notes_body"));
        assert!(full.contains("CREATE VIEW note_titles"));
        let view_at = full.find("CREATE VIEW note_titles").expect("view emitted");
        let trigger_at = full
            .find("CREATE TRIGGER notes_insert")
            .expect("trigger emitted");
        assert!(
            view_at < trigger_at,
            "views must be created before triggers"
        );
        assert!(!full.contains("\"body_upper\""));

        let mut schema = Vec::new();
        write_dump_contents(
            &connection,
            &mut schema,
            DumpOptions {
                format: crate::dump::DumpFormat::Sql,
                scope: DumpScope::SchemaOnly,
                clean: false,
            },
        )
        .expect("dump schema");
        let schema = String::from_utf8(schema).expect("utf8 dump");
        assert!(schema.contains("CREATE TABLE notes"));
        assert!(!schema.contains("INSERT INTO"));
        assert!(!schema.contains("DROP TABLE"));

        let mut data = Vec::new();
        write_dump_contents(
            &connection,
            &mut data,
            DumpOptions {
                format: crate::dump::DumpFormat::Sql,
                scope: DumpScope::DataOnly,
                clean: true,
            },
        )
        .expect("dump data");
        let data = String::from_utf8(data).expect("utf8 dump");
        assert!(data.contains("INSERT INTO \"notes\""));
        assert!(!data.contains("CREATE TABLE"));
        assert!(!data.contains("DROP TABLE"));
    }

    #[test]
    fn sql_dump_keeps_virtual_tables_without_shadow_tables() {
        let connection = Connection::open_in_memory().expect("open");
        if connection
            .execute_batch(
                "CREATE VIRTUAL TABLE docs USING fts5(body);
                 INSERT INTO docs(body) VALUES ('hello world');",
            )
            .is_err()
        {
            return;
        }
        let mut dump = Vec::new();
        write_dump_contents(
            &connection,
            &mut dump,
            DumpOptions {
                format: crate::dump::DumpFormat::Sql,
                scope: DumpScope::All,
                clean: true,
            },
        )
        .expect("dump fts");
        let dump = String::from_utf8(dump).expect("utf8 dump");
        assert!(dump.contains("CREATE VIRTUAL TABLE docs"));
        assert!(dump.contains("INSERT INTO \"docs\""));
        assert!(!dump.contains("CREATE TABLE 'docs_data'"));
        assert!(!dump.contains("CREATE TABLE docs_data"));
        assert!(!dump.contains("INSERT INTO \"docs_data\""));

        let restored = Connection::open_in_memory().expect("open restored");
        restored.execute_batch(&dump).expect("restore dump");
        let count: i64 = restored
            .query_row(
                "SELECT count(*) FROM docs WHERE docs MATCH 'hello'",
                [],
                |row| row.get(0),
            )
            .expect("query restored fts");
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn run_sql_preserves_headers_when_budget_exhausts() {
        let connection = Connection::open_in_memory().expect("open");
        let interrupt = Arc::new(connection.get_interrupt_handle());
        let session = SqliteSession {
            connection: Arc::new(Mutex::new(connection)),
            interrupt,
        };
        let output = run_sql(
            &session,
            "WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < 400)
             SELECT printf('%.*c', 60000, 'a') AS big_col FROM r",
        )
        .await
        .expect("run");
        assert!(output.truncated);
        assert_eq!(output.result_sets[0].columns, vec!["big_col"]);
    }
}
