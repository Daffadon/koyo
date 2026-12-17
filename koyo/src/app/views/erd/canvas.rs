use gpui_kit::*;

use crate::app::*;

pub(super) fn paint_grid(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pan: (f32, f32),
    zoom: f32,
    palette: &Palette,
) {
    let width = f32::from(bounds.size.width);
    let height = f32::from(bounds.size.height);
    if width <= 0.0 || height <= 0.0 {
        return;
    }
    let spacing = (28.0 * zoom).max(10.0);
    let start_x = pan.0.rem_euclid(spacing);
    let start_y = pan.1.rem_euclid(spacing);
    let mut builder = PathBuilder::stroke(px(1.0));
    let mut drew = false;
    let mut x = start_x;
    while x < width {
        builder.move_to(bounds.origin + point(px(x), px(0.0)));
        builder.line_to(bounds.origin + point(px(x), px(height)));
        x += spacing;
        drew = true;
    }
    let mut y = start_y;
    while y < height {
        builder.move_to(bounds.origin + point(px(0.0), px(y)));
        builder.line_to(bounds.origin + point(px(width), px(y)));
        y += spacing;
        drew = true;
    }
    if drew && let Ok(path) = builder.build() {
        window.paint_path(path, palette.border.opacity(0.28));
    }
}

pub(super) fn paint_groups(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pan: (f32, f32),
    zoom: f32,
    groups: &[ErdSchemaGroup],
    palette: &Palette,
) {
    if groups.is_empty() {
        return;
    }
    let origin = bounds.origin;
    let mut fill = PathBuilder::fill();
    let mut outline = PathBuilder::stroke(px((1.0 * zoom).clamp(1.0, 2.0)));
    let mut drew = false;
    for group in groups {
        let left = origin.x + px(pan.0 + group.x * zoom);
        let top = origin.y + px(pan.1 + group.y * zoom);
        let right = origin.x + px(pan.0 + (group.x + group.width) * zoom);
        let bottom = origin.y + px(pan.1 + (group.y + group.height) * zoom);
        let corners = [
            point(left, top),
            point(right, top),
            point(right, bottom),
            point(left, bottom),
        ];
        fill.move_to(corners[0]);
        fill.line_to(corners[1]);
        fill.line_to(corners[2]);
        fill.line_to(corners[3]);
        fill.close();
        outline.move_to(corners[0]);
        outline.line_to(corners[1]);
        outline.line_to(corners[2]);
        outline.line_to(corners[3]);
        outline.close();
        drew = true;
    }
    if drew {
        if let Ok(path) = fill.build() {
            window.paint_path(path, palette.panel_alt.opacity(0.28));
        }
        if let Ok(path) = outline.build() {
            window.paint_path(path, palette.border.opacity(0.7));
        }
    }
}

pub(super) fn paint_edges(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    pan: (f32, f32),
    zoom: f32,
    edges: &[ErdEdge],
    focus_node: Option<usize>,
    palette: &Palette,
) {
    let origin = bounds.origin;
    let screen = |x: f32, y: f32| origin + point(px(pan.0 + x * zoom), px(pan.1 + y * zoom));
    for edge in edges {
        let highlighted = focus_node.map_or(true, |focus| {
            edge.from_node == focus || edge.to_node == focus
        });
        let (line_color, stroke_width, arrow_size) = match (focus_node, highlighted) {
            (None, _) => (
                palette.muted.opacity(0.30),
                (1.1 * zoom).clamp(0.9, 1.8),
                (6.5 * zoom).clamp(4.0, 9.0),
            ),
            (Some(_), true) => (
                palette.accent.opacity(0.95),
                (1.9 * zoom).clamp(1.3, 3.0),
                (8.5 * zoom).clamp(5.0, 11.0),
            ),
            (Some(_), false) => (
                palette.muted.opacity(0.07),
                (1.0 * zoom).clamp(0.8, 1.2),
                (5.0 * zoom).clamp(3.5, 7.0),
            ),
        };
        let half = arrow_size * 0.48;
        let from = screen(edge.from_x, edge.from_y);
        let to = screen(edge.to_x, edge.to_y);
        let c1 = screen(edge.c1_x, edge.c1_y);
        let c2 = screen(edge.c2_x, edge.c2_y);
        let mut builder = PathBuilder::stroke(px(stroke_width));
        builder.move_to(from);
        builder.cubic_bezier_to(to, c1, c2);
        if let Ok(path) = builder.build() {
            window.paint_path(path, line_color);
        }
        let base_x = to.x - px(edge.arrow_x * arrow_size);
        let base_y = to.y - px(edge.arrow_y * arrow_size);
        let perp_x = edge.arrow_y * half;
        let perp_y = -edge.arrow_x * half;
        let mut arrow = PathBuilder::fill();
        arrow.move_to(to);
        arrow.line_to(point(base_x + px(perp_x), base_y + px(perp_y)));
        arrow.line_to(point(base_x - px(perp_x), base_y - px(perp_y)));
        arrow.close();
        if let Ok(path) = arrow.build() {
            window.paint_path(path, line_color);
        }
    }
}
