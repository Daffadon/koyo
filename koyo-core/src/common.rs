use crate::models::{
    ColumnInfo, FilterConnector, FilterKind, FilterOperator, GridRow, TableFilter, TableSort,
};
use std::fmt::Write;

pub const QUERY_ROW_LIMIT: usize = 1_000;
pub const TABLE_PAGE_LIMIT: u32 = 200;
pub const MAX_CELL_CHARS: usize = 65_536;
pub const MAX_RESULT_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_RESULT_SETS: usize = 64;
pub const MAX_AFFECTED_ROWS: usize = 64;

/// Budget shared by every SQL-result path. It caps each cell and the total
/// retained bytes while rows are copied, so an oversized result cannot grow
/// the client heap before a post-processing pass sees it.
pub struct QueryBudget {
    remaining: usize,
    truncated: bool,
}

impl Default for QueryBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl QueryBudget {
    pub fn new() -> Self {
        Self {
            remaining: MAX_RESULT_BYTES,
            truncated: false,
        }
    }

    pub fn exhausted(&self) -> bool {
        self.remaining == 0
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// Charge retained container/slot bytes that are not part of a value's
    /// string length. Returns false when the budget is exhausted.
    pub fn charge_bytes(&mut self, bytes: usize) -> bool {
        if self.remaining < bytes {
            self.remaining = 0;
            self.truncated = true;
            false
        } else {
            self.remaining -= bytes;
            true
        }
    }

    fn charge_slot(&mut self) -> bool {
        self.charge_bytes(std::mem::size_of::<Option<String>>())
    }

    pub fn column(&mut self, mut value: String) -> String {
        if !self.charge_slot() {
            return String::new();
        }
        let cap = self.remaining.min(MAX_CELL_CHARS);
        if value.len() > cap {
            value.truncate(floor_char_boundary(&value, cap));
            if !value.ends_with(" [truncated]") {
                value.push_str(" [truncated]");
            }
            self.truncated = true;
        }
        self.remaining = self.remaining.saturating_sub(value.len());
        value
    }

    pub fn cell(&mut self, value: Option<String>) -> Option<String> {
        self.page_cell_flagged(value).0
    }

    /// Table-page cells are retained for editing. Reports whether this cell was
    /// clipped or replaced so the UI refuses edits that would write partial data.
    pub fn page_cell_flagged(&mut self, value: Option<String>) -> (Option<String>, bool) {
        if !self.charge_slot() {
            return (None, true);
        }
        let Some(mut value) = value else {
            return (None, false);
        };
        if self.remaining == 0 && !value.is_empty() {
            self.truncated = true;
            return (None, true);
        }
        let cap = self.remaining.min(MAX_CELL_CHARS);
        let mut clipped = false;
        if value.len() > cap {
            value.truncate(floor_char_boundary(&value, cap));
            if !value.ends_with(" [truncated]") {
                value.push_str(" [truncated]");
            }
            self.truncated = true;
            clipped = true;
        }
        self.remaining = self.remaining.saturating_sub(value.len());
        (Some(value), clipped)
    }

    pub fn cell_str(&mut self, value: Option<&str>) -> Option<String> {
        if !self.charge_slot() {
            return None;
        }
        let value = value?;
        if self.remaining == 0 && !value.is_empty() {
            self.truncated = true;
            return None;
        }
        let cap = self.remaining.min(MAX_CELL_CHARS);
        let end = floor_char_boundary(value, cap);
        let clipped = end < value.len();
        let mut output = String::with_capacity(end + if clipped { 12 } else { 0 });
        output.push_str(&value[..end]);
        if clipped {
            output.push_str(" [truncated]");
            self.truncated = true;
        }
        self.remaining = self.remaining.saturating_sub(output.len());
        Some(output)
    }
}

fn floor_char_boundary(value: &str, mut index: usize) -> usize {
    if index >= value.len() {
        return value.len();
    }
    while !value.is_char_boundary(index) {
        index -= 1;
    }
    index
}

pub struct TableMeta {
    pub columns: Vec<ColumnInfo>,
    pub primary_indices: Vec<usize>,
    pub relation_kind: Option<String>,
}

impl TableMeta {
    pub fn new(columns: Vec<ColumnInfo>, relation_kind: Option<String>) -> Self {
        let primary_indices = columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.primary_key)
            .map(|(index, _)| index)
            .collect();
        Self {
            columns,
            primary_indices,
            relation_kind,
        }
    }

    pub fn primary_columns(&self) -> impl Iterator<Item = &ColumnInfo> {
        self.columns.iter().filter(|column| column.primary_key)
    }

    pub fn editable(&self) -> bool {
        if self.primary_indices.is_empty() {
            return false;
        }
        match self.relation_kind.as_deref() {
            Some(kind) => matches!(kind, "r" | "p"),
            None => true,
        }
    }
}

pub fn find_column<'a>(columns: &'a [ColumnInfo], name: &str) -> Result<&'a ColumnInfo, String> {
    columns
        .iter()
        .find(|column| column.name == name)
        .ok_or_else(|| format!("Column {name} does not exist in this table."))
}

