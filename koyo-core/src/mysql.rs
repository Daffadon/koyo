use crate::common::{
    self, MAX_AFFECTED_ROWS, MAX_RESULT_SETS, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT,
    TableMeta,
};
use crate::models::{
    ApplySummary, ColumnCatalogEntry, ColumnInfo, ConnectionProfile, ForeignKeyInfo, GridChange,
    MetadataGroup, MetadataItem, QueryOutput, QueryResultSet, SchemaObject, SchemaObjectKind,
    SslMode, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
};
use mysql_async::consts::{ColumnFlags, StatusFlags};
use mysql_async::prelude::Queryable;
use mysql_async::{
    Column as MysqlColumn, Conn, Opts, OptsBuilder, Params, Row as MysqlRow, SslOpts, TxOpts, Value,
};
use std::collections::BTreeMap;

const SYSTEM_SCHEMAS: &str = "('information_schema', 'mysql', 'performance_schema', 'sys')";

pub struct MysqlSession {
    pub conn: Conn,
    pub connection_id: u32,
}

pub async fn connect(
    profile: &ConnectionProfile,
    password: &str,
) -> Result<(MysqlSession, String, String, Opts), String> {
    let mut builder = OptsBuilder::default()
        .ip_or_hostname(profile.host.trim())
        .tcp_port(profile.port)
        .user(Some(profile.username.trim()))
        .pass(Some(password))
        .db_name(Some(profile.database.trim()))
        .prefer_socket(false)
        .stmt_cache_size(0usize)
        .client_found_rows(true);
    if profile.ssl_mode == SslMode::VerifyFull {
        builder = builder.ssl_opts(Some(SslOpts::default()));
    } else {
        builder = builder.ssl_opts(None);
    }
    let opts = Opts::from(builder);
    let mut conn = Conn::new(opts.clone())
        .await
        .map_err(|error| format!("MySQL connection failed: {error}"))?;
    let (major, minor, patch) = conn.server_version();
    let server_version = format!("{major}.{minor}.{patch}");
    let current_user = conn
        .query_first::<String, _>("SELECT CURRENT_USER()")
        .await
        .map_err(|error| format!("Could not read MySQL current user: {error}"))?
        .unwrap_or_else(|| profile.username.clone());
    let connection_id = conn.id();
    Ok((
        MysqlSession {
            conn,
            connection_id,
        },
        server_version,
        current_user,
        opts,
    ))
}

pub async fn ping(session: &mut MysqlSession) -> Result<(), String> {
    session
        .conn
        .query_drop("SELECT 1")
        .await
        .map_err(|error| error.to_string())
}

pub async fn list_tables(session: &mut MysqlSession) -> Result<Vec<TableSummary>, String> {
    let sql = format!(
        "SELECT t.TABLE_SCHEMA, t.TABLE_NAME,
                EXISTS (
                    SELECT 1 FROM information_schema.STATISTICS s
                    WHERE s.TABLE_SCHEMA = t.TABLE_SCHEMA
                      AND s.TABLE_NAME = t.TABLE_NAME
                      AND s.INDEX_NAME = 'PRIMARY'
                )
         FROM information_schema.TABLES t
         WHERE t.TABLE_TYPE = 'BASE TABLE'
           AND t.TABLE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         ORDER BY t.TABLE_SCHEMA, t.TABLE_NAME"
    );
    let rows: Vec<MysqlRow> = session
        .conn
        .query(sql)
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .map(|row| {
            Ok(TableSummary {
                schema: row_string(&row, 0)?,
                name: row_string(&row, 1)?,
                editable: row.get::<u8, _>(2).unwrap_or(0) != 0,
            })
        })
        .collect()
}

pub async fn list_columns(session: &mut MysqlSession) -> Result<Vec<ColumnCatalogEntry>, String> {
    let sql = format!(
        "SELECT TABLE_SCHEMA, TABLE_NAME, COLUMN_NAME, COLUMN_TYPE,
                IS_NULLABLE, COLUMN_KEY
         FROM information_schema.COLUMNS
         WHERE TABLE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         ORDER BY TABLE_SCHEMA, TABLE_NAME, ORDINAL_POSITION"
    );
    let rows: Vec<MysqlRow> = session
        .conn
        .query(sql)
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .map(|row| {
            let primary_key = row_string(&row, 5)? == "PRI";
            Ok(ColumnCatalogEntry {
                schema: row_string(&row, 0)?,
                table: row_string(&row, 1)?,
                column: row_string(&row, 2)?,
                data_type: row_string(&row, 3)?,
                nullable: row_string(&row, 4)?.eq_ignore_ascii_case("YES") && !primary_key,
                primary_key,
            })
        })
        .collect()
}

