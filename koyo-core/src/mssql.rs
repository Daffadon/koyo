use crate::common::{
    self, MAX_RESULT_SETS, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT, TableMeta,
};
use crate::models::{
    ApplySummary, ColumnCatalogEntry, ColumnInfo, ConnectionProfile, FilterKind, ForeignKeyInfo,
    GridChange, MetadataGroup, MetadataItem, QueryOutput, QueryResultSet, SchemaObject,
    SchemaObjectKind, SslMode, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};
use std::collections::BTreeMap;
use tiberius::time::{Date, DateTime, DateTime2, DateTimeOffset, SmallDateTime, Time};
use tiberius::{Client, ColumnData, Config, EncryptionLevel, Query, QueryItem};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

pub type MssqlClient = Client<Compat<TcpStream>>;

pub struct MssqlSession {
    pub client: MssqlClient,
    pub spid: i16,
}

pub async fn connect(
    profile: &ConnectionProfile,
    password: &str,
) -> Result<(MssqlSession, String, String, Config), String> {
    let mut config = Config::default();
    config.host(profile.host.trim());
    config.port(profile.port);
    config.database(profile.database.trim());
    config.authentication(tiberius::AuthMethod::sql_server(
        profile.username.trim(),
        password,
    ));
    config.application_name("Koyo SQL Server");
    config.encryption(if profile.ssl_mode == SslMode::VerifyFull {
        EncryptionLevel::Required
    } else {
        EncryptionLevel::NotSupported
    });
    // Koyo cancels long statements explicitly; the driver's 30s deadline
    // leaves the connection desynchronized after expiry.
    config.command_timeout(None);
    let mut client = open_client(config.clone()).await?;
    let row = client
        .query(
            "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)),
                    SUSER_SNAME(), @@SPID",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_row()
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "SQL Server returned no connection details.".to_string())?;
    let server_version = row.get::<&str, _>(0).unwrap_or("unknown").to_string();
    let current_user = row
        .get::<&str, _>(1)
        .unwrap_or(profile.username.as_str())
        .to_string();
    let spid = row
        .get::<i16, _>(2)
        .ok_or_else(|| "Could not read SQL Server session id.".to_string())?;
    Ok((
        MssqlSession { client, spid },
        server_version,
        current_user,
        config,
    ))
}

pub async fn ping(session: &mut MssqlSession) -> Result<(), String> {
    session
        .client
        .query("SELECT 1", &[])
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub async fn list_tables(session: &mut MssqlSession) -> Result<Vec<TableSummary>, String> {
    let rows = session
        .client
        .query(
            "SELECT s.name, t.name,
                    CASE WHEN EXISTS (
                        SELECT 1 FROM sys.indexes i
                        WHERE i.object_id = t.object_id AND i.is_primary_key = 1
                    ) THEN 1 ELSE 0 END
             FROM sys.tables t
             JOIN sys.schemas s ON s.schema_id = t.schema_id
             WHERE t.is_ms_shipped = 0
             ORDER BY s.name, t.name",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            Ok(TableSummary {
                schema: row
                    .get::<&str, _>(0)
                    .ok_or_else(|| "SQL Server returned a NULL schema name.".to_string())?
                    .to_string(),
                name: row
                    .get::<&str, _>(1)
                    .ok_or_else(|| "SQL Server returned a NULL table name.".to_string())?
                    .to_string(),
                editable: row.get::<i32, _>(2).unwrap_or(0) != 0,
            })
        })
        .collect()
}

pub async fn list_columns(session: &mut MssqlSession) -> Result<Vec<ColumnCatalogEntry>, String> {
    let rows = session
        .client
        .query(
            "SELECT s.name, o.name, c.name, COALESCE(sty.name, ty.name),
                    c.max_length, c.precision, c.scale, c.is_nullable,
                    CASE WHEN pk.column_id IS NULL THEN 0 ELSE 1 END
             FROM sys.columns c
             JOIN sys.objects o ON c.object_id = o.object_id
             JOIN sys.schemas s ON o.schema_id = s.schema_id
             JOIN sys.types ty ON ty.user_type_id = c.user_type_id
             LEFT JOIN sys.types sty ON sty.user_type_id = ty.system_type_id
             LEFT JOIN (
                 SELECT ic.object_id, ic.column_id
                 FROM sys.index_columns ic
                 JOIN sys.indexes i
                   ON i.object_id = ic.object_id AND i.index_id = ic.index_id
                 WHERE i.is_primary_key = 1
             ) pk ON pk.object_id = c.object_id AND pk.column_id = c.column_id
             WHERE o.type IN ('U', 'V') AND o.is_ms_shipped = 0
             ORDER BY s.name, o.name, c.column_id",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            let base_type = row.get::<&str, _>(3).unwrap_or("unknown").to_string();
            let data_type = display_type(
                &base_type,
                row.get::<i16, _>(4).unwrap_or(0),
                row.get::<u8, _>(5).unwrap_or(0),
                row.get::<u8, _>(6).unwrap_or(0),
            );
            let primary_key = row.get::<i32, _>(8).unwrap_or(0) != 0;
            Ok(ColumnCatalogEntry {
                schema: row
                    .get::<&str, _>(0)
                    .ok_or_else(|| "SQL Server returned a NULL schema name.".to_string())?
                    .to_string(),
                table: row
                    .get::<&str, _>(1)
                    .ok_or_else(|| "SQL Server returned a NULL table name.".to_string())?
                    .to_string(),
                column: row
                    .get::<&str, _>(2)
                    .ok_or_else(|| "SQL Server returned a NULL column name.".to_string())?
                    .to_string(),
                data_type,
                nullable: row.get::<bool, _>(7).unwrap_or(false) && !primary_key,
                primary_key,
            })
        })
        .collect()
}