pub fn ensure_filter_operator(column: &ColumnInfo, operator: FilterOperator) -> Result<(), String> {
    let allowed = match column.filter_kind {
        FilterKind::Text => matches!(
            operator,
            FilterOperator::Contains
                | FilterOperator::Equals
                | FilterOperator::NotEquals
                | FilterOperator::IsNull
                | FilterOperator::IsNotNull
        ),
        FilterKind::Number | FilterKind::Temporal => matches!(
            operator,
            FilterOperator::Equals
                | FilterOperator::NotEquals
                | FilterOperator::LessThan
                | FilterOperator::LessThanOrEqual
                | FilterOperator::GreaterThan
                | FilterOperator::GreaterThanOrEqual
                | FilterOperator::IsNull
                | FilterOperator::IsNotNull
        ),
        FilterKind::Boolean => matches!(
            operator,
            FilterOperator::IsTrue
                | FilterOperator::IsFalse
                | FilterOperator::IsNull
                | FilterOperator::IsNotNull
        ),
        FilterKind::Other => {
            matches!(operator, FilterOperator::IsNull | FilterOperator::IsNotNull)
        }
    };
    if allowed {
        Ok(())
    } else {
        Err(format!(
            "Filter operator is not valid for column {}.",
            column.name
        ))
    }
}

pub fn comparison_sql(operator: FilterOperator) -> Option<&'static str> {
    match operator {
        FilterOperator::Equals => Some("="),
        FilterOperator::NotEquals => Some("<>"),
        FilterOperator::LessThan => Some("<"),
        FilterOperator::LessThanOrEqual => Some("<="),
        FilterOperator::GreaterThan => Some(">"),
        FilterOperator::GreaterThanOrEqual => Some(">="),
        _ => None,
    }
}

/// Engine pieces shared by every filter-predicate builder. The loop is the
/// same for every engine; only quoting, placeholder syntax, and the
/// boolean/contains expressions differ, so those come in as closures.
pub struct FilterDialect<Q, B, C, T, W> {
    /// Quote one identifier (`"col"`, `` `col` ``, `[col]`).
    pub quote: Q,
    /// Push one bound value and return the placeholder that refers to it.
    pub bind: B,
    /// Build the `contains` predicate from (quoted identifier, placeholder).
    pub contains: C,
    /// Build the true/false predicate from the quoted identifier.
    pub boolean: T,
    /// Wrap a comparison placeholder in a cast when the engine needs one.
    pub wrap: W,
}

/// Build the shared `WHERE` predicate for table filters. Returns `None` when
/// there are no filters, otherwise the predicates joined by each condition's
/// `FilterConnector` (`AND` or `OR`).
pub fn build_filter_predicate<P, Q, B, C, T, W>(
    columns: &[ColumnInfo],
    filters: &[TableFilter],
    params: &mut Vec<P>,
    dialect: FilterDialect<Q, B, C, T, W>,
) -> Result<Option<String>, String>
where
    Q: Fn(&str) -> String,
    B: FnMut(&mut Vec<P>, &str) -> String,
    C: Fn(&str, &str) -> String,
    T: Fn(&str, bool) -> String,
    W: Fn(&ColumnInfo, &str) -> String,
{
    let FilterDialect {
        quote,
        mut bind,
        contains,
        boolean,
        wrap,
    } = dialect;
    let mut predicates = String::new();
    for (index, filter) in filters.iter().enumerate() {
        let column = find_column(columns, &filter.column)?;
        ensure_filter_operator(column, filter.operator)?;
        let identifier = quote(&column.name);
        let value = filter.value.as_deref();
        let predicate = match filter.operator {
            FilterOperator::Contains => {
                let value = value
                    .ok_or_else(|| format!("Filter on column {} needs a value.", column.name))?;
                let placeholder = bind(params, value);
                contains(&identifier, &placeholder)
            }
            FilterOperator::Equals
            | FilterOperator::NotEquals
            | FilterOperator::LessThan
            | FilterOperator::LessThanOrEqual
            | FilterOperator::GreaterThan
            | FilterOperator::GreaterThanOrEqual => {
                let value = value
                    .ok_or_else(|| format!("Filter on column {} needs a value.", column.name))?;
                let operator = comparison_sql(filter.operator).expect("comparison operator");
                let placeholder = bind(params, value);
                format!("{identifier} {operator} {}", wrap(column, &placeholder))
            }
            FilterOperator::IsNull => format!("{identifier} IS NULL"),
            FilterOperator::IsNotNull => format!("{identifier} IS NOT NULL"),
            FilterOperator::IsTrue => boolean(&identifier, true),
            FilterOperator::IsFalse => boolean(&identifier, false),
        };
        if index > 0 {
            predicates.push_str(match filter.connector {
                FilterConnector::And => " AND ",
                FilterConnector::Or => " OR ",
            });
        }
        for _ in 0..filter.open_groups {
            predicates.push('(');
        }
        predicates.push_str(&predicate);
        for _ in 0..filter.close_groups {
            predicates.push(')');
        }
    }
    Ok((!predicates.is_empty()).then_some(predicates))
}

/// Build one table-page row, deriving its primary-key values and charging
/// those key copies to the shared result budget.
pub fn grid_row(
    meta: &TableMeta,
    values: Vec<Option<String>>,
    truncated: Vec<bool>,
    version: String,
    budget: &mut QueryBudget,
) -> GridRow {
    let key = meta
        .primary_indices
        .iter()
        .filter_map(|index| values.get(*index).cloned())
        .collect::<Vec<_>>();
    budget.charge_bytes(key.iter().flatten().map(String::len).sum());
    GridRow {
        version,
        key,
        values,
        truncated,
    }
}

