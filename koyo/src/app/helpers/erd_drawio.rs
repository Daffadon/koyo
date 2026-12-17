use super::{ErdEdge, ErdLayout, ErdNode};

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

fn node_label(node: &ErdNode) -> String {
    let title = if node.schema.is_empty() {
        node.table.clone()
    } else {
        format!("{}.{}", node.schema, node.table)
    };
    let mut lines = vec![
        format!("<b>{}</b>", escape_xml(&title)),
        format!(
            "<font color=\"#666666\">{} columns</font>",
            node.total_columns
        ),
    ];
    for column in &node.columns {
        let mut prefix = String::new();
        if column.primary_key {
            prefix.push_str("PK ");
        }
        if column.foreign_key {
            prefix.push_str("FK ");
        }
        let mut line = format!("{prefix}{}", column.name);
        if !column.data_type.is_empty() {
            line.push_str(&format!(" : {}", column.data_type));
        }
        if column.nullable {
            line.push('?');
        }
        let escaped = escape_xml(&line);
        if column.primary_key || column.foreign_key {
            lines.push(format!("<b>{escaped}</b>"));
        } else {
            lines.push(escaped);
        }
    }
    if node.hidden_columns > 0 {
        lines.push(format!(
            "<font color=\"#666666\">+{} more columns</font>",
            node.hidden_columns
        ));
    }
    lines.join("<br>")
}

fn edge_style(layout: &ErdLayout, edge: &ErdEdge) -> String {
    let mut style = String::from(
        "edgeStyle=orthogonalEdgeStyle;rounded=1;html=1;strokeColor=#6E6E6E;endArrow=block;\
         endFill=1;fontSize=9;fontColor=#555555;",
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
        xml.push_str(&format!(
            "        <mxCell id=\"table-{index}\" value=\"{}\" style=\"rounded=1;whiteSpace=wrap;html=1;align=left;verticalAlign=top;spacingLeft=8;spacingTop=6;spacingRight=8;spacingBottom=6;arcSize=4;fillColor=#FFFFFF;strokeColor=#8A8A8A;fontColor=#1F1F1F;fontSize=10;\" vertex=\"1\" parent=\"1\">\n",
            escape_xml(&node_label(node))
        ));
        xml.push_str(&format!(
            "          <mxGeometry x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{:.1}\" as=\"geometry\" />\n",
            node.x, node.y, node.width, node.height
        ));
        xml.push_str("        </mxCell>\n");
    }
    for (index, edge) in layout.edges.iter().enumerate() {
        xml.push_str(&format!(
            "        <mxCell id=\"edge-{index}\" value=\"{}\" style=\"{}\" edge=\"1\" parent=\"1\" source=\"table-{}\" target=\"table-{}\">\n",
            escape_xml(&escape_xml(&edge.label)),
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
    use super::erd_drawio_xml;
    use crate::app::{ErdColumn, ErdEdge, ErdLayout, ErdNode, ErdSchemaGroup};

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
                        },
                        ErdColumn {
                            name: "name".into(),
                            data_type: "text".into(),
                            nullable: true,
                            primary_key: false,
                            foreign_key: false,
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
                    }],
                },
            ],
            edges: vec![ErdEdge {
                from_node: 1,
                to_node: 0,
                label: "user_id → id".into(),
                from_x: 432.0,
                from_y: 84.0,
                to_x: 312.0,
                to_y: 84.0,
                c1_x: 372.0,
                c1_y: 84.0,
                c2_x: 372.0,
                c2_y: 84.0,
                arrow_x: -1.0,
                arrow_y: 0.0,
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
        assert!(xml.contains("source=\"table-1\" target=\"table-0\""));
        assert!(xml.contains("value=\"user_id → id\""));
        assert!(xml.contains("edge=\"1\""));
        assert!(xml.ends_with("</mxfile>\n"));
    }
}
