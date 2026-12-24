use super::{
    ERD_HEADER_HEIGHT, ERD_ROW_HEIGHT, ErdCardinality, ErdColumn, ErdEdge, ErdLayout, ErdNode,
    ErdUnique,
};

const TABLE_KEY_COLUMN_WIDTH: f32 = 60.0;

fn escape_xml(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn ratio(value: f32) -> String {
    format!("{:.3}", value.clamp(0.0, 1.0))
}

fn table_title(node: &ErdNode) -> String {
    if node.schema.is_empty() {
        node.table.clone()
    } else {
        format!("{}.{}", node.schema, node.table)
    }
}

fn table_style(header_height: f32) -> String {
    format!(
        "shape=table;startSize={header_height:.0};container=1;collapsible=1;childLayout=tableLayout;fixedRows=1;rowLines=0;fontStyle=1;align=center;resizeLast=1;html=1;whiteSpace=wrap;strokeColor=#8A8A8A;fillColor=#FFFFFF;fontColor=#1F1F1F;fontSize=12;"
    )
}

fn column_key(column: &ErdColumn) -> String {
    let mut parts = Vec::new();
    if column.primary_key {
        parts.push("PK");
    }
    if column.foreign_key {
        parts.push("FK");
    }
    match column.unique {
        ErdUnique::Single if !column.primary_key => parts.push("UQ"),
        ErdUnique::Composite => parts.push("UQ*"),
        _ => {}
    }
    parts.join(",")
}

fn column_label(column: &ErdColumn) -> String {
    let mut label = column.name.clone();
    if !column.data_type.is_empty() {
        label.push_str(" : ");
        label.push_str(&column.data_type);
    }
    if column.nullable {
        label.push('?');
    }
    label
}

#[allow(clippy::too_many_arguments)]
fn push_table_row(
    xml: &mut String,
    table_id: &str,
    row_index: usize,
    y: f32,
    row_height: f32,
    width: f32,
    key: &str,
    label: &str,
    emphasized: bool,
    muted: bool,
) {
    let row_id = format!("{table_id}-row-{row_index}");
    xml.push_str(&format!(
        "        <mxCell id=\"{row_id}\" value=\"\" style=\"shape=tableRow;horizontal=0;startSize=0;swimlaneHead=0;swimlaneBody=0;fillColor=none;collapsible=0;dropTarget=0;points=[[0,0.5],[1,0.5]];portConstraint=eastwest;top=0;left=0;right=0;bottom=0;html=1;whiteSpace=wrap;\" vertex=\"1\" parent=\"{table_id}\">\n"
    ));
    xml.push_str(&format!(
        "          <mxGeometry y=\"{y:.1}\" width=\"{width:.1}\" height=\"{row_height:.1}\" as=\"geometry\" />\n"
    ));
    xml.push_str("        </mxCell>\n");

    let key_width = TABLE_KEY_COLUMN_WIDTH.min(width * 0.5);
    let name_width = (width - key_width).max(1.0);
    let key_style = format!(
        "shape=partialRectangle;connectable=0;fillColor=none;top=0;left=0;bottom=0;right=0;align=center;verticalAlign=middle;fontStyle=1;overflow=hidden;whiteSpace=wrap;html=1;{}",
        if muted { "fontColor=#666666;" } else { "" }
    );
    let name_style = format!(
        "shape=partialRectangle;connectable=0;fillColor=none;top=0;left=0;bottom=0;right=0;align=left;verticalAlign=middle;spacingLeft=6;fontStyle={};overflow=hidden;whiteSpace=wrap;html=1;{}",
        if emphasized {
            5
        } else if muted {
            2
        } else {
            0
        },
        if muted { "fontColor=#666666;" } else { "" }
    );
    xml.push_str(&format!(
        "        <mxCell id=\"{row_id}-key\" value=\"{}\" style=\"{key_style}\" vertex=\"1\" parent=\"{row_id}\">\n",
        escape_xml(&escape_xml(key))
    ));
    xml.push_str(&format!(
        "          <mxGeometry width=\"{key_width:.1}\" height=\"{row_height:.1}\" as=\"geometry\"><mxRectangle width=\"{key_width:.1}\" height=\"{row_height:.1}\" as=\"alternateBounds\" /></mxGeometry>\n"
    ));
    xml.push_str("        </mxCell>\n");
    xml.push_str(&format!(
        "        <mxCell id=\"{row_id}-name\" value=\"{}\" style=\"{name_style}\" vertex=\"1\" parent=\"{row_id}\">\n",
        escape_xml(&escape_xml(label))
    ));
    xml.push_str(&format!(
        "          <mxGeometry x=\"{key_width:.1}\" width=\"{name_width:.1}\" height=\"{row_height:.1}\" as=\"geometry\"><mxRectangle width=\"{name_width:.1}\" height=\"{row_height:.1}\" as=\"alternateBounds\" /></mxGeometry>\n"
    ));
    xml.push_str("        </mxCell>\n");
}

fn cardinality_arrow(cardinality: ErdCardinality) -> &'static str {
    match cardinality {
        ErdCardinality::One => "ERone",
        ErdCardinality::Many => "ERmany",
    }
}

