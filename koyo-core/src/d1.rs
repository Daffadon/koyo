//! Cloudflare D1 over the REST API.
//!
//! D1 is SQLite with no local connection: every statement is one HTTPS call.
//! Grid editing is intentionally disabled; browsing and SQL run read/write
//! statements through the same endpoint.

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::common::{QUERY_ROW_LIMIT, QueryBudget, quote_identifier};
use crate::models::{
    ColumnCatalogEntry, ColumnInfo, FilterConnector, FilterKind, FilterOperator, ForeignKeyInfo,
    GridChange, GridRow, MetadataGroup, MetadataItem, QueryOutput, QueryResultSet, SchemaObject,
    SchemaObjectKind, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
};

pub(crate) struct D1Session {
    account_id: String,
    database_id: String,
    token: String,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct ApiResponse {
    success: bool,
    result: Option<Vec<D1QueryResult>>,
    errors: Option<Vec<ApiError>>,
}

#[derive(Deserialize)]
struct D1QueryResult {
    results: Option<Vec<Map<String, Value>>>,
    meta: Option<D1Meta>,
}

#[derive(Deserialize)]
struct D1Meta {
    changes: Option<u64>,
}

#[derive(Deserialize)]
struct ApiError {
    message: String,
}

pub(crate) async fn connect(
    account_id: &str,
    database_id: &str,
    token: &str,
) -> Result<(D1Session, String), String> {
    if account_id.trim().is_empty() || database_id.trim().is_empty() {
        return Err("Cloudflare account ID and database ID are required.".into());
    }
    let session = D1Session {
        account_id: account_id.trim().to_string(),
        database_id: database_id.trim().to_string(),
        token: token.to_string(),
        client: reqwest::Client::new(),
    };
    let rows = session
        .query("SELECT sqlite_version() AS version", &[])
        .await?;
    let version = rows
        .first()
        .and_then(|result| result.results.as_ref())
        .and_then(|rows| rows.first())
        .and_then(|row| row.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    Ok((session, version))
}

pub(crate) async fn ping(session: &D1Session) -> Result<(), String> {
    session.query("SELECT 1", &[]).await.map(|_| ())
}

pub(crate) async fn run_sql(session: &D1Session, sql: &str) -> Result<QueryOutput, String> {
    let results = session.query(sql, &[]).await?;
    let mut budget = QueryBudget::new();
    let mut output = QueryOutput {
        result_sets: Vec::new(),
        affected_rows: Vec::new(),
        truncated: false,
    };
    for result in results {
        let rows = result.results.unwrap_or_default();
        if let Some(first) = rows.first() {
            let columns = first.keys().cloned().collect::<Vec<_>>();
            let mut result_rows = Vec::new();
            for row in rows {
                if result_rows.len() == QUERY_ROW_LIMIT || budget.exhausted() {
                    output.truncated = true;
                    break;
                }
                result_rows.push(
                    columns
                        .iter()
                        .map(|column| budget.cell(row.get(column).and_then(json_text)))
                        .collect::<Vec<_>>(),
                );
            }
            output.result_sets.push(QueryResultSet {
                columns,
                rows: result_rows,
            });
        } else {
            output
                .affected_rows
                .push(result.meta.and_then(|meta| meta.changes).unwrap_or(0));
        }
    }
    output.truncated |= budget.truncated();
    Ok(output)
}

pub(crate) async fn list_tables(session: &D1Session) -> Result<Vec<TableSummary>, String> {
    let results = session
        .query(
            "SELECT m.name, m.type
             FROM sqlite_schema m
             WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite_%'
             ORDER BY m.name",
            &[],
        )
        .await?;
    Ok(rows(&results)
        .into_iter()
        .filter_map(|row| {
            Some(TableSummary {
                schema: "main".into(),
                name: text(row.get("name"))?,
                // D1 has no row-version trick Koyo can rely on, so the grid is
                // read-only instead of risking a stale overwrite.
                editable: false,
            })
        })
        .collect())
}

pub(crate) async fn list_schema_objects(session: &D1Session) -> Result<Vec<SchemaObject>, String> {
    let results = session
        .query(
            "SELECT m.name, m.type
             FROM sqlite_schema m
             WHERE m.type IN ('table', 'view', 'trigger')
               AND m.name NOT LIKE 'sqlite_%'
             ORDER BY m.type, m.name",
            &[],
        )
        .await?;
    let mut objects = Vec::new();
    for row in rows(&results) {
        let (Some(name), Some(kind)) = (text(row.get("name")), text(row.get("type"))) else {
            continue;
        };
        let kind = match kind.as_str() {
            "table" => SchemaObjectKind::Table,
            "view" => SchemaObjectKind::View,
            "trigger" => SchemaObjectKind::Trigger,
            _ => continue,
        };
        objects.push(SchemaObject {
            schema: "main".into(),
            name,
            kind,
        });
    }
    Ok(objects)
}

pub(crate) async fn list_columns(session: &D1Session) -> Result<Vec<ColumnCatalogEntry>, String> {
    let joined = session
        .query(
            "SELECT m.name AS tbl, p.name AS col, p.type AS col_type,
                    p.\"notnull\" AS not_null, p.pk AS pk
             FROM sqlite_schema m
             JOIN pragma_table_xinfo(m.name) p
             WHERE m.type IN ('table', 'view')
               AND m.name NOT LIKE 'sqlite_%'
               AND p.hidden != 1
             ORDER BY m.name, p.cid",
            &[],
        )
        .await;
    if let Ok(tables) = joined {
        return Ok(rows(&tables)
            .into_iter()
            .filter_map(|row| {
                let primary_key = row.get("pk").and_then(Value::as_i64).unwrap_or(0) > 0;
                Some(ColumnCatalogEntry {
                    schema: "main".into(),
                    table: text(row.get("tbl"))?,
                    column: text(row.get("col"))?,
                    data_type: text(row.get("col_type")).unwrap_or_default(),
                    nullable: row.get("not_null").and_then(Value::as_i64).unwrap_or(0) == 0
                        && !primary_key,
                    primary_key,
                })
            })
            .collect());
    }
    // Older SQLite builds reject a correlated pragma argument; fall back to
    // one round trip per table.
    let tables = session
        .query(
            "SELECT name FROM sqlite_schema
             WHERE type IN ('table', 'view') AND name NOT LIKE 'sqlite_%'
             ORDER BY name",
            &[],
        )
        .await?;
    let mut columns = Vec::new();
    for table in rows(&tables)
        .into_iter()
        .filter_map(|row| text(row.get("name")))
    {
        let result = session
            .query(
                "SELECT name, type, \"notnull\", pk FROM pragma_table_xinfo(?)
                 WHERE hidden != 1 ORDER BY cid",
                &[Value::String(table.clone())],
            )
            .await?;
        for row in rows(&result) {
            let Some(name) = text(row.get("name")) else {
                continue;
            };
            let primary_key = row.get("pk").and_then(Value::as_i64).unwrap_or(0) > 0;
            columns.push(ColumnCatalogEntry {
                schema: "main".into(),
                table: table.clone(),
                column: name,
                data_type: text(row.get("type")).unwrap_or_default(),
                nullable: row.get("notnull").and_then(Value::as_i64).unwrap_or(0) == 0
                    && !primary_key,
                primary_key,
            });
        }
    }
    Ok(columns)
}

pub(crate) async fn list_foreign_keys(
    session: &D1Session,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    if schema != "main" {
        return Err("Cloudflare D1 only supports the main schema.".into());
    }
    let result = session
        .query(
            "SELECT id, \"table\", \"from\", \"to\" FROM pragma_foreign_key_list(?)
             ORDER BY id, seq",
            &[Value::String(table.to_string())],
        )
        .await?;
    let mut keys = Vec::new();
    for row in rows(&result) {
        let (Some(id), Some(target), Some(column)) = (
            text(row.get("id")),
            text(row.get("table")),
            text(row.get("from")),
        ) else {
            continue;
        };
        keys.push(ForeignKeyInfo {
            schema: "main".into(),
            table: table.to_string(),
            column,
            referenced_schema: "main".into(),
            referenced_table: target,
            referenced_column: text(row.get("to")).unwrap_or_default(),
            constraint_name: format!("fk_{table}_{id}"),
        });
    }
    Ok(keys)
}

pub(crate) async fn list_all_foreign_keys(
    session: &D1Session,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let joined = session
        .query(
            "SELECT m.name AS src_table, f.id AS id, f.\"table\" AS ref_table,
                    f.\"from\" AS col, f.\"to\" AS ref_col
             FROM sqlite_schema m
             JOIN pragma_foreign_key_list(m.name) f
             WHERE m.type = 'table'
               AND m.name NOT LIKE 'sqlite_%'
             ORDER BY m.name, f.id, f.seq",
            &[],
        )
        .await;
    if let Ok(result) = joined {
        let mut keys = Vec::new();
        for row in rows(&result) {
            let (Some(table), Some(id), Some(referenced_table), Some(column)) = (
                text(row.get("src_table")),
                row.get("id").and_then(json_text),
                text(row.get("ref_table")),
                text(row.get("col")),
            ) else {
                continue;
            };
            keys.push(ForeignKeyInfo {
                schema: "main".into(),
                constraint_name: format!("fk_{table}_{id}"),
                table,
                column,
                referenced_schema: "main".into(),
                referenced_table,
                referenced_column: row.get("ref_col").and_then(json_text).unwrap_or_default(),
            });
        }
        return Ok(keys);
    }
    let tables = session
        .query(
            "SELECT name FROM sqlite_schema
             WHERE type = 'table' AND name NOT LIKE 'sqlite_%'
             ORDER BY name",
            &[],
        )
        .await?;
    let mut keys = Vec::new();
    for table in rows(&tables)
        .into_iter()
        .filter_map(|row| text(row.get("name")))
    {
        let result = session
            .query(
                "SELECT id, \"table\", \"from\", \"to\"
                 FROM pragma_foreign_key_list(?) ORDER BY id, seq",
                &[Value::String(table.clone())],
            )
            .await?;
        for row in rows(&result) {
            let (Some(id), Some(referenced_table), Some(column)) = (
                row.get("id").and_then(json_text),
                text(row.get("table")),
                text(row.get("from")),
            ) else {
                continue;
            };
            keys.push(ForeignKeyInfo {
                schema: "main".into(),
                constraint_name: format!("fk_{table}_{id}"),
                table: table.clone(),
                column,
                referenced_schema: "main".into(),
                referenced_table,
                referenced_column: row.get("to").and_then(json_text).unwrap_or_default(),
            });
        }
    }
    Ok(keys)
}

pub(crate) async fn list_indexes(
    session: &D1Session,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    if schema != "main" {
        return Err("Cloudflare D1 only supports the main schema.".into());
    }
    let list = session
        .query(
            "SELECT name, \"unique\", origin FROM pragma_index_list(?) ORDER BY name",
            &[Value::String(table.to_string())],
        )
        .await?;
    let mut indexes = Vec::new();
    for row in rows(&list) {
        let Some(name) = text(row.get("name")) else {
            continue;
        };
        let columns = session
            .query(
                "SELECT name FROM pragma_index_info(?) ORDER BY seqno",
                &[Value::String(name.clone())],
            )
            .await?;
        let columns = rows(&columns)
            .into_iter()
            .map(|row| text(row.get("name")).unwrap_or_else(|| "(expression)".into()))
            .collect();
        indexes.push(TableIndexInfo {
            name,
            columns,
            unique: row.get("unique").and_then(Value::as_i64).unwrap_or(0) != 0,
            primary: text(row.get("origin")).as_deref() == Some("pk"),
        });
    }
    Ok(indexes)
}

pub(crate) async fn list_database_metadata(
    session: &D1Session,
) -> Result<Vec<MetadataGroup>, String> {
    let result = session
        .query("SELECT sqlite_version() AS version", &[])
        .await?;
    let version = rows(&result)
        .into_iter()
        .next()
        .and_then(|row| text(row.get("version")))
        .unwrap_or_else(|| "unknown".into());
    Ok(vec![MetadataGroup {
        name: "Cloudflare D1".into(),
        items: vec![
            MetadataItem {
                name: "Version".into(),
                detail: version,
            },
            MetadataItem {
                name: "Account ID".into(),
                detail: session.account_id.clone(),
            },
            MetadataItem {
                name: "Database ID".into(),
                detail: session.database_id.clone(),
            },
        ],
    }])
}

pub(crate) async fn load_page(
    session: &D1Session,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
) -> Result<TablePage, String> {
    if schema != "main" {
        return Err("Cloudflare D1 only supports the main schema.".into());
    }
    let limit = limit.clamp(1, 500);
    let columns = table_columns(session, table).await?;
    let mut params = Vec::new();
    let mut where_clause = String::new();
    for (index, filter) in filters.iter().enumerate() {
        let clause = filter_clause(filter, &mut params);
        if index > 0 {
            where_clause.push_str(match filter.connector {
                FilterConnector::And => " AND ",
                FilterConnector::Or => " OR ",
            });
        }
        where_clause.push_str(&clause);
    }
    let where_sql = if where_clause.is_empty() {
        String::new()
    } else {
        format!(" WHERE {where_clause}")
    };
    let order_sql = sort
        .map(|sort| {
            format!(
                " ORDER BY {} {}",
                quote_identifier(&sort.column),
                if sort.descending { "DESC" } else { "ASC" }
            )
        })
        .unwrap_or_default();
    let total_rows = if count_total {
        let sql = format!(
            "SELECT count(*) AS total FROM {}{where_sql}",
            quote_identifier(table)
        );
        rows(&session.query(&sql, &params).await?)
            .into_iter()
            .next()
            .and_then(|row| row.get("total").and_then(Value::as_u64))
    } else {
        None
    };
    // LIMIT/OFFSET are bound as numbers; D1 rejects quoted integers in some
    // positions, so append them after the string params.
    let sql = format!(
        "SELECT * FROM {}{where_sql}{order_sql} LIMIT {} OFFSET {offset}",
        quote_identifier(table),
        limit + 1
    );
    let result = session.query(&sql, &params).await?;
    let rows = rows(&result);
    let has_more = rows.len() > limit as usize;
    let mut budget = QueryBudget::new();
    let mut grid = Vec::with_capacity(rows.len().min(limit as usize));
    for row in rows.into_iter().take(limit as usize) {
        let mut values = Vec::with_capacity(columns.len());
        let mut truncated = Vec::with_capacity(columns.len());
        for column in &columns {
            let (value, clipped) =
                budget.page_cell_flagged(row.get(&column.name).and_then(json_text));
            values.push(value);
            truncated.push(clipped);
        }
        grid.push(GridRow {
            version: String::new(),
            key: Vec::new(),
            values,
            truncated,
        });
    }
    Ok(TablePage {
        columns,
        rows: grid,
        offset,
        limit,
        total_rows,
        has_more,
        editable: false,
    })
}

pub(crate) async fn apply_changes(
    _session: &D1Session,
    _schema: &str,
    _table: &str,
    _changes: Vec<GridChange>,
) -> Result<crate::models::ApplySummary, String> {
    Err("Cloudflare D1 tables are read-only in Koyo.".into())
}

async fn table_columns(session: &D1Session, table: &str) -> Result<Vec<ColumnInfo>, String> {
    let result = session
        .query(
            "SELECT name, type, \"notnull\", pk
             FROM pragma_table_xinfo(?) WHERE hidden != 1 ORDER BY cid",
            &[Value::String(table.to_string())],
        )
        .await?;
    Ok(rows(&result)
        .into_iter()
        .filter_map(|row| {
            let name = text(row.get("name"))?;
            let data_type = text(row.get("type")).unwrap_or_default();
            Some(ColumnInfo {
                filter_type: data_type.clone(),
                filter_kind: filter_kind(&data_type),
                data_type,
                name,
                sortable: true,
                nullable: row.get("notnull").and_then(Value::as_i64).unwrap_or(0) == 0,
                primary_key: row.get("pk").and_then(Value::as_i64).unwrap_or(0) != 0,
                generated: false,
                identity: false,
            })
        })
        .collect())
}

fn filter_clause(filter: &TableFilter, params: &mut Vec<Value>) -> String {
    let column = quote_identifier(&filter.column);
    let value = || filter.value.clone().unwrap_or_default();
    if filter.operator == FilterOperator::Contains {
        params.push(Value::String(value()));
        return format!("instr(lower(CAST({column} AS TEXT)), lower(?)) > 0");
    }
    let (operator, mut param) = match filter.operator {
        FilterOperator::Contains => unreachable!("contains filters are handled separately"),
        FilterOperator::Equals => ("=", Some(value())),
        FilterOperator::NotEquals => ("<>", Some(value())),
        FilterOperator::LessThan => ("<", Some(value())),
        FilterOperator::LessThanOrEqual => ("<=", Some(value())),
        FilterOperator::GreaterThan => (">", Some(value())),
        FilterOperator::GreaterThanOrEqual => (">=", Some(value())),
        FilterOperator::IsNull => ("IS NULL", None),
        FilterOperator::IsNotNull => ("IS NOT NULL", None),
        FilterOperator::IsTrue => ("=", Some("1".into())),
        FilterOperator::IsFalse => ("=", Some("0".into())),
    };
    match param.take() {
        Some(value) => {
            params.push(Value::String(value));
            format!("{column} {operator} ?")
        }
        None => format!("{column} {operator}"),
    }
}

fn filter_kind(data_type: &str) -> FilterKind {
    let lower = data_type.to_ascii_lowercase();
    if lower.contains("bool") {
        FilterKind::Boolean
    } else if lower.contains("date") || lower.contains("time") {
        FilterKind::Temporal
    } else if lower.contains("int")
        || lower.contains("real")
        || lower.contains("num")
        || lower.contains("dec")
        || lower.contains("float")
        || lower.contains("double")
    {
        FilterKind::Number
    } else {
        FilterKind::Text
    }
}

fn rows(results: &[D1QueryResult]) -> Vec<&Map<String, Value>> {
    results
        .iter()
        .flat_map(|result| result.results.iter().flatten())
        .collect()
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_string)
}

fn json_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        other => Some(other.to_string()),
    }
}