/// One term of the deterministic order used for keyset pagination.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageOrderColumn {
    pub index: usize,
    pub descending: bool,
}

pub(crate) fn keyset_column_supported(column: &ColumnInfo) -> bool {
    if !column.sortable || column.generated || column.filter_kind == FilterKind::Boolean {
        return false;
    }
    const UNSAFE: &[&str] = &[
        "blob",
        "bytea",
        "binary",
        "image",
        "raw",
        "rowversion",
        "xml",
        "json",
        "geometry",
        "geography",
        "clob",
        "bfile",
        "object",
        "ntext",
        "variant",
        "real",
        "float",
        "double",
        "money",
    ];
    let types = [column.data_type.as_str(), column.filter_type.as_str()];
    !types.iter().any(|value| {
        value.trim().is_empty()
            || UNSAFE
                .iter()
                .any(|word| contains_ascii_ignore_case(value, word.as_bytes()))
            || value.eq_ignore_ascii_case("any")
            || (column.filter_kind == FilterKind::Other
                && (value.eq_ignore_ascii_case("text") || value.eq_ignore_ascii_case("long")))
    })
}

/// Columns ordered for keyset pagination: the explicit sort column (if any)
/// followed by the primary key columns. Returns `None` for keyless relations
/// or unsupported/nullable order columns so callers keep offset paging.
pub fn keyset_order_columns(
    columns: &[ColumnInfo],
    primary_indices: &[usize],
    sort: Option<&TableSort>,
) -> Result<Option<Vec<PageOrderColumn>>, String> {
    keyset_order_columns_with(columns, primary_indices, sort, keyset_column_supported)
}

/// SQLite stores DECIMAL/NUMERIC values as floating point when they do not fit
/// an integer, so their rendered text can lose precision. Keep those tables on
/// offset paging.
pub fn keyset_order_columns_sqlite(
    columns: &[ColumnInfo],
    primary_indices: &[usize],
    sort: Option<&TableSort>,
) -> Result<Option<Vec<PageOrderColumn>>, String> {
    keyset_order_columns_with(columns, primary_indices, sort, |column| {
        keyset_column_supported(column) && !sqlite_inexact_numeric(column)
    })
}

fn sqlite_inexact_numeric(column: &ColumnInfo) -> bool {
    let base = column
        .filter_type
        .split(|c: char| c == '(' || c.is_whitespace())
        .next()
        .unwrap_or_default();
    matches!(
        base.to_ascii_uppercase().as_str(),
        "NUMERIC" | "DECIMAL" | "DEC"
    )
}

pub(crate) fn keyset_order_columns_with(
    columns: &[ColumnInfo],
    primary_indices: &[usize],
    sort: Option<&TableSort>,
    supported: impl Fn(&ColumnInfo) -> bool,
) -> Result<Option<Vec<PageOrderColumn>>, String> {
    let mut sort_entries = Vec::new();
    if let Some(sort) = sort {
        for (name, descending) in sort.keys() {
            let index = columns
                .iter()
                .position(|column| column.name == name)
                .ok_or_else(|| format!("Column {name} does not exist in this table."))?;
            let column = &columns[index];
            if !column.sortable {
                return Err(format!("Column {} cannot be sorted.", column.name));
            }
            if sort_entries
                .iter()
                .any(|(sort_index, _)| *sort_index == index)
            {
                continue;
            }
            if column.nullable || !supported(column) {
                return Ok(None);
            }
            sort_entries.push((index, descending));
        }
    }
    if primary_indices.is_empty() {
        return Ok(None);
    }
    let mut order = Vec::with_capacity(primary_indices.len() + sort_entries.len());
    for (index, descending) in &sort_entries {
        order.push(PageOrderColumn {
            index: *index,
            descending: *descending,
        });
    }
    for &index in primary_indices {
        if sort_entries
            .iter()
            .any(|(sort_index, _)| *sort_index == index)
        {
            continue;
        }
        let column = columns
            .get(index)
            .ok_or_else(|| "Primary key column index is out of range.".to_string())?;
        if column.nullable || !supported(column) {
            return Ok(None);
        }
        order.push(PageOrderColumn {
            index,
            descending: false,
        });
    }
    Ok((!order.is_empty()).then_some(order))
}

pub struct KeysetDialect<Q, B, W> {
    pub quote: Q,
    pub bind: B,
    pub wrap: W,
}

#[allow(clippy::too_many_arguments)]
fn keyset_term<P, Q, B, W>(
    columns: &[ColumnInfo],
    order: &[PageOrderColumn],
    cursor: &[Option<String>],
    index: usize,
    params: &mut Vec<P>,
    quote: &Q,
    bind: &mut B,
    wrap: &W,
) -> Result<String, String>
where
    Q: Fn(&str) -> String,
    B: FnMut(&mut Vec<P>, &str) -> String,
    W: Fn(&ColumnInfo, &str) -> String,
{
    let entry = order[index];
    let column = columns
        .get(entry.index)
        .ok_or_else(|| "Keyset column index is out of range.".to_string())?;
    let value = cursor[index]
        .as_deref()
        .ok_or_else(|| "Keyset cursor contains a NULL value.".to_string())?;
    let identifier = quote(&column.name);
    let operator = if entry.descending { "<" } else { ">" };
    let placeholder = bind(params, value);
    let comparison = format!("{identifier} {operator} {}", wrap(column, &placeholder));
    if index + 1 == order.len() {
        return Ok(comparison);
    }
    let equals_placeholder = bind(params, value);
    let equality = format!("{identifier} = {}", wrap(column, &equals_placeholder));
    let rest = keyset_term(columns, order, cursor, index + 1, params, quote, bind, wrap)?;
    Ok(format!("({comparison} OR ({equality} AND {rest}))"))
}

