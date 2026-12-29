use crate::common::{self, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT, TableMeta};
use crate::models::{
    ApplySummary, ColumnCatalogEntry, ColumnInfo, ConnectionProfile, FilterKind, ForeignKeyInfo,
    GridChange, MetadataGroup, MetadataItem, QueryOutput, QueryResultSet, SchemaObject,
    SchemaObjectKind, SslMode, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
};
use oracledb::{Connection, OracleTimestamp, Row};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const SYSTEM_SCHEMAS: &str = "(
    'SYS', 'SYSTEM', 'SYSAUX', 'OUTLN', 'XDB', 'MDSYS', 'ORDSYS',
    'CTXSYS', 'DBSNMP', 'APPQOSSYS', 'AUDSYS', 'GSMADMIN_INTERNAL',
    'OJVMSYS', 'ORDDATA', 'WMSYS', 'LBACSYS', 'DVSYS', 'DVF',
    'GGSYS', 'GSMCATUSER', 'GSMUSER', 'REMOTE_SCHEDULER_AGENT',
    'SYSBACKUP', 'SYSDG', 'SYSKM', 'SYSRAC', 'SYS$UMF', 'XS$NULL'
)";

#[derive(Clone)]
pub struct OracleSession {
    connection: Arc<Mutex<Connection>>,
}

fn validate_easy_connect_part(value: &str, label: &str) -> Result<String, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err(format!("Oracle {label} is required."));
    }
    if trimmed.chars().any(|ch| {
        ch.is_control()
            || ch.is_whitespace()
            || matches!(ch, '?' | '/' | '\\' | '(' | ')' | ',' | '@' | '=')
    }) {
        return Err(format!("Oracle {label} contains invalid characters."));
    }
    Ok(trimmed.to_string())
}

fn build_connect_string(profile: &ConnectionProfile) -> Result<String, String> {
    let host = validate_easy_connect_part(&profile.host, "host")?;
    let service = validate_easy_connect_part(&profile.database, "service name")?;
    if profile.ssl_mode == SslMode::VerifyFull {
        Ok(format!(
            "tcps://{host}:{}/{service}?ssl_server_dn_match=true",
            profile.port
        ))
    } else {
        Ok(format!("{host}:{}/{service}", profile.port))
    }
}

pub async fn connect(
    profile: &ConnectionProfile,
    password: &str,
) -> Result<(OracleSession, String, String), String> {
    let connect_string = build_connect_string(profile)?;
    let username = profile.username.trim().to_string();
    let password = password.to_string();
    blocking(move || {
        let config = oracledb::Config::default()
            .set_credentials(&username, &password)
            .set_connect_string(&connect_string)
            .map_err(|error| format!("Oracle connect string is invalid: {error}"))?
            .set_driver_name("Koyo");
        let connection = oracledb::connect(config)
            .map_err(|error| format!("Oracle connection failed: {error}"))?;
        let row = connection
            .query_row(
                "SELECT version, USER
                 FROM product_component_version
                 WHERE ROWNUM = 1",
                &[],
            )
            .map_err(|error| format!("Could not read Oracle server details: {error}"))?;
        let server_version = row.get::<String>(0).map_err(|error| error.to_string())?;
        let current_user = row.get::<String>(1).map_err(|error| error.to_string())?;
        Ok((
            OracleSession {
                connection: Arc::new(Mutex::new(connection)),
            },
            server_version,
            current_user,
        ))
    })
    .await
}

pub async fn ping(session: &OracleSession) -> Result<(), String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        connection
            .query_row("SELECT 1 FROM dual", &[])
            .map(|_| ())
            .map_err(|error| error.to_string())
    })
    .await
}

pub async fn list_tables(session: &OracleSession) -> Result<Vec<TableSummary>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let sql = format!(
            "SELECT t.owner, t.table_name,
                    CASE WHEN EXISTS (
                        SELECT 1 FROM all_constraints c
                        WHERE c.owner = t.owner
                          AND c.table_name = t.table_name
                          AND c.constraint_type = 'P'
                    ) THEN 1 ELSE 0 END
             FROM all_tables t
             WHERE t.dropped = 'NO'
               AND t.owner NOT IN {SYSTEM_SCHEMAS}
             ORDER BY t.owner, t.table_name"
        );
        let rows = connection
            .query(&sql, &[])
            .map_err(|error| error.to_string())?;
        rows.map(|row| {
            let row = row.map_err(|error| error.to_string())?;
            Ok(TableSummary {
                schema: row.get::<String>(0).map_err(|error| error.to_string())?,
                name: row.get::<String>(1).map_err(|error| error.to_string())?,
                editable: row.get::<i32>(2).map_err(|error| error.to_string())? != 0,
            })
        })
        .collect()
    })
    .await
}

pub async fn list_columns(session: &OracleSession) -> Result<Vec<ColumnCatalogEntry>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let sql = format!(
            "SELECT c.owner, c.table_name, c.column_name, c.data_type, c.nullable,
                    CASE WHEN EXISTS (
                        SELECT 1 FROM all_constraints p
                        JOIN all_cons_columns pcc
                          ON pcc.owner = p.owner
                         AND pcc.constraint_name = p.constraint_name
                        WHERE p.constraint_type = 'P'
                          AND p.owner = c.owner
                          AND p.table_name = c.table_name
                          AND pcc.column_name = c.column_name
                    ) THEN 1 ELSE 0 END
             FROM all_tab_columns c
             WHERE c.owner NOT IN {SYSTEM_SCHEMAS}
               AND c.table_name NOT LIKE 'BIN$%'
             ORDER BY c.owner, c.table_name, c.column_id"
        );
        let rows = connection
            .query(&sql, &[])
            .map_err(|error| error.to_string())?;
        rows.map(|row| {
            let row = row.map_err(|error| error.to_string())?;
            let primary_key = row.get::<i32>(5).map_err(|error| error.to_string())? != 0;
            Ok(ColumnCatalogEntry {
                schema: row.get::<String>(0).map_err(|error| error.to_string())?,
                table: row.get::<String>(1).map_err(|error| error.to_string())?,
                column: row.get::<String>(2).map_err(|error| error.to_string())?,
                data_type: row.get::<String>(3).map_err(|error| error.to_string())?,
                nullable: row
                    .get::<String>(4)
                    .map_err(|error| error.to_string())?
                    .eq_ignore_ascii_case("Y")
                    && !primary_key,
                primary_key,
            })
        })
        .collect()
    })
    .await
}

