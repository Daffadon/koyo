use std::collections::{BTreeMap, BTreeSet};

use koyo_core::models::ColumnCatalogEntry;

use super::{
    ERD_CARD_WIDTH, ERD_COLUMN_GAP, ERD_COMPONENT_GAP, ERD_HEADER_HEIGHT, ERD_MARGIN,
    ERD_MAX_COLUMN_HEIGHT, ERD_MAX_VISIBLE_COLUMNS, ERD_PACK_WIDTH, ERD_ROW_GAP, ERD_ROW_HEIGHT,
    ERD_SCHEMA_GAP, ERD_SCHEMA_PACK_WIDTH, ERD_SCHEMA_PADDING, ERD_SCHEMA_TITLE_HEIGHT,
    ErdCardinality, ErdColumn, ErdEdge, ErdLayout, ErdNode, ErdSchemaGroup, ErdUnique,
    TABLE_DIAGRAM_MAX_COLUMN_HEIGHT,
};
use crate::app::ErdGraph;

fn referencing_cardinality(node: &ErdNode, column: &str) -> ErdCardinality {
    let Some(column) = node
        .columns
        .iter()
        .find(|candidate| candidate.name.eq_ignore_ascii_case(column))
    else {
        return ErdCardinality::Many;
    };
    if column.unique == ErdUnique::Single {
        return ErdCardinality::One;
    }
    // Without index metadata (for example a table diagram for a related
    // table), a single-column primary key still identifies the shared-key
    // one-to-one pattern. Composite keys are junctions and stay many.
    let mut primary_columns = node.columns.iter().filter(|column| column.primary_key);
    let first = primary_columns.next();
    if primary_columns.next().is_none()
        && first.is_some_and(|primary| primary.name.eq_ignore_ascii_case(&column.name))
    {
        ErdCardinality::One
    } else {
        ErdCardinality::Many
    }
}

fn column_unique_kind(graph: &ErdGraph, schema: &str, table: &str, column: &str) -> ErdUnique {
    let mut composite = false;
    for index in graph
        .unique_indexes
        .iter()
        .filter(|index| index.schema == schema && index.table == table)
    {
        if index.columns.len() == 1 && index.columns[0].eq_ignore_ascii_case(column) {
            return ErdUnique::Single;
        }
        if index.columns.len() > 1
            && index
                .columns
                .iter()
                .any(|candidate| candidate.eq_ignore_ascii_case(column))
        {
            composite = true;
        }
    }
    if composite {
        ErdUnique::Composite
    } else {
        ErdUnique::None
    }
}

fn node_columns(
    graph: &ErdGraph,
    columns: &[ColumnCatalogEntry],
    schema: &str,
    table: &str,
) -> Vec<ErdColumn> {
    let mut result = columns
        .iter()
        .filter(|column| column.schema == schema && column.table == table)
        .map(|column| ErdColumn {
            name: column.column.clone(),
            data_type: column.data_type.clone(),
            nullable: column.nullable && !column.primary_key,
            primary_key: column.primary_key,
            foreign_key: graph.foreign_keys.iter().any(|fk| {
                fk.schema == schema
                    && fk.table == table
                    && fk.column.eq_ignore_ascii_case(&column.column)
            }),
            unique: column_unique_kind(graph, schema, table, &column.column),
        })
        .collect::<Vec<_>>();
    if !result.is_empty() {
        return result;
    }
    // A view or partially loaded catalog may omit column metadata. Keep the
    // relationship endpoints visible so their lines still have a row to hit.
    for fk in &graph.foreign_keys {
        let candidates = if fk.schema == schema && fk.table == table {
            [fk.column.as_str()]
        } else if fk.referenced_schema == schema && fk.referenced_table == table {
            [fk.referenced_column.as_str()]
        } else {
            continue;
        };
        for name in candidates {
            if name.is_empty()
                || result
                    .iter()
                    .any(|column| column.name.eq_ignore_ascii_case(name))
            {
                continue;
            }
            result.push(ErdColumn {
                name: name.to_string(),
                data_type: String::new(),
                nullable: false,
                primary_key: false,
                foreign_key: graph.foreign_keys.iter().any(|other| {
                    other.schema == schema
                        && other.table == table
                        && other.column.eq_ignore_ascii_case(name)
                }),
                unique: column_unique_kind(graph, schema, table, name),
            });
        }
    }
    result
}

