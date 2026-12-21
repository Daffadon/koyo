use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::models::ColumnCatalogEntry;

use crate::app::*;

const MIN_TABLE_DIAGRAM_ZOOM: f32 = 0.25;
const MAX_TABLE_DIAGRAM_ZOOM: f32 = 2.5;

pub(super) fn fit_table_diagram_state(table: &mut TableTab, columns: &[ColumnCatalogEntry]) {
    let Some((_, _, width, height)) = table.diagram_viewport.get() else {
        return;
    };
    let graph = table_erd_graph(&table.schema, &table.table, &table.foreign_keys);
    let layout = build_table_diagram_layout(&graph, columns);
    if let Some((zoom, pan_x, pan_y)) = fit_erd_transform(&layout, width, height) {
        table.diagram_zoom = zoom;
        table.diagram_pan = (pan_x, pan_y);
    }
}

impl KoyoApp {
    pub(crate) fn zoom_active_diagram(&mut self, factor: f32, cx: &mut Context<Self>) {
        let Some(index) = self.focused_index() else {
            return;
        };
        let tab_id = self.workspace.tabs[index].id;
        let target = match &self.workspace.tabs[index].body {
            TabBody::Erd(_) => 1,
            TabBody::Table(table) if matches!(table.mode, TableMode::Diagram) => 2,
            _ => 0,
        };
        match target {
            1 => self.zoom_erd(tab_id, factor, None, cx),
            2 => self.zoom_table_diagram(tab_id, factor, None, cx),
            _ => {}
        }
    }

    pub(crate) fn fit_active_diagram(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.focused_index() else {
            return;
        };
        let tab_id = self.workspace.tabs[index].id;
        let target = match &self.workspace.tabs[index].body {
            TabBody::Erd(_) => 1,
            TabBody::Table(table) if matches!(table.mode, TableMode::Diagram) => 2,
            _ => 0,
        };
        match target {
            1 => self.fit_erd(tab_id, cx),
            2 => self.fit_table_diagram(tab_id, cx),
            _ => {}
        }
    }

    pub(crate) fn begin_table_diagram_pan(
        &mut self,
        tab_id: u64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Table(table) = &mut self.workspace.tabs[index].body {
            table.diagram_pan_last = Some((f32::from(position.x), f32::from(position.y)));
        }
        cx.notify();
    }

    pub(crate) fn drag_table_diagram_pan(
        &mut self,
        tab_id: u64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let Some((last_x, last_y)) = table.diagram_pan_last else {
            return;
        };
        let x = f32::from(position.x);
        let y = f32::from(position.y);
        table.diagram_pan.0 += x - last_x;
        table.diagram_pan.1 += y - last_y;
        table.diagram_pan_last = Some((x, y));
        cx.notify();
    }

    pub(crate) fn end_table_diagram_pan(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Table(table) = &mut self.workspace.tabs[index].body {
            table.diagram_pan_last = None;
        }
        cx.notify();
    }

    pub(crate) fn pan_table_diagram(
        &mut self,
        tab_id: u64,
        delta_x: f32,
        delta_y: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        table.diagram_pan.0 += delta_x;
        table.diagram_pan.1 += delta_y;
        cx.notify();
    }

    pub(crate) fn zoom_table_diagram(
        &mut self,
        tab_id: u64,
        factor: f32,
        anchor: Option<(f32, f32)>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let old_zoom = table
            .diagram_zoom
            .clamp(MIN_TABLE_DIAGRAM_ZOOM, MAX_TABLE_DIAGRAM_ZOOM);
        let new_zoom = (old_zoom * factor).clamp(MIN_TABLE_DIAGRAM_ZOOM, MAX_TABLE_DIAGRAM_ZOOM);
        if (new_zoom - old_zoom).abs() < f32::EPSILON {
            return;
        }
        let anchor = anchor.or_else(|| {
            table
                .diagram_viewport
                .get()
                .map(|(_, _, width, height)| (width * 0.5, height * 0.5))
        });
        if let Some((anchor_x, anchor_y)) = anchor {
            let ratio = new_zoom / old_zoom;
            table.diagram_pan.0 = anchor_x - (anchor_x - table.diagram_pan.0) * ratio;
            table.diagram_pan.1 = anchor_y - (anchor_y - table.diagram_pan.1) * ratio;
        }
        table.diagram_zoom = new_zoom;
        cx.notify();
    }

    pub(crate) fn fit_table_diagram(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let catalog = std::sync::Arc::clone(&self.workspace.tabs[index].catalog);
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        fit_table_diagram_state(table, &catalog.columns);
        cx.notify();
    }
}