pub async fn list_schema_objects(session: &OracleSession) -> Result<Vec<SchemaObject>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let sql = format!(
            "SELECT t.owner, t.table_name, 'table'
             FROM all_tables t
             WHERE t.dropped = 'NO'
               AND t.owner NOT IN {SYSTEM_SCHEMAS}
             UNION ALL
             SELECT v.owner, v.view_name, 'view'
             FROM all_views v
             WHERE v.owner NOT IN {SYSTEM_SCHEMAS}
             UNION ALL
             SELECT o.owner, o.object_name, 'function'
             FROM all_objects o
             WHERE o.object_type = 'FUNCTION'
               AND o.owner NOT IN {SYSTEM_SCHEMAS}
             UNION ALL
             SELECT g.owner, g.trigger_name, 'trigger'
             FROM all_triggers g
             WHERE g.owner NOT IN {SYSTEM_SCHEMAS}
             ORDER BY 1, 2, 3"
        );
        let rows = connection
            .query(&sql, &[])
            .map_err(|error| error.to_string())?;
        rows.map(|row| {
            let row = row.map_err(|error| error.to_string())?;
            let kind = row.get::<String>(2).map_err(|error| error.to_string())?;
            Ok(SchemaObject {
                schema: row.get::<String>(0).map_err(|error| error.to_string())?,
                name: row.get::<String>(1).map_err(|error| error.to_string())?,
                kind: match kind.as_str() {
                    "table" => SchemaObjectKind::Table,
                    "view" => SchemaObjectKind::View,
                    "function" => SchemaObjectKind::Function,
                    "trigger" => SchemaObjectKind::Trigger,
                    other => return Err(format!("Unexpected Oracle object type: {other}")),
                },
            })
        })
        .collect()
    })
    .await
}

pub async fn list_foreign_keys(
    session: &OracleSession,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let connection = session.connection.clone();
    let schema = schema.to_string();
    let table = table.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        let sql = "SELECT c.owner, c.table_name, cc.column_name,
                          r.owner, r.table_name, rcc.column_name,
                          c.constraint_name
                   FROM all_constraints c
                   JOIN all_constraints r
                     ON r.owner = c.r_owner AND r.constraint_name = c.r_constraint_name
                   JOIN all_cons_columns cc
                     ON cc.owner = c.owner AND cc.constraint_name = c.constraint_name
                   JOIN all_cons_columns rcc
                     ON rcc.owner = r.owner
                    AND rcc.constraint_name = r.constraint_name
                    AND rcc.position = cc.position
                   WHERE c.constraint_type = 'R'
                     AND ((c.owner = :1 AND c.table_name = :2)
                          OR (r.owner = :3 AND r.table_name = :4))
                   ORDER BY c.owner, c.table_name, c.constraint_name, cc.position";
        let params: Vec<Option<String>> = vec![
            Some(schema.clone()),
            Some(table.clone()),
            Some(schema),
            Some(table),
        ];
        let params = params
            .iter()
            .map(|value| value as &dyn oracledb::ToDbValue)
            .collect::<Vec<_>>();
        let cursor = connection
            .query(sql, params.as_slice())
            .map_err(|error| error.to_string())?;
        let mut keys = Vec::new();
        for row in cursor {
            let row = row.map_err(|error| error.to_string())?;
            keys.push(ForeignKeyInfo {
                schema: row.get::<String>(0).map_err(|error| error.to_string())?,
                table: row.get::<String>(1).map_err(|error| error.to_string())?,
                column: row.get::<String>(2).map_err(|error| error.to_string())?,
                referenced_schema: row.get::<String>(3).map_err(|error| error.to_string())?,
                referenced_table: row.get::<String>(4).map_err(|error| error.to_string())?,
                referenced_column: row.get::<String>(5).map_err(|error| error.to_string())?,
                constraint_name: row.get::<String>(6).map_err(|error| error.to_string())?,
            });
        }
        Ok(keys)
    })
    .await
}

pub async fn list_all_foreign_keys(session: &OracleSession) -> Result<Vec<ForeignKeyInfo>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let sql = format!(
            "SELECT c.owner, c.table_name, cc.column_name,
                    r.owner, r.table_name, rcc.column_name,
                    c.constraint_name
             FROM all_constraints c
             JOIN all_constraints r
               ON r.owner = c.r_owner AND r.constraint_name = c.r_constraint_name
             JOIN all_cons_columns cc
               ON cc.owner = c.owner AND cc.constraint_name = c.constraint_name
             JOIN all_cons_columns rcc
               ON rcc.owner = r.owner
              AND rcc.constraint_name = r.constraint_name
              AND rcc.position = cc.position
             WHERE c.constraint_type = 'R'
               AND c.owner NOT IN {SYSTEM_SCHEMAS}
             ORDER BY c.owner, c.table_name, c.constraint_name, cc.position"
        );
        let cursor = connection
            .query(&sql, &[])
            .map_err(|error| error.to_string())?;
        let mut keys = Vec::new();
        for row in cursor {
            let row = row.map_err(|error| error.to_string())?;
            keys.push(ForeignKeyInfo {
                schema: row.get::<String>(0).map_err(|error| error.to_string())?,
                table: row.get::<String>(1).map_err(|error| error.to_string())?,
                column: row.get::<String>(2).map_err(|error| error.to_string())?,
                referenced_schema: row.get::<String>(3).map_err(|error| error.to_string())?,
                referenced_table: row.get::<String>(4).map_err(|error| error.to_string())?,
                referenced_column: row.get::<String>(5).map_err(|error| error.to_string())?,
                constraint_name: row.get::<String>(6).map_err(|error| error.to_string())?,
            });
        }
        Ok(keys)
    })
    .await
}

pub async fn list_indexes(
    session: &OracleSession,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    let connection = session.connection.clone();
    let schema = schema.to_string();
    let table = table.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        let sql = "SELECT i.index_name, ic.column_name, i.uniqueness,
                          CASE WHEN EXISTS (
                              SELECT 1 FROM all_constraints c
                              WHERE c.owner = i.table_owner
                                AND c.table_name = i.table_name
                                AND c.index_name = i.index_name
                                AND c.constraint_type = 'P'
                          ) THEN 1 ELSE 0 END
                   FROM all_indexes i
                   JOIN all_ind_columns ic
                     ON ic.index_owner = i.owner AND ic.index_name = i.index_name
                   WHERE i.table_owner = :1 AND i.table_name = :2
                   ORDER BY i.index_name, ic.column_position";
        let params: Vec<Option<String>> = vec![Some(schema), Some(table)];
        let params = params
            .iter()
            .map(|value| value as &dyn oracledb::ToDbValue)
            .collect::<Vec<_>>();
        let cursor = connection
            .query(sql, params.as_slice())
            .map_err(|error| error.to_string())?;
        let mut indexes: Vec<TableIndexInfo> = Vec::new();
        for row in cursor {
            let row = row.map_err(|error| error.to_string())?;
            let name = row.get::<String>(0).map_err(|error| error.to_string())?;
            let column = row
                .get::<Option<String>>(1)
                .map_err(|error| error.to_string())?
                .unwrap_or_else(|| "(expression)".into());
            let unique = row
                .get::<String>(2)
                .map_err(|error| error.to_string())?
                .eq_ignore_ascii_case("UNIQUE");
            let primary = row.get::<i32>(3).map_err(|error| error.to_string())? != 0;
            if let Some(index) = indexes.iter_mut().find(|index| index.name == name) {
                index.columns.push(column);
            } else {
                indexes.push(TableIndexInfo {
                    name,
                    columns: vec![column],
                    unique,
                    primary,
                });
            }
        }
        Ok(indexes)
    })
    .await
}