struct Component {
    placements: Vec<(usize, f32, f32)>,
    width: f32,
    height: f32,
}

/// Assign each table a column based on the longest chain of tables it
/// references, ignoring back edges that close a cycle. Referenced (parent)
/// tables end up on the left and referencing (child) tables on the right.
fn assign_level(node: usize, parents: &[Vec<usize>], state: &mut [u8], levels: &mut [usize]) {
    if state[node] != 0 {
        return;
    }
    state[node] = 1;
    let mut level = 0;
    for &parent in &parents[node] {
        if state[parent] == 1 {
            continue;
        }
        assign_level(parent, parents, state, levels);
        level = level.max(levels[parent] + 1);
    }
    levels[node] = level;
    state[node] = 2;
}

fn assign_ranks(level: &[usize], rank: &mut [f32]) {
    let denominator = level.len().max(1) as f32;
    for (position, &node) in level.iter().enumerate() {
        rank[node] = position as f32 / denominator;
    }
}

/// Sort a level by the average rank of its connected tables in the already
/// ordered levels, which removes many edge crossings in dense schemas.
fn order_level(
    level: &mut Vec<usize>,
    parents: &[Vec<usize>],
    children: &[Vec<usize>],
    level_of: &[usize],
    level_index: usize,
    rank: &mut [f32],
    toward_lower: bool,
) {
    let len = level.len().max(1) as f32;
    let mut keyed = level
        .iter()
        .enumerate()
        .map(|(position, &node)| {
            let mut total = 0.0f32;
            let mut count = 0usize;
            for &neighbor in parents[node].iter().chain(children[node].iter()) {
                let relevant = if toward_lower {
                    level_of[neighbor] < level_index
                } else {
                    level_of[neighbor] > level_index
                };
                if relevant {
                    total += rank[neighbor];
                    count += 1;
                }
            }
            let key = if count > 0 {
                total / count as f32
            } else {
                position as f32 / len
            };
            (key, position, node)
        })
        .collect::<Vec<_>>();
    keyed.sort_by(|left, right| {
        left.0
            .total_cmp(&right.0)
            .then_with(|| left.1.cmp(&right.1))
    });
    *level = keyed.into_iter().map(|(_, _, node)| node).collect();
    assign_ranks(level, rank);
}

fn split_into_columns(
    nodes: &[ErdNode],
    level: &[usize],
    max_column_height: f32,
) -> Vec<Vec<usize>> {
    let mut columns = Vec::new();
    let mut current = Vec::new();
    let mut height = 0.0f32;
    for &node in level {
        let node_height = nodes[node].height;
        let candidate = if current.is_empty() {
            node_height
        } else {
            height + ERD_ROW_GAP + node_height
        };
        if !current.is_empty() && candidate > max_column_height {
            columns.push(std::mem::take(&mut current));
            height = node_height;
        } else {
            height = candidate;
        }
        current.push(node);
    }
    if !current.is_empty() {
        columns.push(current);
    }
    columns
}