/// Build the lexicographic keyset comparison for the page after `cursor`.
/// Returns `None` when the cursor is missing, has the wrong shape, or contains
/// NULL, so callers can safely fall back to offset paging.
pub fn build_keyset_predicate<P, Q, B, W>(
    columns: &[ColumnInfo],
    order: &[PageOrderColumn],
    cursor: &[Option<String>],
    params: &mut Vec<P>,
    dialect: KeysetDialect<Q, B, W>,
) -> Result<Option<String>, String>
where
    Q: Fn(&str) -> String,
    B: FnMut(&mut Vec<P>, &str) -> String,
    W: Fn(&ColumnInfo, &str) -> String,
{
    if order.is_empty()
        || order.len() != cursor.len()
        || cursor.iter().any(Option::is_none)
        || order.iter().any(|entry| entry.index >= columns.len())
    {
        return Ok(None);
    }
    let KeysetDialect {
        quote,
        mut bind,
        wrap,
    } = dialect;
    let term = keyset_term(columns, order, cursor, 0, params, &quote, &mut bind, &wrap)?;
    Ok(Some(term))
}

pub fn combine_predicates(first: Option<&str>, second: Option<&str>) -> Option<String> {
    match (first, second) {
        (Some(first), Some(second)) => Some(format!("({first}) AND ({second})")),
        (Some(first), None) => Some(first.to_string()),
        (None, Some(second)) => Some(second.to_string()),
        (None, None) => None,
    }
}

/// Build the opaque cursor for the next page from the last returned row.
/// Returns `None` when an ordered cell was clipped or transformed in a way
/// that cannot be compared back safely.
pub fn page_next_cursor(
    order: Option<&[PageOrderColumn]>,
    rows: &[GridRow],
) -> Option<Vec<Option<String>>> {
    let order = order?;
    let last = rows.last()?;
    let mut cursor = Vec::with_capacity(order.len());
    for entry in order {
        if last.truncated.get(entry.index).copied().unwrap_or(true) {
            return None;
        }
        let value = last.values.get(entry.index)?.clone()?;
        if value.ends_with(" [truncated]") || value.starts_with("\\x") {
            return None;
        }
        cursor.push(Some(value));
    }
    Some(cursor)
}

pub fn ensure_writable(column: &ColumnInfo) -> Result<(), String> {
    if !column.generated && !column.identity {
        return Ok(());
    }
    Err(format!("Column {} cannot be edited.", column.name))
}

pub fn ensure_untruncated_primary_keys(
    primary_indices: &[usize],
    truncated: &[bool],
) -> Result<(), String> {
    if primary_indices
        .iter()
        .any(|index| truncated.get(*index).copied().unwrap_or(false))
    {
        return Err("Rows with truncated primary-key values cannot be edited or deleted.".into());
    }
    Ok(())
}

pub fn ensure_binary_hex(value: &Option<String>) -> Result<Option<&str>, String> {
    let Some(text) = value.as_deref() else {
        return Ok(None);
    };
    let hex = text.strip_prefix("\\x").unwrap_or(text);
    if !hex.len().is_multiple_of(2) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Binary values must be even-length hexadecimal text.".into());
    }
    Ok(Some(hex))
}

pub fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

pub fn ensure_one_row(count: u64) -> Result<(), String> {
    match count {
        1 => Ok(()),
        0 => Err(
            "The row changed or was deleted after this page loaded. Reload before retrying.".into(),
        ),
        _ => Err("The change matched more than one row. Reload before retrying.".into()),
    }
}

