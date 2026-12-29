use koyo_core::models::TablePage;

use super::diagram::fit_table_diagram_state;
use super::*;

#[derive(Clone)]
enum PageHistoryUpdate {
    Reset,
    Keep,
    Push {
        offset: u32,
        cursor: Option<Vec<Option<String>>>,
    },
    Pop,
}

fn sort_from_keys(keys: Vec<TableSortKey>) -> Option<TableSort> {
    let mut keys = keys.into_iter();
    let first = keys.next()?;
    Some(TableSort {
        column: first.column,
        descending: first.descending,
        additional: keys.collect(),
    })
}

fn page_step_target(page: &TablePage, total_rows_cache: Option<u64>, delta: i32) -> Option<u32> {
    let limit = page.limit.max(1);
    if delta < 0 {
        return (page.offset > 0).then(|| page.offset.saturating_sub(limit));
    }
    let total_rows = page.total_rows.or(total_rows_cache).unwrap_or(0);
    let total_pages = total_rows.div_ceil(u64::from(limit)).max(1);
    let page_number = page.offset / limit + 1;
    if !page.has_more || u64::from(page_number) >= total_pages {
        return None;
    }
    page.offset.checked_add(limit)
}

impl KoyoApp {
    pub(crate) fn load_page(
        &mut self,
        tab_id: u64,
        offset: u32,
        filters: Vec<TableFilter>,
        sort: Option<TableSort>,
        cx: &mut Context<Self>,
    ) {
        if self.tab_index(tab_id).is_some() {
            crate::app::views::table::reset_table_scroll(tab_id);
        }
        self.load_page_request(
            tab_id,
            offset,
            None,
            PageHistoryUpdate::Reset,
            filters,
            sort,
            cx,
        );
    }