pub async fn list_database_metadata(session: &OracleSession) -> Result<Vec<MetadataGroup>, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        let mut groups = Vec::new();

        let rows = connection
            .query(
                "SELECT username, TO_CHAR(created, 'YYYY-MM-DD')
                 FROM all_users
                 ORDER BY username
                 FETCH FIRST 200 ROWS ONLY",
                &[],
            )
            .map_err(|error| error.to_string())?;
        let mut items = Vec::new();
        for row in rows {
            let row = row.map_err(|error| error.to_string())?;
            items.push(MetadataItem {
                name: row.get::<String>(0).map_err(|error| error.to_string())?,
                detail: row.get::<String>(1).map_err(|error| error.to_string())?,
            });
        }
        if !items.is_empty() {
            groups.push(MetadataGroup {
                name: "Users".into(),
                items,
            });
        }

        let rows = connection
            .query(
                "SELECT tablespace_name, status, contents
                 FROM user_tablespaces
                 ORDER BY tablespace_name",
                &[],
            )
            .map_err(|error| error.to_string())?;
        let mut items = Vec::new();
        for row in rows {
            let row = row.map_err(|error| error.to_string())?;
            let status = row.get::<String>(1).map_err(|error| error.to_string())?;
            let contents = row.get::<String>(2).map_err(|error| error.to_string())?;
            items.push(MetadataItem {
                name: row.get::<String>(0).map_err(|error| error.to_string())?,
                detail: format!("{status}, {contents}"),
            });
        }
        if !items.is_empty() {
            groups.push(MetadataGroup {
                name: "Storage".into(),
                items,
            });
        }

        let row = connection
            .query_row(
                "SELECT (SELECT version FROM product_component_version WHERE ROWNUM = 1),
                        SYS_CONTEXT('USERENV', 'DB_NAME'),
                        SYS_CONTEXT('USERENV', 'CON_NAME'),
                        USER
                 FROM dual",
                &[],
            )
            .map_err(|error| error.to_string())?;
        groups.push(MetadataGroup {
            name: "System Info".into(),
            items: vec![
                MetadataItem {
                    name: "Version".into(),
                    detail: row.get::<String>(0).map_err(|error| error.to_string())?,
                },
                MetadataItem {
                    name: "Database".into(),
                    detail: row.get::<String>(1).map_err(|error| error.to_string())?,
                },
                MetadataItem {
                    name: "Container".into(),
                    detail: row
                        .get::<Option<String>>(2)
                        .map_err(|error| error.to_string())?
                        .filter(|value| !value.is_empty())
                        .unwrap_or_else(|| "non-CDB".into()),
                },
                MetadataItem {
                    name: "Current User".into(),
                    detail: row.get::<String>(3).map_err(|error| error.to_string())?,
                },
            ],
        });

        Ok(groups)
    })
    .await
}

