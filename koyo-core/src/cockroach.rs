//! CockroachDB support over the PostgreSQL wire protocol.
//!
//! CockroachDB is reached through the PostgreSQL driver and pool. Catalog
//! discovery uses `information_schema` so it does not depend on PostgreSQL
//! system columns that CockroachDB omits. Table grids are read-only for now:
//! CockroachDB has no `xmin`/`ctid` row-version pair Koyo uses for optimistic
//! edits.

use tokio_postgres::Client;

use crate::common::{self, TABLE_PAGE_LIMIT, TableMeta, quote_identifier, quote_relation};
use crate::models::{
    ColumnCatalogEntry, ColumnInfo, ForeignKeyInfo, MetadataGroup, MetadataItem, SchemaObject,
    SchemaObjectKind, TableFilter, TableIndexInfo, TablePage, TableSort, TableSummary,
};

const SYSTEM_SCHEMAS: &str = "('pg_catalog', 'information_schema', 'crdb_internal', 'system')";

pub(crate) async fn list_tables(client: &Client) -> Result<Vec<TableSummary>, String> {
    let rows = client
        .query(
            &format!(
                "SELECT table_schema::text, table_name::text
                 FROM information_schema.tables
                 WHERE table_type = 'BASE TABLE'
                   AND table_schema NOT IN {SYSTEM_SCHEMAS}
                 ORDER BY table_schema, table_name"
            ),
            &[],
        )
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    rows.into_iter()
        .map(|row| {
            Ok(TableSummary {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                name: row.try_get(1).map_err(|error| error.to_string())?,
                // No safe row-version check yet.
                editable: false,
            })
        })
        .collect()
}

pub(crate) async fn list_schema_objects(client: &Client) -> Result<Vec<SchemaObject>, String> {
    let rows = client
        .query(
            &format!(
                "SELECT table_schema::text, table_name::text,
                        CASE WHEN table_type IN ('VIEW', 'MATERIALIZED VIEW')
                             THEN 'view' ELSE 'table' END
                 FROM information_schema.tables
                 WHERE table_schema NOT IN {SYSTEM_SCHEMAS}
                 ORDER BY table_schema, table_name"
            ),
            &[],
        )
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    let mut objects = Vec::new();
    for row in rows {
        let kind = match row
            .try_get::<_, String>(2)
            .map_err(|error| error.to_string())?
            .as_str()
        {
            "view" => SchemaObjectKind::View,
            _ => SchemaObjectKind::Table,
        };
        objects.push(SchemaObject {
            schema: row.try_get(0).map_err(|error| error.to_string())?,
            name: row.try_get(1).map_err(|error| error.to_string())?,
            kind,
        });
    }
    // CockroachDB information_schema.routines is optional across versions.
    if let Ok(rows) = client
        .query(
            &format!(
                "SELECT routine_schema::text, routine_name::text
                 FROM information_schema.routines
                 WHERE routine_schema NOT IN {SYSTEM_SCHEMAS}
                 ORDER BY routine_schema, routine_name"
            ),
            &[],
        )
        .await
    {
        for row in rows {
            objects.push(SchemaObject {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                name: row.try_get(1).map_err(|error| error.to_string())?,
                kind: SchemaObjectKind::Function,
            });
        }
    }
    Ok(objects)
}

pub(crate) async fn list_columns(client: &Client) -> Result<Vec<ColumnCatalogEntry>, String> {
    let rows = client
        .query(
            &format!(
                "SELECT c.table_schema::text, c.table_name::text, c.column_name::text,
                        c.data_type::text, c.is_nullable = 'YES',
                        EXISTS (
                            SELECT 1
                            FROM information_schema.table_constraints tc
                            JOIN information_schema.key_column_usage kcu
                              ON kcu.constraint_schema = tc.constraint_schema
                             AND kcu.constraint_name = tc.constraint_name
                             AND kcu.table_schema = tc.table_schema
                             AND kcu.table_name = tc.table_name
                            WHERE tc.constraint_type = 'PRIMARY KEY'
                              AND tc.table_schema = c.table_schema
                              AND tc.table_name = c.table_name
                              AND kcu.column_name = c.column_name
                        )
                 FROM information_schema.columns c
                 WHERE c.table_schema NOT IN {SYSTEM_SCHEMAS}
                 ORDER BY c.table_schema, c.table_name, c.ordinal_position"
            ),
            &[],
        )
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    rows.into_iter()
        .map(|row| {
            let primary_key: bool = row.try_get(5).map_err(|error| error.to_string())?;
            Ok(ColumnCatalogEntry {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                table: row.try_get(1).map_err(|error| error.to_string())?,
                column: row.try_get(2).map_err(|error| error.to_string())?,
                data_type: row.try_get(3).map_err(|error| error.to_string())?,
                nullable: row.try_get(4).map_err(|error| error.to_string())? && !primary_key,
                primary_key,
            })
        })
        .collect()
}

