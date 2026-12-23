use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use koyo_core::models::{ConnectionInfo, ConnectionProfile};

use super::*;

async fn timed_catalog_list<T>(
    future: impl Future<Output = Result<Vec<T>, String>>,
    timeout_message: &str,
    errors: &mut Vec<String>,
) -> Vec<T> {
    match tokio::time::timeout(TABLE_IO_TIMEOUT, future).await {
        Ok(Ok(items)) => items,
        Ok(Err(error)) => {
            errors.push(error);
            Vec::new()
        }
        Err(_) => {
            errors.push(timeout_message.to_string());
            Vec::new()
        }
    }
}

impl KoyoApp {
    pub(crate) fn open_table(
        &mut self,
        schema: String,
        table: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self
            .sidebar_index()
            .and_then(|index| self.workspace.tabs.get(index))
            .map(|tab| {
                (
                    tab.profile.clone(),
                    tab.connection.clone(),
                    Arc::clone(&tab.catalog),
                    tab.expanded.clone(),
                )
            });
        let Some((Some(profile), shared, catalog, expanded)) = source else {
            self.workspace.status = "Open a connection before browsing tables.".into();
            cx.notify();
            return;
        };
        self.open_table_source(
            profile,
            shared,
            catalog,
            expanded,
            schema,
            table,
            self.workspace.focus,
            false,
            window,
            cx,
        );
    }