#[cfg(test)]
pub async fn load_page(
    session: &OracleSession,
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
    session: &OracleSession,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    let connection = session.connection.clone();
    let schema = schema.to_string();
    let table = table.to_string();
    let filters = filters.to_vec();
    let sort = sort.cloned();
    blocking(move || {
        let connection = lock(&connection)?;
        load_page_sync(
            &connection,
            &schema,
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
    session: &OracleSession,
    schema: &str,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    let connection = session.connection.clone();
    let schema = schema.to_string();
    let table = table.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        apply_changes_sync(&connection, &schema, &table, changes)
    })
    .await
}

pub async fn run_sql(session: &OracleSession, sql: &str) -> Result<QueryOutput, String> {
    let connection = session.connection.clone();
    let sql = sql.to_string();
    blocking(move || {
        let connection = lock(&connection)?;
        run_sql_sync(&connection, &sql)
    })
    .await
}

pub async fn has_open_transaction(session: &OracleSession) -> Result<bool, String> {
    let connection = session.connection.clone();
    blocking(move || {
        let connection = lock(&connection)?;
        has_open_transaction_sync(&connection)
    })
    .await
}

fn has_open_transaction_sync(connection: &Connection) -> Result<bool, String> {
    let row = connection
        .query_row(
            "SELECT RAWTOHEX(DBMS_TRANSACTION.LOCAL_TRANSACTION_ID) FROM dual",
            &[],
        )
        .map_err(|error| format!("Could not read Oracle transaction state: {error}"))?;
    let transaction_id = row
        .get::<Option<String>>(0)
        .map_err(|error| error.to_string())?;
    Ok(transaction_id.is_some_and(|value| !value.is_empty()))
}

pub fn cancel_query() -> Result<(), String> {
    Err("Cancellation is not supported by the Oracle beta driver yet.".into())
}

fn load_page_sync(
    connection: &Connection,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<&[Option<String>]>,
) -> Result<TablePage, String> {
    let meta = load_meta(connection, schema, table)?;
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
        &meta.primary_indices,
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
        let count_params = params
            .iter()
            .map(|value| value as &dyn oracledb::ToDbValue)
            .collect::<Vec<_>>();
        let mut count_cursor = connection
            .query(&count_sql, count_params.as_slice())
            .map_err(|error| error.to_string())?;
        let count_row = count_cursor
            .next()
            .ok_or_else(|| "Oracle returned no row count.".to_string())?
            .map_err(|error| error.to_string())?;
        Some(
            count_row
                .get::<i64>(0)
                .map_err(|error| error.to_string())?
                .max(0) as u64,
        )
    } else {
        None
    };
    let order_columns = common::keyset_order_columns_with(
        &meta.columns,
        &meta.primary_indices,
        sort,
        oracle_keyset_column_supported,
    )?;
    let keyset_predicate = match (order_columns.as_deref(), after) {
        (Some(order_columns), Some(cursor)) => common::build_keyset_predicate(
            &meta.columns,
            order_columns,
            cursor,
            &mut params,
            common::KeysetDialect {
                quote: quote_identifier,
                bind: |params: &mut Vec<Option<String>>, value: &str| {
                    params.push(Some(value.to_string()));
                    format!(":{}", params.len())
                },
                wrap: |column: &ColumnInfo, placeholder: &str| bind_expression(column, placeholder),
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
    let fetch_offset = if keyset_active { 0 } else { offset };
    sql.push_str(&format!(
        " ORDER BY {order} OFFSET {fetch_offset} ROWS FETCH NEXT {} ROWS ONLY",
        limit + 1
    ));
    let params = params
        .iter()
        .map(|value| value as &dyn oracledb::ToDbValue)
        .collect::<Vec<_>>();
    let cursor = connection
        .query(&sql, params.as_slice())
        .map_err(|error| error.to_string())?;
    let mut page_rows = Vec::with_capacity(limit as usize + 1);
    let mut budget = QueryBudget::new();
    for row in cursor {
        let row = row.map_err(|error| error.to_string())?;
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for index in 0..meta.columns.len() {
            let (value, placeholder) = cell_text_flagged(&row, index)?;
            let (value, clipped) = budget.page_cell_flagged(value);
            values.push(value);
            truncated.push(clipped || placeholder);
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

fn apply_changes_sync(
    connection: &Connection,
    schema: &str,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    if has_open_transaction_sync(connection)? {
        return Err(
            "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
        );
    }
    let meta = load_meta(connection, schema, table)?;
    if !meta.editable() {
        return Err("Grid editing requires a table with a primary key.".into());
    }
    let mut applied = 0;
    for change in changes {
        let result = match change {
            GridChange::Insert { values } => build_insert(connection, schema, table, &meta, values),
            GridChange::Update {
                values,
                original,
                truncated,
                ..
            } => build_update(
                connection, schema, table, &meta, values, original, &truncated,
            ),
            GridChange::Delete {
                original,
                truncated,
                ..
            } => build_delete(connection, schema, table, &meta, original, &truncated),
        };
        match result {
            Ok(count) => {
                if let Err(error) = common::ensure_one_row(count) {
                    let _ = connection.rollback();
                    return Err(error);
                }
                applied += 1;
            }
            Err(error) => {
                let _ = connection.rollback();
                return Err(error);
            }
        }
    }
    connection
        .commit()
        .map_err(|error| format!("COMMIT_OUTCOME_UNKNOWN: {error}"))?;
    Ok(ApplySummary { applied })
}

fn run_sql_sync(connection: &Connection, sql: &str) -> Result<QueryOutput, String> {
    let sql = strip_statement_terminator(sql);
    let keyword = first_keyword(sql);
    let is_query = matches!(keyword.as_str(), "select" | "with");
    if !is_query {
        let result = connection
            .execute(sql, &[])
            .map_err(|error| error.to_string())?;
        return Ok(QueryOutput {
            result_sets: Vec::new(),
            affected_rows: if result.rows_affected() > 0 {
                vec![result.rows_affected()]
            } else {
                Vec::new()
            },
            truncated: false,
        });
    }
    let cursor = connection
        .query(sql, &[])
        .map_err(|error| error.to_string())?;
    let mut budget = QueryBudget::new();
    let columns = cursor
        .columns()
        .iter()
        .map(|column| budget.column(column.name().to_string()))
        .collect::<Vec<_>>();
    let mut rows = Vec::new();
    let mut truncated = false;
    for row in cursor {
        let row = row.map_err(|error| error.to_string())?;
        if rows.len() >= QUERY_ROW_LIMIT || budget.exhausted() {
            truncated = true;
            break;
        }
        let mut values = Vec::with_capacity(columns.len());
        for index in 0..columns.len() {
            values.push(budget.cell(cell_text(&row, index)?));
        }
        rows.push(values);
    }
    Ok(QueryOutput {
        result_sets: vec![QueryResultSet { columns, rows }],
        affected_rows: Vec::new(),
        truncated: truncated || budget.truncated(),
    })
}

fn load_meta(connection: &Connection, schema: &str, table: &str) -> Result<TableMeta, String> {
    let params: [&dyn oracledb::ToDbValue; 2] = [&schema, &table];
    let rows = connection
        .query(
            "SELECT c.column_name, c.data_type, c.data_length, c.data_precision,
                    c.data_scale, c.nullable,
                    CASE WHEN pk.column_name IS NULL THEN 0 ELSE 1 END,
                    c.virtual_column, c.identity_column
             FROM all_tab_cols c
             LEFT JOIN (
                 SELECT cc.owner, cc.table_name, cc.column_name
                 FROM all_constraints cons
                 JOIN all_cons_columns cc
                   ON cc.owner = cons.owner
                  AND cc.constraint_name = cons.constraint_name
                 WHERE cons.constraint_type = 'P'
             ) pk
               ON pk.owner = c.owner
              AND pk.table_name = c.table_name
              AND pk.column_name = c.column_name
             WHERE c.owner = :1 AND c.table_name = :2
               AND c.hidden_column = 'NO'
             ORDER BY c.column_id",
            &params,
        )
        .map_err(|error| error.to_string())?;
    let mut columns = Vec::new();
    for row in rows {
        let row = row.map_err(|error| error.to_string())?;
        let base_type = row.get::<String>(1).map_err(|error| error.to_string())?;
        let data_length = row.get::<u32>(2).map_err(|error| error.to_string())?;
        let precision = row
            .get::<Option<u32>>(3)
            .map_err(|error| error.to_string())?;
        let scale = row
            .get::<Option<i32>>(4)
            .map_err(|error| error.to_string())?;
        let data_type = display_type(&base_type, data_length, precision, scale);
        columns.push(ColumnInfo {
            name: row.get::<String>(0).map_err(|error| error.to_string())?,
            data_type,
            filter_type: base_type.clone(),
            filter_kind: if matches!(
                base_type.as_str(),
                "CLOB" | "NCLOB" | "JSON" | "XMLTYPE" | "OBJECT" | "BFILE" | "LONG" | "LONG RAW"
            ) {
                // These types cannot be compared directly or converted with
                // TO_CHAR in a filter predicate; only NULL filters are safe.
                FilterKind::Other
            } else {
                common::filter_kind(&base_type)
            },
            sortable: !matches!(
                base_type.as_str(),
                "BLOB"
                    | "CLOB"
                    | "NCLOB"
                    | "JSON"
                    | "XMLTYPE"
                    | "OBJECT"
                    | "BFILE"
                    | "LONG"
                    | "LONG RAW"
            ),
            nullable: row
                .get::<String>(5)
                .map_err(|error| error.to_string())?
                .eq_ignore_ascii_case("Y"),
            primary_key: row.get::<i32>(6).map_err(|error| error.to_string())? != 0,
            generated: row
                .get::<String>(7)
                .map_err(|error| error.to_string())?
                .eq_ignore_ascii_case("YES"),
            identity: row
                .get::<String>(8)
                .map_err(|error| error.to_string())?
                .eq_ignore_ascii_case("YES"),
        });
    }
    if columns.is_empty() {
        return Err("Table has no visible columns.".into());
    }
    Ok(TableMeta::new(columns, None))
}

fn page_column_expression(column: &ColumnInfo) -> String {
    let identifier = quote_identifier(&column.name);
    let limit = common::MAX_CELL_CHARS;
    if is_tz_timestamp(column) {
        format!("TO_CHAR({identifier}, 'YYYY-MM-DD\"T\"HH24:MI:SS.FF9TZH:TZM')")
    } else if matches!(
        column.filter_type.as_str(),
        "VARCHAR2" | "NVARCHAR2" | "CHAR" | "NCHAR"
    ) {
        format!(
            "CASE WHEN LENGTH({identifier}) > {limit} THEN SUBSTR({identifier}, 1, {limit}) || ' [truncated]' ELSE {identifier} END"
        )
    } else {
        identifier
    }
}

/// OCI rejects a statement terminator that SQL*Plus accepts. Strip `;` and a
/// trailing `/` line for normal SQL, but keep PL/SQL blocks intact.
fn strip_statement_terminator(sql: &str) -> &str {
    let keyword = first_keyword(sql);
    if matches!(keyword.as_str(), "begin" | "declare") || is_create_plsql(sql) {
        return sql;
    }
    let trimmed = sql.trim_end();
    let trimmed = match trimmed.strip_suffix('/') {
        Some(rest) if rest.trim_end().is_empty() || rest.ends_with('\n') => rest.trim_end(),
        _ => trimmed,
    };
    trimmed.strip_suffix(';').unwrap_or(trimmed).trim_end()
}

fn is_create_plsql(sql: &str) -> bool {
    let cleaned =
        crate::sql_script::strip_comments_and_literals(sql, crate::models::Engine::Oracle);
    let mut words = cleaned.split_whitespace();
    if words.next() != Some("create") {
        return false;
    }
    for word in words {
        if matches!(
            word,
            "or" | "replace" | "editionable" | "noneditionable" | "force"
        ) {
            continue;
        }
        return matches!(
            word,
            "procedure" | "function" | "trigger" | "package" | "type"
        );
    }
    false
}

fn is_tz_timestamp(column: &ColumnInfo) -> bool {
    let declared = column.filter_type.to_ascii_uppercase();
    declared.starts_with("TIMESTAMP") && declared.contains("WITH TIME ZONE")
}

fn first_keyword(sql: &str) -> String {
    let bytes = sql.as_bytes();
    let mut index = 0;
    loop {
        while index < bytes.len() && (bytes[index].is_ascii_whitespace() || bytes[index] == b'(') {
            index += 1;
        }
        if index + 1 < bytes.len() && bytes[index] == b'-' && bytes[index + 1] == b'-' {
            index += 2;
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
            continue;
        }
        if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
            index += 2;
            while index + 1 < bytes.len() && !(bytes[index] == b'*' && bytes[index + 1] == b'/') {
                index += 1;
            }
            index = (index + 2).min(bytes.len());
            continue;
        }
        break;
    }
    let start = index;
    while index < bytes.len() && bytes[index].is_ascii_alphabetic() {
        index += 1;
    }
    sql[start..index].to_ascii_lowercase()
}

fn display_type(
    base_type: &str,
    data_length: u32,
    precision: Option<u32>,
    scale: Option<i32>,
) -> String {
    match base_type {
        "VARCHAR2" | "NVARCHAR2" | "CHAR" | "NCHAR" | "RAW" => {
            format!("{base_type}({data_length})")
        }
        "NUMBER" => match (precision, scale) {
            (Some(precision), Some(scale)) => format!("NUMBER({precision},{scale})"),
            _ => "NUMBER".into(),
        },
        "TIMESTAMP" => match scale {
            Some(scale) => format!("TIMESTAMP({scale})"),
            None => "TIMESTAMP".into(),
        },
        _ => base_type.to_string(),
    }
}

fn build_filter_predicate(
    columns: &[ColumnInfo],
    filters: &[TableFilter],
    params: &mut Vec<Option<String>>,
) -> Result<Option<String>, String> {
    common::build_filter_predicate(
        columns,
        filters,
        params,
        common::FilterDialect {
            quote: quote_identifier,
            bind: |params: &mut Vec<Option<String>>, value: &str| {
                params.push(Some(value.to_string()));
                format!(":{}", params.len())
            },
            contains: |identifier: &str, placeholder: &str| {
                format!("INSTR(LOWER(TO_CHAR({identifier})), LOWER({placeholder})) > 0")
            },
            boolean: |identifier: &str, is_true: bool| {
                format!(
                    "{identifier} {}",
                    if is_true { "IS TRUE" } else { "IS FALSE" }
                )
            },
            wrap: |column: &ColumnInfo, placeholder: &str| bind_expression(column, placeholder),
        },
    )
}

fn ensure_editable_oracle_column(column: &ColumnInfo) -> Result<(), String> {
    common::ensure_writable(column)?;
    if is_placeholder_column(column) {
        return Err(format!(
            "Column {} ({}) cannot be edited in the grid.",
            column.name, column.filter_type
        ));
    }
    Ok(())
}

fn prepare_oracle_value(
    column: &ColumnInfo,
    value: Option<String>,
) -> Result<Option<String>, String> {
    let base_type = column.filter_type.to_ascii_uppercase();
    if base_type == "RAW" || base_type == "LONG RAW" {
        Ok(common::ensure_binary_hex(&value)?.map(str::to_string))
    } else {
        Ok(value)
    }
}

fn build_insert(
    connection: &Connection,
    schema: &str,
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
) -> Result<u64, String> {
    let mut names = Vec::with_capacity(values.len());
    let mut placeholders = Vec::with_capacity(values.len());
    let mut params = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = common::find_column(&meta.columns, &name)?;
        ensure_editable_oracle_column(column)?;
        let bound = prepare_oracle_value(column, value)?;
        names.push(quote_identifier(&name));
        let placeholder = format!(":{}", params.len() + 1);
        placeholders.push(bind_expression(column, &placeholder));
        params.push(bound);
    }
    if names.is_empty() {
        let column = meta
            .columns
            .iter()
            .find(|column| !column.identity && !column.generated)
            .ok_or_else(|| "This table has no writable column for an empty insert.".to_string())?;
        let sql = format!(
            "INSERT INTO {} ({}) VALUES (DEFAULT)",
            quote_relation(schema, table),
            quote_identifier(&column.name)
        );
        return connection
            .execute(&sql, &[])
            .map(|result| result.rows_affected())
            .map_err(|error| error.to_string());
    }
    let params = params
        .iter()
        .map(|value| value as &dyn oracledb::ToDbValue)
        .collect::<Vec<_>>();
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        quote_relation(schema, table),
        names.join(", "),
        placeholders.join(", ")
    );
    connection
        .execute(&sql, params.as_slice())
        .map(|result| result.rows_affected())
        .map_err(|error| error.to_string())
}

fn build_update(
    connection: &Connection,
    schema: &str,
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
    original: Vec<Option<String>>,
    truncated: &[bool],
) -> Result<u64, String> {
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
        ensure_editable_oracle_column(column)?;
        let bound = prepare_oracle_value(column, value)?;
        let placeholder = format!(":{}", params.len() + 1);
        assignments.push(format!(
            "{} = {}",
            quote_identifier(&name),
            bind_expression(column, &placeholder)
        ));
        params.push(bound);
    }
    let predicate = original_predicate(meta, &original, truncated, &mut params)?;
    let params = params
        .iter()
        .map(|value| value as &dyn oracledb::ToDbValue)
        .collect::<Vec<_>>();
    let sql = format!(
        "UPDATE {} SET {} WHERE {predicate}",
        quote_relation(schema, table),
        assignments.join(", ")
    );
    connection
        .execute(&sql, params.as_slice())
        .map(|result| result.rows_affected())
        .map_err(|error| error.to_string())
}

fn build_delete(
    connection: &Connection,
    schema: &str,
    table: &str,
    meta: &TableMeta,
    original: Vec<Option<String>>,
    truncated: &[bool],
) -> Result<u64, String> {
    if original.len() != meta.columns.len() {
        return Err("The table shape changed. Reload before retrying.".into());
    }
    let mut params = Vec::with_capacity(original.len());
    let predicate = original_predicate(meta, &original, truncated, &mut params)?;
    let params = params
        .iter()
        .map(|value| value as &dyn oracledb::ToDbValue)
        .collect::<Vec<_>>();
    let sql = format!(
        "DELETE FROM {} WHERE {predicate}",
        quote_relation(schema, table)
    );
    connection
        .execute(&sql, params.as_slice())
        .map(|result| result.rows_affected())
        .map_err(|error| error.to_string())
}

fn oracle_keyset_column_supported(column: &ColumnInfo) -> bool {
    // oracledb ignores the timezone offset when decoding TIMESTAMP WITH TIME
    // ZONE, so rendered cursors do not match the database's UTC ordering.
    common::keyset_column_supported(column) && !is_tz_timestamp(column)
}

fn bind_expression(column: &ColumnInfo, placeholder: &str) -> String {
    let base_type = column.filter_type.to_ascii_uppercase();
    if base_type == "DATE" {
        format!("CAST(TO_TIMESTAMP({placeholder}, 'YYYY-MM-DD\"T\"HH24:MI:SS.FF9') AS DATE)")
    } else if base_type.contains("TIMESTAMP")
        && (base_type.contains("WITH LOCAL TIME ZONE") || base_type.contains("WITH TIME ZONE"))
    {
        format!("TO_TIMESTAMP_TZ({placeholder}, 'YYYY-MM-DD\"T\"HH24:MI:SS.FF9TZH:TZM')")
    } else if base_type.starts_with("TIMESTAMP") {
        format!("TO_TIMESTAMP({placeholder}, 'YYYY-MM-DD\"T\"HH24:MI:SS.FF9')")
    } else if base_type == "BOOLEAN" {
        format!("TO_BOOLEAN({placeholder})")
    } else if matches!(
        base_type.as_str(),
        "NUMBER" | "INTEGER" | "FLOAT" | "BINARY_INTEGER"
    ) {
        format!("TO_NUMBER({placeholder})")
    } else if base_type == "BINARY_FLOAT" {
        format!("TO_BINARY_FLOAT({placeholder})")
    } else if base_type == "BINARY_DOUBLE" {
        format!("TO_BINARY_DOUBLE({placeholder})")
    } else if base_type == "RAW" || base_type == "LONG RAW" {
        format!("HEXTORAW({placeholder})")
    } else {
        placeholder.to_string()
    }
}

fn original_predicate(
    meta: &TableMeta,
    original: &[Option<String>],
    truncated: &[bool],
    params: &mut Vec<Option<String>>,
) -> Result<String, String> {
    common::ensure_untruncated_primary_keys(&meta.primary_indices, truncated)?;
    let predicates = meta
        .columns
        .iter()
        .zip(original)
        .enumerate()
        .filter(|(index, (column, _))| {
            is_comparable(column) && !truncated.get(*index).copied().unwrap_or(false)
        })
        .map(|(_, (column, value))| {
            params.push(value.clone());
            let placeholder = format!(":{}", params.len());
            let identifier = quote_identifier(&column.name);
            let bind = bind_expression(column, &placeholder);
            format!("DECODE({identifier}, {bind}, 1, 0) = 1")
        })
        .collect::<Vec<_>>();
    if predicates.is_empty() {
        return Err("Row cannot be matched because all comparable columns were truncated.".into());
    }
    Ok(predicates.join(" AND "))
}

fn is_placeholder_column(column: &ColumnInfo) -> bool {
    matches!(
        column.filter_type.as_str(),
        "CLOB" | "NCLOB" | "BLOB" | "BFILE" | "JSON" | "XMLTYPE" | "OBJECT"
    )
}

fn is_comparable(column: &ColumnInfo) -> bool {
    !is_placeholder_column(column)
        && !matches!(column.filter_type.as_str(), "LONG" | "LONG RAW")
        && !is_tz_timestamp(column)
}

fn cell_text(row: &Row, index: usize) -> Result<Option<String>, String> {
    Ok(cell_text_flagged(row, index)?.0)
}

fn cell_text_flagged(row: &Row, index: usize) -> Result<(Option<String>, bool), String> {
    let column = row
        .columns()
        .get(index)
        .ok_or_else(|| "Oracle returned an unexpected column index.".to_string())?;
    let type_name = column.db_type().name();
    match type_name {
        "DB_TYPE_VARCHAR"
        | "DB_TYPE_NVARCHAR"
        | "DB_TYPE_CHAR"
        | "DB_TYPE_NCHAR"
        | "DB_TYPE_LONG"
        | "DB_TYPE_LONG_NVARCHAR"
        | "DB_TYPE_NUMBER"
        | "DB_TYPE_BINARY_INTEGER"
        | "DB_TYPE_ROWID"
        | "DB_TYPE_UROWID" => row
            .get::<Option<String>>(index)
            .map(|value| (value, false))
            .map_err(|error| error.to_string()),
        "DB_TYPE_BINARY_FLOAT" => row
            .get::<Option<f32>>(index)
            .map(|value| (value.map(|value| value.to_string()), false))
            .map_err(|error| error.to_string()),
        "DB_TYPE_BINARY_DOUBLE" => row
            .get::<Option<f64>>(index)
            .map(|value| (value.map(|value| value.to_string()), false))
            .map_err(|error| error.to_string()),
        "DB_TYPE_DATE" | "DB_TYPE_TIMESTAMP" | "DB_TYPE_TIMESTAMP_TZ" | "DB_TYPE_TIMESTAMP_LTZ" => {
            row.get::<Option<OracleTimestamp>>(index)
                .map(|value| (value.map(|value| timestamp_text(&value)), false))
                .map_err(|error| error.to_string())
        }
        "DB_TYPE_BOOLEAN" => row
            .get::<Option<bool>>(index)
            .map(|value| (value.map(|value| value.to_string()), false))
            .map_err(|error| error.to_string()),
        "DB_TYPE_RAW" | "DB_TYPE_LONG_RAW" => row
            .get::<Option<Vec<u8>>>(index)
            .map(|value| (value.map(|value| common::hex_encode(&value)), false))
            .map_err(|error| error.to_string()),
        "DB_TYPE_CLOB" | "DB_TYPE_NCLOB" | "DB_TYPE_BLOB" | "DB_TYPE_BFILE" | "DB_TYPE_JSON"
        | "DB_TYPE_XMLTYPE" | "DB_TYPE_OBJECT" => Ok((Some(format!("[{type_name}]")), true)),
        _ => row
            .get::<Option<String>>(index)
            .map(|value| (value, false))
            .map_err(|error| format!("{type_name}: {error}")),
    }
}

fn timestamp_text(value: &OracleTimestamp) -> String {
    let mut text = format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:09}",
        value.year(),
        value.month(),
        value.day(),
        value.hour(),
        value.minute(),
        value.second(),
        value.nanoseconds()
    );
    if value.is_utc() {
        text.push_str("+00:00");
    }
    text
}

