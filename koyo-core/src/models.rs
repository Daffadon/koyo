use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum SslMode {
    #[default]
    VerifyFull,
    Disable,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Engine {
    #[default]
    Postgres,
    Sqlite,
    Mysql,
    Mariadb,
    SqlServer,
    Oracle,
    D1,
    #[serde(rename = "clickhouse")]
    ClickHouse,
    #[serde(rename = "cockroachdb")]
    CockroachDb,
}

impl Engine {
    pub fn is_sqlite(self) -> bool {
        matches!(self, Self::Sqlite)
    }

    /// D1 is SQLite over HTTP: same dialect, no local file.
    pub fn is_d1(self) -> bool {
        matches!(self, Self::D1)
    }

    pub fn uses_port(self) -> bool {
        !self.is_sqlite() && !self.is_d1()
    }

    pub fn needs_password(self) -> bool {
        !self.is_sqlite()
    }

    pub fn is_postgres(self) -> bool {
        matches!(self, Self::Postgres)
    }

    pub fn is_cockroach(self) -> bool {
        matches!(self, Self::CockroachDb)
    }

    pub fn is_clickhouse(self) -> bool {
        matches!(self, Self::ClickHouse)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: Uuid,
    pub name: String,
    /// Optional folder/group shown in the connection lists. Empty means ungrouped.
    #[serde(default)]
    pub group: String,
    #[serde(default)]
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    #[serde(default)]
    pub ssl_mode: SslMode,
    #[serde(default)]
    pub sqlite_path: String,
    /// Optional UI accent: none, red, amber, green, blue, or purple.
    #[serde(default)]
    pub color: String,
    /// When true, Koyo blocks writes, DDL, staged table edits, and SQL scripts.
    #[serde(default)]
    pub read_only: bool,
}

#[derive(Clone, Debug)]
pub struct ProfileInput {
    pub id: Option<Uuid>,
    pub name: String,
    pub group: String,
    pub engine: Engine,
    pub host: String,
    pub port: u16,
    pub database: String,
    pub username: String,
    pub ssl_mode: SslMode,
    pub sqlite_path: String,
    pub color: String,
    pub read_only: bool,
}

#[derive(Clone, Debug)]
pub struct ConnectionInfo {
    pub session_id: Uuid,
    pub profile: ConnectionProfile,
    pub server_version: String,
    pub current_user: String,
}

#[derive(Clone, Debug)]
pub struct TableSummary {
    pub schema: String,
    pub name: String,
    pub editable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemaObjectKind {
    Table,
    View,
    Function,
    Trigger,
}

#[derive(Clone, Debug)]
pub struct SchemaObject {
    pub schema: String,
    pub name: String,
    pub kind: SchemaObjectKind,
}

#[derive(Clone, Debug)]
pub struct ForeignKeyInfo {
    pub schema: String,
    pub table: String,
    pub column: String,
    pub referenced_schema: String,
    pub referenced_table: String,
    pub referenced_column: String,
    pub constraint_name: String,
}

#[derive(Clone, Debug)]
pub struct TableIndexInfo {
    pub name: String,
    pub columns: Vec<String>,
    pub unique: bool,
    pub primary: bool,
}

#[derive(Clone, Debug)]
pub struct MetadataItem {
    pub name: String,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct MetadataGroup {
    pub name: String,
    pub items: Vec<MetadataItem>,
}

#[derive(Clone, Debug)]
pub struct ColumnInfo {
    pub name: String,
    pub data_type: String,
    pub filter_type: String,
    pub filter_kind: FilterKind,
    pub sortable: bool,
    pub nullable: bool,
    pub primary_key: bool,
    pub generated: bool,
    pub identity: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    Text,
    Number,
    Temporal,
    Boolean,
    Other,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FilterConnector {
    #[default]
    And,
    Or,
}

#[derive(Clone, Debug)]
pub struct TableFilter {
    pub column: String,
    pub operator: FilterOperator,
    pub value: Option<String>,
    /// How this condition joins to the previous condition in the filter list.
    pub connector: FilterConnector,
    /// Opening parentheses emitted immediately before this condition.
    pub open_groups: u8,
    /// Closing parentheses emitted immediately after this condition.
    pub close_groups: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterOperator {
    Contains,
    Equals,
    NotEquals,
    LessThan,
    LessThanOrEqual,
    GreaterThan,
    GreaterThanOrEqual,
    IsNull,
    IsNotNull,
    IsTrue,
    IsFalse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSortKey {
    pub column: String,
    pub descending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableSort {
    pub column: String,
    pub descending: bool,
    /// Further sort keys applied after the primary key, in order.
    pub additional: Vec<TableSortKey>,
}

impl TableSort {
    pub fn single(column: impl Into<String>, descending: bool) -> Self {
        Self {
            column: column.into(),
            descending,
            additional: Vec::new(),
        }
    }

    pub fn keys(&self) -> impl Iterator<Item = (&str, bool)> {
        std::iter::once((self.column.as_str(), self.descending)).chain(
            self.additional
                .iter()
                .map(|key| (key.column.as_str(), key.descending)),
        )
    }
}

#[derive(Clone, Debug)]
pub struct GridRow {
    pub version: String,
    pub key: Vec<Option<String>>,
    pub values: Vec<Option<String>>,
    pub truncated: Vec<bool>,
}

#[derive(Clone, Debug)]
pub struct TablePage {
    pub columns: Vec<ColumnInfo>,
    pub rows: Vec<GridRow>,
    pub offset: u32,
    pub limit: u32,
    pub total_rows: Option<u64>,
    pub has_more: bool,
    pub editable: bool,
    /// Ordered-column values of the last row when keyset pagination is safe;
    /// pass them back to fetch the next page without offset drift.
    pub next_cursor: Option<Vec<Option<String>>>,
}

#[derive(Clone, Debug)]
pub struct ColumnCatalogEntry {
    pub schema: String,
    pub table: String,
    pub column: String,
    pub data_type: String,
    pub nullable: bool,
    pub primary_key: bool,
}

#[derive(Clone, Debug)]
pub struct QueryResultSet {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Debug)]
pub struct QueryOutput {
    pub result_sets: Vec<QueryResultSet>,
    pub affected_rows: Vec<u64>,
    pub truncated: bool,
}

#[derive(Debug)]
pub enum GridChange {
    Insert {
        values: BTreeMap<String, Option<String>>,
    },
    Update {
        key: Vec<Option<String>>,
        version: String,
        values: BTreeMap<String, Option<String>>,
        original: Vec<Option<String>>,
        truncated: Vec<bool>,
    },
    Delete {
        key: Vec<Option<String>>,
        version: String,
        original: Vec<Option<String>>,
        truncated: Vec<bool>,
    },
}

#[derive(Debug)]
pub struct ApplySummary {
    pub applied: usize,
}