pub async fn list_schema_objects(session: &mut MssqlSession) -> Result<Vec<SchemaObject>, String> {
    let rows = session
        .client
        .query(
            "SELECT s.name, t.name, CAST('table' AS nvarchar(16))
             FROM sys.tables t
             JOIN sys.schemas s ON s.schema_id = t.schema_id
             WHERE t.is_ms_shipped = 0
             UNION ALL
             SELECT s.name, v.name, CAST('view' AS nvarchar(16))
             FROM sys.views v
             JOIN sys.schemas s ON s.schema_id = v.schema_id
             WHERE v.is_ms_shipped = 0
             UNION ALL
             SELECT s.name, o.name, CAST('function' AS nvarchar(16))
             FROM sys.objects o
             JOIN sys.schemas s ON s.schema_id = o.schema_id
             WHERE o.type IN ('FN', 'IF', 'TF') AND o.is_ms_shipped = 0
             UNION ALL
             SELECT s.name, tr.name, CAST('trigger' AS nvarchar(16))
             FROM sys.triggers tr
             JOIN sys.objects o ON o.object_id = tr.parent_id
             JOIN sys.schemas s ON s.schema_id = o.schema_id
             WHERE tr.is_ms_shipped = 0 AND tr.parent_class = 1
             ORDER BY 1, 2, 3",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    rows.into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            let kind = mssql_string(&row, 2)?;
            Ok(SchemaObject {
                schema: mssql_string(&row, 0)?,
                name: mssql_string(&row, 1)?,
                kind: match kind.as_str() {
                    "table" => SchemaObjectKind::Table,
                    "view" => SchemaObjectKind::View,
                    "function" => SchemaObjectKind::Function,
                    "trigger" => SchemaObjectKind::Trigger,
                    other => return Err(format!("Unexpected SQL Server object type: {other}")),
                },
            })
        })
        .collect()
}

pub async fn list_foreign_keys(
    session: &mut MssqlSession,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let mut query = Query::new(
        "SELECT ps.name, pt.name, pc.name,
                rs.name, rt.name, rc.name,
                fk.name
         FROM sys.foreign_keys fk
         JOIN sys.foreign_key_columns fkc
           ON fkc.constraint_object_id = fk.object_id
         JOIN sys.tables pt ON pt.object_id = fkc.parent_object_id
         JOIN sys.schemas ps ON ps.schema_id = pt.schema_id
         JOIN sys.columns pc
           ON pc.object_id = fkc.parent_object_id
          AND pc.column_id = fkc.parent_column_id
         JOIN sys.tables rt ON rt.object_id = fkc.referenced_object_id
         JOIN sys.schemas rs ON rs.schema_id = rt.schema_id
         JOIN sys.columns rc
           ON rc.object_id = fkc.referenced_object_id
          AND rc.column_id = fkc.referenced_column_id
         WHERE (ps.name = @P1 AND pt.name = @P2)
            OR (rs.name = @P3 AND rt.name = @P4)
         ORDER BY ps.name, pt.name, fk.name, fkc.constraint_column_id",
    );
    query.bind(schema);
    query.bind(table);
    query.bind(schema);
    query.bind(table);
    let results = query
        .query(&mut session.client)
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    results
        .into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            Ok(ForeignKeyInfo {
                schema: mssql_string(&row, 0)?,
                table: mssql_string(&row, 1)?,
                column: mssql_string(&row, 2)?,
                referenced_schema: mssql_string(&row, 3)?,
                referenced_table: mssql_string(&row, 4)?,
                referenced_column: mssql_string(&row, 5)?,
                constraint_name: mssql_string(&row, 6)?,
            })
        })
        .collect()
}

fn mssql_string(row: &tiberius::Row, index: usize) -> Result<String, String> {
    row.get::<&str, _>(index)
        .ok_or_else(|| "SQL Server returned a NULL metadata value.".to_string())
        .map(str::to_string)
}

pub async fn list_all_foreign_keys(
    session: &mut MssqlSession,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let query = Query::new(
        "SELECT ps.name, pt.name, pc.name,
                rs.name, rt.name, rc.name,
                fk.name
         FROM sys.foreign_keys fk
         JOIN sys.foreign_key_columns fkc
           ON fkc.constraint_object_id = fk.object_id
         JOIN sys.tables pt ON pt.object_id = fkc.parent_object_id
         JOIN sys.schemas ps ON ps.schema_id = pt.schema_id
         JOIN sys.columns pc
           ON pc.object_id = fkc.parent_object_id
          AND pc.column_id = fkc.parent_column_id
         JOIN sys.tables rt ON rt.object_id = fkc.referenced_object_id
         JOIN sys.schemas rs ON rs.schema_id = rt.schema_id
         JOIN sys.columns rc
           ON rc.object_id = fkc.referenced_object_id
          AND rc.column_id = fkc.referenced_column_id
         WHERE fk.is_ms_shipped = 0
         ORDER BY ps.name, pt.name, fk.name, fkc.constraint_column_id",
    );
    let results = query
        .query(&mut session.client)
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    results
        .into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            Ok(ForeignKeyInfo {
                schema: mssql_string(&row, 0)?,
                table: mssql_string(&row, 1)?,
                column: mssql_string(&row, 2)?,
                referenced_schema: mssql_string(&row, 3)?,
                referenced_table: mssql_string(&row, 4)?,
                referenced_column: mssql_string(&row, 5)?,
                constraint_name: mssql_string(&row, 6)?,
            })
        })
        .collect()
}

