use std::collections::BTreeMap;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{Focusable, ScrollHandle, Window};
use koyo_core::models::SchemaObjectKind;

use crate::app::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct QuickOpenItem {
    pub(crate) schema: String,
    pub(crate) name: String,
    pub(crate) kind: SchemaObjectKind,
}

impl QuickOpenItem {
    pub(crate) fn kind_label(&self) -> &'static str {
        quick_open_kind_label(self.kind)
    }
}

pub(crate) fn quick_open_kind_label(kind: SchemaObjectKind) -> &'static str {
    match kind {
        SchemaObjectKind::Table => "table",
        SchemaObjectKind::View => "view",
        SchemaObjectKind::Function => "function",
        SchemaObjectKind::Trigger => "trigger",
    }
}

fn kind_rank(kind: SchemaObjectKind) -> u8 {
    match kind {
        SchemaObjectKind::Table => 0,
        SchemaObjectKind::View => 1,
        SchemaObjectKind::Function => 2,
        SchemaObjectKind::Trigger => 3,
    }
}

fn quick_open_matches_item(item: &QuickOpenItem, query: &str) -> bool {
    query.is_empty()
        || item.name.to_lowercase().contains(query)
        || item.schema.to_lowercase().contains(query)
        || format!("{}.{}", item.schema, item.name)
            .to_lowercase()
            .contains(query)
        || item.kind_label().contains(query)
}

fn quick_open_reveal_keys(schema: &str, kind: SchemaObjectKind) -> [String; 3] {
    [
        "Schemas".to_string(),
        schema.to_string(),
        format!("{schema}/{kind:?}"),
    ]
}

fn quick_open_items(catalog: &CatalogSnapshot) -> Vec<QuickOpenItem> {
    let mut items: BTreeMap<(String, String, u8), QuickOpenItem> = BTreeMap::new();
    for object in &catalog.schema_objects {
        let item = QuickOpenItem {
            schema: object.schema.clone(),
            name: object.name.clone(),
            kind: object.kind,
        };
        items.insert(
            (
                item.name.to_lowercase(),
                item.schema.to_lowercase(),
                kind_rank(item.kind),
            ),
            item,
        );
    }
    for table in &catalog.tables {
        let item = QuickOpenItem {
            schema: table.schema.clone(),
            name: table.name.clone(),
            kind: SchemaObjectKind::Table,
        };
        items
            .entry((
                item.name.to_lowercase(),
                item.schema.to_lowercase(),
                kind_rank(item.kind),
            ))
            .or_insert(item);
    }
    items.into_values().collect()
}

impl KoyoApp {
    pub(crate) fn quick_open_matches(&self, query: &str) -> Vec<QuickOpenItem> {
        let Some(tab) = self
            .sidebar_index()
            .and_then(|index| self.workspace.tabs.get(index))
        else {
            return Vec::new();
        };
        let query = query.trim().to_lowercase();
        quick_open_items(&tab.catalog)
            .into_iter()
            .filter(|item| quick_open_matches_item(item, &query))
            .collect()
    }