pub async fn list_schema_objects(session: &mut MysqlSession) -> Result<Vec<SchemaObject>, String> {
    let sql = format!(
        "SELECT t.TABLE_SCHEMA, t.TABLE_NAME, 'table'
         FROM information_schema.TABLES t
         WHERE t.TABLE_TYPE = 'BASE TABLE'
           AND t.TABLE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         UNION ALL
         SELECT v.TABLE_SCHEMA, v.TABLE_NAME, 'view'
         FROM information_schema.VIEWS v
         WHERE v.TABLE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         UNION ALL
         SELECT r.ROUTINE_SCHEMA, r.ROUTINE_NAME, 'function'
         FROM information_schema.ROUTINES r
         WHERE r.ROUTINE_TYPE = 'FUNCTION'
           AND r.ROUTINE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         UNION ALL
         SELECT g.TRIGGER_SCHEMA, g.TRIGGER_NAME, 'trigger'
         FROM information_schema.TRIGGERS g
         WHERE g.TRIGGER_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         ORDER BY 1, 2, 3"
    );
    let rows: Vec<MysqlRow> = session
        .conn
        .query(sql)
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .map(|row| {
            let kind = row_string(&row, 2)?;
            Ok(SchemaObject {
                schema: row_string(&row, 0)?,
                name: row_string(&row, 1)?,
                kind: match kind.as_str() {
                    "table" => SchemaObjectKind::Table,
                    "view" => SchemaObjectKind::View,
                    "function" => SchemaObjectKind::Function,
                    "trigger" => SchemaObjectKind::Trigger,
                    other => return Err(format!("Unexpected MySQL object type: {other}")),
                },
            })
        })
        .collect()
}

pub async fn list_foreign_keys(
    session: &mut MysqlSession,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let sql = format!(
        "SELECT k.CONSTRAINT_SCHEMA, k.TABLE_NAME, k.COLUMN_NAME,
                k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME,
                k.REFERENCED_COLUMN_NAME, k.CONSTRAINT_NAME
         FROM information_schema.KEY_COLUMN_USAGE k
         JOIN information_schema.REFERENTIAL_CONSTRAINTS r
           ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA
          AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME
         WHERE k.REFERENCED_TABLE_NAME IS NOT NULL
           AND k.TABLE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
           AND ((k.TABLE_SCHEMA = ? AND k.TABLE_NAME = ?)
                OR (k.REFERENCED_TABLE_SCHEMA = ? AND k.REFERENCED_TABLE_NAME = ?))
         ORDER BY k.TABLE_SCHEMA, k.TABLE_NAME, k.CONSTRAINT_NAME, k.ORDINAL_POSITION"
    );
    let params = Params::Positional(vec![
        Value::from(schema),
        Value::from(table),
        Value::from(schema),
        Value::from(table),
    ]);
    let rows: Vec<MysqlRow> = session
        .conn
        .exec(sql, params)
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .map(|row| {
            Ok(ForeignKeyInfo {
                schema: row_string(&row, 0)?,
                table: row_string(&row, 1)?,
                column: row_string(&row, 2)?,
                referenced_schema: row_string(&row, 3)?,
                referenced_table: row_string(&row, 4)?,
                referenced_column: row_string(&row, 5)?,
                constraint_name: row_string(&row, 6)?,
            })
        })
        .collect()
}

pub async fn list_all_foreign_keys(
    session: &mut MysqlSession,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let sql = format!(
        "SELECT k.CONSTRAINT_SCHEMA, k.TABLE_NAME, k.COLUMN_NAME,
                k.REFERENCED_TABLE_SCHEMA, k.REFERENCED_TABLE_NAME,
                k.REFERENCED_COLUMN_NAME, k.CONSTRAINT_NAME
         FROM information_schema.KEY_COLUMN_USAGE k
         JOIN information_schema.REFERENTIAL_CONSTRAINTS r
           ON r.CONSTRAINT_SCHEMA = k.CONSTRAINT_SCHEMA
          AND r.CONSTRAINT_NAME = k.CONSTRAINT_NAME
         WHERE k.REFERENCED_TABLE_NAME IS NOT NULL
           AND k.TABLE_SCHEMA NOT IN {SYSTEM_SCHEMAS}
         ORDER BY k.TABLE_SCHEMA, k.TABLE_NAME, k.CONSTRAINT_NAME, k.ORDINAL_POSITION"
    );
    let rows: Vec<MysqlRow> = session
        .conn
        .exec(sql, Params::Positional(Vec::new()))
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .map(|row| {
            Ok(ForeignKeyInfo {
                schema: row_string(&row, 0)?,
                table: row_string(&row, 1)?,
                column: row_string(&row, 2)?,
                referenced_schema: row_string(&row, 3)?,
                referenced_table: row_string(&row, 4)?,
                referenced_column: row_string(&row, 5)?,
                constraint_name: row_string(&row, 6)?,
            })
        })
        .collect()
}

pub async fn list_indexes(
    session: &mut MysqlSession,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    let rows: Vec<MysqlRow> = session
        .conn
        .exec(
            "SELECT INDEX_NAME, COLUMN_NAME, NON_UNIQUE
             FROM information_schema.STATISTICS
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ?
             ORDER BY INDEX_NAME, SEQ_IN_INDEX",
            Params::Positional(vec![Value::from(schema), Value::from(table)]),
        )
        .await
        .map_err(|error| error.to_string())?;
    let mut indexes: Vec<TableIndexInfo> = Vec::new();
    for row in rows {
        let name = row_string(&row, 0)?;
        let column = row
            .as_ref(1)
            .and_then(value_text)
            .unwrap_or_else(|| "(expression)".into());
        let unique = row_string(&row, 2)? != "1";
        if let Some(index) = indexes.iter_mut().find(|index| index.name == name) {
            index.columns.push(column);
        } else {
            indexes.push(TableIndexInfo {
                primary: name == "PRIMARY",
                name,
                columns: vec![column],
                unique,
            });
        }
    }
    Ok(indexes)
}

