use super::*;
use koyo_core::models::{ColumnCatalogEntry, ForeignKeyInfo};

use crate::app::ErdGraph;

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
        unique_indexes: Vec::new(),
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
    assert_eq!(users.x, ERD_MARGIN + ERD_SCHEMA_PADDING);
    assert_eq!(orders.x, users.x + ERD_CARD_WIDTH + ERD_COLUMN_GAP);
    assert_eq!(items.x, orders.x + ERD_CARD_WIDTH + ERD_COLUMN_GAP);
    let user_id = orders
        .columns
        .iter()
        .find(|column| column.name == "user_id")
        .unwrap();
    assert!(user_id.foreign_key);
    assert_eq!(layout.edges.len(), 2);
    let edge = layout
        .edges
        .iter()
        .find(|edge| edge.from_node != edge.to_node)
        .expect("relationship edge");
    assert_eq!(edge.from_cardinality, ErdCardinality::Many);
    assert_eq!(edge.to_cardinality, ErdCardinality::One);
}

#[test]
fn layout_marks_one_to_one_and_junction_relationships() {
    let graph = ErdGraph {
        unique_indexes: vec![
            ErdUniqueIndex {
                schema: "main".into(),
                table: "profiles".into(),
                columns: vec!["user_id".into()],
            },
            ErdUniqueIndex {
                schema: "main".into(),
                table: "user_roles".into(),
                columns: vec!["user_id".into(), "role_id".into()],
            },
        ],
        tables: vec![
            ("main".into(), "users".into()),
            ("main".into(), "profiles".into()),
            ("main".into(), "roles".into()),
            ("main".into(), "user_roles".into()),
        ],
        foreign_keys: vec![
            fk("profiles", "user_id", "users", "id"),
            fk("user_roles", "user_id", "users", "id"),
            fk("user_roles", "role_id", "roles", "id"),
        ],
    };
    let columns = vec![
        column("users", "id", "integer", true),
        column("profiles", "id", "integer", true),
        column("profiles", "user_id", "integer", false),
        column("roles", "id", "integer", true),
        column("user_roles", "user_id", "integer", true),
        column("user_roles", "role_id", "integer", true),
    ];

    let layout = build_erd_layout(&graph, &columns);
    let unique_profile_column = layout
        .nodes
        .iter()
        .find(|node| node.table == "profiles")
        .and_then(|node| node.columns.iter().find(|column| column.name == "user_id"))
        .expect("profile user_id column");
    assert_eq!(unique_profile_column.unique, ErdUnique::Single);
    let profiles = layout
        .nodes
        .iter()
        .position(|node| node.table == "profiles")
        .unwrap();
    let junction = layout
        .nodes
        .iter()
        .position(|node| node.table == "user_roles")
        .unwrap();
    let one_to_one = layout
        .edges
        .iter()
        .find(|edge| edge.from_node == profiles)
        .expect("profile edge");
    assert_eq!(one_to_one.from_cardinality, ErdCardinality::One);
    assert_eq!(one_to_one.to_cardinality, ErdCardinality::One);
    let junction_columns = &layout.nodes[junction].columns;
    assert!(
        junction_columns
            .iter()
            .filter(|column| column.primary_key)
            .all(|column| column.unique == ErdUnique::Composite)
    );
    let junction_edges = layout
        .edges
        .iter()
        .filter(|edge| edge.from_node == junction)
        .collect::<Vec<_>>();
    assert_eq!(junction_edges.len(), 2);
    assert!(
        junction_edges
            .iter()
            .all(|edge| edge.from_cardinality == ErdCardinality::Many
                && edge.to_cardinality == ErdCardinality::One)
    );
}

#[test]
fn layout_hides_extra_columns_and_keeps_self_edges_visible() {
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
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
    assert_eq!(layout.edges[0].from_cardinality, ErdCardinality::Many);
    assert_eq!(layout.edges[0].to_cardinality, ErdCardinality::One);
}

