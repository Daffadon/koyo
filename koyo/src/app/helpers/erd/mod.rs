use std::collections::BTreeSet;

use koyo_core::models::ForeignKeyInfo;

use crate::app::ErdGraph;

pub(crate) const ERD_CARD_WIDTH: f32 = 276.0;
pub(crate) const ERD_HEADER_HEIGHT: f32 = 36.0;
pub(crate) const ERD_ROW_HEIGHT: f32 = 24.0;
pub(crate) const ERD_COLUMN_GAP: f32 = 120.0;
pub(crate) const ERD_ROW_GAP: f32 = 32.0;
pub(crate) const ERD_COMPONENT_GAP: f32 = 72.0;
pub(crate) const ERD_MARGIN: f32 = 36.0;
pub(crate) const ERD_PACK_WIDTH: f32 = 1800.0;
pub(crate) const ERD_MAX_VISIBLE_COLUMNS: usize = 12;
pub(crate) const ERD_MAX_COLUMN_HEIGHT: f32 = 1360.0;
pub(crate) const TABLE_DIAGRAM_MAX_COLUMN_HEIGHT: f32 = 420.0;
pub(crate) const ERD_SCHEMA_TITLE_HEIGHT: f32 = 32.0;
pub(crate) const ERD_SCHEMA_PADDING: f32 = 18.0;
pub(crate) const ERD_SCHEMA_GAP: f32 = 48.0;
pub(crate) const ERD_SCHEMA_PACK_WIDTH: f32 = 1500.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ErdUnique {
    #[default]
    None,
    /// Covered by a single-column unique index.
    Single,
    /// Part of a multi-column unique index; the column alone is not unique.
    Composite,
}

/// A non-primary unique index from the ERD's table metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErdUniqueIndex {
    pub(crate) schema: String,
    pub(crate) table: String,
    pub(crate) columns: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErdColumn {
    pub(crate) name: String,
    pub(crate) data_type: String,
    pub(crate) nullable: bool,
    pub(crate) primary_key: bool,
    pub(crate) foreign_key: bool,
    pub(crate) unique: ErdUnique,
}

#[derive(Clone, Debug)]
pub(crate) struct ErdNode {
    pub(crate) schema: String,
    pub(crate) table: String,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
    pub(crate) total_columns: usize,
    pub(crate) hidden_columns: usize,
    pub(crate) columns: Vec<ErdColumn>,
}

impl ErdNode {
    pub(crate) fn column_y(&self, column: &str) -> f32 {
        let index = self
            .columns
            .iter()
            .position(|candidate| candidate.name.eq_ignore_ascii_case(column));
        match index {
            Some(index) => self.y + ERD_HEADER_HEIGHT + (index as f32 + 0.5) * ERD_ROW_HEIGHT,
            None => self.y + ERD_HEADER_HEIGHT * 0.5,
        }
    }
}

/// Crow's-foot endpoint cardinality: the referencing side is many unless its
/// foreign key is the table's sole primary key; the referenced side is one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ErdCardinality {
    One,
    Many,
}