fn edge_style(layout: &ErdLayout, edge: &ErdEdge) -> String {
    let start_arrow = cardinality_arrow(edge.from_cardinality);
    let end_arrow = cardinality_arrow(edge.to_cardinality);
    let mut style = format!(
        "edgeStyle=orthogonalEdgeStyle;rounded=1;html=1;strokeColor=#6E6E6E;\
         startArrow={start_arrow};startFill=0;endArrow={end_arrow};endFill=0;"
    );
    if let Some(node) = layout.nodes.get(edge.from_node) {
        style.push_str(&format!(
            "exitX={};exitY={};exitDx=0;exitDy=0;",
            ratio((edge.from_x - node.x) / node.width.max(1.0)),
            ratio((edge.from_y - node.y) / node.height.max(1.0)),
        ));
    }
    if let Some(node) = layout.nodes.get(edge.to_node) {
        style.push_str(&format!(
            "entryX={};entryY={};entryDx=0;entryDy=0;",
            ratio((edge.to_x - node.x) / node.width.max(1.0)),
            ratio((edge.to_y - node.y) / node.height.max(1.0)),
        ));
    }
    style
}

/// Serialize an ERD layout to an editable draw.io (`mxfile`) document.
pub(crate) fn erd_drawio_xml(layout: &ErdLayout, title: &str) -> String {
    let page_width = layout.width + 80.0;
    let page_height = layout.height + 80.0;
    let mut xml = String::new();
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str(
        "<mxfile host=\"app.diagrams.net\" agent=\"Koyo\" version=\"24.7.17\" type=\"device\">\n",
    );
    xml.push_str(&format!(
        "  <diagram id=\"koyo-erd\" name=\"{}\">\n",
        escape_xml(title)
    ));
    xml.push_str(&format!(
        "    <mxGraphModel dx=\"1200\" dy=\"800\" grid=\"1\" gridSize=\"10\" guides=\"1\" tooltips=\"1\" connect=\"1\" arrows=\"1\" fold=\"1\" page=\"1\" pageScale=\"1\" pageWidth=\"{:.0}\" pageHeight=\"{:.0}\" math=\"0\" shadow=\"0\">\n",
        page_width, page_height
    ));
    xml.push_str("      <root>\n");
    xml.push_str("        <mxCell id=\"0\" />\n");
    xml.push_str("        <mxCell id=\"1\" parent=\"0\" />\n");
    for (index, group) in layout.groups.iter().enumerate() {
        let schema = if group.schema.is_empty() {
            "(no schema)"
        } else {
            group.schema.as_str()
        };
        let label = format!("{} ({} tables)", schema, group.tables);
        xml.push_str(&format!(
            "        <mxCell id=\"schema-{index}\" value=\"{}\" style=\"rounded=1;whiteSpace=wrap;html=1;align=left;verticalAlign=top;spacingLeft=8;spacingTop=4;arcSize=4;fillColor=#F7F7F7;strokeColor=#B3B3B3;dashed=1;fontColor=#555555;fontStyle=1;fontSize=10;\" vertex=\"1\" parent=\"1\">\n",
            escape_xml(&escape_xml(&label))
        ));
        xml.push_str(&format!(
            "          <mxGeometry x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" as=\"geometry\" />\n",
            group.x, group.y, group.width, group.height
        ));
        xml.push_str("        </mxCell>\n");
    }
    for (index, node) in layout.nodes.iter().enumerate() {
        let table_id = format!("table-{index}");
        let header_height = ERD_HEADER_HEIGHT;
        let row_count = node.columns.len().max(1) + usize::from(node.hidden_columns > 0);
        let row_height = if node.height > header_height {
            ((node.height - header_height) / row_count as f32).max(1.0)
        } else {
            ERD_ROW_HEIGHT
        };
        xml.push_str(&format!(
            "        <mxCell id=\"{table_id}\" value=\"{}\" style=\"{}\" vertex=\"1\" parent=\"1\">\n",
            escape_xml(&escape_xml(&table_title(node))),
            table_style(header_height),
        ));
        xml.push_str(&format!(
            "          <mxGeometry x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" as=\"geometry\" />\n",
            node.x, node.y, node.width, node.height
        ));
        xml.push_str("        </mxCell>\n");

        let mut row_index = 0usize;
        if node.columns.is_empty() {
            push_table_row(
                &mut xml,
                &table_id,
                row_index,
                header_height,
                row_height,
                node.width,
                "",
                "(no columns)",
                false,
                true,
            );
            row_index += 1;
        } else {
            for column in &node.columns {
                push_table_row(
                    &mut xml,
                    &table_id,
                    row_index,
                    header_height + row_index as f32 * row_height,
                    row_height,
                    node.width,
                    &column_key(column),
                    &column_label(column),
                    column.primary_key || column.foreign_key,
                    false,
                );
                row_index += 1;
            }
        }
        if node.hidden_columns > 0 {
            push_table_row(
                &mut xml,
                &table_id,
                row_index,
                header_height + row_index as f32 * row_height,
                row_height,
                node.width,
                "",
                &format!("+{} more columns", node.hidden_columns),
                false,
                true,
            );
        }
    }
    for (index, edge) in layout.edges.iter().enumerate() {
        xml.push_str(&format!(
            "        <mxCell id=\"edge-{index}\" value=\"\" style=\"{}\" edge=\"1\" parent=\"1\" source=\"table-{}\" target=\"table-{}\">\n",
            edge_style(layout, edge),
            edge.from_node,
            edge.to_node,
        ));
        xml.push_str("          <mxGeometry relative=\"1\" as=\"geometry\" />\n");
        xml.push_str("        </mxCell>\n");
    }
    xml.push_str("      </root>\n");
    xml.push_str("    </mxGraphModel>\n");
    xml.push_str("  </diagram>\n");
    xml.push_str("</mxfile>\n");
    xml
}