impl D1Session {
    async fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<D1QueryResult>, String> {
        let url = format!(
            "https://api.cloudflare.com/client/v4/accounts/{}/d1/database/{}/query",
            self.account_id, self.database_id
        );
        let response = self
            .client
            .post(url)
            .bearer_auth(&self.token)
            .json(&serde_json::json!({ "sql": sql, "params": params }))
            .send()
            .await
            .map_err(|error| format!("Cloudflare D1 request failed: {error}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| format!("Could not read Cloudflare D1 response: {error}"))?;
        let parsed: ApiResponse = serde_json::from_str(&body)
            .map_err(|_| format!("Unexpected Cloudflare D1 response ({status})."))?;
        if !parsed.success || !status.is_success() {
            let message = parsed
                .errors
                .unwrap_or_default()
                .into_iter()
                .map(|error| error.message)
                .collect::<Vec<_>>()
                .join("; ");
            return Err(if message.is_empty() {
                format!("Cloudflare D1 request failed ({status}).")
            } else {
                format!("Cloudflare D1: {message}")
            });
        }
        parsed
            .result
            .ok_or_else(|| "Cloudflare D1 returned no result.".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{filter_clause, filter_kind, json_text};
    use crate::models::{FilterConnector, FilterKind, FilterOperator, TableFilter};
    use serde_json::{Value, json};

    #[test]
    fn builds_filter_clauses_with_bound_values() {
        let mut params = Vec::new();
        let clause = filter_clause(
            &TableFilter {
                connector: FilterConnector::And,
                column: "name".into(),
                operator: FilterOperator::Contains,
                value: Some("Ada".into()),
            },
            &mut params,
        );
        assert_eq!(clause, "instr(lower(CAST(\"name\" AS TEXT)), lower(?)) > 0");
        assert_eq!(params, vec![Value::String("Ada".into())]);

        let mut params = Vec::new();
        let clause = filter_clause(
            &TableFilter {
                connector: FilterConnector::And,
                column: "name".into(),
                operator: FilterOperator::Contains,
                value: Some("50%".into()),
            },
            &mut params,
        );
        assert!(clause.contains("instr("));
        assert_eq!(params, vec![Value::String("50%".into())]);

        let clause = filter_clause(
            &TableFilter {
                connector: FilterConnector::And,
                column: "id".into(),
                operator: FilterOperator::IsNull,
                value: None,
            },
            &mut params,
        );
        assert_eq!(clause, "\"id\" IS NULL");
    }

    #[test]
    fn maps_d1_json_values_to_cells() {
        assert_eq!(json_text(&json!(null)), None);
        assert_eq!(json_text(&json!("x")), Some("x".into()));
        assert_eq!(json_text(&json!(42)), Some("42".into()));
        assert_eq!(json_text(&json!(true)), Some("true".into()));
    }

    #[test]
    fn classifies_declared_sqlite_types() {
        assert_eq!(filter_kind("INTEGER"), FilterKind::Number);
        assert_eq!(filter_kind("BOOLEAN"), FilterKind::Boolean);
        assert_eq!(filter_kind("DATETIME"), FilterKind::Temporal);
        assert_eq!(filter_kind("TEXT"), FilterKind::Text);
    }
}