    /// Open a table reached from a diagram relation. The source tab supplies
    /// the profile, session, and catalog so the new tab stays on the same
    /// connection even when the explorer points at another pane.
    pub(crate) fn open_related_table(
        &mut self,
        source_tab_id: u64,
        schema: String,
        table: String,
        mode: OpenTableMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tab_index(source_tab_id) else {
            return;
        };
        let (profile, shared, catalog, expanded) = {
            let tab = &self.workspace.tabs[index];
            (
                tab.profile.clone(),
                tab.connection.clone(),
                Arc::clone(&tab.catalog),
                tab.expanded.clone(),
            )
        };
        let Some(profile) = profile else {
            self.workspace.status = "Open a connection before browsing tables.".into();
            cx.notify();
            return;
        };
        let source_pane = if self.workspace.primary_tabs.contains(&source_tab_id) {
            Pane::Primary
        } else if self.workspace.secondary_tabs.contains(&source_tab_id) {
            Pane::Secondary
        } else {
            self.workspace.focus
        };
        let (target_pane, force_new) = related_table_target(source_pane, mode);
        if target_pane == Pane::Secondary && self.workspace.split.is_none() {
            self.workspace.split = Some(SplitAxis::Vertical);
        }
        self.open_table_source(
            profile,
            shared,
            catalog,
            expanded,
            schema,
            table,
            target_pane,
            force_new,
            window,
            cx,
        );
        self.focus_pane(target_pane, cx);
        self.reveal_active_tab(target_pane);
        self.persist_state(cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn open_table_source(
        &mut self,
        profile: ConnectionProfile,
        shared: Option<ConnectionInfo>,
        catalog: Arc<CatalogSnapshot>,
        expanded: BTreeSet<String>,
        schema: String,
        table: String,
        target_pane: Pane,
        force_new: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !force_new
            && self.focus_existing_table(
                target_pane,
                profile.id,
                &schema,
                &table,
                shared.clone(),
                Arc::clone(&catalog),
                window,
                cx,
            )
        {
            return;
        }

        // Prefer any live session for this profile, not just the source tab.
        let (shared, catalog) = match shared {
            Some(connection) => (Some(connection), catalog),
            None => match self.connection_for_profile(&profile) {
                Some((connection, catalog)) => (Some(connection), catalog),
                None => (None, catalog),
            },
        };

        let mut tab =
            self.make_table_tab(profile.clone(), schema.clone(), table.clone(), window, cx);
        tab.catalog = Arc::clone(&catalog);
        tab.expanded = expanded;
        if let Some(connection) = shared {
            tab.connection = Some(connection);
            tab.connecting = false;
            if let TabBody::Table(table_tab) = &mut tab.body {
                table_tab.loading = false;
            }
            let tab_id = self.add_tab(tab, target_pane);
            self.attach_profile_session(profile.id, tab_id, cx);
            let needs_catalog = self
                .tab_index(tab_id)
                .is_some_and(|index| self.workspace.tabs[index].catalog.tables.is_empty())
                && !self.workspace.tabs.iter().any(|tab| {
                    tab.catalog_loading
                        && tab
                            .connection
                            .as_ref()
                            .is_some_and(|connection| connection.profile.id == profile.id)
                });
            if needs_catalog {
                self.load_tables(tab_id, cx);
            } else {
                self.load_page(tab_id, 0, Vec::new(), None, cx);
            }
            self.persist_state(cx);
            cx.notify();
            return;
        }
        if self.profile_is_connecting(&profile) {
            tab.connecting = false;
            tab.notice = "Waiting for the connection to finish.".into();
            if let TabBody::Table(table_tab) = &mut tab.body {
                table_tab.loading = false;
            }
            self.add_tab(tab, target_pane);
            self.persist_state(cx);
            cx.notify();
            return;
        }

        let tab_id = self.add_tab(tab, target_pane);
        let operation_id = Uuid::new_v4();
        if let Some(index) = self.tab_index(tab_id)
            && let TabBody::Table(table_tab) = &mut self.workspace.tabs[index].body
        {
            table_tab.operation_id = Some(operation_id);
        }
        self.persist_state(cx);
        cx.notify();

        let manager = self.manager.clone();
        let store = self.store.clone();
        let profile_for_task = profile.clone();
        let profile_name = profile.name.clone();
        let schema_for_task = schema.clone();
        let table_for_task = table.clone();
        let page_limit = self.settings.page_limit;
        self.spawn_task(
            cx,
            tab_id,
            async move {
                let password = if profile_for_task.engine.needs_password() {
                    store.load_password(profile_for_task.id)?
                } else {
                    String::new()
                };
                let info = super::super::connections::connect_with_timeout(
                    &manager,
                    &profile_for_task,
                    &password,
                )
                .await?;
                let mut catalog_errors = Vec::new();
                let tables = timed_catalog_list(
                    database::list_tables(&manager, info.session_id),
                    "Loading tables timed out.",
                    &mut catalog_errors,
                )
                .await;
                let objects = timed_catalog_list(
                    database::list_schema_objects(&manager, info.session_id),
                    "Loading schema objects timed out.",
                    &mut catalog_errors,
                )
                .await;
                let metadata = timed_catalog_list(
                    database::list_database_metadata(&manager, info.session_id),
                    "Loading database metadata timed out.",
                    &mut catalog_errors,
                )
                .await;
                let columns: Vec<ColumnCatalogEntry> = timed_catalog_list(
                    database::list_column_catalog(&manager, info.session_id),
                    "Loading column metadata timed out.",
                    &mut catalog_errors,
                )
                .await;
                let page_manager = manager.clone();
                let page = super::super::connections::run_with_cancel(
                    TABLE_IO_TIMEOUT,
                    "Table load timed out. Cancel was requested.",
                    &manager,
                    info.session_id,
                    operation_id,
                    profile_for_task.engine,
                    async move {
                        database::load_table_page(
                            &page_manager,
                            info.session_id,
                            operation_id,
                            schema_for_task,
                            table_for_task,
                            0,
                            page_limit,
                            Vec::new(),
                            None,
                            true,
                        )
                        .await
                    },
                )
                .await;
                let catalog_error = (!catalog_errors.is_empty()).then(|| catalog_errors.join("; "));
                Ok::<_, String>((
                    info,
                    tables,
                    objects,
                    metadata,
                    columns,
                    page,
                    catalog_error,
                ))
            },
            move |this, cx, result| {
                let Some(index) = this.tab_index(tab_id) else {
                    if let Ok((info, _, _, _, _, _, _)) = &result {
                        this.disconnect_session(info.session_id);
                    }
                    return;
                };
                match result {
                    Ok((info, tables, objects, metadata, columns, page, catalog_error)) => {
                        let operation_matches = this.workspace.tabs[index]
                            .body
                            .table()
                            .is_some_and(|table| table.operation_id == Some(operation_id));
                        if !operation_matches {
                            this.disconnect_session(info.session_id);
                            return;
                        }
                        this.workspace.tabs[index].connection = Some(info.clone());
                        this.workspace.tabs[index].profile = Some(profile.clone());
                        this.workspace.tabs[index].connecting = false;
                        this.workspace.tabs[index].catalog = Arc::new(CatalogSnapshot {
                            tables,
                            schema_objects: objects,
                            metadata_groups: metadata,
                            columns,
                        });
                        if let Some(error) = catalog_error {
                            this.workspace.tabs[index].notice = error;
                        }
                        if let TabBody::Table(table_tab) = &mut this.workspace.tabs[index].body {
                            table_tab.operation_id = None;
                            table_tab.loading = false;
                            match page {
                                Ok(page) => {
                                    table_tab.total_rows_cache = page.total_rows;
                                    table_tab.page = Some(page);
                                }
                                Err(error) => this.workspace.tabs[index].notice = error,
                            }
                        }
                        let attached = this.attach_profile_session(info.profile.id, tab_id, cx);
                        let message = if attached == 0 {
                            format!("Connected to {}.", info.profile.name)
                        } else {
                            format!(
                                "Connected to {}. Reconnected {} other {}.",
                                info.profile.name,
                                attached,
                                if attached == 1 { "tab" } else { "tabs" }
                            )
                        };
                        this.push_toast(
                            ToastCategory::Connections,
                            info.profile.id.to_string(),
                            Notification::success(message).title("Connected"),
                            cx,
                        );
                    }
                    Err(error) => {
                        let operation_matches = this.workspace.tabs[index]
                            .body
                            .table()
                            .is_some_and(|table| table.operation_id == Some(operation_id));
                        if !operation_matches {
                            return;
                        }
                        this.workspace.tabs[index].connecting = false;
                        this.workspace.tabs[index].notice = error.clone();
                        if let TabBody::Table(table_tab) = &mut this.workspace.tabs[index].body {
                            table_tab.loading = false;
                            table_tab.operation_id = None;
                        }
                        for waiting in &mut this.workspace.tabs {
                            if waiting.id != tab_id
                                && waiting.connection.is_none()
                                && !waiting.connecting
                                && waiting
                                    .profile
                                    .as_ref()
                                    .is_some_and(|candidate| candidate.id == profile.id)
                            {
                                waiting.notice = error.clone();
                                if let TabBody::Query(query) = &mut waiting.body {
                                    query.pending_run = false;
                                    query.definition_kind = None;
                                }
                            }
                        }
                        this.push_toast(
                            ToastCategory::Connections,
                            profile.id.to_string(),
                            Notification::error(format!(
                                "Could not connect to {profile_name}. Check the profile and try again."
                            ))
                            .title("Connection failed")
                            .autohide(false),
                            cx,
                        );
                    }
                }
                cx.notify();
            },
        );
    }

    pub(crate) fn open_schema_definition(
        &mut self,
        schema: String,
        name: String,
        kind: SchemaObjectKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let source = self
            .sidebar_index()
            .and_then(|index| self.workspace.tabs.get(index))
            .map(|tab| {
                (
                    tab.profile.clone(),
                    tab.connection.clone(),
                    Arc::clone(&tab.catalog),
                    tab.expanded.clone(),
                )
            });
        let Some((Some(profile), shared, catalog, expanded)) = source else {
            self.workspace.status =
                "Open a connection before inspecting functions or triggers.".into();
            cx.notify();
            return;
        };
        let target_pane = self.workspace.focus;
        let (shared, catalog) = match shared {
            Some(connection) => (Some(connection), catalog),
            None => match self.connection_for_profile(&profile) {
                Some((connection, catalog)) => (Some(connection), catalog),
                None => (None, catalog),
            },
        };
        let sql = object_definition_sql(profile.engine, kind, &schema, &name);
        let mut tab = self.make_query_tab(Some(profile.clone()), window, cx);
        tab.title = format!("{schema}.{name}").into();
        tab.catalog = catalog;
        tab.expanded = expanded;
        if let TabBody::Query(query) = &mut tab.body {
            query.editor.update(cx, |editor, cx| {
                editor.set_value(sql.clone(), window, cx);
            });
            query.starter = sql.into();
            query.definition_kind = Some(kind);
            query.definition_target = Some((schema.clone(), name.clone()));
        }
        let connected = shared.is_some();
        tab.connection = shared;
        tab.connecting = false;
        let tab_id = self.add_tab(tab, target_pane);
        if connected {
            self.attach_profile_session(profile.id, tab_id, cx);
            self.run_query(tab_id, window, cx);
        } else {
            if let Some(index) = self.tab_index(tab_id)
                && let TabBody::Query(query) = &mut self.workspace.tabs[index].body
            {
                query.pending_run = true;
            }
            self.connect_profile(profile.id, Some(tab_id), false, window, cx);
        }
        self.persist_state(cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn focus_existing_table(
        &mut self,
        pane: Pane,
        profile_id: uuid::Uuid,
        schema: &str,
        table: &str,
        connection: Option<koyo_core::models::ConnectionInfo>,
        catalog: Arc<CatalogSnapshot>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let candidates = self
            .workspace
            .tabs
            .iter()
            .filter_map(|tab| {
                let open = tab.body.table()?;
                let pane = if self.workspace.primary_tabs.contains(&tab.id) {
                    Pane::Primary
                } else if self.workspace.secondary_tabs.contains(&tab.id) {
                    Pane::Secondary
                } else {
                    return None;
                };
                Some((
                    tab.id,
                    pane,
                    tab.profile.as_ref().map(|profile| profile.id),
                    open.schema.as_str(),
                    open.table.as_str(),
                ))
            })
            .collect::<Vec<_>>();
        let Some(tab_id) = table_tab_to_focus(&candidates, pane, profile_id, schema, table) else {
            return false;
        };
        let Some(order) = self.pane_tab_ids(pane).iter().position(|id| *id == tab_id) else {
            return false;
        };
        self.switch_tab(pane, order, window, cx);
        let Some(index) = self.tab_index(tab_id) else {
            return false;
        };
        let needs_connect = self.workspace.tabs[index].connection.is_none()
            && !self.workspace.tabs[index].connecting;
        self.workspace.status = format!("Focused {schema}.{table}.");
        if needs_connect {
            if let Some(connection) = connection {
                let profile_name = connection.profile.name.clone();
                if self.attach_connection_to_tab(tab_id, connection, catalog, cx) {
                    self.workspace.status = format!("Connected to {profile_name}.");
                    self.ensure_table_page(tab_id, cx);
                }
            } else {
                self.connect_profile(profile_id, Some(tab_id), false, window, cx);
            }
        } else {
            let connected = self.workspace.tabs[index].connection.is_some();
            if connected {
                self.refresh_current_table(tab_id, window, cx);
            }
            cx.notify();
        }
        true
    }
}

fn related_table_target(source: Pane, mode: OpenTableMode) -> (Pane, bool) {
    match mode {
        OpenTableMode::FocusOrOpen => (source, false),
        OpenTableMode::NewTab => (source, true),
        OpenTableMode::OtherPane => match source {
            Pane::Primary => (Pane::Secondary, true),
            Pane::Secondary => (Pane::Primary, true),
        },
    }
}

#[cfg(test)]
mod target_tests {
    use super::{OpenTableMode, Pane, related_table_target};

    #[test]
    fn related_table_actions_pick_the_right_pane() {
        assert_eq!(
            related_table_target(Pane::Primary, OpenTableMode::FocusOrOpen),
            (Pane::Primary, false)
        );
        assert_eq!(
            related_table_target(Pane::Primary, OpenTableMode::NewTab),
            (Pane::Primary, true)
        );
        assert_eq!(
            related_table_target(Pane::Primary, OpenTableMode::OtherPane),
            (Pane::Secondary, true)
        );
        assert_eq!(
            related_table_target(Pane::Secondary, OpenTableMode::OtherPane),
            (Pane::Primary, true)
        );
    }
}