pub(crate) async fn list_foreign_keys(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let rows = client
        .query(
            &format!(
                "SELECT tc.table_schema::text, tc.table_name::text, kcu.column_name::text,
                        ccu.table_schema::text, ccu.table_name::text, ccu.column_name::text,
                        tc.constraint_name::text
                 FROM information_schema.table_constraints tc
                 JOIN information_schema.key_column_usage kcu
                   ON kcu.constraint_schema = tc.constraint_schema
                  AND kcu.constraint_name = tc.constraint_name
                  AND kcu.table_schema = tc.table_schema
                  AND kcu.table_name = tc.table_name
                 JOIN information_schema.constraint_column_usage ccu
                   ON ccu.constraint_schema = tc.constraint_schema
                  AND ccu.constraint_name = tc.constraint_name
                 WHERE tc.constraint_type = 'FOREIGN KEY'
                   AND tc.table_schema NOT IN {SYSTEM_SCHEMAS}
                   AND ((tc.table_schema = $1 AND tc.table_name = $2)
                        OR (ccu.table_schema = $1 AND ccu.table_name = $2))
                 ORDER BY tc.table_schema, tc.table_name, tc.constraint_name, kcu.ordinal_position"
            ),
            &[&schema, &table],
        )
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    foreign_key_rows(rows)
}

pub(crate) async fn list_all_foreign_keys(client: &Client) -> Result<Vec<ForeignKeyInfo>, String> {
    let rows = client
        .query(
            &format!(
                "SELECT tc.table_schema::text, tc.table_name::text, kcu.column_name::text,
                        ccu.table_schema::text, ccu.table_name::text, ccu.column_name::text,
                        tc.constraint_name::text
                 FROM information_schema.table_constraints tc
                 JOIN information_schema.key_column_usage kcu
                   ON kcu.constraint_schema = tc.constraint_schema
                  AND kcu.constraint_name = tc.constraint_name
                  AND kcu.table_schema = tc.table_schema
                  AND kcu.table_name = tc.table_name
                 JOIN information_schema.constraint_column_usage ccu
                   ON ccu.constraint_schema = tc.constraint_schema
                  AND ccu.constraint_name = tc.constraint_name
                 WHERE tc.constraint_type = 'FOREIGN KEY'
                   AND tc.table_schema NOT IN {SYSTEM_SCHEMAS}
                 ORDER BY tc.table_schema, tc.table_name, tc.constraint_name, kcu.ordinal_position"
            ),
            &[],
        )
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    foreign_key_rows(rows)
}

fn foreign_key_rows(rows: Vec<tokio_postgres::Row>) -> Result<Vec<ForeignKeyInfo>, String> {
    rows.into_iter()
        .map(|row| {
            Ok(ForeignKeyInfo {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                table: row.try_get(1).map_err(|error| error.to_string())?,
                column: row.try_get(2).map_err(|error| error.to_string())?,
                referenced_schema: row.try_get(3).map_err(|error| error.to_string())?,
                referenced_table: row.try_get(4).map_err(|error| error.to_string())?,
                referenced_column: row.try_get(5).map_err(|error| error.to_string())?,
                constraint_name: row.try_get(6).map_err(|error| error.to_string())?,
            })
        })
        .collect()
}

pub(crate) async fn list_indexes(
    _client: &Client,
    _schema: &str,
    _table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    // CockroachDB's pg_index compatibility views do not expose PostgreSQL's
    // indkey layout reliably across versions; SQL can still inspect SHOW INDEXES.
    Ok(Vec::new())
}

pub(crate) async fn list_database_metadata(client: &Client) -> Result<Vec<MetadataGroup>, String> {
    let Ok(row) = client
        .query_one("SELECT version(), current_database(), current_user", &[])
        .await
    else {
        return Ok(Vec::new());
    };
    let version: String = row.try_get(0).map_err(|error| error.to_string())?;
    let database: String = row.try_get(1).map_err(|error| error.to_string())?;
    let user: String = row.try_get(2).map_err(|error| error.to_string())?;
    Ok(vec![MetadataGroup {
        name: "System Info".into(),
        items: vec![
            MetadataItem {
                name: "Version".into(),
                detail: version,
            },
            MetadataItem {
                name: "Database".into(),
                detail: database,
            },
            MetadataItem {
                name: "Current User".into(),
                detail: user,
            },
        ],
    }])
}

