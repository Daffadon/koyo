use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use koyo_core::SessionManager;
use koyo_core::database;
use koyo_core::models::{
    ColumnCatalogEntry, Engine, ForeignKeyInfo, SchemaObject, SchemaObjectKind, TableSummary,
};
use uuid::Uuid;

use super::{AI_MAX_TOOL_ITEMS, AI_TOOL_TIMEOUT};

pub(crate) fn engine_name(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgres => "PostgreSQL",
        Engine::Sqlite => "SQLite",
        Engine::Mysql => "MySQL",
        Engine::Mariadb => "MariaDB",
        Engine::SqlServer => "SQL Server",
        Engine::Oracle => "Oracle",
        Engine::D1 => "Cloudflare D1",
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AiToolCall {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) arguments: String,
}

#[derive(Clone, Default)]
pub(crate) struct AiToolContext {
    pub(crate) manager: Option<Arc<SessionManager>>,
    pub(crate) session_id: Option<Uuid>,
    pub(crate) engine: Option<Engine>,
    pub(crate) database: String,
    pub(crate) tables: Vec<TableSummary>,
    pub(crate) objects: Vec<SchemaObject>,
    pub(crate) columns: Vec<ColumnCatalogEntry>,
}

#[derive(Clone, Debug)]
pub(crate) struct AiToolSpec {
    pub(crate) name: &'static str,
    pub(crate) description: &'static str,
    pub(crate) parameters: serde_json::Value,
}

pub(crate) fn tool_parameters(
    properties: serde_json::Value,
    required: &[&str],
) -> serde_json::Value {
    if required.is_empty() {
        serde_json::json!({"type": "object", "properties": properties})
    } else {
        serde_json::json!({"type": "object", "properties": properties, "required": required})
    }
}

pub(crate) fn tool_specs() -> Vec<AiToolSpec> {
    let relation_args = || {
        serde_json::json!({
            "schema": {"type": "string", "description": "Schema name; omit when the table name is unique."},
            "table": {"type": "string", "description": "Table or view name."}
        })
    };
    vec![
        AiToolSpec {
            name: "list_tables",
            description: "List tables and views in the active Koyo connection. Call this first before asking about columns, indexes, or foreign keys.",
            parameters: tool_parameters(serde_json::json!({}), &[]),
        },
        AiToolSpec {
            name: "list_columns",
            description: "List columns with data types, nullability, and primary-key flags for one table or view in the active connection.",
            parameters: tool_parameters(relation_args(), &["table"]),
        },
        AiToolSpec {
            name: "list_indexes",
            description: "List indexes for one table in the active connection, including column order, uniqueness, and primary-key status.",
            parameters: tool_parameters(relation_args(), &["table"]),
        },
        AiToolSpec {
            name: "list_foreign_keys",
            description: "List foreign keys for one table, or for the whole active connection when table is omitted.",
            parameters: tool_parameters(relation_args(), &[]),
        },
    ]
}

pub(crate) fn arg_str<'a>(args: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

pub(crate) fn resolve_relation(
    args: &serde_json::Value,
    context: &AiToolContext,
) -> Result<(String, String), String> {
    let table = arg_str(args, "table")
        .ok_or_else(|| "Missing required string argument `table`.".to_string())?;
    let schema = arg_str(args, "schema");
    let mut matches = BTreeSet::new();
    for summary in &context.tables {
        if summary.name.eq_ignore_ascii_case(table)
            && schema.is_none_or(|schema| summary.schema.eq_ignore_ascii_case(schema))
        {
            matches.insert((summary.schema.clone(), summary.name.clone()));
        }
    }
    for object in &context.objects {
        if matches!(
            object.kind,
            SchemaObjectKind::Table | SchemaObjectKind::View
        ) && object.name.eq_ignore_ascii_case(table)
            && schema.is_none_or(|schema| object.schema.eq_ignore_ascii_case(schema))
        {
            matches.insert((object.schema.clone(), object.name.clone()));
        }
    }
    if matches.len() == 1 {
        return Ok(matches.into_iter().next().expect("one match"));
    }
    if matches.len() > 1 {
        let names = matches
            .iter()
            .map(|(schema, table)| format!("{schema}.{table}"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(format!(
            "Relation `{table}` matches multiple schemas: {names}. Pass `schema`."
        ));
    }
    if let Some(schema) = schema {
        return Ok((schema.to_string(), table.to_string()));
    }
    Err(format!(
        "Unknown relation `{table}`. Call list_tables first."
    ))
}

pub(crate) fn active_session(
    context: &AiToolContext,
) -> Result<(Arc<SessionManager>, Uuid), String> {
    let manager = context
        .manager
        .clone()
        .ok_or_else(|| "No active database connection.".to_string())?;
    let session_id = context
        .session_id
        .ok_or_else(|| "No active database connection.".to_string())?;
    Ok((manager, session_id))
}

pub(crate) fn list_tables_tool(context: &AiToolContext) -> Result<serde_json::Value, String> {
    let engine = context
        .engine
        .ok_or_else(|| "No active database connection.".to_string())?;
    let mut relations = BTreeMap::<(String, String), &'static str>::new();
    for table in &context.tables {
        relations
            .entry((table.schema.clone(), table.name.clone()))
            .or_insert(if table.editable {
                "table"
            } else {
                "table/read-only"
            });
    }
    for object in &context.objects {
        match object.kind {
            SchemaObjectKind::View => {
                relations.insert(
                    (object.schema.clone(), object.name.clone()),
                    "view/read-only",
                );
            }
            SchemaObjectKind::Table => {
                relations
                    .entry((object.schema.clone(), object.name.clone()))
                    .or_insert("table");
            }
            _ => {}
        }
    }
    let truncated = relations.len() > AI_MAX_TOOL_ITEMS;
    let relations = relations
        .into_iter()
        .take(AI_MAX_TOOL_ITEMS)
        .map(|((schema, name), kind)| {
            serde_json::json!({"schema": schema, "name": name, "kind": kind})
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "engine": engine_name(engine),
        "database": context.database,
        "relations": relations,
        "truncated": truncated,
    }))
}

pub(crate) fn list_columns_tool(
    args: &serde_json::Value,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let (schema, table) = resolve_relation(args, context)?;
    let columns = context
        .columns
        .iter()
        .filter(|column| {
            column.schema.eq_ignore_ascii_case(&schema) && column.table.eq_ignore_ascii_case(&table)
        })
        .collect::<Vec<_>>();
    if columns.is_empty() {
        return Err(format!(
            "No column metadata for `{schema}.{table}`. Call list_tables first."
        ));
    }
    let truncated = columns.len() > AI_MAX_TOOL_ITEMS;
    let columns = columns
        .into_iter()
        .take(AI_MAX_TOOL_ITEMS)
        .map(|column| {
            serde_json::json!({
                "schema": column.schema,
                "table": column.table,
                "name": column.column,
                "data_type": column.data_type,
                "nullable": column.nullable,
                "primary_key": column.primary_key,
            })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "schema": schema,
        "table": table,
        "columns": columns,
        "truncated": truncated,
    }))
}