fn lay_out_component(
    nodes: &[ErdNode],
    parents: &[Vec<usize>],
    children: &[Vec<usize>],
    members: &[usize],
    max_column_height: f32,
) -> Component {
    let mut state = vec![0u8; nodes.len()];
    let mut level_of = vec![0usize; nodes.len()];
    for &member in members {
        assign_level(member, parents, &mut state, &mut level_of);
    }
    let max_level = members
        .iter()
        .map(|&member| level_of[member])
        .max()
        .unwrap_or(0);
    let mut levels = vec![Vec::<usize>::new(); max_level + 1];
    for &member in members {
        levels[level_of[member]].push(member);
    }
    let mut rank = vec![0.0f32; nodes.len()];
    for level in &levels {
        assign_ranks(level, &mut rank);
    }
    for level_index in 1..levels.len() {
        let mut level = std::mem::take(&mut levels[level_index]);
        order_level(
            &mut level,
            parents,
            children,
            &level_of,
            level_index,
            &mut rank,
            true,
        );
        levels[level_index] = level;
    }
    for level_index in (0..levels.len().saturating_sub(1)).rev() {
        let mut level = std::mem::take(&mut levels[level_index]);
        order_level(
            &mut level,
            parents,
            children,
            &level_of,
            level_index,
            &mut rank,
            false,
        );
        levels[level_index] = level;
    }

    let columns = levels
        .iter()
        .flat_map(|level| split_into_columns(nodes, level, max_column_height))
        .collect::<Vec<_>>();
    let column_heights = columns
        .iter()
        .map(|column| {
            let cards = column.iter().map(|&index| nodes[index].height).sum::<f32>();
            cards + ERD_ROW_GAP * column.len().saturating_sub(1) as f32
        })
        .collect::<Vec<_>>();
    let max_height = column_heights.iter().copied().fold(0.0, f32::max);
    let width = columns.len() as f32 * ERD_CARD_WIDTH
        + columns.len().saturating_sub(1) as f32 * ERD_COLUMN_GAP;
    let mut placements = Vec::new();
    for (column_index, column) in columns.iter().enumerate() {
        let x = column_index as f32 * (ERD_CARD_WIDTH + ERD_COLUMN_GAP);
        let mut y = (max_height - column_heights[column_index]) * 0.5;
        for &node_index in column {
            placements.push((node_index, x, y));
            y += nodes[node_index].height + ERD_ROW_GAP;
        }
    }
    Component {
        placements,
        width,
        height: max_height,
    }
}

pub(crate) fn build_erd_layout(graph: &ErdGraph, columns: &[ColumnCatalogEntry]) -> ErdLayout {
    build_erd_layout_with_column_height(graph, columns, ERD_MAX_COLUMN_HEIGHT)
}

/// Table relationship diagrams live in a short canvas, so keep columns compact
/// enough that fitting the graph does not collapse it to an unreadable zoom.
pub(crate) fn build_table_diagram_layout(
    graph: &ErdGraph,
    columns: &[ColumnCatalogEntry],
) -> ErdLayout {
    build_erd_layout_with_column_height(graph, columns, TABLE_DIAGRAM_MAX_COLUMN_HEIGHT)
}