pub async fn list_indexes(
    session: &mut MssqlSession,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    let mut query = Query::new(
        "SELECT i.name, c.name, i.is_unique, i.is_primary_key
         FROM sys.indexes i
         JOIN sys.tables t ON t.object_id = i.object_id
         JOIN sys.schemas s ON s.schema_id = t.schema_id
         JOIN sys.index_columns ic
           ON ic.object_id = i.object_id AND ic.index_id = i.index_id
         JOIN sys.columns c
           ON c.object_id = ic.object_id AND c.column_id = ic.column_id
         WHERE s.name = @P1 AND t.name = @P2 AND ic.is_included_column = 0
         ORDER BY i.name, ic.key_ordinal",
    );
    query.bind(schema);
    query.bind(table);
    let results = query
        .query(&mut session.client)
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    let mut indexes: Vec<TableIndexInfo> = Vec::new();
    for row in results.into_iter().next().unwrap_or_default() {
        let name = mssql_string(&row, 0)?;
        let column = mssql_string(&row, 1)?;
        let unique = row.get::<bool, _>(2).unwrap_or(false);
        let primary = row.get::<bool, _>(3).unwrap_or(false);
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
}

pub async fn list_database_metadata(
    session: &mut MssqlSession,
) -> Result<Vec<MetadataGroup>, String> {
    let mut groups = Vec::new();

    let rows = session
        .client
        .query(
            "SELECT TOP (200) name, type_desc, is_disabled
             FROM sys.server_principals
             WHERE type IN ('S', 'U', 'G') AND name NOT LIKE '##%'
             ORDER BY name",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    let items = rows
        .into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            let disabled = row.get::<bool, _>(2).unwrap_or(false);
            Ok(MetadataItem {
                name: mssql_string(&row, 0)?,
                detail: format!(
                    "{}, {}",
                    mssql_string(&row, 1)?,
                    if disabled { "disabled" } else { "enabled" }
                ),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !items.is_empty() {
        groups.push(MetadataGroup {
            name: "Logins".into(),
            items,
        });
    }

    let rows = session
        .client
        .query(
            "SELECT f.name, f.type_desc, COUNT(df.file_id)
             FROM sys.filegroups f
             LEFT JOIN sys.database_files df
               ON df.data_space_id = f.data_space_id
             GROUP BY f.name, f.type_desc
             ORDER BY f.name",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    let items = rows
        .into_iter()
        .next()
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            Ok(MetadataItem {
                name: mssql_string(&row, 0)?,
                detail: format!(
                    "{}, {} file(s)",
                    mssql_string(&row, 1)?,
                    row.get::<i32, _>(2).unwrap_or(0)
                ),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    if !items.is_empty() {
        groups.push(MetadataGroup {
            name: "Storage".into(),
            items,
        });
    }

    let row = session
        .client
        .query(
            "SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(128)),
                    CAST(SERVERPROPERTY('Edition') AS nvarchar(128)),
                    CAST(SERVERPROPERTY('Collation') AS nvarchar(128)),
                    DB_NAME(), SUSER_SNAME()",
            &[],
        )
        .await
        .map_err(|error| error.to_string())?
        .into_row()
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "SQL Server returned no server details.".to_string())?;
    groups.push(MetadataGroup {
        name: "System Info".into(),
        items: vec![
            MetadataItem {
                name: "Version".into(),
                detail: mssql_string(&row, 0)?,
            },
            MetadataItem {
                name: "Edition".into(),
                detail: mssql_string(&row, 1)?,
            },
            MetadataItem {
                name: "Collation".into(),
                detail: mssql_string(&row, 2)?,
            },
            MetadataItem {
                name: "Database".into(),
                detail: mssql_string(&row, 3)?,
            },
            MetadataItem {
                name: "Login".into(),
                detail: mssql_string(&row, 4)?,
            },
        ],
    });

    Ok(groups)
}

#[cfg(test)]
pub async fn load_page(
    session: &mut MssqlSession,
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
    session: &mut MssqlSession,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    let meta = load_meta(&mut session.client, schema, table).await?;
    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let selected = meta
        .columns
        .iter()
        .map(page_display_expression)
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
    let mut count_sql = format!("SELECT COUNT_BIG(*) FROM {}", quote_relation(schema, table));
    if let Some(predicate) = &filter_predicate {
        count_sql.push_str(" WHERE ");
        count_sql.push_str(predicate);
    }
    let total_rows = if count_total {
        let mut count_query = Query::new(count_sql);
        for value in &params {
            count_query.bind(value.as_deref());
        }
        let count_row = count_query
            .query(&mut session.client)
            .await
            .map_err(|error| error.to_string())?
            .into_row()
            .await
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "SQL Server returned no row count.".to_string())?;
        Some(
            count_row
                .get::<i64, _>(0)
                .ok_or_else(|| "SQL Server returned an invalid row count.".to_string())?
                .max(0) as u64,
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
                bind: |params: &mut Vec<Option<String>>, value: &str| {
                    params.push(Some(value.to_string()));
                    format!("@P{}", params.len())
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
    let fetch_offset = if keyset_active { 0 } else { offset };
    sql.push_str(&format!(
        " ORDER BY {order} OFFSET {fetch_offset} ROWS FETCH NEXT {} ROWS ONLY",
        limit + 1
    ));

    let mut query = Query::new(sql);
    for value in &params {
        query.bind(value.as_deref());
    }
    let results = query
        .query(&mut session.client)
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    let mut page_rows = Vec::with_capacity(results.first().map_or(0, Vec::len));
    let mut budget = QueryBudget::new();
    for row in results.into_iter().next().unwrap_or_default() {
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for (_, value) in row.cells() {
            let value = column_text(value);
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
    session: &mut MssqlSession,
    schema: &str,
    table: &str,
    changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    if has_open_transaction(session).await? {
        return Err(
            "Commit or roll back the SQL tab's transaction before applying grid edits.".into(),
        );
    }
    let meta = load_meta(&mut session.client, schema, table).await?;
    if !meta.editable() {
        return Err("Grid editing requires a table with a primary key.".into());
    }
    session
        .client
        .begin_transaction()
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
                let _ = session.client.rollback_transaction().await;
                return Err(error);
            }
        };
        let mut query = Query::new(sql);
        for value in &params {
            query.bind(value.as_deref());
        }
        match query.execute(&mut session.client).await {
            Ok(result) => {
                let count = result.rows_affected().last().copied().unwrap_or(0);
                if let Err(error) = common::ensure_one_row(count) {
                    let _ = session.client.rollback_transaction().await;
                    return Err(error);
                }
                applied += 1;
            }
            Err(error) => {
                let _ = session.client.rollback_transaction().await;
                return Err(error.to_string());
            }
        }
    }
    session
        .client
        .commit_transaction()
        .await
        .map_err(|error| format!("COMMIT_OUTCOME_UNKNOWN: {error}"))?;
    Ok(ApplySummary { applied })
}

pub async fn run_sql(session: &mut MssqlSession, sql: &str) -> Result<QueryOutput, String> {
    let mut stream = session
        .client
        .simple_query(sql)
        .await
        .map_err(|error| error.to_string())?;
    let mut result_sets: Vec<QueryResultSet> = Vec::new();
    let mut budget = QueryBudget::new();
    let mut truncated = false;
    while let Some(item) = futures_util::TryStreamExt::try_next(&mut stream)
        .await
        .map_err(|error| error.to_string())?
    {
        match item {
            QueryItem::Metadata(metadata) => {
                let index = metadata.result_index();
                if index >= MAX_RESULT_SETS {
                    truncated = true;
                    continue;
                }
                while result_sets.len() <= index {
                    result_sets.push(QueryResultSet {
                        columns: Vec::new(),
                        rows: Vec::new(),
                    });
                }
                result_sets[index] = QueryResultSet {
                    columns: metadata
                        .columns()
                        .iter()
                        .map(|column| budget.column(column.name().to_string()))
                        .collect(),
                    rows: Vec::new(),
                };
            }
            QueryItem::Row(row) => {
                let index = row.result_index();
                if index >= MAX_RESULT_SETS {
                    truncated = true;
                    continue;
                }
                while result_sets.len() <= index {
                    result_sets.push(QueryResultSet {
                        columns: row
                            .columns()
                            .iter()
                            .map(|column| budget.column(column.name().to_string()))
                            .collect(),
                        rows: Vec::new(),
                    });
                }
                let result = &mut result_sets[index];
                if result.rows.len() >= QUERY_ROW_LIMIT || budget.exhausted() {
                    truncated = true;
                    // Tiberius has no Drop-based cancellation. Keep reading
                    // and discard rows so the TDS stream reaches DONE and the
                    // connection stays usable for the next statement.
                    continue;
                }
                let mut values = Vec::new();
                for (_, value) in row.cells() {
                    values.push(budget.cell(column_text(value)));
                }
                result.rows.push(values);
            }
        }
    }
    drop(stream);

    let affected_rows = if result_sets.is_empty() {
        let mut affected = Vec::new();
        if let Ok(stream) = session.client.query("SELECT @@ROWCOUNT", &[]).await {
            if let Ok(Some(row)) = stream.into_row().await {
                if let Some(count) = row.get::<i32, _>(0).filter(|count| *count > 0) {
                    affected.push(count as u64);
                }
            }
        }
        affected
    } else {
        Vec::new()
    };
    Ok(QueryOutput {
        result_sets,
        affected_rows,
        truncated: truncated || budget.truncated(),
    })
}

pub(crate) async fn has_open_transaction(session: &mut MssqlSession) -> Result<bool, String> {
    let value = session
        .client
        .query("SELECT @@TRANCOUNT", &[])
        .await
        .map_err(|error| error.to_string())?
        .into_row()
        .await
        .map_err(|error| error.to_string())?
        .and_then(|row| row.get::<i32, _>(0))
        .unwrap_or(0);
    Ok(value > 0)
}

pub async fn cancel_query(config: &Config, spid: i16) -> Result<(), String> {
    let mut client = open_client(config.clone()).await?;
    client
        .simple_query(format!("KILL {spid}"))
        .await
        .map_err(|error| format!("Could not cancel SQL Server query: {error}"))?
        .into_results()
        .await
        .map_err(|error| format!("Could not cancel SQL Server query: {error}"))?;
    Ok(())
}

async fn open_client(config: Config) -> Result<MssqlClient, String> {
    let tcp = TcpStream::connect(config.get_addr())
        .await
        .map_err(|error| format!("SQL Server connection failed: {error}"))?;
    tcp.set_nodelay(true)
        .map_err(|error| format!("Could not configure SQL Server socket: {error}"))?;
    Client::connect(config, tcp.compat_write())
        .await
        .map_err(|error| format!("SQL Server connection failed: {error}"))
}

async fn load_meta(
    client: &mut MssqlClient,
    schema: &str,
    table: &str,
) -> Result<TableMeta, String> {
    let mut query = Query::new(
        "SELECT c.name, COALESCE(sty.name, ty.name), c.max_length, c.precision, c.scale,
                c.is_nullable, CASE WHEN pk.column_id IS NULL THEN 0 ELSE 1 END,
                c.is_computed, c.is_identity
         FROM sys.columns c
         JOIN sys.types ty ON ty.user_type_id = c.user_type_id
         LEFT JOIN sys.types sty ON sty.user_type_id = ty.system_type_id
         JOIN sys.objects t ON t.object_id = c.object_id AND t.type IN ('U', 'V')
         JOIN sys.schemas s ON s.schema_id = t.schema_id
         LEFT JOIN (
             SELECT ic.object_id, ic.column_id
             FROM sys.index_columns ic
             JOIN sys.indexes i ON i.object_id = ic.object_id AND i.index_id = ic.index_id
             WHERE i.is_primary_key = 1
         ) pk ON pk.object_id = c.object_id AND pk.column_id = c.column_id
         WHERE s.name = @P1 AND t.name = @P2
         ORDER BY c.column_id",
    );
    query.bind(schema);
    query.bind(table);
    let results = query
        .query(client)
        .await
        .map_err(|error| error.to_string())?
        .into_results()
        .await
        .map_err(|error| error.to_string())?;
    let rows = results.into_iter().next().unwrap_or_default();
    if rows.is_empty() {
        return Err("Table has no visible columns.".into());
    }
    let columns = rows
        .into_iter()
        .map(|row| {
            let base_type = row
                .get::<&str, _>(1)
                .ok_or_else(|| "SQL Server returned a NULL column type.".to_string())?
                .to_string();
            let is_rowversion = matches!(base_type.as_str(), "timestamp" | "rowversion");
            let data_type = display_type(
                &base_type,
                row.get::<i16, _>(2).unwrap_or(0),
                row.get::<u8, _>(3).unwrap_or(0),
                row.get::<u8, _>(4).unwrap_or(0),
            );
            Ok(ColumnInfo {
                name: row
                    .get::<&str, _>(0)
                    .ok_or_else(|| "SQL Server returned a NULL column name.".to_string())?
                    .to_string(),
                data_type,
                filter_type: base_type.clone(),
                filter_kind: if is_rowversion
                    || matches!(base_type.as_str(), "text" | "ntext" | "xml")
                {
                    // Legacy LOBs and XML cannot use comparison operators in
                    // SQL Server; expose only NULL filters for them.
                    FilterKind::Other
                } else {
                    common::filter_kind(&base_type)
                },
                sortable: !matches!(
                    base_type.as_str(),
                    "text" | "ntext" | "image" | "xml" | "geography" | "geometry"
                ),
                nullable: row.get::<bool, _>(5).unwrap_or(false),
                primary_key: row.get::<i32, _>(6).unwrap_or(0) != 0,
                generated: row.get::<bool, _>(7).unwrap_or(false) || is_rowversion,
                identity: row.get::<bool, _>(8).unwrap_or(false),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    Ok(TableMeta::new(columns, None))
}

fn display_type(base_type: &str, max_length: i16, precision: u8, scale: u8) -> String {
    match base_type {
        "nvarchar" | "nchar" => {
            if max_length == -1 {
                format!("{base_type}(max)")
            } else {
                format!("{base_type}({})", i32::from(max_length) / 2)
            }
        }
        "varchar" | "char" | "varbinary" | "binary" => {
            if max_length == -1 {
                format!("{base_type}(max)")
            } else {
                format!("{base_type}({max_length})")
            }
        }
        "decimal" | "numeric" => format!("{base_type}({precision},{scale})"),
        "datetime2" | "time" | "datetimeoffset" => {
            format!("{base_type}({scale})")
        }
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
                format!("@P{}", params.len())
            },
            contains: |identifier: &str, placeholder: &str| {
                format!(
                    "CHARINDEX(LOWER({placeholder}), LOWER(CONVERT(nvarchar(max), {identifier}))) > 0"
                )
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
) -> Result<(String, Vec<Option<String>>), String> {
    let mut names = Vec::with_capacity(values.len());
    let mut placeholders = Vec::with_capacity(values.len());
    let mut params = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = common::find_column(&meta.columns, &name)?;
        common::ensure_writable(column)?;
        names.push(quote_identifier(&name));
        let placeholder = format!("@P{}", params.len() + 1);
        let (expr, bound) = binary_assignment(column, value, &placeholder)?;
        placeholders.push(expr);
        params.push(bound);
    }
    if names.is_empty() {
        return Ok((
            format!(
                "INSERT INTO {} DEFAULT VALUES",
                quote_relation(schema, table)
            ),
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
) -> Result<(String, Vec<Option<String>>), String> {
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
        let placeholder = format!("@P{}", params.len() + 1);
        let (expr, bound) = binary_assignment(column, value, &placeholder)?;
        assignments.push(format!("{} = {expr}", quote_identifier(&name)));
        params.push(bound);
    }
    let predicate = original_predicate(meta, &original, truncated, &mut params)?;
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
) -> Result<(String, Vec<Option<String>>), String> {
    if original.len() != meta.columns.len() {
        return Err("The table shape changed. Reload before retrying.".into());
    }
    let mut params = Vec::with_capacity(original.len());
    let predicate = original_predicate(meta, &original, truncated, &mut params)?;
    Ok((
        format!(
            "DELETE FROM {} WHERE {predicate}",
            quote_relation(schema, table)
        ),
        params,
    ))
}

fn page_display_expression(column: &ColumnInfo) -> String {
    let expression = display_expression(column);
    let limit = common::MAX_CELL_CHARS;
    format!(
        "CASE WHEN LEN({expression}) > {limit} THEN LEFT({expression}, {limit}) + ' [truncated]' ELSE {expression} END"
    )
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
        .filter(|(index, (_, _))| !truncated.get(*index).copied().unwrap_or(false))
        .map(|(_, (column, value))| {
            params.push(value.clone());
            let placeholder = format!("@P{}", params.len());
            let expression = display_expression(column);
            let declared = column.filter_type.to_ascii_lowercase();
            let expression =
                if declared.contains("char") || matches!(declared.as_str(), "text" | "ntext") {
                    format!("{expression} COLLATE Latin1_General_100_BIN2")
                } else {
                    expression
                };
            format!(
                "({expression} = {placeholder} OR ({expression} IS NULL AND {placeholder} IS NULL))"
            )
        })
        .collect::<Vec<_>>();
    if predicates.is_empty() {
        return Err("Row cannot be matched because all comparable columns were truncated.".into());
    }
    Ok(predicates.join(" AND "))
}

fn is_binary(column: &ColumnInfo) -> bool {
    let declared = column.filter_type.to_ascii_lowercase();
    declared.contains("binary") || matches!(declared.as_str(), "image" | "timestamp" | "rowversion")
}

fn binary_assignment(
    column: &ColumnInfo,
    value: Option<String>,
    placeholder: &str,
) -> Result<(String, Option<String>), String> {
    if !is_binary(column) {
        return Ok((placeholder.to_string(), value));
    }
    match common::ensure_binary_hex(&value)? {
        Some(hex) => Ok((
            format!("CONVERT(varbinary(max), {placeholder}, 2)"),
            Some(hex.to_string()),
        )),
        None => Ok((placeholder.to_string(), None)),
    }
}

fn display_expression(column: &ColumnInfo) -> String {
    let identifier = quote_identifier(&column.name);
    if matches!(column.filter_type.as_str(), "float" | "real") {
        format!("CONVERT(nvarchar(max), {identifier}, 3)")
    } else if matches!(column.filter_type.as_str(), "geography" | "geometry") {
        format!("CONVERT(nvarchar(max), {identifier}.STAsText())")
    } else if column.filter_type.eq_ignore_ascii_case("image") {
        format!("CONVERT(nvarchar(max), CONVERT(varbinary(max), {identifier}), 2)")
    } else if is_binary(column) {
        format!("CONVERT(nvarchar(max), {identifier}, 2)")
    } else if matches!(
        column.filter_type.as_str(),
        "date" | "datetime" | "datetime2" | "smalldatetime" | "datetimeoffset" | "time"
    ) {
        format!("CONVERT(nvarchar(max), {identifier}, 126)")
    } else {
        format!("CONVERT(nvarchar(max), {identifier})")
    }
}

fn column_text(value: &ColumnData<'_>) -> Option<String> {
    match value {
        ColumnData::U8(value) => value.map(|value| value.to_string()),
        ColumnData::I16(value) => value.map(|value| value.to_string()),
        ColumnData::I32(value) => value.map(|value| value.to_string()),
        ColumnData::I64(value) => value.map(|value| value.to_string()),
        ColumnData::F32(value) => value.map(|value| value.to_string()),
        ColumnData::F64(value) => value.map(|value| value.to_string()),
        ColumnData::Bit(value) => value.map(|value| value.to_string()),
        ColumnData::String(value) => value.as_ref().map(|value| value.to_string()),
        ColumnData::Guid(value) => value.map(|value| value.to_string()),
        ColumnData::Binary(value) => value.as_ref().map(|value| common::hex_encode(value)),
        ColumnData::Numeric(value) => value.map(|value| value.to_string()),
        ColumnData::Xml(value) => value.as_ref().map(|value| value.to_string()),
        ColumnData::DateTime(value) => value.map(datetime_text),
        ColumnData::SmallDateTime(value) => value.map(small_datetime_text),
        ColumnData::Time(value) => value.map(time_text),
        ColumnData::Date(value) => value.map(date_text),
        ColumnData::DateTime2(value) => value.map(datetime2_text),
        ColumnData::DateTimeOffset(value) => value.map(datetime_offset_text),
    }
}

fn datetime_text(value: DateTime) -> String {
    let date = NaiveDate::from_ymd_opt(1900, 1, 1)
        .expect("valid base date")
        .checked_add_signed(TimeDelta::days(i64::from(value.days())))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1900, 1, 1).expect("valid base date"));
    let seconds = value.seconds_fragments() / 300;
    let millis = ((value.seconds_fragments() % 300) as f64 / 300.0 * 1000.0).round() as u32;
    format!(
        "{} {:02}:{:02}:{:02}.{:03}",
        date.format("%Y-%m-%d"),
        seconds / 3600,
        (seconds % 3600) / 60,
        seconds % 60,
        millis
    )
}

fn small_datetime_text(value: SmallDateTime) -> String {
    let date = NaiveDate::from_ymd_opt(1900, 1, 1)
        .expect("valid base date")
        .checked_add_signed(TimeDelta::days(i64::from(value.days())))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1900, 1, 1).expect("valid base date"));
    let minutes = u32::from(value.seconds_fragments());
    format!(
        "{} {:02}:{:02}:00",
        date.format("%Y-%m-%d"),
        minutes / 60,
        minutes % 60
    )
}

fn date_naive(value: Date) -> NaiveDate {
    NaiveDate::from_ymd_opt(1, 1, 1)
        .expect("valid base date")
        .checked_add_signed(TimeDelta::days(i64::from(value.days())))
        .unwrap_or_else(|| NaiveDate::from_ymd_opt(1, 1, 1).expect("valid base date"))
}

fn date_text(value: Date) -> String {
    date_naive(value).format("%Y-%m-%d").to_string()
}

fn time_nanos(value: Time) -> u128 {
    let divisor = 10u128.saturating_pow(u32::from(value.scale()));
    if divisor == 0 {
        0
    } else {
        u128::from(value.increments()) * 1_000_000_000 / divisor
    }
}

fn time_text(value: Time) -> String {
    let total_nanos = time_nanos(value);
    let total_seconds = total_nanos / 1_000_000_000;
    let nanos = total_nanos % 1_000_000_000;
    format!(
        "{:02}:{:02}:{:02}.{:07}",
        total_seconds / 3600,
        (total_seconds % 3600) / 60,
        total_seconds % 60,
        nanos / 100
    )
}

fn datetime2_text(value: DateTime2) -> String {
    format!("{} {}", date_text(value.date()), time_text(value.time()))
}

fn datetime_offset_text(value: DateTimeOffset) -> String {
    let dt2 = value.datetime2();
    let total_nanos = time_nanos(dt2.time()).min(86_399_999_999_999) as i64;
    let utc = NaiveDateTime::new(
        date_naive(dt2.date()),
        NaiveTime::from_hms_opt(0, 0, 0).expect("valid midnight")
            + TimeDelta::nanoseconds(total_nanos),
    );
    let offset = value.offset();
    let local = utc
        .checked_add_signed(TimeDelta::minutes(i64::from(offset)))
        .unwrap_or(utc);
    let sign = if offset < 0 { '-' } else { '+' };
    let abs = offset.unsigned_abs();
    format!(
        "{}.{:07} {}{:02}:{:02}",
        local.format("%Y-%m-%d %H:%M:%S"),
        local.and_utc().timestamp_subsec_nanos() / 100,
        sign,
        abs / 60,
        abs % 60
    )
}

fn quote_relation(schema: &str, table: &str) -> String {
    common::quote_relation(schema, table, quote_identifier)
}

fn quote_identifier(identifier: &str) -> String {
    common::quote_mssql_identifier(identifier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{Engine, FilterConnector, FilterOperator, GridChange, SchemaObjectKind};
    use std::collections::BTreeMap;

    #[tokio::test]
    #[ignore]
    async fn mssql_workflow() {
        let profile = ConnectionProfile {
            id: uuid::Uuid::new_v4(),
            name: "mssql test".into(),
            group: String::new(),
            engine: Engine::SqlServer,
            host: std::env::var("KOYO_TEST_DB_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: std::env::var("KOYO_TEST_MSSQL_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(1433),
            database: "koyo".into(),
            username: "sa".into(),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        let (mut session, _version, _user, _config) =
            connect(&profile, "Koyo!Passw0rd").await.expect("connect");
        ping(&mut session).await.expect("ping");

        let tables = list_tables(&mut session).await.expect("list tables");
        assert!(
            tables
                .iter()
                .any(|table| table.schema == "dbo" && table.name == "users")
        );

        let objects = list_schema_objects(&mut session)
            .await
            .expect("list schema objects");
        assert!(objects.iter().any(|object| object.schema == "dbo"
            && object.name == "users"
            && object.kind == SchemaObjectKind::Table));
        let keys = list_foreign_keys(&mut session, "dbo", "users")
            .await
            .expect("list foreign keys");
        assert!(
            keys.iter()
                .all(|key| key.schema == "dbo" && key.table == "users")
        );

        let indexes = list_indexes(&mut session, "dbo", "users")
            .await
            .expect("list indexes");
        assert!(indexes.iter().any(|index| index.primary));

        let groups = list_database_metadata(&mut session)
            .await
            .expect("list database metadata");
        assert!(groups.iter().any(|group| group.name == "System Info"));
        assert!(groups.iter().any(|group| group.name == "Storage"));
        assert!(groups.iter().any(|group| group.name == "Logins"));
        assert!(!groups.iter().any(|group| group.name == "Schemas"));
        assert!(groups.iter().all(|group| !group.items.is_empty()));

        run_sql(
            &mut session,
            "DELETE FROM dbo.users WHERE email LIKE N'new-%@example.com'",
        )
        .await
        .expect("cleanup");
        let page = load_page(&mut session, "dbo", "users", 0, 100, &[], None, true)
            .await
            .expect("page");
        assert!(page.editable);
        let initial_rows = page.rows.len();
        assert!(initial_rows >= 2);
        let filtered = load_page(
            &mut session,
            "dbo",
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
            "dbo",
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
            "dbo",
            "users",
            0,
            100,
            &[TableFilter {
                connector: FilterConnector::And,
                column: "created_at".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("2000-01-01T00:00:00".into()),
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
            &mut session,
            "dbo",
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

        let page = load_page(&mut session, "dbo", "users", 0, 100, &[], None, true)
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
            "dbo",
            "users",
            vec![GridChange::Update {
                key: new_row.key.clone(),
                version: String::new(),
                values: BTreeMap::from([
                    ("name".into(), Some("Renamed".into())),
                    ("created_at".into(), Some("2025-01-02T03:04:05".into())),
                ]),
                original: new_row.values.clone(),
                truncated: Vec::new(),
            }],
        )
        .await
        .expect("update");

        let page = load_page(&mut session, "dbo", "users", 0, 100, &[], None, true)
            .await
            .expect("page after update");
        let new_row = page
            .rows
            .iter()
            .find(|row| row.values[1].as_deref() == Some(inserted_email.as_str()))
            .cloned()
            .expect("updated row");
        assert_eq!(new_row.values[3].as_deref(), Some("2025-01-02T03:04:05"));
        apply_changes(
            &mut session,
            "dbo",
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

        let output = run_sql(&mut session, "SELECT COUNT(*) AS n FROM dbo.users")
            .await
            .expect("select");
        assert_eq!(
            output.result_sets[0].rows[0][0].as_deref(),
            Some(initial_rows.to_string().as_str())
        );
        let output = run_sql(
            &mut session,
            "UPDATE dbo.users SET name = name WHERE id = 1",
        )
        .await
        .expect("update through SQL");
        assert_eq!(output.affected_rows, vec![1]);

        let binary_table = format!("koyo_bin_{}", uuid::Uuid::new_v4().simple());
        run_sql(
            &mut session,
            &format!("CREATE TABLE dbo.{binary_table} (id INT PRIMARY KEY, payload VARBINARY(16))"),
        )
        .await
        .expect("create binary fixture");
        run_sql(
            &mut session,
            &format!("INSERT INTO dbo.{binary_table} VALUES (1, 0x00AA)"),
        )
        .await
        .expect("insert binary fixture");
        let binary_page = load_page(&mut session, "dbo", &binary_table, 0, 100, &[], None, true)
            .await
            .expect("load binary page");
        assert_eq!(binary_page.rows[0].values[1].as_deref(), Some("00AA"));
        apply_changes(
            &mut session,
            "dbo",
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
            &format!(
                "SELECT CONVERT(varchar(max), payload, 2) FROM dbo.{binary_table} WHERE id = 1"
            ),
        )
        .await
        .expect("read binary");
        assert_eq!(
            binary_output.result_sets[0].rows[0][0].as_deref(),
            Some("DEADBEEF")
        );
        run_sql(&mut session, &format!("DROP TABLE dbo.{binary_table}"))
            .await
            .expect("drop binary fixture");

        let output = run_sql(
            &mut session,
            "SELECT REPLICATE(CONVERT(varchar(max), 'x'), 1000000) AS value",
        )
        .await
        .expect("large select");
        assert!(output.truncated);
        let cell = output.result_sets[0].rows[0][0].as_deref().expect("cell");
        assert!(cell.ends_with(" [truncated]"));
        assert!(cell.len() <= common::MAX_CELL_CHARS + " [truncated]".len());

        run_sql(&mut session, "BEGIN TRANSACTION")
            .await
            .expect("begin");
        assert!(has_open_transaction(&mut session).await.expect("status"));
        let blocked = apply_changes(&mut session, "dbo", "users", Vec::new()).await;
        assert!(
            blocked
                .as_ref()
                .is_err_and(|error| error.contains("before applying grid edits")),
            "grid apply must not commit an open SQL transaction: {blocked:?}"
        );
        run_sql(&mut session, "ROLLBACK TRANSACTION")
            .await
            .expect("rollback");
        assert!(!has_open_transaction(&mut session).await.expect("status"));
    }
}

#[cfg(test)]
mod cancel_tests {
    use super::*;
    use crate::models::Engine;
    use std::time::Duration;

    #[tokio::test]
    #[ignore]
    async fn mssql_cancel_running_query() {
        let profile = ConnectionProfile {
            id: uuid::Uuid::new_v4(),
            name: "mssql cancel".into(),
            group: String::new(),
            engine: Engine::SqlServer,
            host: std::env::var("KOYO_TEST_DB_HOST").unwrap_or_else(|_| "127.0.0.1".into()),
            port: std::env::var("KOYO_TEST_MSSQL_PORT")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(11433),
            database: "koyo".into(),
            username: "sa".into(),
            ssl_mode: SslMode::Disable,
            sqlite_path: String::new(),
            color: String::new(),
            read_only: false,
        };
        let (mut session, _version, _user, config) =
            connect(&profile, "Koyo!Passw0rd").await.expect("connect");
        let spid = session.spid;
        let started = std::time::Instant::now();
        let task =
            tokio::spawn(async move { run_sql(&mut session, "WAITFOR DELAY '00:00:10'").await });
        tokio::time::sleep(Duration::from_millis(1000)).await;
        cancel_query(&config, spid).await.expect("cancel");
        let _ = task.await.expect("query task");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "cancelled query should return before the delay ends"
        );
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
        let predicate =
            original_predicate(&meta, &original, &[false, true], &mut params).expect("predicate");

        assert!(!predicate.contains("[secret]"));
        assert!(predicate.contains("[id]"));
        assert!(predicate.contains("COLLATE Latin1_General_100_BIN2"));
        assert_eq!(params.len(), 1);
    }

    #[test]
    fn rejects_truncated_primary_keys() {
        let meta = TableMeta::new(vec![column("id", true), column("secret", false)], None);
        let original = vec![Some("huge [truncated]".into()), Some("ok".into())];
        let mut params = Vec::new();
        assert!(original_predicate(&meta, &original, &[true, false], &mut params).is_err());
    }

    #[test]
    fn formats_smalldatetime_time_and_datetimeoffset_accurately() {
        let small = SmallDateTime::new(45655, 14 * 60 + 35);
        assert_eq!(small_datetime_text(small), "2024-12-31 14:35:00");

        let end_of_day = Time::new(86_399 * 10_000_000 + 9_999_999, 7);
        assert_eq!(time_text(end_of_day), "23:59:59.9999999");

        // 2025-01-01 23:30:00 UTC with +02:00 => 2025-01-02 01:30:00 +02:00
        let days = NaiveDate::from_ymd_opt(2025, 1, 1)
            .unwrap()
            .signed_duration_since(NaiveDate::from_ymd_opt(1, 1, 1).unwrap())
            .num_days() as u32;
        let utc_time = Time::new((23 * 3600 + 30 * 60) * 10_000_000, 7);
        let pos = DateTimeOffset::new(DateTime2::new(Date::new(days), utc_time), 120);
        assert_eq!(
            datetime_offset_text(pos),
            "2025-01-02 01:30:00.0000000 +02:00"
        );

        // 2025-01-01 01:00:00 UTC with -05:00 => 2024-12-31 20:00:00 -05:00
        let early = Time::new(3600 * 10_000_000, 7);
        let neg = DateTimeOffset::new(DateTime2::new(Date::new(days), early), -300);
        assert_eq!(
            datetime_offset_text(neg),
            "2024-12-31 20:00:00.0000000 -05:00"
        );
    }

    #[test]
    fn image_and_timestamp_display_expressions_convert_cleanly() {
        let mut img = column("pic", false);
        img.filter_type = "image".into();
        assert_eq!(
            display_expression(&img),
            "CONVERT(nvarchar(max), CONVERT(varbinary(max), [pic]), 2)"
        );

        let mut ts = column("rv", false);
        ts.filter_type = "timestamp".into();
        assert_eq!(display_expression(&ts), "CONVERT(nvarchar(max), [rv], 2)");
    }
}