    /// Reload the current page without changing the cursor history.
    pub(crate) fn refresh_page(
        &mut self,
        tab_id: u64,
        offset: u32,
        filters: Vec<TableFilter>,
        sort: Option<TableSort>,
        cx: &mut Context<Self>,
    ) {
        let cursor =
            self.tab_index(tab_id)
                .and_then(|index| match &self.workspace.tabs[index].body {
                    TabBody::Table(table) => table.page_cursor.clone(),
                    _ => None,
                });
        self.load_page_request(
            tab_id,
            offset,
            cursor,
            PageHistoryUpdate::Keep,
            filters,
            sort,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn load_page_request(
        &mut self,
        tab_id: u64,
        offset: u32,
        cursor: Option<Vec<Option<String>>>,
        history_update: PageHistoryUpdate,
        filters: Vec<TableFilter>,
        sort: Option<TableSort>,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if table.loading {
            return;
        }
        table.loading = true;
        table.filter_error.clear();
        table.load_sequence += 1;
        let sequence = table.load_sequence;
        let operation_id = Uuid::new_v4();
        table.operation_id = Some(operation_id);
        let schema = table.schema.clone();
        let name = table.table.clone();
        let page_limit = table.page_limit;
        let filters_for_task = filters.clone();
        let sort_for_task = sort.clone();
        let count_total = offset == 0 || table.total_rows_cache.is_none();
        let requested_cursor = cursor.clone();
        let requested_after = cursor.is_some();
        cx.notify();

        let manager = self.manager.clone();
        let session_id = connection.session_id;
        let engine = connection.profile.engine;
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let cancel_manager = manager.clone();
                super::super::connections::run_with_cancel(
                    TABLE_IO_TIMEOUT,
                    "Table load timed out. Cancel was requested.",
                    &cancel_manager,
                    session_id,
                    operation_id,
                    engine,
                    async move {
                        database::load_table_page_with_cursor(
                            &manager,
                            session_id,
                            operation_id,
                            schema,
                            name,
                            offset,
                            page_limit,
                            filters_for_task,
                            sort_for_task,
                            count_total,
                            cursor,
                        )
                        .await
                    },
                )
                .await
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    return;
                };
                let TabBody::Table(table) = &mut this.workspace.tabs[index].body else {
                    return;
                };
                if table.load_sequence != sequence || table.operation_id != Some(operation_id) {
                    return;
                }
                table.operation_id = None;
                table.loading = false;
                table.cancelling = false;
                let mut retry_offset = None;
                let error = match result {
                    Ok(page) => {
                        if let Some(total) = page.total_rows {
                            table.total_rows_cache = Some(total);
                        }
                        if !requested_after && page.offset > 0 && page.rows.is_empty() {
                            let limit = page.limit.max(1);
                            let last_offset = match page.total_rows.or(table.total_rows_cache) {
                                Some(0) => 0,
                                Some(total) => {
                                    (total.saturating_sub(1).min(u64::from(u32::MAX)) as u32
                                        / limit)
                                        * limit
                                }
                                None => page.offset.saturating_sub(limit),
                            };
                            if last_offset < page.offset {
                                retry_offset = Some(last_offset);
                            }
                        }
                        match &history_update {
                            PageHistoryUpdate::Reset => {
                                table.page_cursor_history.clear();
                                table.page_cursor = requested_cursor.clone();
                            }
                            PageHistoryUpdate::Keep => {
                                table.page_cursor = requested_cursor.clone();
                            }
                            PageHistoryUpdate::Push { offset, cursor } => {
                                table.page_cursor_history.push((*offset, cursor.clone()));
                                table.page_cursor = requested_cursor.clone();
                            }
                            PageHistoryUpdate::Pop => {
                                table.page_cursor_history.pop();
                                table.page_cursor = requested_cursor.clone();
                            }
                        }
                        table.page = Some(page);
                        table.selected_keys.clear();
                        table.filters = filters.clone();
                        table.sort = sort.clone();
                        None
                    }
                    Err(error) => Some(error),
                };
                if let Some(retry_offset) = retry_offset {
                    this.load_page(tab_id, retry_offset, filters, sort, cx);
                    return;
                }
                if let Some(error) = error {
                    log::error!("table page load failed on session {session_id}: {error}");
                    if database::is_connection_lost(&error) {
                        this.mark_connection_lost(
                            session_id,
                            "Connection lost while loading rows. Reconnect to continue.",
                            cx,
                        );
                    } else {
                        this.workspace.tabs[index].notice = error;
                    }
                }
                this.resume_diagram_metadata(session_id, cx);
                cx.notify();
            },
        );
    }

    /// Load a connected table only when it becomes visible. Reconnecting a
    /// profile can restore many table tabs; firing every page request at the
    /// same session makes all but one fail with "session is busy".
    pub(crate) fn ensure_table_page(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        if self.workspace.tabs[index].connection.is_none() {
            return;
        }
        let TabBody::Table(table) = &self.workspace.tabs[index].body else {
            return;
        };
        if !self.workspace.tabs[index]
            .catalog
            .has_table(&table.schema, &table.table)
        {
            return;
        }
        if table.page.is_some() || table.loading {
            return;
        }
        let filters = table.filters.clone();
        let sort = table.sort.clone();
        self.load_page(tab_id, 0, filters, sort, cx);
    }

    pub(crate) fn set_table_mode(&mut self, tab_id: u64, mode: TableMode, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let should_load = {
            let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
                return;
            };
            table.mode = mode;
            mode == TableMode::Diagram
                && !table.diagram_metadata_loaded
                && !table.foreign_keys_loading
        };
        if should_load {
            self.load_diagram_metadata(tab_id, cx);
        }
        cx.notify();
    }

    /// Retry diagram metadata loads that were deferred because the session
    /// was busy with another operation.
    pub(crate) fn resume_diagram_metadata(&mut self, session_id: Uuid, cx: &mut Context<Self>) {
        let tab_ids = self
            .workspace
            .tabs
            .iter()
            .filter(|tab| {
                tab.connection
                    .as_ref()
                    .is_some_and(|connection| connection.session_id == session_id)
            })
            .filter_map(|tab| match &tab.body {
                TabBody::Table(table)
                    if table.mode == TableMode::Diagram
                        && !table.diagram_metadata_loaded
                        && !table.foreign_keys_loading =>
                {
                    Some(tab.id)
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for tab_id in tab_ids {
            self.load_diagram_metadata(tab_id, cx);
        }
    }

    fn load_diagram_metadata(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let Some(connection) = self.workspace.tabs[index].connection.clone() else {
            return;
        };
        let session_id = connection.session_id;
        if self.session_is_busy(session_id) {
            return;
        }
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if table.foreign_keys_loading {
            return;
        }
        let schema = table.schema.clone();
        let table_name = table.table.clone();
        table.foreign_keys_loading = true;
        table.diagram_metadata_loaded = true;
        table.diagram_generation = table.diagram_generation.wrapping_add(1);
        let generation = table.diagram_generation;
        let manager = self.manager.clone();
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let foreign_keys = tokio::time::timeout(
                    TABLE_IO_TIMEOUT,
                    database::list_foreign_keys(&manager, session_id, &schema, &table_name),
                )
                .await
                .map_err(|_| "Loading diagram metadata timed out.".to_string())??;
                let indexes = tokio::time::timeout(
                    TABLE_IO_TIMEOUT,
                    database::list_indexes(&manager, session_id, &schema, &table_name),
                )
                .await
                .map_err(|_| "Loading diagram metadata timed out.".to_string())??;
                Ok::<_, String>((foreign_keys, indexes))
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    return;
                };
                if this.workspace.tabs[index]
                    .connection
                    .as_ref()
                    .map(|connection| connection.session_id)
                    != Some(session_id)
                {
                    return;
                }
                let catalog = std::sync::Arc::clone(&this.workspace.tabs[index].catalog);
                let error = if let TabBody::Table(table) = &mut this.workspace.tabs[index].body {
                    if table.diagram_generation != generation {
                        return;
                    }
                    table.foreign_keys_loading = false;
                    match result {
                        Ok((foreign_keys, indexes)) => {
                            table.foreign_keys = foreign_keys;
                            table.foreign_keys_revision = table.foreign_keys_revision.wrapping_add(1);
                            table.indexes = indexes;
                            fit_table_diagram_state(table, &catalog.columns);
                            None
                        }
                        Err(error) => {
                            table.diagram_metadata_loaded = false;
                            Some(error)
                        }
                    }
                } else {
                    None
                };
                if let Some(error) = error {
                    if database::is_connection_lost(&error) {
                        this.mark_connection_lost(
                            session_id,
                            "Connection lost while loading diagram metadata. Reconnect to continue.",
                            cx,
                        );
                    } else {
                        this.workspace.tabs[index].notice = error;
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn step_active_table_page(
        &mut self,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.focused_index() else {
            return;
        };
        let tab_id = self.workspace.tabs[index].id;
        self.request_page_step(tab_id, delta, window, cx);
    }

    /// Move to the next or previous table page. Next pages use the keyset
    /// cursor when available; previous pages pop the cursor history stack.
    pub(crate) fn request_page_step(
        &mut self,
        tab_id: u64,
        delta: i32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &self.workspace.tabs[index].body else {
            return;
        };
        if table.mode != TableMode::Data
            || table.loading
            || self.workspace.tabs[index].connection.is_none()
        {
            return;
        }
        let Some(page) = table.page.as_ref() else {
            return;
        };
        let limit = page.limit.max(1);
        let (target_offset, target_cursor, history_update) = if delta < 0 {
            if let Some((offset, cursor)) = table.page_cursor_history.last().cloned() {
                (offset, cursor, PageHistoryUpdate::Pop)
            } else if page.offset > 0 {
                (
                    page.offset.saturating_sub(limit),
                    None,
                    PageHistoryUpdate::Reset,
                )
            } else {
                return;
            }
        } else {
            let Some(target_offset) = page_step_target(page, table.total_rows_cache, 1) else {
                return;
            };
            (
                target_offset,
                page.next_cursor.clone(),
                PageHistoryUpdate::Push {
                    offset: page.offset,
                    cursor: table.page_cursor.clone(),
                },
            )
        };
        let filters = table.filters.clone();
        let sort = table.sort.clone();
        let has_staged = !table.staged.is_empty();
        if has_staged {
            self.confirm(
                window,
                cx,
                "Discard staged changes?",
                "Changing the page discards staged edits.",
                move |this, cx| {
                    this.discard_changes(tab_id, cx);
                    this.load_page_request(
                        tab_id,
                        target_offset,
                        target_cursor.clone(),
                        history_update.clone(),
                        filters.clone(),
                        sort.clone(),
                        cx,
                    );
                },
            );
        } else {
            self.load_page_request(
                tab_id,
                target_offset,
                target_cursor,
                history_update,
                filters,
                sort,
                cx,
            );
        }
    }

    pub(crate) fn request_sort(
        &mut self,
        tab_id: u64,
        column: usize,
        additive: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        self.workspace.tabs[index].notice.clear();
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if !table.staged.is_empty() {
            this_notice(
                &mut self.workspace.tabs[index],
                "Apply or discard staged edits to sort.",
            );
            cx.notify();
            return;
        }
        if table.loading {
            return;
        }
        let Some(page) = table.page.as_ref() else {
            return;
        };
        let Some(info) = page.columns.get(column) else {
            return;
        };
        if !info.sortable {
            return;
        }
        let name = info.name.clone();
        let mut keys = table
            .sort
            .as_ref()
            .map(|sort| {
                sort.keys()
                    .map(|(column, descending)| TableSortKey {
                        column: column.to_string(),
                        descending,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let existing = keys.iter().position(|key| key.column == name);
        let next = if additive {
            match existing {
                Some(index) if !keys[index].descending => keys[index].descending = true,
                Some(index) => {
                    keys.remove(index);
                }
                None => keys.push(TableSortKey {
                    column: name,
                    descending: false,
                }),
            }
            sort_from_keys(keys)
        } else {
            let single = keys.len() == 1 && keys[0].column == name;
            if single && !keys[0].descending {
                Some(TableSort::single(name, true))
            } else if single && keys[0].descending {
                None
            } else {
                Some(TableSort::single(name, false))
            }
        };
        let filters = table.filters.clone();
        self.load_page(tab_id, 0, filters, next, cx);
    }

    pub(crate) fn complete_active_filter(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some((tab_id, columns, value, cursor)) = self
            .focused_index()
            .and_then(|index| self.workspace.tabs.get(index))
            .and_then(|tab| {
                let TabBody::Table(table) = &tab.body else {
                    return None;
                };
                let page = table.page.as_ref()?;
                let input = table.filter_input.read(cx);
                Some((
                    tab.id,
                    page.columns.clone(),
                    input.value().to_string(),
                    input.cursor(),
                ))
            })
        else {
            return false;
        };
        let Some(suggestion) = filter_suggestions(&columns, &value, cursor)
            .into_iter()
            .next()
        else {
            return false;
        };
        self.complete_filter_input(tab_id, suggestion.insert, window, cx);
        true
    }

    pub(crate) fn complete_filter_input(
        &mut self,
        tab_id: u64,
        insert: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if table.loading || !table.staged.is_empty() {
            return;
        }
        let (value, cursor) = {
            let input = table.filter_input.read(cx);
            (input.value().to_string(), input.cursor())
        };
        let (value, cursor) = insert_filter_suggestion(&value, cursor, &insert);
        table.filter_input.update(cx, |input, cx| {
            input.set_value(value, window, cx);
            input.set_selected_range(cursor..cursor, cx);
        });
        table.filter_error.clear();
        cx.notify();
    }

    pub(crate) fn apply_filter(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        self.workspace.tabs[index].notice.clear();
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        table.filter_error.clear();
        if table.loading {
            table.filter_error = "Wait for the current page load to finish.".into();
            cx.notify();
            return;
        }
        if !table.staged.is_empty() {
            table.filter_error = "Apply or discard staged edits to change filters.".into();
            cx.notify();
            return;
        }
        let Some(page) = table.page.as_ref() else {
            return;
        };
        let input = table.filter_input.read(cx).value().to_string();
        let filters = match parse_filter_input(&page.columns, &input) {
            Ok(filters) => filters,
            Err(error) => {
                table.filter_error = error;
                cx.notify();
                return;
            }
        };
        let sort = table.sort.clone();
        self.load_page(tab_id, 0, filters, sort, cx);
    }

    pub(crate) fn request_clear_filters(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        self.workspace.tabs[index].notice.clear();
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        table.filter_error.clear();
        if table.loading {
            table.filter_error = "Wait for the current page load to finish.".into();
            cx.notify();
            return;
        }
        if !table.filters.is_empty() && !table.staged.is_empty() {
            self.confirm(
                window,
                cx,
                "Discard staged changes?",
                "Clearing filters reloads this page and discards staged edits.",
                move |this, cx| {
                    this.discard_changes(tab_id, cx);
                    this.clear_filters_now(tab_id, cx);
                    let window_handle = this.window_handle;
                    if let Some(filter_input) = this
                        .tab_index(tab_id)
                        .and_then(|index| this.workspace.tabs[index].body.table())
                        .map(|table| table.filter_input.clone())
                    {
                        cx.defer(move |cx| {
                            let _ = cx.update_window(window_handle, |_, window, cx| {
                                filter_input.update(cx, |input, cx| {
                                    input.set_value("", window, cx);
                                });
                            });
                        });
                    }
                },
            );
            return;
        }
        self.clear_filters_now(tab_id, cx);
        self.clear_filter_input(tab_id, window, cx);
        cx.notify();
    }

    fn clear_filter_input(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        table.filter_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
    }

    fn clear_filters_now(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        let had_filters = !table.filters.is_empty();
        table.filters.clear();
        table.filter_error.clear();
        let sort = table.sort.clone();
        if had_filters {
            self.load_page(tab_id, 0, Vec::new(), sort, cx);
        } else {
            cx.notify();
        }
    }

    pub(crate) fn refresh_active_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.focused_index() else {
            return;
        };
        let tab_id = self.workspace.tabs[index].id;
        let is_table = matches!(self.workspace.tabs[index].body, TabBody::Table(_));
        let is_erd = matches!(self.workspace.tabs[index].body, TabBody::Erd(_));
        if is_table {
            self.refresh_current_table(tab_id, window, cx);
        } else if is_erd {
            self.refresh_erd_tab(tab_id, cx);
        }
    }

    pub(crate) fn refresh_current_table(
        &mut self,
        tab_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(tab_id) else {
            return;
        };
        let TabBody::Table(table) = &mut self.workspace.tabs[index].body else {
            return;
        };
        if table.loading {
            return;
        }
        let offset = table.page.as_ref().map(|page| page.offset).unwrap_or(0);
        let filters = table.filters.clone();
        let sort = table.sort.clone();
        let has_staged = !table.staged.is_empty();
        if has_staged {
            self.confirm(
                window,
                cx,
                "Discard staged changes?",
                "Reloading this page discards staged edits.",
                move |this, cx| {
                    this.discard_changes(tab_id, cx);
                    if let Some(index) = this.tab_index(tab_id)
                        && let TabBody::Table(table) = &mut this.workspace.tabs[index].body
                    {
                        table.total_rows_cache = None;
                    }
                    this.refresh_page(tab_id, offset, filters.clone(), sort.clone(), cx);
                },
            );
        } else {
            // Refresh is the user's explicit request for current data.
            table.total_rows_cache = None;
            self.refresh_page(tab_id, offset, filters, sort, cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(offset: u32, limit: u32, total_rows: Option<u64>, has_more: bool) -> TablePage {
        TablePage {
            columns: Vec::new(),
            rows: Vec::new(),
            offset,
            limit,
            total_rows,
            has_more,
            editable: true,
            next_cursor: None,
        }
    }

    #[::core::prelude::v1::test]
    fn page_shortcuts_step_within_bounds() {
        let first = page(0, 50, Some(130), true);
        assert_eq!(page_step_target(&first, None, -1), None);
        assert_eq!(page_step_target(&first, None, 1), Some(50));

        let middle = page(50, 50, Some(130), true);
        assert_eq!(page_step_target(&middle, None, -1), Some(0));
        assert_eq!(page_step_target(&middle, None, 1), Some(100));

        let last = page(100, 50, Some(130), false);
        assert_eq!(page_step_target(&last, None, -1), Some(50));
        assert_eq!(page_step_target(&last, None, 1), None);
    }

    #[::core::prelude::v1::test]
    fn page_shortcuts_respect_has_more_and_total_cache() {
        let no_more = page(50, 50, Some(130), false);
        assert_eq!(page_step_target(&no_more, None, 1), None);

        let cached = page(50, 50, None, true);
        assert_eq!(page_step_target(&cached, Some(120), 1), Some(100));
        let cached_last = page(100, 50, None, true);
        assert_eq!(page_step_target(&cached_last, Some(120), 1), None);
    }
}