fn build_erd_layout_with_column_height(
    graph: &ErdGraph,
    columns: &[ColumnCatalogEntry],
    max_column_height: f32,
) -> ErdLayout {
    let mut seen_tables = BTreeSet::new();
    let mut nodes = Vec::new();
    for (schema, table) in &graph.tables {
        if !seen_tables.insert((schema.clone(), table.clone())) {
            continue;
        }
        let mut all_columns = node_columns(graph, columns, schema, table);
        // Keys drive the relationships and edge endpoints, so always keep
        // them in the visible rows before truncating long tables.
        all_columns.sort_by_key(|column| (!column.primary_key, !column.foreign_key));
        let total_columns = all_columns.len();
        let hidden_columns = total_columns.saturating_sub(ERD_MAX_VISIBLE_COLUMNS);
        let visible = all_columns
            .into_iter()
            .take(ERD_MAX_VISIBLE_COLUMNS)
            .collect::<Vec<_>>();
        let rows = visible.len().max(1) + usize::from(hidden_columns > 0);
        let height = ERD_HEADER_HEIGHT + rows as f32 * ERD_ROW_HEIGHT;
        nodes.push(ErdNode {
            schema: schema.clone(),
            table: table.clone(),
            x: ERD_MARGIN,
            y: ERD_MARGIN,
            width: ERD_CARD_WIDTH,
            height,
            total_columns,
            hidden_columns,
            columns: visible,
        });
    }

    let index = nodes
        .iter()
        .enumerate()
        .map(|(index, node)| ((node.schema.clone(), node.table.clone()), index))
        .collect::<BTreeMap<_, _>>();
    let mut adjacency = vec![Vec::<usize>::new(); nodes.len()];
    let mut parents = vec![Vec::<usize>::new(); nodes.len()];
    let mut children = vec![Vec::<usize>::new(); nodes.len()];
    for fk in &graph.foreign_keys {
        let Some(&from) = index.get(&(fk.schema.clone(), fk.table.clone())) else {
            continue;
        };
        let Some(&to) = index.get(&(fk.referenced_schema.clone(), fk.referenced_table.clone()))
        else {
            continue;
        };
        if from == to || nodes[from].schema != nodes[to].schema {
            continue;
        }
        if !adjacency[from].contains(&to) {
            adjacency[from].push(to);
        }
        if !adjacency[to].contains(&from) {
            adjacency[to].push(from);
        }
        if !parents[from].contains(&to) {
            parents[from].push(to);
        }
        if !children[to].contains(&from) {
            children[to].push(from);
        }
    }
    for list in parents.iter_mut().chain(children.iter_mut()) {
        list.sort_unstable();
    }

    let mut schema_members: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (node_index, node) in nodes.iter().enumerate() {
        schema_members
            .entry(node.schema.clone())
            .or_default()
            .push(node_index);
    }

    struct SchemaLayout {
        schema: String,
        tables: usize,
        placements: Vec<(usize, f32, f32)>,
        width: f32,
        height: f32,
    }

    let mut schema_layouts = Vec::new();
    for (schema, members) in schema_members {
        let mut visited = BTreeSet::new();
        let mut placements = Vec::new();
        let mut cursor_x = 0.0f32;
        let mut cursor_y = 0.0f32;
        let mut row_height = 0.0f32;
        let mut max_right = 0.0f32;
        for &start in &members {
            if visited.contains(&start) {
                continue;
            }
            let mut component_members = Vec::new();
            let mut stack = vec![start];
            visited.insert(start);
            while let Some(current) = stack.pop() {
                component_members.push(current);
                for &neighbor in &adjacency[current] {
                    if visited.insert(neighbor) {
                        stack.push(neighbor);
                    }
                }
            }
            component_members.sort_unstable();
            let component = lay_out_component(
                &nodes,
                &parents,
                &children,
                &component_members,
                max_column_height,
            );
            if cursor_x > 0.0 && cursor_x + component.width > ERD_SCHEMA_PACK_WIDTH {
                cursor_x = 0.0;
                cursor_y += row_height + ERD_COMPONENT_GAP;
                row_height = 0.0;
            }
            for (node_index, relative_x, relative_y) in component.placements {
                placements.push((node_index, cursor_x + relative_x, cursor_y + relative_y));
            }
            cursor_x += component.width + ERD_COMPONENT_GAP;
            row_height = row_height.max(component.height);
            max_right = max_right.max(cursor_x - ERD_COMPONENT_GAP);
        }
        schema_layouts.push(SchemaLayout {
            schema,
            tables: members.len(),
            placements,
            width: max_right,
            height: cursor_y + row_height,
        });
    }

    let mut cursor_x = ERD_MARGIN;
    let mut cursor_y = ERD_MARGIN;
    let mut row_height = 0.0f32;
    let mut max_right = ERD_MARGIN;
    let mut groups = Vec::new();
    for schema_layout in schema_layouts {
        let group_width = schema_layout.width + ERD_SCHEMA_PADDING * 2.0;
        let group_height =
            ERD_SCHEMA_TITLE_HEIGHT + ERD_SCHEMA_PADDING * 2.0 + schema_layout.height;
        if cursor_x > ERD_MARGIN && cursor_x + group_width > ERD_PACK_WIDTH + ERD_MARGIN {
            cursor_x = ERD_MARGIN;
            cursor_y += row_height + ERD_SCHEMA_GAP;
            row_height = 0.0;
        }
        let content_x = cursor_x + ERD_SCHEMA_PADDING;
        let content_y = cursor_y + ERD_SCHEMA_TITLE_HEIGHT + ERD_SCHEMA_PADDING;
        for (node_index, relative_x, relative_y) in schema_layout.placements {
            nodes[node_index].x = content_x + relative_x;
            nodes[node_index].y = content_y + relative_y;
        }
        groups.push(ErdSchemaGroup {
            schema: schema_layout.schema,
            tables: schema_layout.tables,
            x: cursor_x,
            y: cursor_y,
            width: group_width,
            height: group_height,
        });
        cursor_x += group_width + ERD_SCHEMA_GAP;
        row_height = row_height.max(group_height);
        max_right = max_right.max(cursor_x - ERD_SCHEMA_GAP);
    }
    let width = max_right + ERD_MARGIN;
    let height = cursor_y + row_height + ERD_MARGIN;

    let mut edges = Vec::new();
    for fk in &graph.foreign_keys {
        let Some(&from_index) = index.get(&(fk.schema.clone(), fk.table.clone())) else {
            continue;
        };
        let Some(&to_index) =
            index.get(&(fk.referenced_schema.clone(), fk.referenced_table.clone()))
        else {
            continue;
        };
        let from_node = &nodes[from_index];
        let to_node = &nodes[to_index];
        let from_y = from_node.column_y(&fk.column);
        let to_y = to_node.column_y(&fk.referenced_column);
        let (from_x, to_x, c1_x, c1_y, c2_x, c2_y) = if from_index == to_index {
            let from_x = from_node.x + from_node.width;
            (from_x, from_x, from_x + 64.0, from_y, from_x + 64.0, to_y)
        } else {
            let from_center = from_node.x + from_node.width * 0.5;
            let to_center = to_node.x + to_node.width * 0.5;
            if (to_center - from_center).abs() >= 1.0 {
                let (from_x, to_x, direction) = if to_center > from_center {
                    (from_node.x + from_node.width, to_node.x, 1.0)
                } else {
                    (from_node.x, to_node.x + to_node.width, -1.0)
                };
                let control = ((to_x - from_x).abs() * 0.5).max(60.0);
                (
                    from_x,
                    to_x,
                    from_x + direction * control,
                    from_y,
                    to_x - direction * control,
                    to_y,
                )
            } else {
                let (from_y, to_y, direction) = if to_node.y >= from_node.y {
                    (from_node.y + from_node.height, to_node.y, 1.0)
                } else {
                    (from_node.y, to_node.y + to_node.height, -1.0)
                };
                let center_x = from_node.x + from_node.width * 0.5;
                let target_x = to_node.x + to_node.width * 0.5;
                let control = ((to_y - from_y).abs() * 0.5).max(52.0);
                (
                    center_x,
                    target_x,
                    center_x,
                    from_y + direction * control,
                    target_x,
                    to_y - direction * control,
                )
            }
        };
        edges.push(ErdEdge {
            from_node: from_index,
            to_node: to_index,
            from_cardinality: referencing_cardinality(from_node, &fk.column),
            to_cardinality: ErdCardinality::One,
            from_x,
            from_y,
            to_x,
            to_y,
            c1_x,
            c1_y,
            c2_x,
            c2_y,
        });
    }

    ErdLayout {
        nodes,
        edges,
        groups,
        width,
        height,
    }
}
