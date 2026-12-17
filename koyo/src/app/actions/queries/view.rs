use super::*;

impl KoyoApp {
    pub(crate) fn begin_result_column_resize(
        &mut self,
        tab_id: u64,
        result_index: usize,
        column: usize,
        pointer_x: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let column_count = query
            .output
            .as_ref()
            .and_then(|output| output.result_sets.get(result_index))
            .map(|result| result.columns.len())
            .unwrap_or(0);
        if query.result_column_widths.len() <= result_index {
            query
                .result_column_widths
                .resize(result_index + 1, Vec::new());
        }
        let widths = &mut query.result_column_widths[result_index];
        if widths.len() < column_count {
            widths.resize(column_count, RESULT_COLUMN_WIDTH);
        }
        if column < column_count {
            query.result_resize_pointer_x = Some(pointer_x);
            query.result_resize_column = Some((result_index, column));
        }
        cx.notify();
    }

    pub(crate) fn resize_active_result_column(
        &mut self,
        tab_id: u64,
        pointer_x: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Query(query) = &self.workspace.tabs[index].body else {
            return;
        };
        let Some((result_index, column)) = query.result_resize_column else {
            return;
        };
        self.resize_result_column(tab_id, result_index, column, pointer_x, cx);
    }

    pub(crate) fn resize_result_column(
        &mut self,
        tab_id: u64,
        result_index: usize,
        column: usize,
        pointer_x: f32,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Query(query) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if query.result_resize_column != Some((result_index, column)) {
            return;
        }
        let Some(previous_x) = query.result_resize_pointer_x else {
            return;
        };
        let Some(width) = query
            .result_column_widths
            .get_mut(result_index)
            .and_then(|widths| widths.get_mut(column))
        else {
            return;
        };
        let delta = pointer_x - previous_x;
        if delta.abs() > 0.5 {
            *width = (*width + delta).clamp(MIN_COLUMN_WIDTH, MAX_COLUMN_WIDTH);
        }
        query.result_resize_pointer_x = Some(pointer_x);
        cx.notify();
    }

    pub(crate) fn end_result_column_resize(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
            query.result_resize_pointer_x = None;
            query.result_resize_column = None;
        }
        cx.notify();
    }

    pub(crate) fn toggle_results(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
            query.results_collapsed = !query.results_collapsed;
            cx.notify();
        }
    }

    pub(crate) fn set_result_view(
        &mut self,
        tab_id: u64,
        view: ResultView,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
            query.result_view = view;
            cx.notify();
        }
    }

    pub(crate) fn set_json_pretty(&mut self, tab_id: u64, pretty: bool, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Query(query) = &mut self.workspace.tabs[index].body {
            if query.json_pretty != pretty {
                query.json_pretty = pretty;
                query.cached_json_result.borrow_mut().take();
            }
            cx.notify();
        }
    }

    pub(crate) fn set_active_result(&mut self, tab_id: u64, index: usize, cx: &mut Context<Self>) {
        let Some(tab_index) = self.tab_index(tab_id) else {
            return;
        };
        if let TabBody::Query(query) = &mut self.workspace.tabs[tab_index].body {
            if query.active_result != index {
                query.active_result = index;
                query.cached_json_result.borrow_mut().take();
            }
        }
        cx.notify();
    }
}