#[cfg(test)]
mod tests {
    use super::{column_key, erd_drawio_xml};
    use crate::app::{
        ErdCardinality, ErdColumn, ErdEdge, ErdLayout, ErdNode, ErdSchemaGroup, ErdUnique,
    };

    #[test]
    fn drawio_export_contains_tables_edges_and_escapes_labels() {
        let layout = ErdLayout {
            nodes: vec![
                ErdNode {
                    schema: "main".into(),
                    table: "users & teams".into(),
                    x: 36.0,
                    y: 36.0,
                    width: 276.0,
                    height: 96.0,
                    total_columns: 2,
                    hidden_columns: 0,
                    columns: vec![
                        ErdColumn {
                            name: "id".into(),
                            data_type: "integer".into(),
                            nullable: false,
                            primary_key: true,
                            foreign_key: false,
                            unique: ErdUnique::None,
                        },
                        ErdColumn {
                            name: "name".into(),
                            data_type: "text".into(),
                            nullable: true,
                            primary_key: false,
                            foreign_key: false,
                            unique: ErdUnique::Single,
                        },
                    ],
                },
                ErdNode {
                    schema: "main".into(),
                    table: "orders".into(),
                    x: 432.0,
                    y: 36.0,
                    width: 276.0,
                    height: 96.0,
                    total_columns: 2,
                    hidden_columns: 0,
                    columns: vec![ErdColumn {
                        name: "user_id".into(),
                        data_type: "integer".into(),
                        nullable: false,
                        primary_key: false,
                        foreign_key: true,
                        unique: ErdUnique::Single,
                    }],
                },
            ],
            edges: vec![ErdEdge {
                from_node: 1,
                to_node: 0,
                from_cardinality: ErdCardinality::Many,
                to_cardinality: ErdCardinality::One,
                from_x: 432.0,
                from_y: 84.0,
                to_x: 312.0,
                to_y: 84.0,
                c1_x: 372.0,
                c1_y: 84.0,
                c2_x: 372.0,
                c2_y: 84.0,
            }],
            groups: vec![ErdSchemaGroup {
                schema: "main".into(),
                tables: 2,
                x: 20.0,
                y: 20.0,
                width: 728.0,
                height: 200.0,
            }],
            width: 744.0,
            height: 168.0,
        };

        let xml = erd_drawio_xml(&layout, "ERD");
        assert!(xml.starts_with("<?xml version=\"1.0\""));
        assert!(xml.contains("<mxfile"));
        // HTML text is escaped once for draw.io and once for the XML attribute.
        assert!(xml.contains("users &amp;amp; teams"));
        assert!(xml.contains("id=\"schema-0\" value=\"main (2 tables)\""));
        assert!(xml.contains("id=\"table-0\""));
        assert!(xml.contains("shape=table;startSize=36;"));
        assert!(xml.contains("childLayout=tableLayout;"));
        assert!(xml.contains("shape=tableRow;"));
        assert!(xml.contains("shape=partialRectangle;"));
        assert!(xml.contains("value=\"PK\""));
        assert!(xml.contains("value=\"id : integer\""));
        assert!(xml.contains("value=\"name : text?\""));
        assert!(xml.contains("value=\"UQ\""));
        assert!(xml.contains("value=\"FK,UQ\""));
        assert!(xml.contains("value=\"user_id : integer\""));
        assert!(xml.contains("id=\"table-0-row-0-key\""));
        assert!(xml.contains("id=\"table-0-row-0-name\""));
        assert!(xml.contains("id=\"table-1-row-0-name\""));
        assert!(xml.contains("source=\"table-1\" target=\"table-0\""));
        assert!(xml.contains("startArrow=ERmany;startFill=0;endArrow=ERone;endFill=0;"));
        assert!(!xml.contains("user_id → id"));
        assert!(xml.contains("edge=\"1\""));
        assert!(xml.ends_with("</mxfile>\n"));
    }