#[derive(Clone, Debug)]
pub(crate) struct ErdEdge {
    pub(crate) from_node: usize,
    pub(crate) to_node: usize,
    pub(crate) from_cardinality: ErdCardinality,
    pub(crate) to_cardinality: ErdCardinality,
    pub(crate) from_x: f32,
    pub(crate) from_y: f32,
    pub(crate) to_x: f32,
    pub(crate) to_y: f32,
    pub(crate) c1_x: f32,
    pub(crate) c1_y: f32,
    pub(crate) c2_x: f32,
    pub(crate) c2_y: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct ErdSchemaGroup {
    pub(crate) schema: String,
    pub(crate) tables: usize,
    pub(crate) x: f32,
    pub(crate) y: f32,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct ErdLayout {
    pub(crate) nodes: Vec<ErdNode>,
    pub(crate) edges: Vec<ErdEdge>,
    pub(crate) groups: Vec<ErdSchemaGroup>,
    pub(crate) width: f32,
    pub(crate) height: f32,
}

/// Build a small graph containing one table and every table referenced by, or
/// referencing, it.
pub(crate) fn table_erd_graph(
    schema: &str,
    table: &str,
    foreign_keys: &[ForeignKeyInfo],
) -> ErdGraph {
    let mut tables = BTreeSet::new();
    tables.insert((schema.to_string(), table.to_string()));
    for fk in foreign_keys {
        tables.insert((fk.schema.clone(), fk.table.clone()));
        tables.insert((fk.referenced_schema.clone(), fk.referenced_table.clone()));
    }
    ErdGraph {
        tables: tables.into_iter().collect(),
        foreign_keys: foreign_keys.to_vec(),
        unique_indexes: Vec::new(),
    }
}

/// Narrow a graph to one table and its directly related tables and
/// relationships.
pub(crate) fn focus_erd_graph(graph: &ErdGraph, focus: &(String, String)) -> ErdGraph {
    let focus_schema = focus.0.as_str();
    let focus_table = focus.1.as_str();
    let mut members = BTreeSet::new();
    members.insert((focus_schema.to_string(), focus_table.to_string()));
    let mut foreign_keys = Vec::new();
    for fk in &graph.foreign_keys {
        let from_focus = fk.schema == focus_schema && fk.table == focus_table;
        let to_focus = fk.referenced_schema == focus_schema && fk.referenced_table == focus_table;
        if !from_focus && !to_focus {
            continue;
        }
        members.insert((fk.schema.clone(), fk.table.clone()));
        members.insert((fk.referenced_schema.clone(), fk.referenced_table.clone()));
        foreign_keys.push(fk.clone());
    }
    let mut tables = graph
        .tables
        .iter()
        .filter(|table| members.contains(*table))
        .cloned()
        .collect::<Vec<_>>();
    if !tables.iter().any(|table| table == focus) {
        tables.insert(0, focus.clone());
    }
    ErdGraph {
        tables,
        foreign_keys,
        unique_indexes: graph.unique_indexes.clone(),
    }
}

/// Case-insensitive table search across table names and `schema.table`.
pub(crate) fn erd_search_matches(
    tables: &[(String, String)],
    query: &str,
) -> Vec<(String, String)> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches = tables
        .iter()
        .filter(|(schema, table)| {
            let table = table.to_lowercase();
            let schema = schema.to_lowercase();
            table.contains(&needle)
                || schema.contains(&needle)
                || format!("{schema}.{table}").contains(&needle)
        })
        .cloned()
        .collect::<Vec<_>>();
    matches.sort_by_cached_key(|(schema, table)| (table.to_lowercase(), schema.to_lowercase()));
    matches
}

/// Return the pointer position relative to a recorded canvas viewport when it
/// is inside that viewport.
pub(crate) fn viewport_point(viewport: (f32, f32, f32, f32), x: f32, y: f32) -> Option<(f32, f32)> {
    let (origin_x, origin_y, width, height) = viewport;
    let local_x = x - origin_x;
    let local_y = y - origin_y;
    (local_x >= 0.0 && local_y >= 0.0 && local_x <= width && local_y <= height)
        .then_some((local_x, local_y))
}

pub(crate) fn fit_erd_transform(
    layout: &ErdLayout,
    viewport_width: f32,
    viewport_height: f32,
) -> Option<(f32, f32, f32)> {
    if viewport_width <= 1.0
        || viewport_height <= 1.0
        || layout.width <= 0.0
        || layout.height <= 0.0
    {
        return None;
    }
    const PADDING: f32 = 40.0;
    let available_width = (viewport_width - PADDING * 2.0).max(1.0);
    let available_height = (viewport_height - PADDING * 2.0).max(1.0);
    let zoom = (available_width / layout.width)
        .min(available_height / layout.height)
        .clamp(0.25, 1.6);
    let pan_x = (viewport_width - layout.width * zoom) * 0.5;
    let pan_y = (viewport_height - layout.height * zoom) * 0.5;
    Some((zoom, pan_x, pan_y))
}

mod layout;
#[cfg(test)]
mod tests;

pub(crate) use layout::*;