#[test]
fn layout_keeps_key_columns_visible_on_wide_tables() {
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
        tables: vec![
            ("main".into(), "orders".into()),
            ("main".into(), "users".into()),
        ],
        foreign_keys: vec![fk("orders", "user_id", "users", "id")],
    };
    let mut columns = vec![column("users", "id", "integer", true)];
    columns.push(column("orders", "id", "integer", true));
    for index in 0..16 {
        columns.push(column("orders", &format!("col_{index}"), "text", false));
    }
    columns.push(column("orders", "user_id", "integer", false));

    let layout = build_erd_layout(&graph, &columns);
    let orders = layout
        .nodes
        .iter()
        .find(|node| node.table == "orders")
        .unwrap();
    assert_eq!(orders.columns.len(), ERD_MAX_VISIBLE_COLUMNS);
    assert!(
        orders
            .columns
            .iter()
            .any(|c| c.name == "id" && c.primary_key)
    );
    assert!(
        orders
            .columns
            .iter()
            .any(|c| c.name == "user_id" && c.foreign_key)
    );
}

#[test]
fn layout_splits_tall_levels_into_multiple_columns() {
    let mut tables = vec![("main".into(), "hub".into())];
    let mut foreign_keys = Vec::new();
    let mut columns = vec![column("hub", "id", "integer", true)];
    for index in 0..12 {
        let table = format!("child_{index}");
        tables.push(("main".into(), table.clone()));
        foreign_keys.push(fk(&table, "hub_id", "hub", "id"));
        columns.push(column(&table, "id", "integer", true));
        columns.push(column(&table, "hub_id", "integer", false));
        columns.push(column(&table, "name", "text", false));
    }
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
        tables,
        foreign_keys,
    };
    let layout = build_erd_layout(&graph, &columns);
    let mut child_columns = layout
        .nodes
        .iter()
        .filter(|node| node.table.starts_with("child_"))
        .map(|node| node.x)
        .collect::<Vec<_>>();
    child_columns.sort_by(f32::total_cmp);
    child_columns.dedup();
    assert!(child_columns.len() > 1);
    assert!(
        layout.height
            <= ERD_MAX_COLUMN_HEIGHT
                + ERD_SCHEMA_TITLE_HEIGHT
                + ERD_SCHEMA_PADDING * 2.0
                + ERD_MARGIN * 2.0
                + ERD_ROW_GAP
    );
}

#[test]
fn table_diagram_layout_compacts_tall_related_tables() {
    let mut tables = vec![("main".into(), "hub".into())];
    let mut foreign_keys = Vec::new();
    let mut columns = vec![column("hub", "id", "integer", true)];
    for index in 0..3 {
        let table = format!("parent_{index}");
        tables.push(("main".into(), table.clone()));
        foreign_keys.push(fk("hub", &format!("parent_{index}_id"), &table, "id"));
        columns.push(column(
            "hub",
            &format!("parent_{index}_id"),
            "integer",
            false,
        ));
        columns.push(column(&table, "id", "integer", true));
        for column_index in 0..11 {
            columns.push(column(
                &table,
                &format!("col_{column_index}"),
                "text",
                false,
            ));
        }
    }
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
        tables,
        foreign_keys,
    };

    let full = build_erd_layout(&graph, &columns);
    let compact = build_table_diagram_layout(&graph, &columns);
    assert!(compact.height < full.height / 2.0);
    let mut parent_columns = compact
        .nodes
        .iter()
        .filter(|node| node.table.starts_with("parent_"))
        .map(|node| node.x)
        .collect::<Vec<_>>();
    parent_columns.sort_by(f32::total_cmp);
    parent_columns.dedup();
    assert!(parent_columns.len() > 1);
}