    pub(crate) fn open_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.workspace.quick_open.as_ref() {
            open.input.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search tables, views, functions...")
        });
        let return_focus = window.focused(cx);
        let subscription = cx.subscribe(&input, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(open) = this.workspace.quick_open.as_mut()
            {
                open.selected = 0;
                open.scroll.scroll_to_item(0);
                cx.notify();
            }
        });
        input.read(cx).focus_handle(cx).focus(window, cx);
        self.workspace.quick_open = Some(QuickOpen {
            input,
            selected: 0,
            scroll: ScrollHandle::new(),
            _subscription: subscription,
            return_focus,
        });
        cx.notify();
    }

    pub(crate) fn close_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.workspace.quick_open.take() else {
            return;
        };
        if let Some(focus) = open.return_focus.clone() {
            focus.focus(window, cx);
        } else {
            self.root_focus.focus(window, cx);
        }
        cx.notify();
    }

    pub(crate) fn move_quick_open(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(open) = self.workspace.quick_open.as_ref() else {
            return;
        };
        let query = open.input.read(cx).value().to_string();
        let count = self
            .quick_open_matches(&query)
            .len()
            .min(QUICK_OPEN_RESULT_LIMIT);
        if count == 0 {
            return;
        }
        let Some(open) = self.workspace.quick_open.as_mut() else {
            return;
        };
        if delta < 0 {
            open.selected = open.selected.saturating_sub(1);
        } else {
            open.selected = (open.selected + 1).min(count - 1);
        }
        open.scroll.scroll_to_item(open.selected);
        cx.notify();
    }

    pub(crate) fn accept_quick_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(open) = self.workspace.quick_open.as_ref() else {
            return;
        };
        let query = open.input.read(cx).value().to_string();
        let matches = self.quick_open_matches(&query);
        if matches.is_empty() {
            return;
        }
        let selected = open
            .selected
            .min(matches.len().min(QUICK_OPEN_RESULT_LIMIT).saturating_sub(1));
        let Some(item) = matches.get(selected).cloned() else {
            return;
        };
        self.close_quick_open(window, cx);
        self.open_quick_open_item(&item, window, cx);
    }

    pub(crate) fn open_quick_open_item(
        &mut self,
        item: &QuickOpenItem,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_quick_open_in_sidebar(&item.schema, item.kind, window, cx);
        match item.kind {
            SchemaObjectKind::Table | SchemaObjectKind::View => {
                self.open_table(item.schema.clone(), item.name.clone(), window, cx);
            }
            SchemaObjectKind::Function | SchemaObjectKind::Trigger => {
                self.open_schema_definition(
                    item.schema.clone(),
                    item.name.clone(),
                    item.kind,
                    window,
                    cx,
                );
            }
        }
    }

    fn reveal_quick_open_in_sidebar(
        &mut self,
        schema: &str,
        kind: SchemaObjectKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.sidebar_index() {
            let expanded = &mut self.workspace.tabs[index].expanded;
            for key in quick_open_reveal_keys(schema, kind) {
                expanded.insert(key);
            }
        }
        if !self
            .workspace
            .explorer_filter
            .read(cx)
            .value()
            .trim()
            .is_empty()
        {
            self.workspace.explorer_filter.update(cx, |input, cx| {
                input.set_value("", window, cx);
            });
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koyo_core::models::{SchemaObject, TableSummary};

    fn item(schema: &str, name: &str, kind: SchemaObjectKind) -> QuickOpenItem {
        QuickOpenItem {
            schema: schema.into(),
            name: name.into(),
            kind,
        }
    }

    fn table(schema: &str, name: &str) -> TableSummary {
        TableSummary {
            schema: schema.into(),
            name: name.into(),
            editable: true,
        }
    }

    #[test]
    fn filters_objects_by_schema_name_and_kind() {
        let users = item("public", "users", SchemaObjectKind::Table);
        assert!(quick_open_matches_item(&users, ""));
        assert!(quick_open_matches_item(&users, "user"));
        assert!(quick_open_matches_item(&users, "public"));
        assert!(quick_open_matches_item(&users, "public.users"));
        assert!(quick_open_matches_item(&users, "table"));
        assert!(!quick_open_matches_item(&users, "orders"));

        let view = item("public", "active_users", SchemaObjectKind::View);
        assert!(quick_open_matches_item(&view, "view"));
        let function = item("public", "audit", SchemaObjectKind::Function);
        assert!(quick_open_matches_item(&function, "function"));
        let trigger = item("public", "touch_updated", SchemaObjectKind::Trigger);
        assert!(quick_open_matches_item(&trigger, "trigger"));
    }

    #[test]
    fn reveal_keys_expand_ancestors_of_every_object_kind() {
        assert_eq!(
            quick_open_reveal_keys("public", SchemaObjectKind::Table),
            [
                "Schemas".to_string(),
                "public".to_string(),
                "public/Table".to_string(),
            ]
        );
        assert_eq!(
            quick_open_reveal_keys("upstream_catalog", SchemaObjectKind::View),
            [
                "Schemas".to_string(),
                "upstream_catalog".to_string(),
                "upstream_catalog/View".to_string(),
            ]
        );
        assert_eq!(
            quick_open_reveal_keys("public", SchemaObjectKind::Function),
            [
                "Schemas".to_string(),
                "public".to_string(),
                "public/Function".to_string(),
            ]
        );
        assert_eq!(
            quick_open_reveal_keys("public", SchemaObjectKind::Trigger),
            [
                "Schemas".to_string(),
                "public".to_string(),
                "public/Trigger".to_string(),
            ]
        );
    }

    #[test]
    fn includes_every_explorer_object_kind_without_duplicate_tables() {
        let catalog = CatalogSnapshot {
            tables: vec![table("public", "users")],
            schema_objects: vec![
                SchemaObject {
                    schema: "public".into(),
                    name: "users".into(),
                    kind: SchemaObjectKind::Table,
                },
                SchemaObject {
                    schema: "public".into(),
                    name: "active_users".into(),
                    kind: SchemaObjectKind::View,
                },
                SchemaObject {
                    schema: "public".into(),
                    name: "audit".into(),
                    kind: SchemaObjectKind::Function,
                },
                SchemaObject {
                    schema: "public".into(),
                    name: "touch_updated".into(),
                    kind: SchemaObjectKind::Trigger,
                },
            ],
            metadata_groups: Vec::new(),
            columns: Vec::new(),
        };
        let items = quick_open_items(&catalog);
        assert_eq!(items.len(), 4);
        assert_eq!(
            items
                .iter()
                .filter(|item| item.name == "users" && item.kind == SchemaObjectKind::Table)
                .count(),
            1
        );
        assert!(items.iter().any(|item| item.kind == SchemaObjectKind::View));
        assert!(
            items
                .iter()
                .any(|item| item.kind == SchemaObjectKind::Function)
        );
        assert!(
            items
                .iter()
                .any(|item| item.kind == SchemaObjectKind::Trigger)
        );
    }
}