pub(crate) async fn load_table_meta(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<TableMeta, String> {
    let rows = client
        .query(
            &format!(
                "SELECT c.column_name::text, c.data_type::text, c.is_nullable = 'YES',
                        CASE WHEN t.table_type IN ('VIEW', 'MATERIALIZED VIEW')
                             THEN 'v' ELSE 'r' END,
                        EXISTS (
                            SELECT 1
                            FROM information_schema.table_constraints tc
                            JOIN information_schema.key_column_usage kcu
                              ON kcu.constraint_schema = tc.constraint_schema
                             AND kcu.constraint_name = tc.constraint_name
                             AND kcu.table_schema = tc.table_schema
                             AND kcu.table_name = tc.table_name
                            WHERE tc.constraint_type = 'PRIMARY KEY'
                              AND tc.table_schema = c.table_schema
                              AND tc.table_name = c.table_name
                              AND kcu.column_name = c.column_name
                        )
                 FROM information_schema.columns c
                 JOIN information_schema.tables t
                   ON t.table_schema = c.table_schema AND t.table_name = c.table_name
                 WHERE c.table_schema = $1 AND c.table_name = $2
                 ORDER BY c.ordinal_position"
            ),
            &[&schema, &table],
        )
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    if rows.is_empty() {
        return Err(
            "Relation does not exist or is not a table, view, or materialized view.".into(),
        );
    }
    let mut columns = Vec::with_capacity(rows.len());
    let mut relation_kind = "r".to_string();
    for row in rows {
        let data_type: String = row.try_get(1).map_err(|error| error.to_string())?;
        relation_kind = row.try_get(3).map_err(|error| error.to_string())?;
        let lower = data_type.to_ascii_lowercase();
        let sortable = !(lower.contains("json")
            || lower.contains("xml")
            || lower.contains("bytea")
            || lower.contains("array")
            || lower.ends_with("[]"));
        columns.push(ColumnInfo {
            name: row.try_get(0).map_err(|error| error.to_string())?,
            filter_kind: common::filter_kind(&data_type),
            filter_type: data_type.clone(),
            data_type,
            sortable,
            nullable: row.try_get(2).map_err(|error| error.to_string())?,
            primary_key: row.try_get(4).map_err(|error| error.to_string())?,
            generated: false,
            identity: false,
        });
    }
    Ok(TableMeta::new(columns, Some(relation_kind)))
}

pub(crate) fn build_page_query_with_cursor(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    after: Option<&[Option<String>]>,
) -> Result<(String, Vec<Option<String>>), String> {
    let selected = meta
        .columns
        .iter()
        .map(|column| format!("{}::text", quote_identifier(&column.name)))
        .collect::<Vec<_>>()
        .join(", ");
    let mut params = Vec::new();
    let filter_predicate = build_filter_predicate(meta, filters, &mut params)?;
    let order = build_order_by(meta, table, sort)?;
    let order_columns = common::keyset_order_columns(&meta.columns, &meta.primary_indices, sort)?;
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
                    format!("${}", params.len())
                },
                wrap: |column: &ColumnInfo, placeholder: &str| {
                    crate::postgres::cast_placeholder_text(placeholder, column)
                },
            },
        )?,
        _ => None,
    };
    let keyset_active = keyset_predicate.is_some();
    let predicate =
        common::combine_predicates(filter_predicate.as_deref(), keyset_predicate.as_deref());
    let mut sql = format!(
        "SELECT {selected} FROM {}",
        quote_relation(schema, table, quote_identifier)
    );
    if let Some(predicate) = predicate {
        sql.push_str(" WHERE ");
        sql.push_str(&predicate);
    }
    sql.push_str(&format!(" ORDER BY {order} LIMIT {limit}"));
    if !keyset_active {
        sql.push_str(&format!(" OFFSET {offset}"));
    }
    Ok((sql, params))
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
                format!("${}", params.len())
            },
            contains: |identifier: &str, placeholder: &str| {
                format!("strpos(lower({identifier}::text), lower({placeholder})) > 0")
            },
            boolean: |identifier: &str, is_true: bool| {
                format!(
                    "{identifier} {}",
                    if is_true { "IS TRUE" } else { "IS FALSE" }
                )
            },
            wrap: |column: &ColumnInfo, placeholder: &str| {
                crate::postgres::cast_placeholder_text(placeholder, column)
            },
        },
    )
}