fn quote_relation(schema: &str, table: &str) -> String {
    common::quote_relation(schema, table, quote_identifier)
}

fn quote_identifier(identifier: &str) -> String {
    common::quote_identifier(identifier)
}

fn lock(
    connection: &Arc<Mutex<Connection>>,
) -> Result<std::sync::MutexGuard<'_, Connection>, String> {
    connection
        .lock()
        .map_err(|_| "Oracle connection lock was poisoned.".to_string())
}

async fn blocking<T, F>(work: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| format!("Oracle worker failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{FilterConnector, FilterOperator, GridChange, SchemaObjectKind};
    use std::collections::BTreeMap;

    #[tokio::test]
    #[ignore]
    async fn oracle_workflow() {
        let profile = ConnectionProfile {
            id: uuid::Uuid::new_v4(),
            name: "oracle test".into(),
            group: String::new(),
            engine: crate::models::Engine::Oracle,
            host: std::env::var("KOYO_TEST_ORACLE_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: std::env::var("KOYO_TEST_ORACLE_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1521),
            database: std::env::var("KOYO_TEST_ORACLE_SERVICE")
                .unwrap_or_else(|_| "FREEPDB1".into()),
            username: std::env::var("KOYO_TEST_ORACLE_USER").unwrap_or_else(|_| "system".into()),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        let password = std::env::var("KOYO_TEST_ORACLE_PASSWORD").unwrap_or_else(|_| "koyo".into());
        let (session, _version, _user) = connect(&profile, &password).await.expect("connect");
        ping(&session).await.expect("ping");
        let output = run_sql(&session, "SELECT 1 AS n FROM dual")
            .await
            .expect("select");
        assert_eq!(output.result_sets[0].rows[0][0].as_deref(), Some("1"));
        let output = run_sql(&session, "-- leading comment\nSELECT 7 AS n FROM dual")
            .await
            .expect("commented select");
        assert_eq!(output.result_sets[0].rows[0][0].as_deref(), Some("7"));
        let tables = list_tables(&session).await.expect("list tables");
        assert!(
            tables
                .iter()
                .any(|table| table.schema == "KOYO" && table.name == "USERS")
        );

        let objects = list_schema_objects(&session)
            .await
            .expect("list schema objects");
        assert!(objects.iter().any(|object| object.schema == "KOYO"
            && object.name == "USERS"
            && object.kind == SchemaObjectKind::Table));
        let keys = list_foreign_keys(&session, "KOYO", "USERS")
            .await
            .expect("list foreign keys");
        assert!(
            keys.iter()
                .all(|key| key.schema == "KOYO" && key.table == "USERS")
        );

        let indexes = list_indexes(&session, "KOYO", "USERS")
            .await
            .expect("list indexes");
        assert!(indexes.iter().any(|index| index.primary));

        let groups = list_database_metadata(&session)
            .await
            .expect("list database metadata");
        assert!(groups.iter().any(|group| group.name == "System Info"));
        assert!(groups.iter().any(|group| group.name == "Users"));
        assert!(groups.iter().any(|group| group.name == "Storage"));
        assert!(!groups.iter().any(|group| group.name == "Schemas"));
        assert!(groups.iter().all(|group| !group.items.is_empty()));

        run_sql(
            &session,
            "DELETE FROM koyo.users WHERE email LIKE 'new-%@example.com'",
        )
        .await
        .expect("cleanup");
        run_sql(&session, "COMMIT").await.expect("commit cleanup");
        let page = load_page(&session, "KOYO", "USERS", 0, 100, &[], None, true)
            .await
            .expect("page");
        assert!(page.editable);
        let initial_rows = page.rows.len();
        assert!(initial_rows >= 2);
        let filtered = load_page(
            &session,
            "KOYO",
            "USERS",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "EMAIL".into(),
                operator: FilterOperator::Equals,
                value: Some("ada@example.com".into()),
                open_groups: 0,
                close_groups: 0,
            }],
            Some(&TableSort {
                column: "NAME".into(),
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
            &session,
            "KOYO",
            "USERS",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "ID".into(),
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
            &session,
            "KOYO",
            "USERS",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "CREATED_AT".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("2000-01-01T00:00:00.000000000".into()),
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
        apply_changes(
            &session,
            "KOYO",
            "USERS",
            vec![GridChange::Insert {
                values: BTreeMap::from([
                    ("EMAIL".into(), Some(inserted_email.clone())),
                    ("NAME".into(), Some("New".into())),
                ]),
            }],
        )
        .await
        .expect("insert");

        let page = load_page(&session, "KOYO", "USERS", 0, 100, &[], None, true)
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
            &session,
            "KOYO",
            "USERS",
            vec![GridChange::Update {
                key: new_row.key.clone(),
                version: String::new(),
                values: BTreeMap::from([
                    ("NAME".into(), Some("Renamed".into())),
                    (
                        "CREATED_AT".into(),
                        Some("2025-01-02T03:04:05.000000000".into()),
                    ),
                ]),
                original: new_row.values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("update");

        let page = load_page(&session, "KOYO", "USERS", 0, 100, &[], None, true)
            .await
            .expect("page after update");
        let new_row = page
            .rows
            .iter()
            .find(|row| row.values[1].as_deref() == Some(inserted_email.as_str()))
            .cloned()
            .expect("updated row");
        assert_eq!(
            new_row.values[3].as_deref(),
            Some("2025-01-02T03:04:05.000000000")
        );
        apply_changes(
            &session,
            "KOYO",
            "USERS",
            vec![GridChange::Delete {
                key: new_row.key,
                version: String::new(),
                original: new_row.values,
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("delete");

        let output = run_sql(&session, "SELECT COUNT(*) FROM koyo.users")
            .await
            .expect("select count");
        assert_eq!(
            output.result_sets[0].rows[0][0].as_deref(),
            Some(initial_rows.to_string().as_str())
        );

        let output = run_sql(&session, "UPDATE koyo.users SET name = 'Ada2' WHERE id = 1")
            .await
            .expect("update through SQL");
        assert_eq!(output.affected_rows, vec![1]);
        assert!(has_open_transaction(&session).await.expect("status"));
        let blocked = apply_changes(&session, "KOYO", "USERS", Vec::new()).await;
        assert!(
            blocked
                .as_ref()
                .is_err_and(|error| error.contains("before applying grid edits")),
            "grid apply must not commit an open SQL transaction: {blocked:?}"
        );
        run_sql(&session, "ROLLBACK").await.expect("rollback");
        assert!(!has_open_transaction(&session).await.expect("status"));
    }
}

#[cfg(test)]
mod truncation_predicate_tests {
    use super::*;
    use crate::models::FilterKind;

    fn column(name: &str, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            filter_type: "VARCHAR2".into(),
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
        let meta = TableMeta::new(vec![column("ID", true), column("SECRET", false)], None);
        let original = vec![Some("1".into()), Some("partial [truncated]".into())];
        let mut params = Vec::new();
        let predicate =
            original_predicate(&meta, &original, &[false, true], &mut params).expect("predicate");

        assert!(!predicate.contains("\"SECRET\""));
        assert!(predicate.contains("\"ID\""));
        assert_eq!(params.len(), 1);
    }

    #[test]
    fn rejects_truncated_primary_keys() {
        let meta = TableMeta::new(vec![column("ID", true), column("SECRET", false)], None);
        let original = vec![Some("huge [truncated]".into()), Some("ok".into())];
        let mut params = Vec::new();
        assert!(original_predicate(&meta, &original, &[true, false], &mut params).is_err());
    }

    #[test]
    fn connect_string_rejects_injection_and_enforces_dn_match() {
        let mut profile = ConnectionProfile {
            id: uuid::Uuid::new_v4(),
            name: "ora".into(),
            group: String::new(),
            engine: crate::models::Engine::Oracle,
            host: "db.example.com".into(),
            port: 1521,
            database: "FREEPDB1".into(),
            username: "system".into(),
            ssl_mode: SslMode::VerifyFull,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        assert_eq!(
            build_connect_string(&profile).expect("valid"),
            "tcps://db.example.com:1521/FREEPDB1?ssl_server_dn_match=true"
        );
        profile.database = "FREEPDB1?ssl_server_dn_match=false".into();
        assert!(build_connect_string(&profile).is_err());
        profile.database = "FREEPDB1".into();
        profile.host = "evil/service".into();
        assert!(build_connect_string(&profile).is_err());
    }

    #[test]
    fn strips_statement_terminators_but_keeps_plsql() {
        assert_eq!(strip_statement_terminator("SELECT 1;"), "SELECT 1");
        assert_eq!(strip_statement_terminator("SELECT 1;\n"), "SELECT 1");
        assert_eq!(strip_statement_terminator("SELECT 1;\n/\n"), "SELECT 1");
        assert_eq!(strip_statement_terminator("SELECT 1/2"), "SELECT 1/2");
        assert_eq!(
            strip_statement_terminator("BEGIN NULL; END;"),
            "BEGIN NULL; END;"
        );
        assert_eq!(
            strip_statement_terminator("CREATE OR REPLACE PROCEDURE p AS BEGIN NULL; END;\n/\n"),
            "CREATE OR REPLACE PROCEDURE p AS BEGIN NULL; END;\n/\n"
        );
        assert_eq!(
            strip_statement_terminator("CREATE TABLE t (id NUMBER);"),
            "CREATE TABLE t (id NUMBER)"
        );
    }

    #[test]
    fn first_keyword_handles_parentheses_and_comments() {
        assert_eq!(first_keyword("((SELECT 1 FROM dual))"), "select");
        assert_eq!(
            first_keyword("/* c */ (WITH t AS (SELECT 1) SELECT * FROM t)"),
            "with"
        );
        assert_eq!(
            first_keyword("EXPLAIN PLAN FOR SELECT 1 FROM dual"),
            "explain"
        );
    }

    #[test]
    fn bind_expression_handles_tz_ltz_boolean_and_long_exclusions() {
        let mut ltz = column("TS", false);
        ltz.filter_type = "TIMESTAMP(6) WITH LOCAL TIME ZONE".into();
        assert!(bind_expression(&ltz, ":1").contains("TZH:TZM"));

        let mut boolean = column("ACTIVE", false);
        boolean.filter_type = "BOOLEAN".into();
        assert_eq!(bind_expression(&boolean, ":1"), "TO_BOOLEAN(:1)");

        let mut long = column("BODY", false);
        long.filter_type = "LONG".into();
        assert!(!is_comparable(&long));

        let mut tz = column("EVENT_TS", false);
        tz.filter_type = "TIMESTAMP(6) WITH TIME ZONE".into();
        assert!(!oracle_keyset_column_supported(&tz));
        assert!(page_column_expression(&tz).contains("TO_CHAR"));
        assert!(!is_comparable(&tz));
        tz.filter_type = "TIMESTAMP(6) WITH LOCAL TIME ZONE".into();
        assert!(oracle_keyset_column_supported(&tz));
    }
}