#[test]
fn focus_graph_keeps_only_direct_relationships() {
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
        tables: vec![
            ("main".into(), "users".into()),
            ("main".into(), "orders".into()),
            ("main".into(), "order_items".into()),
            ("main".into(), "logs".into()),
        ],
        foreign_keys: vec![
            fk("orders", "user_id", "users", "id"),
            fk("order_items", "order_id", "orders", "id"),
            fk("logs", "actor_id", "users", "id"),
        ],
    };

    let orders = focus_erd_graph(&graph, &("main".into(), "orders".into()));
    assert_eq!(orders.tables.len(), 3);
    assert!(orders.tables.contains(&("main".into(), "users".into())));
    assert!(
        orders
            .tables
            .contains(&("main".into(), "order_items".into()))
    );
    assert_eq!(orders.foreign_keys.len(), 2);

    let users = focus_erd_graph(&graph, &("main".into(), "users".into()));
    assert_eq!(users.tables.len(), 3);
    assert_eq!(users.foreign_keys.len(), 2);
    assert!(
        !users
            .tables
            .contains(&("main".into(), "order_items".into()))
    );
}

#[test]
fn layout_packs_disconnected_tables_into_rows() {
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
        tables: (0..8)
            .map(|index| ("main".into(), format!("table_{index}")))
            .collect(),
        foreign_keys: Vec::new(),
    };
    let layout = build_erd_layout(&graph, &[]);
    assert_eq!(layout.nodes.len(), 8);
    let first = &layout.nodes[0];
    let last = &layout.nodes[7];
    assert_eq!(first.x, ERD_MARGIN + ERD_SCHEMA_PADDING);
    assert!(last.y > first.y);
    assert!(layout.width > ERD_MARGIN * 2.0);
}

#[test]
fn viewport_point_rejects_positions_outside_the_canvas() {
    let viewport = (10.0, 20.0, 100.0, 50.0);
    assert_eq!(viewport_point(viewport, 35.0, 40.0), Some((25.0, 20.0)));
    assert_eq!(viewport_point(viewport, 110.0, 70.0), Some((100.0, 50.0)));
    assert_eq!(viewport_point(viewport, 9.0, 40.0), None);
    assert_eq!(viewport_point(viewport, 35.0, 71.0), None);
}

#[test]
fn search_matches_tables_case_insensitively() {
    let tables = vec![
        ("main".into(), "users".into()),
        ("main".into(), "orders".into()),
        ("auth".into(), "sessions".into()),
    ];
    assert!(erd_search_matches(&tables, "").is_empty());
    let orders = erd_search_matches(&tables, "ORD");
    assert_eq!(orders, vec![("main".into(), "orders".into())]);
    let sessions = erd_search_matches(&tables, "auth.sess");
    assert_eq!(sessions, vec![("auth".into(), "sessions".into())]);
    let main_tables = erd_search_matches(&tables, "main.");
    assert_eq!(main_tables.len(), 2);
}

#[test]
fn layout_groups_tables_by_schema_and_keeps_cross_schema_edges() {
    let graph = ErdGraph {
        unique_indexes: Vec::new(),
        tables: vec![
            ("public".into(), "users".into()),
            ("public".into(), "orders".into()),
            ("auth".into(), "sessions".into()),
        ],
        foreign_keys: vec![
            ForeignKeyInfo {
                schema: "public".into(),
                table: "orders".into(),
                column: "user_id".into(),
                referenced_schema: "public".into(),
                referenced_table: "users".into(),
                referenced_column: "id".into(),
                constraint_name: "orders_users_fk".into(),
            },
            ForeignKeyInfo {
                schema: "auth".into(),
                table: "sessions".into(),
                column: "user_id".into(),
                referenced_schema: "public".into(),
                referenced_table: "users".into(),
                referenced_column: "id".into(),
                constraint_name: "sessions_users_fk".into(),
            },
        ],
    };

    let layout = build_erd_layout(&graph, &[]);
    assert_eq!(layout.groups.len(), 2);
    assert!(
        layout
            .groups
            .iter()
            .any(|group| group.schema == "public" && group.tables == 2)
    );
    assert!(
        layout
            .groups
            .iter()
            .any(|group| group.schema == "auth" && group.tables == 1)
    );
    assert_eq!(layout.edges.len(), 2);
    for node in &layout.nodes {
        let group = layout
            .groups
            .iter()
            .find(|group| group.schema == node.schema)
            .unwrap();
        assert!(node.x >= group.x && node.x + node.width <= group.x + group.width);
        assert!(node.y >= group.y && node.y + node.height <= group.y + group.height);
    }
}