pub fn build_keyed_order_by(
    columns: &[ColumnInfo],
    primary_indices: &[usize],
    sort: Option<&TableSort>,
    table: &str,
    quote: impl Fn(&str) -> String,
) -> Result<String, String> {
    let order_column = |name: &str| format!("{}.{}", quote(table), quote(name));
    let mut sort_columns: Vec<&ColumnInfo> = Vec::new();
    let mut terms = Vec::with_capacity(primary_indices.len() + 1);
    if let Some(sort) = sort {
        for (name, descending) in sort.keys() {
            let column = find_column(columns, name)?;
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
    for index in primary_indices {
        let column = &columns[*index];
        if sort_columns
            .iter()
            .all(|existing| existing.name != column.name)
        {
            terms.push(format!("{} ASC", order_column(&column.name)));
        }
    }
    if primary_indices.is_empty()
        && let Some(column) = columns.iter().find(|column| {
            column.sortable
                && sort_columns
                    .iter()
                    .all(|existing| existing.name != column.name)
        })
    {
        terms.push(format!("{} ASC", order_column(&column.name)));
    }
    if terms.is_empty()
        && let Some(column) = columns.iter().find(|column| column.sortable)
    {
        terms.push(format!("{} ASC", order_column(&column.name)));
    }
    if terms.is_empty() {
        return Err("Table has no sortable columns.".into());
    }
    Ok(terms.join(", "))
}

fn contains_ascii_ignore_case(haystack: &str, needle: &[u8]) -> bool {
    needle.is_empty()
        || haystack
            .as_bytes()
            .windows(needle.len())
            .any(|window| window.eq_ignore_ascii_case(needle))
}

pub fn filter_kind(type_name: &str) -> FilterKind {
    if contains_ascii_ignore_case(type_name, b"bool")
        || type_name.eq_ignore_ascii_case("bit")
        || type_name.eq_ignore_ascii_case("bit(1)")
        || contains_ascii_ignore_case(type_name, b"tinyint(1)")
    {
        FilterKind::Boolean
    } else if contains_ascii_ignore_case(type_name, b"date")
        || contains_ascii_ignore_case(type_name, b"time")
        || contains_ascii_ignore_case(type_name, b"year")
        || contains_ascii_ignore_case(type_name, b"interval")
    {
        FilterKind::Temporal
    } else if contains_ascii_ignore_case(type_name, b"char")
        || contains_ascii_ignore_case(type_name, b"text")
        || contains_ascii_ignore_case(type_name, b"clob")
        || contains_ascii_ignore_case(type_name, b"string")
        || contains_ascii_ignore_case(type_name, b"json")
        || contains_ascii_ignore_case(type_name, b"enum")
        || contains_ascii_ignore_case(type_name, b"set")
        || contains_ascii_ignore_case(type_name, b"xml")
        || contains_ascii_ignore_case(type_name, b"uuid")
    {
        FilterKind::Text
    } else if (!contains_ascii_ignore_case(type_name, b"point")
        && contains_ascii_ignore_case(type_name, b"int"))
        || contains_ascii_ignore_case(type_name, b"decimal")
        || contains_ascii_ignore_case(type_name, b"numeric")
        || contains_ascii_ignore_case(type_name, b"number")
        || contains_ascii_ignore_case(type_name, b"float")
        || contains_ascii_ignore_case(type_name, b"double")
        || contains_ascii_ignore_case(type_name, b"real")
        || contains_ascii_ignore_case(type_name, b"money")
        || contains_ascii_ignore_case(type_name, b"serial")
    {
        FilterKind::Number
    } else {
        FilterKind::Other
    }
}

pub fn quote_identifier(identifier: &str) -> String {
    format!("\"{}\"", identifier.replace('"', "\"\""))
}

pub fn quote_mysql_identifier(identifier: &str) -> String {
    format!("`{}`", identifier.replace('`', "``"))
}

pub fn quote_mssql_identifier(identifier: &str) -> String {
    format!("[{}]", identifier.replace(']', "]]"))
}

pub fn quote_relation(schema: &str, table: &str, quote: impl Fn(&str) -> String) -> String {
    format!("{}.{}", quote(schema), quote(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, primary_key: bool, sortable: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            filter_type: "text".into(),
            filter_kind: FilterKind::Text,
            sortable,
            nullable: true,
            primary_key,
            generated: false,
            identity: false,
        }
    }

    #[test]
    fn query_budget_caps_cells_and_total() {
        let mut budget = QueryBudget::new();
        let value = "a".repeat(MAX_CELL_CHARS + 10);
        let capped = budget.cell(Some(value)).expect("cell");
        assert!(capped.ends_with(" [truncated]"));
        assert!(capped.len() <= MAX_CELL_CHARS + " [truncated]".len());
        assert!(budget.truncated());
    }

    #[test]
    fn query_budget_drops_cells_after_exhaustion() {
        let mut budget = QueryBudget {
            remaining: 0,
            truncated: false,
        };
        assert_eq!(budget.cell(Some("value".into())), None);
        assert_eq!(budget.column("name".into()), "");
        assert!(budget.truncated());
    }

    #[test]
    fn query_budget_preserves_empty_string_when_slot_fits_exactly() {
        let slot = std::mem::size_of::<Option<String>>();
        let mut budget = QueryBudget {
            remaining: slot,
            truncated: false,
        };
        assert_eq!(
            budget.page_cell_flagged(Some(String::new())),
            (Some(String::new()), false)
        );
        assert!(!budget.truncated());

        let mut str_budget = QueryBudget {
            remaining: slot,
            truncated: false,
        };
        assert_eq!(str_budget.cell_str(Some("")), Some(String::new()));
        assert!(!str_budget.truncated());
    }

    #[test]
    fn query_budget_charges_slots_and_rejects_after_exhaustion() {
        let slot = std::mem::size_of::<Option<String>>();
        let mut budget = QueryBudget {
            remaining: slot * 2 + 2,
            truncated: false,
        };
        assert_eq!(
            budget.page_cell_flagged(Some("ab".into())),
            (Some("ab".into()), false)
        );
        assert_eq!(budget.page_cell_flagged(Some("cd".into())), (None, true));
        assert_eq!(budget.page_cell_flagged(None), (None, true));
        assert!(budget.truncated());
    }

    #[test]
    fn query_budget_stops_after_total_budget() {
        let slot = std::mem::size_of::<Option<String>>();
        let mut budget = QueryBudget {
            remaining: (slot + 4) * 2,
            truncated: false,
        };
        assert_eq!(budget.cell(Some("1234".into())), Some("1234".into()));
        assert_eq!(budget.cell(Some("5678".into())), Some("5678".into()));
        assert_eq!(budget.cell(Some("9".into())), None);
        assert!(budget.truncated());
    }

    #[test]
    fn null_cells_still_consume_structural_budget() {
        let slot = std::mem::size_of::<Option<String>>();
        let mut budget = QueryBudget {
            remaining: slot * 2,
            truncated: false,
        };
        assert_eq!(budget.cell(None), None);
        assert_eq!(budget.cell(None), None);
        assert_eq!(budget.cell(None), None);
        assert!(budget.truncated());
    }

    #[test]
    fn grid_row_derives_primary_key_in_column_order() {
        let columns = vec![
            column("id", true, true),
            column("tenant", true, true),
            column("name", false, true),
        ];
        let meta = TableMeta::new(columns, None);
        let values = vec![Some("7".into()), Some("acme".into()), Some("Ada".into())];
        let truncated = vec![false, false, false];
        let mut budget = QueryBudget::new();
        let row = grid_row(
            &meta,
            values.clone(),
            truncated.clone(),
            "v1".into(),
            &mut budget,
        );
        assert_eq!(row.key, vec![Some("7".into()), Some("acme".into())]);
        assert_eq!(row.values, values);
        assert_eq!(row.truncated, truncated);
        assert_eq!(row.version, "v1");
        assert!(!budget.truncated());
    }

    fn keyset_column(name: &str, filter_kind: FilterKind, primary_key: bool) -> ColumnInfo {
        ColumnInfo {
            name: name.into(),
            data_type: "text".into(),
            filter_type: "text".into(),
            filter_kind,
            sortable: true,
            nullable: false,
            primary_key,
            generated: false,
            identity: false,
        }
    }

    #[test]
    fn keyset_order_uses_sort_then_primary_key() {
        let columns = vec![
            keyset_column("id", FilterKind::Number, true),
            keyset_column("created", FilterKind::Temporal, false),
        ];
        let sort = TableSort {
            column: "created".into(),
            descending: true,
            additional: Vec::new(),
        };
        let order = keyset_order_columns(&columns, &[0], Some(&sort))
            .expect("order")
            .expect("keyset");
        assert_eq!(
            order,
            vec![
                PageOrderColumn {
                    index: 1,
                    descending: true
                },
                PageOrderColumn {
                    index: 0,
                    descending: false
                },
            ]
        );
        let sort = TableSort {
            column: "id".into(),
            descending: true,
            additional: Vec::new(),
        };
        let order = keyset_order_columns(&columns, &[0], Some(&sort))
            .expect("order")
            .expect("keyset");
        assert_eq!(
            order,
            vec![PageOrderColumn {
                index: 0,
                descending: true
            }]
        );
        assert_eq!(
            keyset_order_columns(&columns, &[], None).expect("order"),
            None
        );

        let mut nullable_sort = columns.clone();
        nullable_sort[1].nullable = true;
        assert_eq!(
            keyset_order_columns(
                &nullable_sort,
                &[0],
                Some(&TableSort {
                    column: "created".into(),
                    descending: false,
                    additional: Vec::new(),
                })
            )
            .expect("order"),
            None
        );

        let uuid = ColumnInfo {
            name: "id".into(),
            data_type: "uuid".into(),
            filter_type: "uuid".into(),
            filter_kind: FilterKind::Other,
            sortable: true,
            nullable: false,
            primary_key: true,
            generated: false,
            identity: false,
        };
        assert!(
            keyset_order_columns(std::slice::from_ref(&uuid), &[0], None)
                .expect("order")
                .is_some()
        );
        let mut mssql_text = uuid;
        mssql_text.data_type = "text".into();
        mssql_text.filter_type = "text".into();
        assert_eq!(
            keyset_order_columns(&[mssql_text], &[0], None).expect("order"),
            None
        );
    }

    #[test]
    fn keyset_skips_lossy_or_unknown_column_types() {
        let typed = |type_name: &str| {
            let mut column = keyset_column("id", FilterKind::Number, true);
            column.data_type = type_name.into();
            column.filter_type = type_name.into();
            column
        };
        for type_name in [
            "real",
            "double precision",
            "float",
            "money",
            "smallmoney",
            "",
        ] {
            let column = typed(type_name);
            assert_eq!(
                keyset_order_columns(std::slice::from_ref(&column), &[0], None).expect("order"),
                None,
                "type {type_name:?}"
            );
        }
        let numeric = typed("numeric(10,2)");
        assert!(
            keyset_order_columns(std::slice::from_ref(&numeric), &[0], None)
                .expect("order")
                .is_some()
        );
        assert_eq!(
            keyset_order_columns_sqlite(std::slice::from_ref(&numeric), &[0], None).expect("order"),
            None
        );
    }

    #[test]
    fn keyset_predicate_is_lexicographic_with_matching_params() {
        let columns = vec![
            keyset_column("id", FilterKind::Number, true),
            keyset_column("created", FilterKind::Temporal, false),
        ];
        let order = vec![
            PageOrderColumn {
                index: 1,
                descending: true,
            },
            PageOrderColumn {
                index: 0,
                descending: false,
            },
        ];
        let cursor = vec![Some("2024-01-01".into()), Some("7".into())];
        let mut params = Vec::new();
        let predicate = build_keyset_predicate(
            &columns,
            &order,
            &cursor,
            &mut params,
            KeysetDialect {
                quote: quote_identifier,
                bind: |params: &mut Vec<String>, value: &str| {
                    params.push(value.to_string());
                    "?".to_string()
                },
                wrap: |_column: &ColumnInfo, placeholder: &str| placeholder.to_string(),
            },
        )
        .expect("predicate")
        .expect("keyset");
        assert_eq!(
            predicate,
            "(\"created\" < ? OR (\"created\" = ? AND \"id\" > ?))"
        );
        assert_eq!(params, vec!["2024-01-01", "2024-01-01", "7"]);

        let mut unchanged = vec!["existing".to_string()];
        assert_eq!(
            build_keyset_predicate(
                &columns,
                &order,
                &[Some("2024-01-01".into()), None],
                &mut unchanged,
                KeysetDialect {
                    quote: quote_identifier,
                    bind: |params: &mut Vec<String>, value: &str| {
                        params.push(value.to_string());
                        "?".to_string()
                    },
                    wrap: |_column: &ColumnInfo, placeholder: &str| placeholder.to_string(),
                },
            )
            .expect("predicate"),
            None
        );
        assert_eq!(unchanged, vec!["existing"]);
    }

    #[test]
    fn next_cursor_requires_unclipped_ordered_values() {
        let order = vec![
            PageOrderColumn {
                index: 0,
                descending: false,
            },
            PageOrderColumn {
                index: 2,
                descending: false,
            },
        ];
        let row = GridRow {
            version: String::new(),
            key: Vec::new(),
            values: vec![Some("7".into()), Some("Ada".into()), Some("acme".into())],
            truncated: vec![false, false, false],
        };
        assert_eq!(
            page_next_cursor(Some(&order), std::slice::from_ref(&row)),
            Some(vec![Some("7".into()), Some("acme".into())])
        );
        let mut clipped = row.clone();
        clipped.truncated[2] = true;
        assert_eq!(
            page_next_cursor(Some(&order), std::slice::from_ref(&clipped)),
            None
        );
        let mut marker = row;
        marker.values[2] = Some("acme [truncated]".into());
        assert_eq!(
            page_next_cursor(Some(&order), std::slice::from_ref(&marker)),
            None
        );
        assert_eq!(page_next_cursor(Some(&order), &[]), None);
        assert_eq!(page_next_cursor(None, std::slice::from_ref(&marker)), None);
    }

    #[test]
    fn keyed_order_by_skips_unsortable_first_column_on_keyless_tables() {
        let columns = vec![column("body", false, false), column("title", false, true)];
        let order =
            build_keyed_order_by(&columns, &[], None, "docs", quote_identifier).expect("order by");
        assert_eq!(order, "\"docs\".\"title\" ASC");

        let unsortable = vec![column("body", false, false)];
        assert!(build_keyed_order_by(&unsortable, &[], None, "docs", quote_identifier).is_err());
    }

    #[test]
    fn filter_kind_handles_interval_point_bit_and_enum() {
        assert_eq!(filter_kind("INTERVAL DAY TO SECOND"), FilterKind::Temporal);
        assert_eq!(filter_kind("point"), FilterKind::Other);
        assert_eq!(filter_kind("multipoint"), FilterKind::Other);
        assert_eq!(filter_kind("bit(1)"), FilterKind::Boolean);
        assert_eq!(filter_kind("tinyint(1)"), FilterKind::Boolean);
        assert_eq!(filter_kind("enum('a','b')"), FilterKind::Text);
        assert_eq!(filter_kind("bigint"), FilterKind::Number);
    }

    #[test]
    fn quoting_escapes_embedded_delimiters() {
        assert_eq!(quote_identifier("a\"b"), "\"a\"\"b\"");
        assert_eq!(quote_mysql_identifier("a`b"), "`a``b`");
        assert_eq!(quote_mssql_identifier("a]b"), "[a]]b]");
    }

    fn typed_column(name: &str, filter_kind: FilterKind) -> ColumnInfo {
        let mut column = column(name, false, true);
        column.filter_kind = filter_kind;
        column
    }

    fn build_test_predicate(
        columns: &[ColumnInfo],
        filters: &[TableFilter],
        params: &mut Vec<Option<String>>,
    ) -> Result<Option<String>, String> {
        build_filter_predicate(
            columns,
            filters,
            params,
            FilterDialect {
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
                wrap: |_column: &ColumnInfo, placeholder: &str| placeholder.to_string(),
            },
        )
    }

    #[test]
    fn filter_predicate_reports_missing_columns() {
        let mut params = Vec::new();
        let filters = vec![TableFilter {
            connector: FilterConnector::And,
            column: "missing".into(),
            operator: FilterOperator::IsNull,
            value: None,
            open_groups: 0,
            close_groups: 0,
        }];
        let error = build_test_predicate(&[column("name", false, true)], &filters, &mut params)
            .expect_err("missing column");
        assert!(error.contains("does not exist"));
        assert!(params.is_empty());
    }

    #[test]
    fn filter_predicate_rejects_unsupported_operators() {
        let mut params = Vec::new();
        let filters = vec![TableFilter {
            connector: FilterConnector::And,
            column: "name".into(),
            operator: FilterOperator::GreaterThan,
            value: Some("a".into()),
            open_groups: 0,
            close_groups: 0,
        }];
        let error = build_test_predicate(&[column("name", false, true)], &filters, &mut params)
            .expect_err("unsupported operator");
        assert!(error.contains("not valid for column name"));
        assert!(params.is_empty());
    }

    #[test]
    fn filter_predicate_groups_conditions_with_parentheses() {
        let columns = vec![
            typed_column("id", FilterKind::Number),
            typed_column("active", FilterKind::Boolean),
            typed_column("name", FilterKind::Text),
        ];
        let filters = vec![
            TableFilter {
                connector: FilterConnector::And,
                column: "id".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("1".into()),
                open_groups: 1,
                close_groups: 0,
            },
            TableFilter {
                connector: FilterConnector::Or,
                column: "active".into(),
                operator: FilterOperator::IsTrue,
                value: None,
                open_groups: 0,
                close_groups: 1,
            },
            TableFilter {
                connector: FilterConnector::And,
                column: "name".into(),
                operator: FilterOperator::IsNull,
                value: None,
                open_groups: 0,
                close_groups: 0,
            },
        ];
        let mut params = Vec::new();
        let predicate = build_test_predicate(&columns, &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert_eq!(
            predicate,
            "(\"id\" > $1 OR \"active\" IS TRUE) AND \"name\" IS NULL"
        );
        assert_eq!(params, vec![Some("1".to_string())]);
    }

    #[test]
    fn keyset_order_supports_multiple_sort_columns() {
        let columns = vec![
            keyset_column("id", FilterKind::Number, true),
            keyset_column("created", FilterKind::Temporal, false),
            keyset_column("name", FilterKind::Text, false),
        ];
        let sort = TableSort {
            column: "created".into(),
            descending: true,
            additional: vec![crate::models::TableSortKey {
                column: "name".into(),
                descending: false,
            }],
        };
        let order = keyset_order_columns(&columns, &[0], Some(&sort))
            .expect("order")
            .expect("keyset");
        assert_eq!(
            order,
            vec![
                PageOrderColumn {
                    index: 1,
                    descending: true
                },
                PageOrderColumn {
                    index: 2,
                    descending: false
                },
                PageOrderColumn {
                    index: 0,
                    descending: false
                },
            ]
        );
    }

    #[test]
    fn filter_predicate_is_null_does_not_bind() {
        let mut params = Vec::new();
        let filters = vec![TableFilter {
            connector: FilterConnector::And,
            column: "name".into(),
            operator: FilterOperator::IsNull,
            value: None,
            open_groups: 0,
            close_groups: 0,
        }];
        let predicate = build_test_predicate(&[column("name", false, true)], &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert_eq!(predicate, "\"name\" IS NULL");
        assert!(params.is_empty());
    }

    #[test]
    fn filter_predicate_binds_once_for_contains() {
        let mut params = Vec::new();
        let filters = vec![TableFilter {
            connector: FilterConnector::And,
            column: "name".into(),
            operator: FilterOperator::Contains,
            value: Some("a_b%".into()),
            open_groups: 0,
            close_groups: 0,
        }];
        let predicate = build_test_predicate(&[column("name", false, true)], &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert_eq!(predicate, "strpos(lower(\"name\"::text), lower($1)) > 0");
        assert_eq!(params, vec![Some("a_b%".to_string())]);
    }

    #[test]
    fn filter_predicates_join_with_and() {
        let columns = vec![
            typed_column("id", FilterKind::Number),
            typed_column("active", FilterKind::Boolean),
        ];
        let filters = vec![
            TableFilter {
                connector: FilterConnector::And,
                column: "id".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("2".into()),
                open_groups: 0,
                close_groups: 0,
            },
            TableFilter {
                connector: FilterConnector::And,
                column: "active".into(),
                operator: FilterOperator::IsTrue,
                value: None,
                open_groups: 0,
                close_groups: 0,
            },
        ];
        let mut params = Vec::new();
        let predicate = build_test_predicate(&columns, &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert_eq!(predicate, "\"id\" > $1 AND \"active\" IS TRUE");
        assert_eq!(params, vec![Some("2".to_string())]);
    }

    #[test]
    fn filter_predicates_join_with_or_connectors() {
        let columns = vec![
            typed_column("id", FilterKind::Number),
            typed_column("active", FilterKind::Boolean),
        ];
        let filters = vec![
            TableFilter {
                connector: FilterConnector::And,
                column: "id".into(),
                operator: FilterOperator::GreaterThan,
                value: Some("2".into()),
                open_groups: 0,
                close_groups: 0,
            },
            TableFilter {
                connector: FilterConnector::Or,
                column: "active".into(),
                operator: FilterOperator::IsTrue,
                value: None,
                open_groups: 0,
                close_groups: 0,
            },
        ];
        let mut params = Vec::new();
        let predicate = build_test_predicate(&columns, &filters, &mut params)
            .expect("predicate")
            .expect("some predicate");
        assert_eq!(predicate, "\"id\" > $1 OR \"active\" IS TRUE");
        assert_eq!(params, vec![Some("2".to_string())]);
    }
}
