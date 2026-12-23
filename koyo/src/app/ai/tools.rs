use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use koyo_core::SessionManager;
use koyo_core::database;
use koyo_core::models::{
    ColumnCatalogEntry, Engine, ForeignKeyInfo, SchemaObject, SchemaObjectKind, TableSummary,
};
use serde::Deserialize;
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

fn relation_args() -> serde_json::Value {
    serde_json::json!({
        "schema": {"type": "string", "description": "Schema name; omit when the table name is unique."},
        "table": {"type": "string", "description": "Table or view name."}
    })
}

/// Read-only schema tools shared by the in-app assistant and Agent Bridge.
/// Each variant owns its argument type and execution, keeping provider-facing
/// specs and dispatch in one place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AiToolKind {
    ListTables,
    ListColumns,
    ListIndexes,
    ListForeignKeys,
}

impl AiToolKind {
    pub(crate) const ALL: [Self; 4] = [
        Self::ListTables,
        Self::ListColumns,
        Self::ListIndexes,
        Self::ListForeignKeys,
    ];

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::ListTables => "list_tables",
            Self::ListColumns => "list_columns",
            Self::ListIndexes => "list_indexes",
            Self::ListForeignKeys => "list_foreign_keys",
        }
    }

    pub(crate) const fn description(self) -> &'static str {
        match self {
            Self::ListTables => {
                "List tables and views in the active Koyo connection. Call this first before asking about columns, indexes, or foreign keys."
            }
            Self::ListColumns => {
                "List columns with data types, nullability, and primary-key flags for one table or view in the active connection."
            }
            Self::ListIndexes => {
                "List indexes for one table in the active connection, including column order, uniqueness, and primary-key status."
            }
            Self::ListForeignKeys => {
                "List foreign keys for one table, or for the whole active connection when table is omitted."
            }
        }
    }

    pub(crate) const fn detail(self) -> &'static str {
        match self {
            Self::ListTables => "List tables and views with their schema and read-only state.",
            Self::ListColumns => "List columns with types, nullability, and primary-key flags.",
            Self::ListIndexes => "List indexes with column order, uniqueness, and primary status.",
            Self::ListForeignKeys => "List foreign keys for one table or the whole connection.",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tool| tool.name() == name)
    }

    fn parameters(self) -> serde_json::Value {
        match self {
            Self::ListTables => tool_parameters(serde_json::json!({}), &[]),
            Self::ListColumns | Self::ListIndexes => tool_parameters(relation_args(), &["table"]),
            Self::ListForeignKeys => tool_parameters(relation_args(), &[]),
        }
    }

    pub(crate) fn spec(self) -> AiToolSpec {
        AiToolSpec {
            name: self.name(),
            description: self.description(),
            parameters: self.parameters(),
        }
    }

    pub(crate) async fn execute_value(
        self,
        arguments: serde_json::Value,
        context: &AiToolContext,
    ) -> Result<serde_json::Value, String> {
        match self {
            Self::ListTables => {
                parse_tool_args::<NoArgs>(arguments)?;
                list_tables_tool(context)
            }
            Self::ListColumns => {
                let args = parse_tool_args::<RelationArgs>(arguments)?;
                list_columns_typed(args.required()?, context)
            }
            Self::ListIndexes => {
                let args = parse_tool_args::<RelationArgs>(arguments)?;
                list_indexes_typed(args.required()?, context).await
            }
            Self::ListForeignKeys => {
                let args = parse_tool_args::<RelationArgs>(arguments)?;
                list_foreign_keys_typed(args, context).await
            }
        }
    }
}

pub(crate) fn tool_specs() -> Vec<AiToolSpec> {
    AiToolKind::ALL.into_iter().map(AiToolKind::spec).collect()
}

#[derive(Debug, Deserialize)]
struct NoArgs {}

#[derive(Debug, Default, Deserialize)]
struct RelationArgs {
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    table: Option<String>,
}

impl RelationArgs {
    fn trimmed_table(&self) -> Option<String> {
        self.table
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    fn trimmed_schema(&self) -> Option<String> {
        self.schema
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    fn required(self) -> Result<RelationTarget, String> {
        let table = self
            .trimmed_table()
            .ok_or_else(|| "Missing required string argument `table`.".to_string())?;
        Ok(RelationTarget {
            schema: self.trimmed_schema(),
            table,
        })
    }

    fn optional(self) -> Option<RelationTarget> {
        let table = self.trimmed_table()?;
        Some(RelationTarget {
            schema: self.trimmed_schema(),
            table,
        })
    }
}

struct RelationTarget {
    schema: Option<String>,
    table: String,
}

impl RelationTarget {
    fn resolve(&self, context: &AiToolContext) -> Result<(String, String), String> {
        resolve_relation_parts(&self.table, self.schema.as_deref(), context)
    }
}

fn parse_tool_arguments(arguments: &str) -> Result<serde_json::Value, String> {
    if arguments.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    let value = serde_json::from_str::<serde_json::Value>(arguments)
        .map_err(|error| format!("Invalid tool arguments: {error}"))?;
    if value.is_object() {
        Ok(value)
    } else {
        Err("Tool arguments must be a JSON object.".to_string())
    }
}

fn parse_tool_args<T: serde::de::DeserializeOwned>(
    arguments: serde_json::Value,
) -> Result<T, String> {
    serde_json::from_value(arguments).map_err(|error| format!("Invalid tool arguments: {error}"))
}

fn resolve_relation_parts(
    table: &str,
    schema: Option<&str>,
    context: &AiToolContext,
) -> Result<(String, String), String> {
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

fn list_columns_typed(
    target: RelationTarget,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let (schema, table) = target.resolve(context)?;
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

async fn list_indexes_typed(
    target: RelationTarget,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let (manager, session_id) = active_session(context)?;
    let (schema, table) = target.resolve(context)?;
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

async fn list_foreign_keys_typed(
    args: RelationArgs,
    context: &AiToolContext,
) -> Result<serde_json::Value, String> {
    let (manager, session_id) = active_session(context)?;
    if let Some(target) = args.optional() {
        let (schema, table) = target.resolve(context)?;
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
    let args = parse_tool_arguments(&call.arguments)?;
    let kind = AiToolKind::from_name(&call.name)
        .ok_or_else(|| format!("Unknown tool `{}`.", call.name))?;
    kind.execute_value(args, context).await
}
