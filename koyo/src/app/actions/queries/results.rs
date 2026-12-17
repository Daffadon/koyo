use gpui_kit::component::notification::Notification;
use gpui_kit::{ClipboardItem, Window};

use super::super::notifications::ToastCategory;
use super::*;

impl KoyoApp {
    pub(crate) fn copy_active_result(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let csv = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => query.output.as_ref().and_then(|output| {
                let result = output.result_sets.get(
                    query
                        .active_result
                        .min(output.result_sets.len().saturating_sub(1)),
                )?;
                Some(results_as_csv(result))
            }),
            TabBody::Table(_) | TabBody::Erd(_) => None,
        };
        let Some(csv) = csv else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(csv));
        self.workspace.tabs[index].notice = "Copied active result as CSV.".into();
        cx.notify();
    }

    pub(crate) fn copy_result_cell(
        &mut self,
        tab_id: u64,
        result_index: usize,
        row_index: usize,
        column_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let text = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => query
                .output
                .as_ref()
                .and_then(|output| output.result_sets.get(result_index))
                .and_then(|result| result.rows.get(row_index))
                .and_then(|row| row.get(column_index))
                .cloned()
                .flatten()
                .unwrap_or_default(),
            TabBody::Table(_) | TabBody::Erd(_) => return,
        };
        self.copy_to_clipboard(text, "Copied cell.", cx);
    }

    pub(crate) fn copy_result_row(
        &mut self,
        tab_id: u64,
        result_index: usize,
        row_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let text = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => query
                .output
                .as_ref()
                .and_then(|output| output.result_sets.get(result_index))
                .and_then(|result| result.rows.get(row_index))
                .map(|row| {
                    row.iter()
                        .map(|value| value.as_deref().unwrap_or(""))
                        .collect::<Vec<_>>()
                        .join("\t")
                })
                .unwrap_or_default(),
            TabBody::Table(_) | TabBody::Erd(_) => return,
        };
        self.copy_to_clipboard(text, "Copied row.", cx);
    }

    pub(crate) fn copy_table_cell(
        &mut self,
        tab_id: u64,
        row_index: usize,
        column_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let text = match &self.workspace.tabs[index].body {
            TabBody::Table(table) => table_cell_text(table, row_index, column_index),
            TabBody::Query(_) | TabBody::Erd(_) => return,
        };
        self.copy_to_clipboard(text.unwrap_or_default(), "Copied cell.", cx);
    }

    pub(crate) fn copy_table_row(&mut self, tab_id: u64, row_index: usize, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let text = match &self.workspace.tabs[index].body {
            TabBody::Table(table) => table_row_text(table, row_index),
            TabBody::Query(_) | TabBody::Erd(_) => return,
        };
        self.copy_to_clipboard(text, "Copied row.", cx);
    }

    pub(crate) fn download_active_result(
        &mut self,
        tab_id: u64,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let exported = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => query.output.as_ref().and_then(|output| {
                let result = output.result_sets.get(
                    query
                        .active_result
                        .min(output.result_sets.len().saturating_sub(1)),
                )?;
                Some((result.clone(), output.truncated))
            }),
            TabBody::Table(_) | TabBody::Erd(_) => None,
        };
        let Some((result, truncated)) = exported else {
            return;
        };
        let Some(path) = rfd::FileDialog::new()
            .add_filter("CSV", &["csv"])
            .set_file_name("query-result.csv")
            .save_file()
        else {
            return;
        };
        let path = if path.extension().is_none() {
            path.with_extension("csv")
        } else {
            path
        };
        let path_for_task = path.clone();
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let csv = results_as_csv(&result);
                write_private_export(&path_for_task, csv.as_bytes())
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    return;
                };
                let suffix = if truncated {
                    " The result was truncated; the file contains the rows Koyo returned."
                } else {
                    ""
                };
                match result {
                    Ok(()) => {
                        let message =
                            format!("Downloaded active result to {}.{suffix}", path.display());
                        this.workspace.tabs[index].notice = message;
                        let file_name = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("CSV");
                        this.push_toast(
                            ToastCategory::Exports,
                            tab_id.to_string(),
                            Notification::success(format!("Saved {file_name}.")).title("CSV ready"),
                            cx,
                        );
                    }
                    Err(error) => {
                        log::error!("CSV download failed: {error}");
                        let message = format!("CSV download failed: {error}");
                        this.workspace.tabs[index].notice = message.clone();
                        this.push_toast(
                            ToastCategory::Exports,
                            tab_id.to_string(),
                            Notification::error("Export failed. See the tab for details.")
                                .title("CSV failed")
                                .autohide(false),
                            cx,
                        );
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn copy_active_result_json(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let json = match &self.workspace.tabs[index].body {
            TabBody::Query(query) => query.output.as_ref().and_then(|output| {
                let result = output.result_sets.get(
                    query
                        .active_result
                        .min(output.result_sets.len().saturating_sub(1)),
                )?;
                Some(results_as_json(result))
            }),
            TabBody::Table(_) | TabBody::Erd(_) => None,
        };
        let Some(json) = json else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(json));
        self.workspace.tabs[index].notice = "Copied active result as JSON.".into();
        cx.notify();
    }

    pub(crate) fn copy_to_clipboard(
        &mut self,
        text: String,
        message: &'static str,
        cx: &mut Context<Self>,
    ) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.workspace.status = message.into();
        cx.notify();
    }
}
