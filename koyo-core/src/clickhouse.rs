//! ClickHouse over its HTTP interface.
//!
//! Each request is a single SQL statement. Read queries use JSONCompact so
//! column names and rows stay structured; mutations and DDL return the HTTP
//! status summary. Table grids are read-only: ClickHouse parts are immutable
//! and mutations are asynchronous DDL-like operations, so SQL is the safe
//! editing surface.

use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;

use crate::common::{
    self, MAX_CELL_CHARS, QUERY_ROW_LIMIT, QueryBudget, TABLE_PAGE_LIMIT, TableMeta,
    quote_identifier, quote_relation,
};
use crate::models::Engine;
use crate::models::{
    ApplySummary, ColumnCatalogEntry, ColumnInfo, ForeignKeyInfo, GridChange, MetadataGroup,
    MetadataItem, QueryOutput, QueryResultSet, SchemaObject, SchemaObjectKind, TableFilter,
    TableIndexInfo, TablePage, TableSort, TableSummary,
};
use crate::sql_script::strip_comments_and_literals;

pub(crate) struct ClickHouseSession {
    endpoint: String,
    database: String,
    username: String,
    password: String,
    server_version: String,
    current_user: String,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct ChMeta {
    name: String,
}

#[derive(Deserialize)]
struct ChResponse {
    #[serde(default)]
    meta: Vec<ChMeta>,
    #[serde(default)]
    data: Vec<Vec<Value>>,
}

struct ChTable {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

pub(crate) async fn connect(
    profile: &crate::models::ConnectionProfile,
    password: &str,
) -> Result<(ClickHouseSession, String, String), String> {
    if profile.host.trim().is_empty() {
        return Err("ClickHouse host is required.".into());
    }
    let scheme = match profile.ssl_mode {
        crate::models::SslMode::VerifyFull => "https",
        crate::models::SslMode::Disable => "http",
    };
    let host = profile.host.trim();
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    let port = if profile.port == 0 {
        8123
    } else {
        profile.port
    };
    let endpoint = format!("{scheme}://{host}:{port}/");
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .user_agent(format!("Koyo/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| format!("Could not create the ClickHouse HTTP client: {error}"))?;
    let mut session = ClickHouseSession {
        endpoint,
        database: profile.database.trim().to_string(),
        username: profile.username.trim().to_string(),
        password: password.to_string(),
        server_version: String::new(),
        current_user: String::new(),
        client,
    };
    let table = session
        .query_table("SELECT version(), currentUser()", &[])
        .await?;
    let row = table
        .rows
        .first()
        .ok_or_else(|| "ClickHouse connected but returned no version information.".to_string())?;
    let version = row
        .first()
        .and_then(json_text)
        .unwrap_or_else(|| "unknown".into());
    let user = row
        .get(1)
        .and_then(json_text)
        .unwrap_or_else(|| profile.username.clone());
    session.server_version = version.clone();
    session.current_user = user.clone();
    Ok((session, version, user))
}

pub(crate) async fn ping(session: &ClickHouseSession) -> Result<(), String> {
    session.query_table("SELECT 1", &[]).await.map(|_| ())
}

pub(crate) async fn run_sql(session: &ClickHouseSession, sql: &str) -> Result<QueryOutput, String> {
    if is_row_query(sql) {
        let table = session.query_table(sql, &[]).await?;
        let mut budget = QueryBudget::new();
        let columns = table
            .columns
            .iter()
            .map(|column| budget.column(column.clone()))
            .collect::<Vec<_>>();
        let mut rows = Vec::new();
        let mut truncated = false;
        for row in table.rows {
            if rows.len() >= QUERY_ROW_LIMIT || budget.exhausted() {
                truncated = true;
                break;
            }
            let mut values = Vec::with_capacity(columns.len());
            for index in 0..columns.len() {
                values.push(budget.cell(row.get(index).and_then(json_text)));
            }
            rows.push(values);
        }
        truncated |= budget.truncated();
        let result_sets = if columns.is_empty() {
            Vec::new()
        } else {
            vec![QueryResultSet { columns, rows }]
        };
        Ok(QueryOutput {
            result_sets,
            affected_rows: Vec::new(),
            truncated,
        })
    } else {
        let affected = session.execute_statement(sql, &[]).await?;
        Ok(QueryOutput {
            result_sets: Vec::new(),
            affected_rows: if affected > 0 {
                vec![affected]
            } else {
                Vec::new()
            },
            truncated: false,
        })
    }
}

pub(crate) async fn list_tables(session: &ClickHouseSession) -> Result<Vec<TableSummary>, String> {
    let table = session
        .query_table(
            "SELECT database, name FROM system.tables \
             WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
             ORDER BY database, name",
            &[],
        )
        .await?;
    Ok(table
        .rows
        .into_iter()
        .filter_map(|row| {
            Some(TableSummary {
                schema: row.first().and_then(json_text)?,
                name: row.get(1).and_then(json_text)?,
                editable: false,
            })
        })
        .collect())
}

pub(crate) async fn list_schema_objects(
    session: &ClickHouseSession,
) -> Result<Vec<SchemaObject>, String> {
    let table = session
        .query_table(
            "SELECT database, name, engine FROM system.tables \
             WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
             ORDER BY database, name",
            &[],
        )
        .await?;
    Ok(table
        .rows
        .into_iter()
        .filter_map(|row| {
            let schema = row.first().and_then(json_text)?;
            let name = row.get(1).and_then(json_text)?;
            let engine = row.get(2).and_then(json_text).unwrap_or_default();
            let kind = if engine.to_ascii_lowercase().contains("view") {
                SchemaObjectKind::View
            } else {
                SchemaObjectKind::Table
            };
            Some(SchemaObject { schema, name, kind })
        })
        .collect())
}

pub(crate) async fn list_columns(
    session: &ClickHouseSession,
) -> Result<Vec<ColumnCatalogEntry>, String> {
    let table = session
        .query_table(
            "SELECT database, table, name, type FROM system.columns \
             WHERE database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') \
             ORDER BY database, table, position",
            &[],
        )
        .await?;
    Ok(table
        .rows
        .into_iter()
        .filter_map(|row| {
            let data_type = row.get(3).and_then(json_text)?;
            Some(ColumnCatalogEntry {
                schema: row.first().and_then(json_text)?,
                table: row.get(1).and_then(json_text)?,
                column: row.get(2).and_then(json_text)?,
                nullable: data_type.to_ascii_lowercase().starts_with("nullable("),
                data_type,
                primary_key: false,
            })
        })
        .collect())
}

pub(crate) async fn list_foreign_keys(
    _session: &ClickHouseSession,
    _schema: &str,
    _table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    Ok(Vec::new())
}

pub(crate) async fn list_all_foreign_keys(
    _session: &ClickHouseSession,
) -> Result<Vec<ForeignKeyInfo>, String> {
    Ok(Vec::new())
}

pub(crate) async fn list_indexes(
    _session: &ClickHouseSession,
    _schema: &str,
    _table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    Ok(Vec::new())
}

pub(crate) async fn list_database_metadata(
    session: &ClickHouseSession,
) -> Result<Vec<MetadataGroup>, String> {
    Ok(vec![MetadataGroup {
        name: "System Info".into(),
        items: vec![
            MetadataItem {
                name: "Version".into(),
                detail: session.server_version.clone(),
            },
            MetadataItem {
                name: "Database".into(),
                detail: session.database.clone(),
            },
            MetadataItem {
                name: "Current User".into(),
                detail: session.current_user.clone(),
            },
        ],
    }])
}

pub(crate) async fn load_meta(
    session: &ClickHouseSession,
    schema: &str,
    table: &str,
) -> Result<TableMeta, String> {
    let result = session
        .query_table(
            "SELECT name, type FROM system.columns \
             WHERE database = {p1:String} AND table = {p2:String} ORDER BY position",
            &[Some(schema.to_string()), Some(table.to_string())],
        )
        .await?;
    let columns = result
        .rows
        .into_iter()
        .filter_map(|row| {
            let name = row.first().and_then(json_text)?;
            let data_type = row.get(1).and_then(json_text)?;
            let lower = data_type.to_ascii_lowercase();
            let filter_type = clickhouse_base_type(&data_type);
            let sortable = !(lower.contains("array(")
                || lower.contains("map(")
                || lower.contains("tuple(")
                || lower.contains("json")
                || lower.contains("object(")
                || lower.contains("aggregatefunction")
                || lower.contains("nested(")
                || lower.contains("variant("));
            Some(ColumnInfo {
                name,
                filter_kind: common::filter_kind(&filter_type),
                filter_type,
                data_type: data_type.clone(),
                sortable,
                nullable: lower.starts_with("nullable("),
                primary_key: false,
                generated: false,
                identity: false,
            })
        })
        .collect::<Vec<_>>();
    if columns.is_empty() {
        return Err("Relation has no visible columns.".into());
    }
    Ok(TableMeta::new(columns, Some("r".into())))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn load_page_with_cursor(
    session: &ClickHouseSession,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    _after: Option<Vec<Option<String>>>,
) -> Result<TablePage, String> {
    let meta = load_meta(session, schema, table).await?;
    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let relation = quote_relation(schema, table, quote_identifier);
    let mut params = Vec::new();
    let predicate = build_filter_predicate(&meta, filters, &mut params)?;
    let where_sql = predicate
        .as_deref()
        .map(|predicate| format!(" WHERE {predicate}"))
        .unwrap_or_default();
    let total_rows = if count_total {
        let count = session
            .query_table(
                &format!("SELECT count(*) AS total FROM {relation}{where_sql}"),
                &params,
            )
            .await?;
        count
            .rows
            .first()
            .and_then(|row| row.first())
            .and_then(json_text)
            .and_then(|value| value.parse::<u64>().ok())
    } else {
        None
    };
    let order = build_order_by(&meta, table, sort)?;
    let limit_cap = MAX_CELL_CHARS + 1;
    let selected = meta
        .columns
        .iter()
        .map(|column| {
            let quoted = quote_identifier(&column.name);
            format!("substring(toString({quoted}), 1, {limit_cap}) AS {quoted}")
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sql = format!(
        "SELECT {selected} FROM {relation}{where_sql} ORDER BY {order} LIMIT {} OFFSET {offset}",
        limit + 1
    );
    let result = session.query_table(&sql, &params).await?;
    let mut budget = QueryBudget::new();
    let mut rows = Vec::with_capacity(limit as usize);
    let mut has_more = false;
    for row in result.rows {
        if rows.len() >= limit as usize {
            has_more = true;
            break;
        }
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for index in 0..meta.columns.len() {
            let (value, clipped) = budget.page_cell_flagged(row.get(index).and_then(json_text));
            values.push(value);
            truncated.push(clipped);
        }
        rows.push(crate::models::GridRow {
            version: String::new(),
            key: Vec::new(),
            values,
            truncated,
        });
    }
    Ok(TablePage {
        columns: meta.columns,
        rows,
        offset,
        limit,
        total_rows,
        has_more,
        editable: false,
        next_cursor: None,
    })
}

pub(crate) async fn apply_changes(
    _session: &ClickHouseSession,
    _schema: &str,
    _table: &str,
    _changes: Vec<GridChange>,
) -> Result<ApplySummary, String> {
    Err("ClickHouse tables are read-only in Koyo. Use SQL to modify rows.".into())
}

fn build_filter_predicate(
    meta: &TableMeta,
    filters: &[TableFilter],
    params: &mut Vec<Option<String>>,
) -> Result<Option<String>, String> {
    common::build_filter_predicate(
        &meta.columns,
        filters,
        params,
        common::FilterDialect {
            quote: quote_identifier,
            bind: |params: &mut Vec<Option<String>>, value: &str| {
                params.push(Some(value.to_string()));
                format!("{{p{}}}", params.len())
            },
            contains: |identifier: &str, placeholder: &str| {
                format!("positionCaseInsensitive(toString({identifier}), {placeholder}) > 0")
            },
            boolean: |identifier: &str, is_true: bool| {
                if is_true {
                    format!("toString({identifier}) IN ('true', '1')")
                } else {
                    format!("toString({identifier}) IN ('false', '0')")
                }
            },
            wrap: |column: &ColumnInfo, placeholder: &str| {
                let base = clickhouse_base_type(&column.filter_type);
                format!("CAST({placeholder} AS {base})")
            },
        },
    )
}

fn build_order_by(
    meta: &TableMeta,
    table: &str,
    sort: Option<&TableSort>,
) -> Result<String, String> {
    let _ = table;
    let order_column = |name: &str| quote_identifier(name);
    let mut columns = Vec::new();
    let mut terms = Vec::new();
    if let Some(sort) = sort {
        for (name, descending) in sort.keys() {
            let column = common::find_column(&meta.columns, name)?;
            if !column.sortable {
                return Err(format!("Column {} cannot be sorted.", column.name));
            }
            if columns
                .iter()
                .any(|existing: &&ColumnInfo| existing.name == column.name)
            {
                continue;
            }
            columns.push(column);
            terms.push(format!(
                "{} {}",
                order_column(&column.name),
                if descending { "DESC" } else { "ASC" }
            ));
        }
    }
    if terms.is_empty()
        && let Some(column) = meta.columns.iter().find(|column| column.sortable)
    {
        terms.push(format!("{} ASC", order_column(&column.name)));
    }
    if terms.is_empty() {
        return Err("Relation has no sortable columns.".into());
    }
    Ok(terms.join(", "))
}

fn clickhouse_base_type(data_type: &str) -> String {
    let mut current = data_type.trim();
    loop {
        let lower = current.to_ascii_lowercase();
        if lower.starts_with("nullable(") || lower.starts_with("lowcardinality(") {
            if let Some(inner) = current
                .find('(')
                .map(|start| &current[start + 1..current.len().saturating_sub(1)])
            {
                current = inner.trim();
                continue;
            }
        }
        break;
    }
    current.to_string()
}

fn is_row_query(sql: &str) -> bool {
    let cleaned = strip_comments_and_literals(sql, Engine::ClickHouse);
    let first = cleaned
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    !matches!(
        first.as_str(),
        "insert"
            | "create"
            | "alter"
            | "drop"
            | "truncate"
            | "rename"
            | "optimize"
            | "delete"
            | "update"
            | "grant"
            | "revoke"
            | "attach"
            | "detach"
            | "use"
            | "set"
            | "kill"
            | "exchange"
    )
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

impl ClickHouseSession {
    async fn request(
        &self,
        sql: &str,
        params: &[Option<String>],
    ) -> Result<(String, Option<String>), String> {
        let mut url = reqwest::Url::parse(&self.endpoint)
            .map_err(|error| format!("Invalid ClickHouse endpoint: {error}"))?;
        {
            let mut pairs = url.query_pairs_mut();
            if !self.database.is_empty() {
                pairs.append_pair("database", &self.database);
            }
            // Ask ClickHouse to cancel read queries when the HTTP client drops.
            pairs.append_pair("cancel_http_readonly_queries_on_client_close", "1");
            for (index, value) in params.iter().enumerate() {
                if let Some(value) = value {
                    pairs.append_pair(&format!("param_p{}", index + 1), value);
                }
            }
        }
        let mut request = self
            .client
            .post(url)
            .header("X-ClickHouse-User", &self.username)
            .body(sql.to_string());
        if !self.password.is_empty() {
            request = request.header("X-ClickHouse-Key", &self.password);
        }
        let response = request
            .send()
            .await
            .map_err(|error| format!("ClickHouse request failed: {}", error.without_url()))?;
        let status = response.status();
        let summary = response
            .headers()
            .get("x-clickhouse-summary")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string);
        let body = response
            .text()
            .await
            .map_err(|error| format!("Could not read ClickHouse response: {error}"))?;
        if !status.is_success() {
            let message = body.trim();
            let message = if message.is_empty() {
                format!("ClickHouse request failed ({status}).")
            } else {
                format!("ClickHouse: {message}")
            };
            return Err(message);
        }
        Ok((body, summary))
    }

    async fn query_table(&self, sql: &str, params: &[Option<String>]) -> Result<ChTable, String> {
        let sql = sql.trim().trim_end_matches(';').trim_end();
        let sql = format!("{sql}\nFORMAT JSONCompact");
        let (body, _) = self.request(&sql, params).await?;
        parse_table_response(&body)
    }

    async fn execute_statement(&self, sql: &str, params: &[Option<String>]) -> Result<u64, String> {
        let sql = sql.trim().trim_end_matches(';').trim_end();
        let (_, summary) = self.request(sql, params).await?;
        Ok(summary
            .and_then(|summary| serde_json::from_str::<Value>(&summary).ok())
            .and_then(|summary| {
                summary
                    .get("written_rows")
                    .and_then(json_text)
                    .and_then(|value| value.parse::<u64>().ok())
            })
            .unwrap_or(0))
    }
}

fn parse_table_response(body: &str) -> Result<ChTable, String> {
    let parsed: ChResponse = serde_json::from_str(body)
        .map_err(|error| format!("Unexpected ClickHouse response: {error}"))?;
    Ok(ChTable {
        columns: parsed.meta.into_iter().map(|meta| meta.name).collect(),
        rows: parsed.data,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        build_filter_predicate, build_order_by, clickhouse_base_type, is_row_query, json_text,
        parse_table_response,
    };
    use crate::common::TableMeta;
    use crate::models::{
        ColumnInfo, FilterConnector, FilterKind, FilterOperator, TableFilter, TableSort,
    };
    use serde_json::json;

    fn column(name: &str, data_type: &str, kind: FilterKind) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: data_type.into(),
            filter_type: data_type.into(),
            filter_kind: kind,
            sortable: true,
            nullable: true,
            primary_key: false,
            generated: false,
            identity: false,
        }
    }

    #[test]
    fn classifies_clickhouse_queries_and_unwraps_types() {
        assert!(is_row_query("SELECT 1"));
        assert!(is_row_query(
            "-- note\nWITH x AS (SELECT 1) SELECT * FROM x"
        ));
        assert!(!is_row_query("INSERT INTO t VALUES (1)"));
        assert!(!is_row_query("ALTER TABLE t DELETE WHERE id = 1"));
        assert_eq!(clickhouse_base_type("Nullable(Int64)"), "Int64");
        assert_eq!(
            clickhouse_base_type("LowCardinality(Nullable(String))"),
            "String"
        );
        assert_eq!(json_text(&json!(null)), None);
        assert_eq!(json_text(&json!("x")), Some("x".into()));
        assert_eq!(json_text(&json!(42)), Some("42".into()));
    }

    #[test]
    fn builds_filter_and_order_predicates_with_http_params() {
        let meta = TableMeta::new(
            vec![
                column("id", "Int64", FilterKind::Number),
                column("name", "String", FilterKind::Text),
            ],
            Some("r".into()),
        );
        let filters = vec![
            TableFilter {
                connector: FilterConnector::And,
                column: "name".into(),
                operator: FilterOperator::Contains,
                value: Some("Ada".into()),
                open_groups: 0,
                close_groups: 0,
            },
            TableFilter {
                connector: FilterConnector::And,
                column: "id".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("7".into()),
                open_groups: 0,
                close_groups: 0,
            },
        ];
        let mut params = Vec::new();
        let predicate = build_filter_predicate(&meta, &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert!(predicate.contains("positionCaseInsensitive"));
        assert!(predicate.contains("{p1}"));
        assert!(predicate.contains("CAST({p2} AS Int64)"));
        assert_eq!(params, vec![Some("Ada".to_string()), Some("7".to_string())]);

        let order = build_order_by(
            &meta,
            "events",
            Some(&TableSort {
                column: "name".into(),
                descending: true,
                additional: vec![crate::models::TableSortKey {
                    column: "id".into(),
                    descending: false,
                }],
            }),
        )
        .expect("order");
        assert_eq!(order, "\"name\" DESC, \"id\" ASC");
    }

    #[test]
    fn parses_json_compact_table_response() {
        let table = parse_table_response(
            r#"{"meta":[{"name":"id","type":"Int64"},{"name":"name","type":"String"}],"data":[[1,"Ada"],[2,"Grace"]]}"#,
        )
        .expect("response");
        assert_eq!(table.columns, vec!["id", "name"]);
        assert_eq!(table.rows.len(), 2);
        assert_eq!(json_text(&table.rows[1][1]), Some("Grace".into()));
    }
}