pub(crate) fn foreign_key_json(key: &ForeignKeyInfo) -> serde_json::Value {
    serde_json::json!({
        "schema": key.schema,
        "table": key.table,
        "column": key.column,
        "referenced_schema": key.referenced_schema,
        "referenced_table": key.referenced_table,
        "referenced_column": key.referenced_column,
        "constraint_name": key.constraint_name,
    })
}

pub(crate) async fn list_indexes_tool(
    args: &serde_json::Value,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let (manager, session_id) = active_session(context)?;
    let (schema, table) = resolve_relation(args, context)?;
    let indexes = tokio::time::timeout(
        AI_TOOL_TIMEOUT,
        database::list_indexes(&manager, session_id, &schema, &table),
    )
    .await
    .map_err(|_| "Timed out loading indexes.".to_string())??;
    let truncated = indexes.len() > AI_MAX_TOOL_ITEMS;
    let indexes = indexes
        .into_iter()
        .take(AI_MAX_TOOL_ITEMS)
        .map(|index| {
            serde_json::json!({
                "name": index.name,
                "columns": index.columns,
                "unique": index.unique,
                "primary": index.primary,
            })
        })
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "schema": schema,
        "table": table,
        "indexes": indexes,
        "truncated": truncated,
    }))
}

pub(crate) async fn list_foreign_keys_tool(
    args: &serde_json::Value,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let (manager, session_id) = active_session(context)?;
    if arg_str(args, "table").is_some() {
        let (schema, table) = resolve_relation(args, context)?;
        let keys = tokio::time::timeout(
            AI_TOOL_TIMEOUT,
            database::list_foreign_keys(&manager, session_id, &schema, &table),
        )
        .await
        .map_err(|_| "Timed out loading foreign keys.".to_string())??;
        let truncated = keys.len() > AI_MAX_TOOL_ITEMS;
        let keys = keys
            .iter()
            .take(AI_MAX_TOOL_ITEMS)
            .map(foreign_key_json)
            .collect::<Vec<_>>();
        return Ok(serde_json::json!({
            "schema": schema,
            "table": table,
            "foreign_keys": keys,
            "truncated": truncated,
        }));
    }
    let keys = tokio::time::timeout(
        AI_TOOL_TIMEOUT,
        database::list_all_foreign_keys(&manager, session_id),
    )
    .await
    .map_err(|_| "Timed out loading foreign keys.".to_string())??;
    let truncated = keys.len() > AI_MAX_TOOL_ITEMS;
    let keys = keys
        .iter()
        .take(AI_MAX_TOOL_ITEMS)
        .map(foreign_key_json)
        .collect::<Vec<_>>();
    Ok(serde_json::json!({
        "foreign_keys": keys,
        "truncated": truncated,
    }))
}

pub(crate) fn tool_error_json(error: impl Into<String>) -> String {
    serde_json::json!({"error": error.into()}).to_string()
}

pub(crate) async fn execute_tool_result(
    call: &AiToolCall,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let args = if call.arguments.trim().is_empty() {
        Ok(serde_json::json!({}))
    } else {
        serde_json::from_str::<serde_json::Value>(&call.arguments)
    };
    let args = match args {
        Ok(value) if value.is_object() => value,
        Ok(_) => return Err("Tool arguments must be a JSON object.".to_string()),
        Err(error) => return Err(format!("Invalid tool arguments: {error}")),
    };
    match call.name.as_str() {
        "list_tables" => list_tables_tool(context),
        "list_columns" => list_columns_tool(&args, context),
        "list_indexes" => list_indexes_tool(&args, context).await,
        "list_foreign_keys" => list_foreign_keys_tool(&args, context).await,
        other => Err(format!("Unknown tool `{other}`.")),
    }
}

pub(crate) async fn execute_tool(call: &AiToolCall, context: &AiToolContext) -> String {
    match execute_tool_result(call, context).await {
        Ok(value) => value.to_string(),
        Err(error) => tool_error_json(error),
    }
}
