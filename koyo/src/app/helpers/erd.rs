use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

use koyo_core::models::ColumnCatalogEntry;

use crate::app::ErdGraph;

pub(crate) const ERD_CARD_WIDTH: f32 = 276.0;
pub(crate) const ERD_HEADER_HEIGHT: f32 = 36.0;
pub(crate) const ERD_ROW_HEIGHT: f32 = 24.0;
pub(crate) const ERD_COLUMN_GAP: f32 = 96.0;
pub(crate) const ERD_ROW_GAP: f32 = 32.0;
pub(crate) const ERD_COMPONENT_GAP: f32 = 72.0;
pub(crate) const ERD_MARGIN: f32 = 36.0;
pub(crate) const ERD_PACK_WIDTH: f32 = 1800.0;
pub(crate) const ERD_MAX_VISIBLE_COLUMNS: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ErdColumn {
    pub(crate) name: String,
    pub(crate) data_type: String,
    pub(crate) nullable: bool,
    pub(crate) primary_key: bool,
    pub(crate) foreign_key: bool,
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

#[derive(Clone, Debug)]
pub(crate) struct ErdEdge {
    pub(crate) from_x: f32,
    pub(crate) from_y: f32,
    pub(crate) to_x: f32,
    pub(crate) to_y: f32,
    pub(crate) c1_x: f32,
    pub(crate) c1_y: f32,
    pub(crate) c2_x: f32,
    pub(crate) c2_y: f32,
    pub(crate) arrow_x: f32,
    pub(crate) arrow_y: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct ErdLayout {
    pub(crate) nodes: Vec<ErdNode>,
    pub(crate) edges: Vec<ErdEdge>,
    pub(crate) width: f32,
    pub(crate) height: f32,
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

fn lay_out_component(nodes: &[ErdNode], adjacency: &[Vec<usize>], members: &[usize]) -> Component {
    let root = *members
        .iter()
        .max_by(|left, right| {
            adjacency[**left]
                .len()
                .cmp(&adjacency[**right].len())
                .then_with(|| Reverse(**left).cmp(&Reverse(**right)))
        })
        .unwrap_or(&members[0]);
    let mut distances = BTreeMap::new();
    let mut queue = VecDeque::from([root]);
    distances.insert(root, 0usize);
    while let Some(current) = queue.pop_front() {
        let distance = distances[&current];
        for &neighbor in &adjacency[current] {
            if !distances.contains_key(&neighbor) {
                distances.insert(neighbor, distance + 1);
                queue.push_back(neighbor);
            }
        }
    }
    let max_distance = distances.values().copied().max().unwrap_or(0);
    let mut levels = vec![Vec::<usize>::new(); max_distance + 1];
    for &member in members {
        if let Some(&distance) = distances.get(&member) {
            levels[distance].push(member);
        }
    }
    let column_heights = levels
        .iter()
        .map(|level| {
            let cards = level.iter().map(|index| nodes[*index].height).sum::<f32>();
            cards + ERD_ROW_GAP * level.len().saturating_sub(1) as f32
        })
        .collect::<Vec<_>>();
    let max_height = column_heights.iter().copied().fold(0.0, f32::max);
    let width = levels.len() as f32 * ERD_CARD_WIDTH
        + levels.len().saturating_sub(1) as f32 * ERD_COLUMN_GAP;
    let mut placements = Vec::new();
    for (level_index, level) in levels.iter().enumerate() {
        let x = level_index as f32 * (ERD_CARD_WIDTH + ERD_COLUMN_GAP);
        let mut y = (max_height - column_heights[level_index]) * 0.5;
        for &node_index in level {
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
    let mut seen_tables = BTreeSet::new();
    let mut nodes = Vec::new();
    for (schema, table) in &graph.tables {
        if !seen_tables.insert((schema.clone(), table.clone())) {
            continue;
        }
        let all_columns = node_columns(graph, columns, schema, table);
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
    for fk in &graph.foreign_keys {
        let Some(&from) = index.get(&(fk.schema.clone(), fk.table.clone())) else {
            continue;
        };
        let Some(&to) = index.get(&(fk.referenced_schema.clone(), fk.referenced_table.clone()))
        else {
            continue;
        };
        if from == to {
            continue;
        }
        if !adjacency[from].contains(&to) {
            adjacency[from].push(to);
        }
        if !adjacency[to].contains(&from) {
            adjacency[to].push(from);
        }
    }

    let mut visited = vec![false; nodes.len()];
    let mut components = Vec::new();
    for start in 0..nodes.len() {
        if visited[start] {
            continue;
        }
        let mut members = Vec::new();
        let mut stack = vec![start];
        visited[start] = true;
        while let Some(current) = stack.pop() {
            members.push(current);
            for &neighbor in &adjacency[current] {
                if !visited[neighbor] {
                    visited[neighbor] = true;
                    stack.push(neighbor);
                }
            }
        }
        members.sort_unstable();
        components.push(lay_out_component(&nodes, &adjacency, &members));
    }

    let mut cursor_x = ERD_MARGIN;
    let mut cursor_y = ERD_MARGIN;
    let mut row_height = 0.0f32;
    let mut max_right = ERD_MARGIN;
    for component in components {
        if cursor_x > ERD_MARGIN && cursor_x + component.width > ERD_PACK_WIDTH + ERD_MARGIN {
            cursor_x = ERD_MARGIN;
            cursor_y += row_height + ERD_COMPONENT_GAP;
            row_height = 0.0;
        }
        for (node_index, relative_x, relative_y) in component.placements {
            nodes[node_index].x = cursor_x + relative_x;
            nodes[node_index].y = cursor_y + relative_y;
        }
        cursor_x += component.width + ERD_COMPONENT_GAP;
        row_height = row_height.max(component.height);
        max_right = max_right.max(cursor_x - ERD_COMPONENT_GAP);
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
        let (from_x, to_x, c1_x, c1_y, c2_x, c2_y, arrow_x, arrow_y) = if from_index == to_index {
            let from_x = from_node.x + from_node.width;
            (
                from_x,
                from_x,
                from_x + 64.0,
                from_y,
                from_x + 64.0,
                to_y,
                -1.0,
                0.0,
            )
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
                    direction,
                    0.0,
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
                    0.0,
                    direction,
                )
            }
        };
        edges.push(ErdEdge {
            from_x,
            from_y,
            to_x,
            to_y,
            c1_x,
            c1_y,
            c2_x,
            c2_y,
            arrow_x,
            arrow_y,
        });
    }

    ErdLayout {
        nodes,
        edges,
        width,
        height,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use koyo_core::models::ForeignKeyInfo;

    fn column(table: &str, name: &str, data_type: &str, primary_key: bool) -> ColumnCatalogEntry {
        ColumnCatalogEntry {
            schema: "main".into(),
            table: table.into(),
            column: name.into(),
            data_type: data_type.into(),
            nullable: !primary_key,
            primary_key,
        }
    }

    fn fk(table: &str, column: &str, target_table: &str, target_column: &str) -> ForeignKeyInfo {
        ForeignKeyInfo {
            schema: "main".into(),
            table: table.into(),
            column: column.into(),
            referenced_schema: "main".into(),
            referenced_table: target_table.into(),
            referenced_column: target_column.into(),
            constraint_name: format!("fk_{table}_{target_table}"),
        }
    }

    #[test]
    fn layout_layers_connected_tables_and_marks_keys() {
        let graph = ErdGraph {
            tables: vec![
                ("main".into(), "orders".into()),
                ("main".into(), "users".into()),
                ("main".into(), "order_items".into()),
            ],
            foreign_keys: vec![
                fk("orders", "user_id", "users", "id"),
                fk("order_items", "order_id", "orders", "id"),
            ],
        };
        let columns = vec![
            column("orders", "id", "integer", true),
            column("orders", "user_id", "integer", false),
            column("users", "id", "integer", true),
            column("order_items", "order_id", "integer", false),
        ];

        let layout = build_erd_layout(&graph, &columns);
        assert_eq!(layout.nodes.len(), 3);
        let orders = layout
            .nodes
            .iter()
            .find(|node| node.table == "orders")
            .unwrap();
        let users = layout
            .nodes
            .iter()
            .find(|node| node.table == "users")
            .unwrap();
        let items = layout
            .nodes
            .iter()
            .find(|node| node.table == "order_items")
            .unwrap();
        assert_eq!(orders.x, ERD_MARGIN);
        assert!(users.x > orders.x);
        assert_eq!(users.x, items.x);
        let user_id = orders
            .columns
            .iter()
            .find(|column| column.name == "user_id")
            .unwrap();
        assert!(user_id.foreign_key);
        assert_eq!(layout.edges.len(), 2);
    }

    #[test]
    fn layout_hides_extra_columns_and_keeps_self_edges_visible() {
        let graph = ErdGraph {
            tables: vec![("main".into(), "nodes".into())],
            foreign_keys: vec![fk("nodes", "parent_id", "nodes", "id")],
        };
        let mut columns = vec![column("nodes", "id", "integer", true)];
        for index in 0..20 {
            columns.push(column("nodes", &format!("col_{index}"), "text", false));
        }
        columns.push(column("nodes", "parent_id", "integer", false));

        let layout = build_erd_layout(&graph, &columns);
        let node = &layout.nodes[0];
        assert_eq!(node.columns.len(), ERD_MAX_VISIBLE_COLUMNS);
        assert_eq!(node.hidden_columns, 10);
        assert_eq!(layout.edges.len(), 1);
        assert_eq!(layout.edges[0].from_x, node.x + node.width);
        assert_eq!(layout.edges[0].to_x, node.x + node.width);
        assert_eq!(layout.edges[0].arrow_x, -1.0);
    }

    #[test]
    fn layout_packs_disconnected_tables_into_rows() {
        let graph = ErdGraph {
            tables: (0..8)
                .map(|index| ("main".into(), format!("table_{index}")))
                .collect(),
            foreign_keys: Vec::new(),
        };
        let layout = build_erd_layout(&graph, &[]);
        assert_eq!(layout.nodes.len(), 8);
        let first = &layout.nodes[0];
        let last = &layout.nodes[7];
        assert_eq!(first.x, ERD_MARGIN);
        assert!(last.y > first.y);
        assert!(layout.width > ERD_MARGIN * 2.0);
    }
}