pub async fn list_database_metadata(
    session: &mut MysqlSession,
) -> Result<Vec<MetadataGroup>, String> {
    let mut groups = Vec::new();

    if let Ok(rows) = session
        .conn
        .query::<MysqlRow, _>("SELECT User, Host FROM mysql.user ORDER BY User, Host LIMIT 200")
        .await
    {
        let items = rows
            .into_iter()
            .filter_map(|row| {
                Some(MetadataItem {
                    name: row_string(&row, 0).ok()?,
                    detail: format!("@{}", row_string(&row, 1).ok()?),
                })
            })
            .collect::<Vec<_>>();
        if !items.is_empty() {
            groups.push(MetadataGroup {
                name: "Users".into(),
                items,
            });
        }
    }

    let rows: Vec<MysqlRow> = session
        .conn
        .query(
            "SELECT ENGINE, COALESCE(SUPPORT, 'unknown'),
                    COALESCE(TRANSACTIONS, 'NO')
             FROM information_schema.ENGINES
             ORDER BY ENGINE",
        )
        .await
        .map_err(|error| error.to_string())?;
    let items = rows
        .into_iter()
        .map(|row| {
            Ok(MetadataItem {
                name: row_string(&row, 0)?,
                detail: format!(
                    "{}, transactions {}",
                    row_string(&row, 1)?,
                    row_string(&row, 2)?
                ),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !items.is_empty() {
        groups.push(MetadataGroup {
            name: "Storage Engines".into(),
            items,
        });
    }

    let row: MysqlRow = session
        .conn
        .query_first(
            "SELECT VERSION(), COALESCE(DATABASE(), '(none)'), CURRENT_USER(),
                    COALESCE(@@character_set_database, 'unknown'),
                    COALESCE(@@collation_database, 'unknown')",
        )
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "MySQL returned no server details.".to_string())?;
    groups.push(MetadataGroup {
        name: "System Info".into(),
        items: vec![
            MetadataItem {
                name: "Version".into(),
                detail: row_string(&row, 0)?,
            },
            MetadataItem {
                name: "Database".into(),
                detail: row_string(&row, 1)?,
            },
            MetadataItem {
                name: "Current User".into(),
                detail: row_string(&row, 2)?,
            },
            MetadataItem {
                name: "Character Set".into(),
                detail: format!(
                    "{}, collation {}",
                    row_string(&row, 3)?,
                    row_string(&row, 4)?
                ),
            },
        ],
    });

    Ok(groups)
}

#[cfg(test)]
pub async fn load_page(
    session: &mut MysqlSession,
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
    session: &mut MysqlSession,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    let meta = load_meta(session, schema, table).await?;
    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let selected = meta
        .columns
        .iter()
        .map(page_column_expression)
        .collect::<Vec<_>>()
        .join(", ");
    let mut params = Vec::new();
    let filter_predicate = build_filter_predicate(&meta.columns, filters, &mut params)?;
    let order = common::build_keyed_order_by(
        &meta.columns,
        meta.primary_indices.as_slice(),
        sort,
        table,
        quote_identifier,
    )?;
    let mut count_sql = format!("SELECT COUNT(*) FROM {}", quote_relation(schema, table));
    if let Some(predicate) = &filter_predicate {
        count_sql.push_str(" WHERE ");
        count_sql.push_str(predicate);
    }
    let total_rows = if count_total {
        let count_rows: Vec<MysqlRow> = session
            .conn
            .exec(&count_sql, Params::Positional(params.clone()))
            .await
            .map_err(|error| error.to_string())?;
        Some(
            count_rows
                .first()
                .and_then(|row| row.as_ref(0))
                .and_then(value_text)
                .and_then(|value| value.parse::<u64>().ok())
                .ok_or_else(|| "MySQL returned no row count.".to_string())?,
        )
    } else {
        None
    };
    let order_columns = common::keyset_order_columns(&meta.columns, &meta.primary_indices, sort)?;
    let keyset_predicate = match (order_columns.as_deref(), after.as_deref()) {
        (Some(order_columns), Some(cursor)) => common::build_keyset_predicate(
            &meta.columns,
            order_columns,
            cursor,
            &mut params,
            common::KeysetDialect {
                quote: quote_identifier,
                bind: |params: &mut Vec<Value>, value: &str| {
                    params.push(Value::Bytes(value.as_bytes().to_vec()));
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

    let mut sql = format!("SELECT {selected} FROM {}", quote_relation(schema, table));
    if let Some(predicate) = predicate {
        sql.push_str(" WHERE ");
        sql.push_str(&predicate);
    }
    sql.push_str(&format!(" ORDER BY {order} LIMIT {}", limit + 1));
    if !keyset_active {
        sql.push_str(&format!(" OFFSET {offset}"));
    }

    let rows: Vec<MysqlRow> = session
        .conn
        .exec(&sql, Params::Positional(params))
        .await
        .map_err(|error| error.to_string())?;
    let mut page_rows = Vec::with_capacity(rows.len());
    let mut budget = QueryBudget::new();
    for row in rows {
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for index in 0..meta.columns.len() {
            let value = row.as_ref(index).and_then(value_text);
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
    Ok(TablePage {
        editable: meta.editable(),
        columns: meta.columns,
        rows: page_rows,
        offset,
        limit,
        total_rows,
        has_more,
        next_cursor,
    })
}

pub async fn apply_changes(
    session: &mut MysqlSession,
    schema: &str,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    if has_open_transaction(session).await? {
        return Err(
            "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
        );
    }
    let meta = load_meta(session, schema, table).await?;
    if !meta.editable() {
        return Err("Grid editing requires a table with a primary key.".into());
    }
    let mut transaction = session
        .conn
        .start_transaction(TxOpts::default())
        .await
        .map_err(|error| error.to_string())?;
    let mut applied = 0;
    for change in changes {
        let built = match change {
            GridChange::Insert { values } => build_insert(schema, table, &meta, values),
            GridChange::Update {
                values,
                original,
                truncated,
                ..
            } => build_update(schema, table, &meta, values, original, &truncated),
            GridChange::Delete {
                original,
                truncated,
                ..
            } => build_delete(schema, table, &meta, original, &truncated),
        };
        let (sql, params) = match built {
            Ok(built) => built,
            Err(error) => {
                let _ = transaction.rollback().await;
                return Err(error);
            }
        };
        let result = transaction
            .exec_drop(&sql, Params::Positional(params))
            .await
            .map(|_| transaction.affected_rows())
            .map_err(|error| error.to_string());
        match result {
            Ok(count) => {
                if let Err(error) = common::ensure_one_row(count) {
                    let _ = transaction.rollback().await;
                    return Err(error);
                }
                applied += 1;
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                return Err(error);
            }
        }
    }
    transaction
        .commit()
        .await
        .map_err(|error| format!("COMMIT_OUTCOME_UNKNOWN: {error}"))?;
    Ok(ApplySummary { applied })
}

pub async fn run_sql(session: &mut MysqlSession, sql: &str) -> Result<QueryOutput, String> {
    let mut result = session
        .conn
        .query_iter(sql)
        .await
        .map_err(|error| error.to_string())?;
    let mut result_sets = Vec::new();
    let mut affected_rows = Vec::new();
    let mut budget = QueryBudget::new();
    let mut truncated = false;
    loop {
        // `columns()` returns `None` only when no result set is pending;
        // DML results report `Some(empty)`, so check it before deciding to
        // stop instead of using `is_empty()` (which treats a trailing DML
        // result as finished).
        let Some(columns) = result.columns() else {
            break;
        };
        if columns.is_empty() {
            let affected = result.affected_rows();
            if affected > 0 {
                if affected_rows.len() < MAX_AFFECTED_ROWS {
                    affected_rows.push(affected);
                } else {
                    truncated = true;
                }
            }
            result.next().await.map_err(|error| error.to_string())?;
        } else {
            if result_sets.len() >= MAX_RESULT_SETS || budget.exhausted() {
                truncated = true;
                break;
            }
            let column_names = columns
                .iter()
                .map(|column| budget.column(column.name_str().into_owned()))
                .collect::<Vec<_>>();
            let mut rows = Vec::new();
            while let Some(row) = result.next().await.map_err(|error| error.to_string())? {
                if rows.len() == QUERY_ROW_LIMIT || budget.exhausted() {
                    truncated = true;
                    break;
                }
                let mut values = Vec::with_capacity(columns.len());
                for (index, column) in columns.iter().enumerate() {
                    values.push(
                        budget.cell(
                            row.as_ref(index)
                                .and_then(|value| value_text_for_column(value, column)),
                        ),
                    );
                }
                rows.push(values);
            }
            result_sets.push(QueryResultSet {
                columns: column_names,
                rows,
            });
        }
        if truncated {
            break;
        }
    }
    result
        .drop_result()
        .await
        .map_err(|error| error.to_string())?;
    Ok(QueryOutput {
        result_sets,
        affected_rows,
        truncated: truncated || budget.truncated(),
    })
}

pub(crate) async fn has_open_transaction(session: &mut MysqlSession) -> Result<bool, String> {
    session
        .conn
        .query_drop("DO 0")
        .await
        .map_err(|error| format!("Could not read MySQL transaction state: {error}"))?;
    if session.conn.last_ok_packet().is_some_and(|packet| {
        packet
            .status_flags()
            .contains(StatusFlags::SERVER_STATUS_IN_TRANS)
    }) {
        return Ok(true);
    }
    if let Ok(Some(value)) = session
        .conn
        .query_first::<u8, _>("SELECT @@autocommit")
        .await
        && value == 0
    {
        return Ok(true);
    }
    Ok(false)
}

pub async fn cancel_query(opts: &Opts, connection_id: u32) -> Result<(), String> {
    let mut cancel = Conn::new(opts.clone())
        .await
        .map_err(|error| format!("Could not open MySQL cancellation connection: {error}"))?;
    cancel
        .query_drop(format!("KILL QUERY {connection_id}"))
        .await
        .map_err(|error| format!("Could not cancel MySQL query: {error}"))
}

async fn load_meta(
    session: &mut MysqlSession,
    schema: &str,
    table: &str,
) -> Result<TableMeta, String> {
    let rows: Vec<MysqlRow> = session
        .conn
        .exec(
            "SELECT c.COLUMN_NAME, c.COLUMN_TYPE, c.DATA_TYPE, c.IS_NULLABLE,
                    EXISTS (
                        SELECT 1 FROM information_schema.STATISTICS s
                        WHERE s.TABLE_SCHEMA = c.TABLE_SCHEMA
                          AND s.TABLE_NAME = c.TABLE_NAME
                          AND s.COLUMN_NAME = c.COLUMN_NAME
                          AND s.INDEX_NAME = 'PRIMARY'
                    ),
                    c.EXTRA, COALESCE(c.GENERATION_EXPRESSION, '')
             FROM information_schema.COLUMNS c
             WHERE c.TABLE_SCHEMA = ? AND c.TABLE_NAME = ?
             ORDER BY c.ORDINAL_POSITION",
            Params::Positional(vec![
                Value::Bytes(schema.as_bytes().to_vec()),
                Value::Bytes(table.as_bytes().to_vec()),
            ]),
        )
        .await
        .map_err(|error| error.to_string())?;
    if rows.is_empty() {
        return Err("Table has no visible columns.".into());
    }
    let columns = rows
        .into_iter()
        .map(|row| {
            let data_type = row_string(&row, 1)?;
            let base_type = row_string(&row, 2)?;
            let extra = row_string(&row, 5)?;
            let generated_expression = row_string(&row, 6)?;
            let nullable = row_string(&row, 3)?.eq_ignore_ascii_case("YES");
            let primary_key = row.get::<u8, _>(4).unwrap_or(0) != 0;
            let extra_upper = extra.to_ascii_uppercase();
            let generated = !generated_expression.is_empty()
                || extra_upper.contains("VIRTUAL GENERATED")
                || extra_upper.contains("STORED GENERATED");
            Ok(ColumnInfo {
                name: row_string(&row, 0)?,
                data_type: data_type.clone(),
                filter_type: base_type.clone(),
                filter_kind: common::filter_kind(&data_type),
                sortable: !base_type.eq_ignore_ascii_case("json")
                    && !base_type.eq_ignore_ascii_case("blob"),
                nullable,
                primary_key,
                generated,
                identity: extra_upper.contains("AUTO_INCREMENT"),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(TableMeta::new(columns, None))
}

fn page_column_expression(column: &ColumnInfo) -> String {
    let identifier = quote_identifier(&column.name);
    let limit = common::MAX_CELL_CHARS;
    if is_binary(column) {
        let byte_limit = limit / 2;
        format!(
            "CASE WHEN OCTET_LENGTH({identifier}) > {byte_limit} THEN CONCAT(HEX(LEFT({identifier}, {byte_limit})), ' [truncated]') ELSE HEX({identifier}) END"
        )
    } else if column.filter_type.eq_ignore_ascii_case("bit") {
        format!("CAST({identifier} + 0 AS CHAR)")
    } else {
        let text = format!("CAST({identifier} AS CHAR)");
        format!(
            "CASE WHEN CHAR_LENGTH({text}) > {limit} THEN CONCAT(LEFT({text}, {limit}), ' [truncated]') ELSE {text} END"
        )
    }
}

fn build_filter_predicate(
    columns: &[ColumnInfo],
    filters: &[TableFilter],
    params: &mut Vec<Value>,
) -> Result<Option<String>, String> {
    common::build_filter_predicate(
        columns,
        filters,
        params,
        common::FilterDialect {
            quote: quote_identifier,
            bind: |params: &mut Vec<Value>, value: &str| {
                params.push(Value::Bytes(value.as_bytes().to_vec()));
                "?".to_string()
            },
            contains: |identifier: &str, placeholder: &str| {
                format!("LOCATE(LOWER({placeholder}), LOWER(CAST({identifier} AS CHAR))) > 0")
            },
            boolean: |identifier: &str, is_true: bool| {
                format!("{identifier} = {}", u8::from(is_true))
            },
            wrap: |_column: &ColumnInfo, placeholder: &str| placeholder.to_string(),
        },
    )
}

fn build_insert(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
) -> Result<(String, Vec<Value>), String> {
    let mut names = Vec::with_capacity(values.len());
    let mut placeholders = Vec::with_capacity(values.len());
    let mut params = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = common::find_column(&meta.columns, &name)?;
        common::ensure_writable(column)?;
        names.push(quote_identifier(&name));
        let bound = if is_binary(column) {
            let hex = common::ensure_binary_hex(&value)?.map(str::to_string);
            placeholders.push("UNHEX(?)".to_string());
            hex
        } else {
            placeholders.push("?".to_string());
            value
        };
        params.push(string_value(bound));
    }
    if names.is_empty() {
        return Ok((
            format!("INSERT INTO {} () VALUES ()", quote_relation(schema, table)),
            params,
        ));
    }
    Ok((
        format!(
            "INSERT INTO {} ({}) VALUES ({})",
            quote_relation(schema, table),
            names.join(", "),
            placeholders.join(", ")
        ),
        params,
    ))
}

fn build_update(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
    original: Vec<Option<String>>,
    truncated: &[bool],
) -> Result<(String, Vec<Value>), String> {
    if values.is_empty() {
        return Err("No changes were staged for this row.".into());
    }
    if original.len() != meta.columns.len() {
        return Err("The table shape changed. Reload before retrying.".into());
    }
    let mut assignments = Vec::with_capacity(values.len());
    let mut params = Vec::with_capacity(values.len() + original.len());
    for (name, value) in values {
        let column = common::find_column(&meta.columns, &name)?;
        common::ensure_writable(column)?;
        let (placeholder, bound) = if is_binary(column) {
            (
                "UNHEX(?)",
                common::ensure_binary_hex(&value)?.map(str::to_string),
            )
        } else {
            ("?", value)
        };
        assignments.push(format!("{} = {placeholder}", quote_identifier(&name)));
        params.push(string_value(bound));
    }
    let predicate = original_predicate(meta, &original, truncated, &mut params, "<=>")?;
    Ok((
        format!(
            "UPDATE {} SET {} WHERE {predicate}",
            quote_relation(schema, table),
            assignments.join(", ")
        ),
        params,
    ))
}

fn build_delete(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    original: Vec<Option<String>>,
    truncated: &[bool],
) -> Result<(String, Vec<Value>), String> {
    if original.len() != meta.columns.len() {
        return Err("The table shape changed. Reload before retrying.".into());
    }
    let mut params = Vec::with_capacity(original.len());
    let predicate = original_predicate(meta, &original, truncated, &mut params, "<=>")?;
    Ok((
        format!(
            "DELETE FROM {} WHERE {predicate}",
            quote_relation(schema, table)
        ),
        params,
    ))
}

fn original_predicate(
    meta: &TableMeta,
    original: &[Option<String>],
    truncated: &[bool],
    params: &mut Vec<Value>,
    null_safe_equals: &str,
) -> Result<String, String> {
    common::ensure_untruncated_primary_keys(&meta.primary_indices, truncated)?;
    let predicates = meta
        .columns
        .iter()
        .zip(original)
        .enumerate()
        .filter(|(index, (_, _))| !truncated.get(*index).copied().unwrap_or(false))
        .map(|(_, (column, value))| {
            params.push(string_value(value.clone()));
            let identifier = quote_identifier(&column.name);
            let declared = column.filter_type.to_ascii_lowercase();
            let expression = if is_binary(column) {
                format!("HEX({identifier})")
            } else if declared == "bit" {
                format!("CAST({identifier} + 0 AS CHAR)")
            } else if !declared.contains("json")
                && (declared.contains("char")
                    || declared.contains("text")
                    || declared == "enum"
                    || declared == "set")
            {
                identifier
            } else {
                format!("CAST({identifier} AS CHAR)")
            };
            format!("{expression} {null_safe_equals} ?")
        })
        .collect::<Vec<_>>();
    if predicates.is_empty() {
        return Err("Row cannot be matched because all comparable columns were truncated.".into());
    }
    Ok(predicates.join(" AND "))
}

fn is_binary(column: &ColumnInfo) -> bool {
    let declared = column.filter_type.to_ascii_lowercase();
    declared.contains("blob") || declared.contains("binary")
}

fn value_text_for_column(value: &Value, column: &MysqlColumn) -> Option<String> {
    if let Value::Bytes(bytes) = value
        && column.flags().contains(ColumnFlags::BINARY_FLAG)
        && column.character_set() == 63
        && (column.column_type().is_character_type() || column.column_type().is_geometry_type())
    {
        return Some(format!("\\x{}", common::hex_encode(bytes)));
    }
    value_text(value)
}

fn string_value(value: Option<String>) -> Value {
    value
        .map(|value| Value::Bytes(value.into_bytes()))
        .unwrap_or(Value::NULL)
}

fn row_string(row: &MysqlRow, index: usize) -> Result<String, String> {
    value_text(
        row.as_ref(index)
            .ok_or_else(|| "Column value was missing from the MySQL result.".to_string())?,
    )
    .ok_or_else(|| "Unexpected NULL in MySQL metadata.".to_string())
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::NULL => None,
        Value::Bytes(bytes) => Some(String::from_utf8_lossy(bytes).into_owned()),
        Value::Int(value) => Some(value.to_string()),
        Value::UInt(value) => Some(value.to_string()),
        Value::Float(value) => Some(value.to_string()),
        Value::Double(value) => Some(value.to_string()),
        Value::Date(year, month, day, hour, minute, second, micros) => {
            if *hour == 0 && *minute == 0 && *second == 0 && *micros == 0 {
                Some(format!("{year:04}-{month:02}-{day:02}"))
            } else if *micros == 0 {
                Some(format!(
                    "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
                ))
            } else {
                Some(format!(
                    "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{micros:06}"
                ))
            }
        }
        Value::Time(negative, days, hours, minutes, seconds, micros) => {
            let sign = if *negative { "-" } else { "" };
            let total_hours = *days * 24 + u32::from(*hours);
            if *micros == 0 {
                Some(format!("{sign}{total_hours:02}:{minutes:02}:{seconds:02}"))
            } else {
                Some(format!(
                    "{sign}{total_hours:02}:{minutes:02}:{seconds:02}.{micros:06}"
                ))
            }
        }
    }
}

fn quote_relation(schema: &str, table: &str) -> String {
    common::quote_relation(schema, table, quote_identifier)
}

fn quote_identifier(identifier: &str) -> String {
    common::quote_mysql_identifier(identifier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Engine, FilterConnector, FilterOperator, GridChange, SchemaObjectKind};
    use std::collections::BTreeMap;

    fn test_profile(engine: Engine, port: u16) -> ConnectionProfile {
        ConnectionProfile {
            id: uuid::Uuid::new_v4(),
            name: "mysql test".into(),
            group: String::new(),
            engine,
            host: std::env::var("KOYO_TEST_DB_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port,
            database: "koyo".into(),
            username: "root".into(),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        }
    }

    #[tokio::test]
    #[ignore]
    async fn mysql_workflow() {
        let engine = std::env::var("KOYO_TEST_MYSQL_ENGINE")
            .ok()
            .and_then(|value| {
                if value == "mariadb" {
                    Some(Engine::Mariadb)
                } else {
                    Some(Engine::Mysql)
                }
            })
            .unwrap_or(Engine::Mysql);
        let port = std::env::var("KOYO_TEST_MYSQL_PORT")
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(13307);
        let profile = test_profile(engine, port);
        let (mut session, _version, _user, _opts) =
            connect(&profile, "koyo").await.expect("connect");
        ping(&mut session).await.expect("ping");

        let tables = list_tables(&mut session).await.expect("list tables");
        assert!(tables.iter().any(|table| table.name == "users"));

        let objects = list_schema_objects(&mut session)
            .await
            .expect("list schema objects");
        assert!(objects.iter().any(|object| object.schema == "koyo"
            && object.name == "users"
            && object.kind == SchemaObjectKind::Table));
        let keys = list_foreign_keys(&mut session, "koyo", "users")
            .await
            .expect("list foreign keys");
        assert!(
            keys.iter()
                .all(|key| key.schema == "koyo" && key.table == "users")
        );
        let indexes = list_indexes(&mut session, "koyo", "users")
            .await
            .expect("list indexes");
        assert!(indexes.iter().any(|index| index.primary));

        let groups = list_database_metadata(&mut session)
            .await
            .expect("list database metadata");
        assert!(groups.iter().any(|group| group.name == "System Info"));
        assert!(groups.iter().any(|group| group.name == "Storage Engines"));
        assert!(!groups.iter().any(|group| group.name == "Schemas"));
        assert!(groups.iter().all(|group| !group.items.is_empty()));

        run_sql(
            &mut session,
            "DELETE FROM users WHERE email LIKE 'new-%@example.com'",
        )
        .await
        .expect("cleanup");
        let page = load_page(&mut session, "koyo", "users", 0, 100, &[], None, true)
            .await
            .expect("page");
        assert!(page.editable);
        let initial_rows = page.rows.len();
        assert!(initial_rows >= 2);

        let filtered = load_page(
            &mut session,
            "koyo",
            "users",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "email".into(),
                operator: FilterOperator::Equals,
                value: Some("ada@example.com".into()),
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
        .expect("filtered page");
        assert_eq!(filtered.rows.len(), 1);
        assert_eq!(
            filtered.rows[0].values[1].as_deref(),
            Some("ada@example.com")
        );

        let numeric = load_page(
            &mut session,
            "koyo",
            "users",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "id".into(),
                operator: FilterOperator::GreaterThanOrEqual,
                value: Some("1".into()),
                open_groups: 0,
                close_groups: 0,
            }],
            None,
            true,
        )
        .await
        .expect("numeric filter");
        assert_eq!(numeric.rows.len(), initial_rows);

        let temporal = load_page(
            &mut session,
            "koyo",
            "users",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "created_at".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("2000-01-01 00:00:00".into()),
                open_groups: 0,
                close_groups: 0,
            }],
            None,
            true,
        )
        .await
        .expect("temporal filter");
        assert_eq!(temporal.rows.len(), initial_rows);

        let inserted_email = format!("new-{}@example.com", uuid::Uuid::new_v4());

        let inserted = apply_changes(
            &mut session,
            "koyo",
            "users",
            vec![GridChange::Insert {
                values: BTreeMap::from([
                    ("email".into(), Some(inserted_email.clone())),
                    ("name".into(), Some("New".into())),
                ]),
            }],
        )
        .await
        .expect("insert");
        assert_eq!(inserted.applied, 1);

        let page = load_page(&mut session, "koyo", "users", 0, 100, &[], None, true)
            .await
            .expect("page after insert");
        assert_eq!(page.rows.len(), initial_rows + 1);
        let new_row = page
            .rows
            .iter()
            .find(|row| row.values[1].as_deref() == Some(inserted_email.as_str()))
            .cloned()
            .expect("inserted row");

        apply_changes(
            &mut session,
            "koyo",
            "users",
            vec![GridChange::Update {
                key: new_row.key.clone(),
                version: String::new(),
                values: BTreeMap::from([
                    ("name".into(), Some("Renamed".into())),
                    ("created_at".into(), Some("2025-01-02 03:04:05".into())),
                ]),
                original: new_row.values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("update");

        let page = load_page(&mut session, "koyo", "users", 0, 100, &[], None, true)
            .await
            .expect("page after update");
        let new_row = page
            .rows
            .iter()
            .find(|row| row.values[1].as_deref() == Some(inserted_email.as_str()))
            .cloned()
            .expect("updated row");
        assert_eq!(new_row.values[3].as_deref(), Some("2025-01-02 03:04:05"));
        apply_changes(
            &mut session,
            "koyo",
            "users",
            vec![GridChange::Delete {
                key: new_row.key,
                version: String::new(),
                original: new_row.values,
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("delete");

        let output = run_sql(&mut session, "SELECT COUNT(*) FROM users")
            .await
            .expect("select");
        assert_eq!(
            output.result_sets[0].rows[0][0].as_deref(),
            Some(initial_rows.to_string().as_str())
        );
        let output = run_sql(&mut session, "UPDATE users SET name = 'Ada2' WHERE id = 1")
            .await
            .expect("update through SQL");
        assert_eq!(output.affected_rows, vec![1]);
        run_sql(&mut session, "UPDATE users SET name = 'Ada' WHERE id = 1")
            .await
            .expect("restore name");

        let binary_table = format!("koyo_bin_{}", uuid::Uuid::new_v4().simple());
        run_sql(
            &mut session,
            &format!(
                "CREATE TABLE {binary_table} (id INT PRIMARY KEY, payload VARBINARY(16));
                 INSERT INTO {binary_table} VALUES (1, x'00aa')"
            ),
        )
        .await
        .expect("create binary fixture");
        let binary_page = load_page(&mut session, "koyo", &binary_table, 0, 100, &[], None, true)
            .await
            .expect("load binary page");
        assert_eq!(binary_page.rows[0].values[1].as_deref(), Some("00AA"));
        apply_changes(
            &mut session,
            "koyo",
            &binary_table,
            vec![GridChange::Update {
                key: binary_page.rows[0].key.clone(),
                version: String::new(),
                values: BTreeMap::from([("payload".to_string(), Some("DEADBEEF".to_string()))]),
                original: binary_page.rows[0].values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("update binary");
        let binary_output = run_sql(
            &mut session,
            &format!("SELECT HEX(payload) FROM {binary_table} WHERE id = 1"),
        )
        .await
        .expect("read binary");
        assert_eq!(
            binary_output.result_sets[0].rows[0][0].as_deref(),
            Some("DEADBEEF")
        );
        run_sql(&mut session, &format!("DROP TABLE {binary_table}"))
            .await
            .expect("drop binary fixture");

        run_sql(&mut session, "START TRANSACTION")
            .await
            .expect("begin");
        assert!(has_open_transaction(&mut session).await.expect("status"));
        let blocked = apply_changes(&mut session, "koyo", "users", Vec::new()).await;
        assert!(
            blocked
                .as_ref()
                .is_err_and(|error| error.contains("before applying grid edits")),
            "grid apply must not commit an open SQL transaction: {blocked:?}"
        );
        run_sql(&mut session, "ROLLBACK").await.expect("rollback");
        assert!(!has_open_transaction(&mut session).await.expect("status"));

        let output = run_sql(&mut session, "SELECT REPEAT('x', 1000000) AS value")
            .await
            .expect("large select");
        assert!(output.truncated);
        let cell = output.result_sets[0].rows[0][0].as_deref().expect("cell");
        assert!(cell.ends_with(" [truncated]"));
        assert!(cell.len() <= common::MAX_CELL_CHARS + " [truncated]".len());

        let output = run_sql(&mut session, "SELECT 1 AS a; SELECT 2 AS b")
            .await
            .expect("multiple result sets");
        assert_eq!(output.result_sets.len(), 2);
        assert_eq!(output.result_sets[0].rows[0][0].as_deref(), Some("1"));
        assert_eq!(output.result_sets[1].rows[0][0].as_deref(), Some("2"));
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use crate::models::Engine;
    use std::time::Duration;

    #[tokio::test]
    #[ignore]
    async fn mysql_cancel_running_query() {
        let profile = ConnectionProfile {
            id: uuid::Uuid::new_v4(),
            name: "mysql cancel".into(),
            group: String::new(),
            engine: Engine::Mysql,
            host: std::env::var("KOYO_TEST_DB_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: std::env::var("KOYO_TEST_MYSQL_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(13307),
            database: "koyo".into(),
            username: "root".into(),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        let (mut session, _version, _user, opts) =
            connect(&profile, "koyo").await.expect("connect");
        let connection_id = session.connection_id;
        let started = std::time::Instant::now();
        let task = tokio::spawn(async move { run_sql(&mut session, "SELECT SLEEP(10)").await });
        tokio::time::sleep(Duration::from_millis(1500)).await;
        cancel_query(&opts, connection_id).await.expect("cancel");
        let _ = task.await.expect("query task");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "cancelled query should return before the sleep ends"
        );
    }
}

#[cfg(test)]
mod truncation_predicate_tests {
    use super::*;
    use crate::models::FilterKind;
    use mysql_async::consts::ColumnType;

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
    fn predicates_skip_truncated_columns() {
        let meta = TableMeta::new(vec![column("id", true), column("secret", false)], None);
        let original = vec![Some("1".into()), Some("partial [truncated]".into())];
        let mut params = Vec::new();
        let predicate = original_predicate(&meta, &original, &[false, true], &mut params, "<=>")
            .expect("predicate");

        assert!(!predicate.contains("`secret`"));
        assert!(predicate.contains("`id` <=> ?"));
        assert_eq!(params.len(), 1);
    }

    #[test]
    fn rejects_truncated_primary_keys() {
        let meta = TableMeta::new(vec![column("id", true), column("secret", false)], None);
        let original = vec![Some("huge [truncated]".into()), Some("ok".into())];
        let mut params = Vec::new();
        assert!(original_predicate(&meta, &original, &[true, false], &mut params, "<=>").is_err());
    }

    #[test]
    fn formats_mysql_time_without_extra_leading_zero() {
        assert_eq!(
            value_text(&Value::Time(false, 0, 1, 2, 3, 0)).as_deref(),
            Some("01:02:03")
        );
        assert_eq!(
            value_text(&Value::Time(true, 5, 4, 5, 6, 7)).as_deref(),
            Some("-124:05:06.000007")
        );
    }
    #[test]
    fn numeric_bytes_are_not_misclassified_as_binary_strings() {
        let column = MysqlColumn::new(ColumnType::MYSQL_TYPE_LONGLONG)
            .with_flags(ColumnFlags::BINARY_FLAG)
            .with_character_set(63);
        assert_eq!(
            value_text_for_column(&Value::Bytes(b"2".to_vec()), &column).as_deref(),
            Some("2")
        );
    }

    #[test]
    fn binary_strings_are_hex_encoded() {
        let column = MysqlColumn::new(ColumnType::MYSQL_TYPE_VAR_STRING)
            .with_flags(ColumnFlags::BINARY_FLAG)
            .with_character_set(63);
        assert_eq!(
            value_text_for_column(&Value::Bytes(vec![0, 0xaa]), &column).as_deref(),
            Some("\\x00aa")
        );
    }
}