    #[test]
    fn drawio_table_shape_keeps_key_columns_and_hidden_note_in_er_rows() {
        let layout = ErdLayout {
            nodes: vec![ErdNode {
                schema: "public".into(),
                table: "memberships".into(),
                x: 36.0,
                y: 36.0,
                width: 276.0,
                height: 108.0,
                total_columns: 4,
                hidden_columns: 2,
                columns: vec![
                    ErdColumn {
                        name: "user_id".into(),
                        data_type: "integer".into(),
                        nullable: false,
                        primary_key: true,
                        foreign_key: true,
                        unique: ErdUnique::None,
                    },
                    ErdColumn {
                        name: "joined_at".into(),
                        data_type: "timestamptz".into(),
                        nullable: false,
                        primary_key: false,
                        foreign_key: false,
                        unique: ErdUnique::None,
                    },
                ],
            }],
            edges: vec![],
            groups: vec![],
            width: 312.0,
            height: 144.0,
        };

        let xml = erd_drawio_xml(&layout, "ERD");
        assert!(xml.contains("value=\"PK,FK\""));
        assert!(xml.contains("value=\"user_id : integer\""));
        assert!(xml.contains("value=\"joined_at : timestamptz\""));
        assert!(xml.contains("value=\"+2 more columns\""));
        assert!(xml.contains("id=\"table-0-row-0-key\""));
        assert!(xml.contains("id=\"table-0-row-2-name\""));
        assert!(xml.contains("y=\"84.0\""));
        assert!(!xml.contains("<b>"));
    }

    #[test]
    fn column_key_distinguishes_single_and_composite_unique() {
        let column = |primary_key, foreign_key, unique| ErdColumn {
            name: "c".into(),
            data_type: String::new(),
            nullable: false,
            primary_key,
            foreign_key,
            unique,
        };
        assert_eq!(column_key(&column(false, false, ErdUnique::None)), "");
        assert_eq!(column_key(&column(false, false, ErdUnique::Single)), "UQ");
        assert_eq!(
            column_key(&column(false, false, ErdUnique::Composite)),
            "UQ*"
        );
        assert_eq!(column_key(&column(false, true, ErdUnique::Single)), "FK,UQ");
        assert_eq!(
            column_key(&column(false, true, ErdUnique::Composite)),
            "FK,UQ*"
        );
        assert_eq!(column_key(&column(true, true, ErdUnique::Single)), "PK,FK");
    }
}