fn build_order_by(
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
            let column = common::find_column(&meta.columns, name)?;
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
    for column in meta.primary_columns() {
        if sort_columns
            .iter()
            .any(|existing| existing.name == column.name)
        {
            continue;
        }
        terms.push(format!("{} ASC", order_column(&column.name)));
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

#[allow(clippy::too_many_arguments)]
pub(crate) async fn load_page_with_cursor(
    client: &Client,
    schema: &str,
    table: &str,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
    count_total: bool,
    after: Option<&[Option<String>]>,
) -> Result<TablePage, String> {
    let meta = load_table_meta(client, schema, table).await?;
    if meta.columns.is_empty() {
        return Err("Relation has no visible columns.".into());
    }
    let limit = limit.clamp(1, TABLE_PAGE_LIMIT);
    let fetch_limit = limit + 1;
    let order_columns = common::keyset_order_columns(&meta.columns, &meta.primary_indices, sort)?;
    let total_rows = if count_total {
        let mut params = Vec::new();
        let predicate = build_filter_predicate(&meta, filters, &mut params)?;
        let mut sql = format!(
            "SELECT count(*) FROM {}",
            quote_relation(schema, table, quote_identifier)
        );
        if let Some(predicate) = predicate {
            sql.push_str(" WHERE ");
            sql.push_str(&predicate);
        }
        let row = client
            .query_one(&sql, &crate::postgres::sql_params(&params))
            .await
            .map_err(|error| crate::postgres::format_pg_error(&error))?;
        let count: i64 = row.try_get(0).map_err(|error| error.to_string())?;
        Some(count.max(0) as u64)
    } else {
        None
    };
    let (sql, params) = build_page_query_with_cursor(
        schema,
        table,
        &meta,
        offset,
        fetch_limit,
        filters,
        sort,
        after,
    )?;
    let rows = client
        .query(&sql, &crate::postgres::sql_params(&params))
        .await
        .map_err(|error| crate::postgres::format_pg_error(&error))?;
    let mut budget = common::QueryBudget::new();
    let mut page_rows = Vec::with_capacity(fetch_limit as usize);
    for row in rows {
        let mut values = Vec::with_capacity(meta.columns.len());
        let mut truncated = Vec::with_capacity(meta.columns.len());
        for index in 0..meta.columns.len() {
            let value = row
                .try_get::<_, Option<String>>(index)
                .map_err(|error| error.to_string())?;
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
        columns: meta.columns,
        rows: page_rows,
        offset,
        limit,
        total_rows,
        has_more,
        editable: false,
        next_cursor,
    })
}

#[cfg(test)]
mod tests {
    use super::{build_filter_predicate, build_page_query_with_cursor};
    use crate::common::TableMeta;
    use crate::models::{
        ColumnInfo, FilterConnector, FilterKind, FilterOperator, TableFilter, TableSort,
    };

    fn meta() -> TableMeta {
        TableMeta::new(
            vec![
                ColumnInfo {
                    name: "id".into(),
                    data_type: "bigint".into(),
                    filter_type: "bigint".into(),
                    filter_kind: FilterKind::Number,
                    sortable: true,
                    nullable: false,
                    primary_key: true,
                    generated: false,
                    identity: false,
                },
                ColumnInfo {
                    name: "name".into(),
                    data_type: "character varying".into(),
                    filter_type: "character varying".into(),
                    filter_kind: FilterKind::Text,
                    sortable: true,
                    nullable: false,
                    primary_key: false,
                    generated: false,
                    identity: false,
                },
            ],
            Some("r".into()),
        )
    }

    #[test]
    fn page_query_avoids_postgres_system_columns() {
        let sort = TableSort {
            column: "name".into(),
            descending: true,
            additional: Vec::new(),
        };
        let (sql, params) =
            build_page_query_with_cursor("public", "users", &meta(), 0, 10, &[], Some(&sort), None)
                .expect("query");
        assert!(sql.contains("SELECT \"id\"::text, \"name\"::text"));
        assert!(!sql.contains("xmin"));
        assert!(!sql.contains("ctid"));
        assert!(sql.contains("ORDER BY \"users\".\"name\" DESC, \"users\".\"id\" ASC"));
        assert!(params.is_empty());
    }

    #[test]
    fn filter_predicate_uses_postgres_placeholders() {
        let filters = vec![TableFilter {
            connector: FilterConnector::And,
            column: "name".into(),
            operator: FilterOperator::Contains,
            value: Some("Ada".into()),
            open_groups: 0,
            close_groups: 0,
        }];
        let mut params = Vec::new();
        let predicate = build_filter_predicate(&meta(), &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert!(predicate.contains("strpos(lower(\"name\"::text)"));
        assert_eq!(params, vec![Some("Ada".into())]);
    }
}
