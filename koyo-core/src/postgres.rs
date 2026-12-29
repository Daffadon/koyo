use crate::common::{
    self, MAX_CELL_CHARS, TableMeta, ensure_writable, find_column, quote_identifier,
};
use crate::models::{
    ColumnCatalogEntry, ColumnInfo, FilterKind, ForeignKeyInfo, MetadataGroup, MetadataItem,
    SchemaObject, SchemaObjectKind, TableFilter, TableIndexInfo, TableSort, TableSummary,
};
use std::collections::BTreeMap;
use tokio_postgres::{Client, types::ToSql};

pub(crate) async fn list_tables_pg(client: &Client) -> Result<Vec<TableSummary>, String> {
    let rows = client
        .query(
            "SELECT n.nspname::text, t.relname::text,
                    EXISTS (
                        SELECT 1 FROM pg_catalog.pg_index i
                        WHERE i.indrelid = t.oid AND i.indisprimary
                    )
             FROM pg_catalog.pg_class t
             JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
             WHERE t.relkind IN ('r', 'p')
               AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND n.nspname NOT LIKE 'pg_toast%'
             ORDER BY n.nspname, t.relname",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;

    rows.into_iter()
        .map(|row| {
            Ok(TableSummary {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                name: row.try_get(1).map_err(|error| error.to_string())?,
                editable: row.try_get(2).map_err(|error| error.to_string())?,
            })
        })
        .collect()
}

pub(crate) async fn list_indexes_pg(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Vec<TableIndexInfo>, String> {
    let rows = client
        .query(
            "SELECT ic.relname::text, a.attname::text,
                    i.indisunique, i.indisprimary
             FROM pg_catalog.pg_index i
             JOIN pg_catalog.pg_class t ON t.oid = i.indrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
             JOIN pg_catalog.pg_class ic ON ic.oid = i.indexrelid
             JOIN LATERAL unnest(i.indkey) WITH ORDINALITY AS key(attnum, position)
               ON key.position <= i.indnkeyatts::bigint
             LEFT JOIN pg_catalog.pg_attribute a
               ON a.attrelid = t.oid AND a.attnum = key.attnum
             WHERE n.nspname = $1 AND t.relname = $2
             ORDER BY ic.relname, key.position",
            &[&schema, &table],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;

    let mut indexes: Vec<TableIndexInfo> = Vec::new();
    for row in rows {
        let name: String = row.try_get(0).map_err(|error| error.to_string())?;
        let column: String = row
            .try_get::<_, Option<String>>(1)
            .map_err(|error| error.to_string())?
            .unwrap_or_else(|| "(expression)".into());
        let unique = row.try_get(2).map_err(|error| error.to_string())?;
        let primary = row.try_get(3).map_err(|error| error.to_string())?;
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

pub(crate) async fn list_columns_pg(client: &Client) -> Result<Vec<ColumnCatalogEntry>, String> {
    let rows = client
        .query(
            "SELECT n.nspname::text, c.relname::text, a.attname::text,
                    pg_catalog.format_type(a.atttypid, a.atttypmod),
                    NOT a.attnotnull,
                    EXISTS (
                        SELECT 1 FROM pg_catalog.pg_index i
                        WHERE i.indrelid = c.oid
                          AND i.indisprimary
                          AND a.attnum = ANY(i.indkey)
                    )
             FROM pg_catalog.pg_attribute a
             JOIN pg_catalog.pg_class c ON a.attrelid = c.oid
             JOIN pg_catalog.pg_namespace n ON c.relnamespace = n.oid
             WHERE a.attnum > 0
               AND NOT a.attisdropped
               AND c.relkind IN ('r', 'p', 'v', 'm')
               AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND n.nspname NOT LIKE 'pg_toast%'
             ORDER BY 1, 2, a.attnum",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    rows.into_iter()
        .map(|row| {
            Ok(ColumnCatalogEntry {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                table: row.try_get(1).map_err(|error| error.to_string())?,
                column: row.try_get(2).map_err(|error| error.to_string())?,
                data_type: row.try_get(3).map_err(|error| error.to_string())?,
                nullable: row.try_get(4).map_err(|error| error.to_string())?,
                primary_key: row.try_get(5).map_err(|error| error.to_string())?,
            })
        })
        .collect()
}

pub(crate) async fn list_schema_objects_pg(client: &Client) -> Result<Vec<SchemaObject>, String> {
    let rows = client
        .query(
            "SELECT n.nspname::text, c.relname::text,
                    CASE c.relkind WHEN 'v' THEN 'view' WHEN 'm' THEN 'view' ELSE 'table' END
             FROM pg_catalog.pg_class c
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE c.relkind IN ('r', 'p', 'v', 'm')
               AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND n.nspname NOT LIKE 'pg_toast%'
             UNION ALL
             SELECT DISTINCT n.nspname::text, p.proname::text, 'function'
             FROM pg_catalog.pg_proc p
             JOIN pg_catalog.pg_namespace n ON n.oid = p.pronamespace
             WHERE p.prokind <> 'p'
               AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND n.nspname NOT LIKE 'pg_toast%'
             UNION ALL
             SELECT DISTINCT n.nspname::text, t.tgname::text, 'trigger'
             FROM pg_catalog.pg_trigger t
             JOIN pg_catalog.pg_class c ON c.oid = t.tgrelid
             JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
             WHERE NOT t.tgisinternal
               AND n.nspname NOT IN ('pg_catalog', 'information_schema')
               AND n.nspname NOT LIKE 'pg_toast%'
             ORDER BY 1, 2, 3",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;

    rows.into_iter()
        .map(|row| {
            let kind = row
                .try_get::<_, String>(2)
                .map_err(|error| error.to_string())?;
            Ok(SchemaObject {
                schema: row.try_get(0).map_err(|error| error.to_string())?,
                name: row.try_get(1).map_err(|error| error.to_string())?,
                kind: schema_object_kind(&kind)?,
            })
        })
        .collect()
}

pub(crate) async fn list_foreign_keys_pg(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let rows = client
        .query(
            "SELECT sn.nspname::text, sc.relname::text, sa.attname::text,
                    tn.nspname::text, tc.relname::text, ta.attname::text,
                    con.conname::text
             FROM pg_catalog.pg_constraint con
             JOIN pg_catalog.pg_class sc ON sc.oid = con.conrelid
             JOIN pg_catalog.pg_namespace sn ON sn.oid = sc.relnamespace
             JOIN pg_catalog.pg_class tc ON tc.oid = con.confrelid
             JOIN pg_catalog.pg_namespace tn ON tn.oid = tc.relnamespace
             JOIN LATERAL unnest(con.conkey, con.confkey)
                  WITH ORDINALITY AS key(src_attnum, target_attnum, position) ON true
             JOIN pg_catalog.pg_attribute sa
                  ON sa.attrelid = sc.oid AND sa.attnum = key.src_attnum
             JOIN pg_catalog.pg_attribute ta
                  ON ta.attrelid = tc.oid AND ta.attnum = key.target_attnum
             WHERE con.contype = 'f'
               AND ((sn.nspname = $1 AND sc.relname = $2)
                    OR (tn.nspname = $1 AND tc.relname = $2))
             ORDER BY sn.nspname, sc.relname, con.conname, key.position",
            &[&schema, &table],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;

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

pub(crate) async fn list_all_foreign_keys_pg(
    client: &Client,
) -> Result<Vec<ForeignKeyInfo>, String> {
    let rows = client
        .query(
            "SELECT sn.nspname::text, sc.relname::text, sa.attname::text,
                    tn.nspname::text, tc.relname::text, ta.attname::text,
                    con.conname::text
             FROM pg_catalog.pg_constraint con
             JOIN pg_catalog.pg_class sc ON sc.oid = con.conrelid
             JOIN pg_catalog.pg_namespace sn ON sn.oid = sc.relnamespace
             JOIN pg_catalog.pg_class tc ON tc.oid = con.confrelid
             JOIN pg_catalog.pg_namespace tn ON tn.oid = tc.relnamespace
             JOIN LATERAL unnest(con.conkey, con.confkey)
                  WITH ORDINALITY AS key(src_attnum, target_attnum, position) ON true
             JOIN pg_catalog.pg_attribute sa
                  ON sa.attrelid = sc.oid AND sa.attnum = key.src_attnum
             JOIN pg_catalog.pg_attribute ta
                  ON ta.attrelid = tc.oid AND ta.attnum = key.target_attnum
             WHERE con.contype = 'f'
               AND sn.nspname NOT IN ('pg_catalog', 'information_schema')
               AND sn.nspname NOT LIKE 'pg_toast%'
             ORDER BY sn.nspname, sc.relname, con.conname, key.position",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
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

fn schema_object_kind(kind: &str) -> Result<SchemaObjectKind, String> {
    match kind {
        "table" => Ok(SchemaObjectKind::Table),
        "view" => Ok(SchemaObjectKind::View),
        "function" => Ok(SchemaObjectKind::Function),
        "trigger" => Ok(SchemaObjectKind::Trigger),
        other => Err(format!("Unknown schema object kind: {other}")),
    }
}

fn metadata_group(name: &str, items: Vec<MetadataItem>) -> Option<MetadataGroup> {
    (!items.is_empty()).then(|| MetadataGroup {
        name: name.to_string(),
        items,
    })
}

pub(crate) async fn list_database_metadata_pg(
    client: &Client,
) -> Result<Vec<MetadataGroup>, String> {
    let mut groups = Vec::new();

    let rows = client
        .query(
            "SELECT evtname::text, evtevent::text, evtenabled::text
             FROM pg_catalog.pg_event_trigger
             ORDER BY evtname",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    let items = rows
        .into_iter()
        .map(|row| {
            let event: String = row.try_get(1).map_err(|error| error.to_string())?;
            let enabled: String = row.try_get(2).map_err(|error| error.to_string())?;
            Ok(MetadataItem {
                name: row.try_get(0).map_err(|error| error.to_string())?,
                detail: format!("{event} ({enabled})"),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    groups.extend(metadata_group("Event Triggers", items));

    let rows = client
        .query(
            "SELECT e.extname::text, e.extversion::text, n.nspname::text
             FROM pg_catalog.pg_extension e
             JOIN pg_catalog.pg_namespace n ON n.oid = e.extnamespace
             ORDER BY e.extname",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    let items = rows
        .into_iter()
        .map(|row| {
            let version: String = row.try_get(1).map_err(|error| error.to_string())?;
            let schema: String = row.try_get(2).map_err(|error| error.to_string())?;
            Ok(MetadataItem {
                name: row.try_get(0).map_err(|error| error.to_string())?,
                detail: format!("{version}, schema {schema}"),
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    groups.extend(metadata_group("Extensions", items));

    let rows = client
        .query(
            "SELECT spcname::text,
                    COALESCE(NULLIF(pg_tablespace_location(oid), ''), 'default location')
             FROM pg_catalog.pg_tablespace
             ORDER BY spcname",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    let items = rows
        .into_iter()
        .map(|row| {
            Ok(MetadataItem {
                name: row.try_get(0).map_err(|error| error.to_string())?,
                detail: row.try_get(1).map_err(|error| error.to_string())?,
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    groups.extend(metadata_group("Storage", items));

    let row = client
        .query_one(
            "SELECT version(), current_database(), current_user,
                    pg_encoding_to_char(d.encoding), d.datcollate
             FROM pg_catalog.pg_database d
             WHERE d.datname = current_database()",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    let version: String = row.try_get(0).map_err(|error| error.to_string())?;
    let database: String = row.try_get(1).map_err(|error| error.to_string())?;
    let user: String = row.try_get(2).map_err(|error| error.to_string())?;
    let encoding: String = row.try_get(3).map_err(|error| error.to_string())?;
    let collation = row
        .try_get::<_, Option<String>>(4)
        .map_err(|error| error.to_string())?
        .unwrap_or_else(|| "default".into());
    groups.extend(metadata_group(
        "System Info",
        vec![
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
            MetadataItem {
                name: "Encoding".into(),
                detail: format!("{encoding}, collation {collation}"),
            },
        ],
    ));

    let rows = client
        .query(
            "SELECT rolname::text, rolsuper, rolcanlogin, rolcreaterole, rolcreatedb
             FROM pg_catalog.pg_roles
             ORDER BY rolname
             LIMIT 200",
            &[],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    let items = rows
        .into_iter()
        .map(|row| {
            let mut attributes = Vec::new();
            if row.try_get::<_, bool>(1).unwrap_or(false) {
                attributes.push("superuser");
            }
            if row.try_get::<_, bool>(2).unwrap_or(false) {
                attributes.push("login");
            }
            if row.try_get::<_, bool>(3).unwrap_or(false) {
                attributes.push("create role");
            }
            if row.try_get::<_, bool>(4).unwrap_or(false) {
                attributes.push("create db");
            }
            Ok(MetadataItem {
                name: row.try_get(0).map_err(|error| error.to_string())?,
                detail: if attributes.is_empty() {
                    "no attributes".to_string()
                } else {
                    attributes.join(", ")
                },
            })
        })
        .collect::<Result<Vec<_>, String>>()?;
    groups.extend(metadata_group("Roles", items));

    Ok(groups)
}

pub(crate) fn build_table_count_query(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    filters: &[TableFilter],
) -> Result<(String, Vec<Option<String>>), String> {
    let mut params = Vec::new();
    let predicate = build_filter_predicate(meta, filters, &mut params)?;
    let mut sql = format!("SELECT count(*) FROM {}", quote_relation(schema, table));
    if let Some(predicate) = predicate {
        sql.push_str(" WHERE ");
        sql.push_str(&predicate);
    }
    Ok((sql, params))
}

#[cfg(test)]
pub(crate) fn build_table_page_query(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    offset: u32,
    limit: u32,
    filters: &[TableFilter],
    sort: Option<&TableSort>,
) -> Result<(String, Vec<Option<String>>), String> {
    build_table_page_query_with_cursor(schema, table, meta, offset, limit, filters, sort, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_table_page_query_with_cursor(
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
        .map(page_column_expression)
        .collect::<Vec<_>>()
        .join(", ");
    let mut params = Vec::new();
    let filter_predicate = build_filter_predicate(meta, filters, &mut params)?;
    let is_view = matches!(meta.relation_kind.as_deref(), Some("v" | "m"));
    let order = build_order_by(meta, table, sort, is_view)?;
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
                    cast_placeholder_text(placeholder, column)
                },
            },
        )?,
        _ => None,
    };
    let keyset_active = keyset_predicate.is_some();
    let predicate =
        common::combine_predicates(filter_predicate.as_deref(), keyset_predicate.as_deref());
    let mut sql = if is_view {
        format!("SELECT {selected} FROM {}", quote_relation(schema, table))
    } else {
        format!(
            "SELECT xmin::text, {selected} FROM {}",
            quote_relation(schema, table)
        )
    };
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

pub(crate) fn page_column_expression(column: &ColumnInfo) -> String {
    let identifier = quote_identifier(&column.name);
    let limit = MAX_CELL_CHARS;
    if column.filter_type == "bytea" {
        let bytea_limit = (limit - 2) / 2;
        format!(
            "CASE WHEN octet_length({identifier}) > {bytea_limit} THEN E'\\x' || encode(substring({identifier} from 1 for {bytea_limit}), 'hex') || ' [truncated]' ELSE E'\\x' || encode({identifier}, 'hex') END"
        )
    } else {
        let text = format!("{identifier}::text");
        format!(
            "CASE WHEN length({text}) > {limit} THEN left({text}, {limit}) || ' [truncated]' ELSE {text} END"
        )
    }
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
                cast_placeholder_text(placeholder, column)
            },
        },
    )
}

fn build_order_by(
    meta: &TableMeta,
    table: &str,
    sort: Option<&TableSort>,
    is_view: bool,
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
    for column in meta.primary_columns() {
        if sort_columns
            .iter()
            .any(|existing| existing.name == column.name)
        {
            continue;
        }
        terms.push(format!("{} ASC", order_column(&column.name)));
    }
    if meta.primary_columns().next().is_none() {
        if is_view {
            if let Some(column) = meta.columns.iter().find(|column| {
                column.sortable
                    && sort_columns
                        .iter()
                        .all(|existing| existing.name != column.name)
            }) {
                terms.push(format!("{} ASC", order_column(&column.name)));
            }
        } else {
            if meta.relation_kind.as_deref() == Some("p") {
                terms.push("tableoid".to_string());
            }
            terms.push("ctid".to_string());
        }
    }
    if terms.is_empty() {
        return Err("Relation has no sortable columns.".into());
    }
    Ok(terms.join(", "))
}

pub(crate) async fn postgres_transaction_assigned(client: &Client) -> Result<bool, String> {
    match client.simple_query("SAVEPOINT koyo_tx_check").await {
        Ok(_) => {
            let _ = client.simple_query("RELEASE SAVEPOINT koyo_tx_check").await;
            Ok(true)
        }
        Err(error) => match error.code() {
            Some(code) if *code == tokio_postgres::error::SqlState::NO_ACTIVE_SQL_TRANSACTION => {
                Ok(false)
            }
            Some(code) if *code == tokio_postgres::error::SqlState::IN_FAILED_SQL_TRANSACTION => {
                Ok(true)
            }
            _ => Err(format_pg_error(&error)),
        },
    }
}

/// Postgres' top-level Display is only "db error"; the useful message,
/// SQLSTATE, detail, hint, and position live on the nested `DbError`.
pub(crate) fn format_pg_error(error: &tokio_postgres::Error) -> String {
    let Some(db_error) = error.as_db_error() else {
        return error.to_string();
    };
    let mut message = format!("SQLSTATE {}: {db_error}", db_error.code().code());
    if let Some(position) = db_error.position() {
        match position {
            tokio_postgres::error::ErrorPosition::Original(position) => {
                message.push_str(&format!("\nPOSITION: {position}"));
            }
            tokio_postgres::error::ErrorPosition::Internal { position, .. } => {
                message.push_str(&format!("\nPOSITION: {position}"));
            }
        }
    }
    if let Some(context) = db_error.where_() {
        message.push_str(&format!("\nCONTEXT: {context}"));
    }
    message
}

pub(crate) async fn load_table_meta(
    client: &Client,
    schema: &str,
    table: &str,
) -> Result<TableMeta, String> {
    let rows = client
        .query(
            "SELECT t.relkind::text, a.attname::text,
                    pg_catalog.format_type(a.atttypid, a.atttypmod),
                    pg_catalog.format_type(a.atttypid, NULL),
                    CASE COALESCE(base.typcategory, ty.typcategory)
                        WHEN 'S' THEN 'text'
                        WHEN 'E' THEN 'text'
                        WHEN 'N' THEN 'number'
                        WHEN 'D' THEN 'temporal'
                        WHEN 'T' THEN 'temporal'
                        WHEN 'B' THEN 'boolean'
                        ELSE 'other'
                    END,
                    EXISTS (
                        SELECT 1
                        FROM pg_catalog.pg_opclass oc
                        JOIN pg_catalog.pg_am am ON am.oid = oc.opcmethod
                        WHERE am.amname = 'btree'
                          AND oc.opcdefault
                          AND (
                              oc.opcintype = COALESCE(base.oid, ty.oid)
                              -- varchar/char share text's btree opclass; enums use anyenum.
                              OR (COALESCE(base.typcategory, ty.typcategory) = 'S'
                                  AND oc.opcintype = 'pg_catalog.text'::regtype)
                              OR (COALESCE(base.typcategory, ty.typcategory) = 'E'
                                  AND oc.opcintype = 'pg_catalog.anyenum'::regtype)
                          )
                    ),
                    NOT a.attnotnull, a.attgenerated <> '', a.attidentity <> '',
                    COALESCE(i.indisprimary AND a.attnum = ANY(i.indkey), false)
             FROM pg_catalog.pg_class t
             JOIN pg_catalog.pg_namespace n ON n.oid = t.relnamespace
             JOIN pg_catalog.pg_attribute a ON a.attrelid = t.oid
             JOIN pg_catalog.pg_type ty ON ty.oid = a.atttypid
             LEFT JOIN pg_catalog.pg_type base ON base.oid = ty.typbasetype
             LEFT JOIN pg_catalog.pg_index i
               ON i.indrelid = t.oid AND i.indisprimary
             WHERE n.nspname::text = $1 AND t.relname::text = $2
               AND t.relkind IN ('r', 'p', 'v', 'm')
               AND a.attnum > 0 AND NOT a.attisdropped
             ORDER BY a.attnum",
            &[&schema, &table],
        )
        .await
        .map_err(|error| format_pg_error(&error))?;
    if rows.is_empty() {
        return Err(
            "Relation does not exist or is not a table, view, or materialized view.".into(),
        );
    }

    let mut columns = Vec::with_capacity(rows.len());
    let mut relation_kind = String::new();
    for row in rows {
        relation_kind = row.try_get(0).map_err(|error| error.to_string())?;
        let filter_kind = match row
            .try_get::<_, String>(4)
            .map_err(|error| error.to_string())?
            .as_str()
        {
            "text" => FilterKind::Text,
            "number" => FilterKind::Number,
            "temporal" => FilterKind::Temporal,
            "boolean" => FilterKind::Boolean,
            _ => FilterKind::Other,
        };
        let data_type: String = row.try_get(2).map_err(|error| error.to_string())?;
        let filter_type: String = row.try_get(3).map_err(|error| error.to_string())?;
        if !valid_type_name(&filter_type) {
            return Err("PostgreSQL returned an invalid column type name.".into());
        }
        columns.push(ColumnInfo {
            name: row.try_get(1).map_err(|error| error.to_string())?,
            data_type,
            filter_type,
            filter_kind,
            sortable: row.try_get(5).map_err(|error| error.to_string())?,
            nullable: row.try_get(6).map_err(|error| error.to_string())?,
            primary_key: row.try_get(9).map_err(|error| error.to_string())?,
            generated: row.try_get(7).map_err(|error| error.to_string())?,
            identity: row.try_get(8).map_err(|error| error.to_string())?,
        });
    }
    Ok(TableMeta::new(columns, Some(relation_kind)))
}

pub(crate) fn build_insert(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    values: BTreeMap<String, Option<String>>,
) -> Result<(String, Vec<Option<String>>), String> {
    let mut params = Vec::with_capacity(values.len());
    let mut names = Vec::with_capacity(values.len());
    let mut placeholders = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = find_column(&meta.columns, &name)?;
        ensure_writable(column)?;
        names.push(quote_identifier(&name));
        params.push(value);
        placeholders.push(cast_placeholder(params.len(), column));
    }

    let relation = quote_relation(schema, table);
    let sql = if names.is_empty() {
        format!("INSERT INTO {relation} DEFAULT VALUES")
    } else {
        format!(
            "INSERT INTO {relation} ({}) VALUES ({})",
            names.join(", "),
            placeholders.join(", ")
        )
    };
    Ok((sql, params))
}

pub(crate) fn build_update(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    key: Vec<Option<String>>,
    version: String,
    values: BTreeMap<String, Option<String>>,
) -> Result<(String, Vec<Option<String>>), String> {
    if values.is_empty() {
        return Err("Update contains no changed values.".into());
    }
    let mut params = Vec::with_capacity(values.len() + key.len() + 1);
    let mut assignments = Vec::with_capacity(values.len());
    for (name, value) in values {
        let column = find_column(&meta.columns, &name)?;
        ensure_writable(column)?;
        params.push(value);
        assignments.push(format!(
            "{} = {}",
            quote_identifier(&name),
            cast_placeholder(params.len(), column)
        ));
    }
    let predicate = append_key_predicate(meta, key, version, &mut params)?;
    let sql = format!(
        "UPDATE {} SET {} WHERE {predicate}",
        quote_relation(schema, table),
        assignments.join(", ")
    );
    Ok((sql, params))
}

pub(crate) fn build_delete(
    schema: &str,
    table: &str,
    meta: &TableMeta,
    key: Vec<Option<String>>,
    version: String,
) -> Result<(String, Vec<Option<String>>), String> {
    let mut params = Vec::with_capacity(key.len() + 1);
    let predicate = append_key_predicate(meta, key, version, &mut params)?;
    Ok((
        format!(
            "DELETE FROM {} WHERE {predicate}",
            quote_relation(schema, table)
        ),
        params,
    ))
}

fn append_key_predicate(
    meta: &TableMeta,
    key: Vec<Option<String>>,
    version: String,
    params: &mut Vec<Option<String>>,
) -> Result<String, String> {
    let primary_count = meta.primary_columns().count();
    if primary_count == 0 || key.len() != primary_count {
        return Err("Grid edit has invalid primary-key values.".into());
    }

    let mut predicates = Vec::with_capacity(primary_count + 1);
    for (column, value) in meta.primary_columns().zip(key) {
        if value.is_none() {
            return Err("Primary-key values cannot be NULL.".into());
        }
        params.push(value);
        predicates.push(format!(
            "{} = {}",
            quote_identifier(&column.name),
            cast_placeholder(params.len(), column)
        ));
    }
    params.push(Some(version));
    predicates.push(format!("xmin::text = ${}::text", params.len()));
    Ok(predicates.join(" AND "))
}

pub(crate) fn cast_placeholder(index: usize, column: &ColumnInfo) -> String {
    cast_placeholder_text(&format!("${index}"), column)
}

pub(crate) fn cast_placeholder_text(placeholder: &str, column: &ColumnInfo) -> String {
    let cast_type = match column.filter_type.as_str() {
        "character" => "bpchar",
        "character[]" => "bpchar[]",
        "bit" => "bit varying",
        "bit[]" => "bit varying[]",
        other => other,
    };
    format!("{placeholder}::text::{cast_type}")
}

pub(crate) fn valid_type_name(name: &str) -> bool {
    let mut base = name;
    while let Some(stripped) = base.strip_suffix("[]") {
        base = stripped;
    }
    if base.is_empty() {
        return false;
    }
    if matches!(
        base,
        "character varying"
            | "double precision"
            | "bit varying"
            | "time without time zone"
            | "time with time zone"
            | "timestamp without time zone"
            | "timestamp with time zone"
    ) {
        return true;
    }
    let Some((first, rest)) = consume_pg_ident(base) else {
        return false;
    };
    if first.is_empty() {
        return false;
    }
    if rest.is_empty() {
        return true;
    }
    let Some(after_dot) = rest.strip_prefix('.') else {
        return false;
    };
    matches!(consume_pg_ident(after_dot), Some((second, "")) if !second.is_empty())
}

fn consume_pg_ident(input: &str) -> Option<(&str, &str)> {
    let bytes = input.as_bytes();
    if bytes.first() == Some(&b'"') {
        let mut index = 1;
        while index < bytes.len() {
            if bytes[index] == b'"' {
                if bytes.get(index + 1) == Some(&b'"') {
                    index += 2;
                    continue;
                }
                return Some((&input[..=index], &input[index + 1..]));
            }
            if bytes[index] == 0 {
                return None;
            }
            index += 1;
        }
        None
    } else {
        let mut end = 0;
        for (index, ch) in input.char_indices() {
            let ok = if index == 0 {
                ch.is_ascii_alphabetic() || ch == '_'
            } else {
                ch.is_ascii_alphanumeric() || ch == '_' || ch == '$'
            };
            if ok {
                end = index + ch.len_utf8();
            } else {
                break;
            }
        }
        (end > 0).then(|| (&input[..end], &input[end..]))
    }
}

pub(crate) fn sql_params(values: &[Option<String>]) -> Vec<&(dyn ToSql + Sync)> {
    values
        .iter()
        .map(|value| value as &(dyn ToSql + Sync))
        .collect()
}

fn quote_relation(schema: &str, table: &str) -> String {
    crate::common::quote_relation(schema, table, quote_identifier)
}
