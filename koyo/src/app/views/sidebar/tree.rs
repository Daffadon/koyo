use std::collections::{BTreeMap, HashSet};

use gpui_kit::InteractiveElement;
use gpui_kit::component::Sizable as _;
use gpui_kit::component::menu::{ContextMenuExt, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, IconName, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::super::widgets::{control_focus, is_activation_key};
use super::connections::contains_ignore_ascii_case;
use super::with_window;
use crate::app::{KoyoApp, Palette, Tab, TabBody};

const MAX_EXPLORER_ROWS: usize = 500;

fn metadata_group_icon(name: &str) -> IconName {
    match name {
        "Event Triggers" => IconName::Play,
        "Extensions" => IconName::Frame,
        "Storage" | "Storage Engines" => IconName::HardDrive,
        "System Info" => IconName::Info,
        "Roles" | "Users" | "Logins" => IconName::CircleUser,
        _ => IconName::Folder,
    }
}

fn schema_kind_label(kind: koyo_core::models::SchemaObjectKind) -> &'static str {
    use koyo_core::models::SchemaObjectKind::*;
    match kind {
        Table => "Tables",
        View => "Views",
        Function => "Functions",
        Trigger => "Triggers",
    }
}

fn schema_kind_icon(kind: koyo_core::models::SchemaObjectKind) -> IconName {
    use koyo_core::models::SchemaObjectKind::*;
    match kind {
        Table => IconName::LayoutDashboard,
        View => IconName::Eye,
        Function => IconName::FileText,
        Trigger => IconName::Play,
    }
}

pub(super) fn render_schema_tree(
    tab: &Tab,
    tab_id: u64,
    palette: &Palette,
    search: &str,
    cx: &mut Context<KoyoApp>,
) -> impl IntoElement {
    let searching = !search.is_empty();
    let live = tab.connection.is_some();
    let engine = tab.profile.as_ref().map(|profile| profile.engine);
    let expanded = &tab.expanded;
    let objects = &tab.catalog.schema_objects;
    let selected_table = match &tab.body {
        TabBody::Table(table) => Some((table.schema.clone(), table.table.clone())),
        TabBody::Query(_) => None,
    };
    let editable_tables: HashSet<(&str, &str)> = tab
        .catalog
        .tables
        .iter()
        .filter(|table| table.editable)
        .map(|table| (table.schema.as_str(), table.name.as_str()))
        .collect();

    let mut by_schema: BTreeMap<&str, Vec<&koyo_core::models::SchemaObject>> = BTreeMap::new();
    for object in objects {
        if searching
            && !contains_ignore_ascii_case(&object.name, search)
            && !contains_ignore_ascii_case(&object.schema, search)
        {
            continue;
        }
        by_schema
            .entry(object.schema.as_str())
            .or_default()
            .push(object);
    }

    let mut schema_nodes = v_flex().gap_1();
    let mut object_budget = MAX_EXPLORER_ROWS;
    let mut hidden_objects = 0usize;
    for (schema, schema_objects) in &by_schema {
        let schema: &str = schema;
        let is_expanded = searching || expanded.contains(schema);
        let schema_for_toggle = schema.to_string();
        let schema_for_keyboard = schema.to_string();
        let toggle_id = SharedString::from(format!("schema-{schema}"));
        schema_nodes = schema_nodes.child(
            div()
                .id(toggle_id)
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .aria_label(format!("Schema {schema}"))
                .cursor_pointer()
                .hover(|style| style.bg(palette.panel))
                .track_focus(&control_focus(tab_id, format!("schema-node-{schema}"), cx))
                .tab_stop(true)
                .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if is_activation_key(event) {
                        this.set_expanded(tab_id, schema_for_keyboard.clone(), !is_expanded, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_expanded(tab_id, schema_for_toggle.clone(), !is_expanded, cx);
                }))
                .child(
                    Icon::new(if is_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .with_size(Size::Small),
                )
                .child(Icon::new(IconName::HardDrive).with_size(Size::Small))
                .child(div().flex_1().text_sm().child(schema.to_string()))
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{}", schema_objects.len())),
                ),
        );

        if !is_expanded {
            continue;
        }

        for kind in [
            koyo_core::models::SchemaObjectKind::Table,
            koyo_core::models::SchemaObjectKind::View,
            koyo_core::models::SchemaObjectKind::Function,
            koyo_core::models::SchemaObjectKind::Trigger,
        ] {
            let items = schema_objects
                .iter()
                .copied()
                .filter(|object| object.kind == kind)
                .collect::<Vec<_>>();
            if items.is_empty() {
                continue;
            }
            let category_key = format!("{schema}/{kind:?}");
            let category_expanded = searching || expanded.contains(&category_key);
            let category_for_toggle = category_key.clone();
            let category_for_keyboard = category_key.clone();
            schema_nodes = schema_nodes.child(
                div()
                    .id(SharedString::from(format!("schema-kind-{category_key}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .ml_3()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|style| style.bg(palette.panel))
                    .track_focus(&control_focus(
                        tab_id,
                        format!("schema-kind-{category_key}"),
                        cx,
                    ))
                    .tab_stop(true)
                    .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                        if is_activation_key(event) {
                            this.set_expanded(
                                tab_id,
                                category_for_keyboard.clone(),
                                !category_expanded,
                                cx,
                            );
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_expanded(
                            tab_id,
                            category_for_toggle.clone(),
                            !category_expanded,
                            cx,
                        );
                    }))
                    .child(
                        Icon::new(if category_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .with_size(Size::Small),
                    )
                    .child(
                        Icon::new(if category_expanded {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        })
                        .with_size(Size::Small),
                    )
                    .child(div().flex_1().text_xs().child(schema_kind_label(kind)))
                    .child(
                        div()
                            .text_xs()
                            .text_color(palette.muted)
                            .child(format!("{}", items.len())),
                    ),
            );
            if !category_expanded {
                continue;
            }
            for object in items {
                if object_budget == 0 {
                    hidden_objects += 1;
                    continue;
                }
                object_budget -= 1;
                let schema_name = object.schema.clone();
                let name = object.name.clone();
                let kind = object.kind;
                let item_id = SharedString::from(format!("{schema}.{kind:?}.{name}"));
                let selected =
                    selected_table
                        .as_ref()
                        .is_some_and(|(selected_schema, selected_name)| {
                            selected_schema == &schema_name && selected_name == &name
                        });
                let editable = editable_tables.contains(&(schema_name.as_str(), name.as_str()));
                let opens_table = matches!(
                    kind,
                    koyo_core::models::SchemaObjectKind::Table
                        | koyo_core::models::SchemaObjectKind::View
                );
                let clickable = opens_table
                    || matches!(
                        kind,
                        koyo_core::models::SchemaObjectKind::Function
                            | koyo_core::models::SchemaObjectKind::Trigger
                    );
                let context_schema = schema_name.clone();
                let context_table = name.clone();
                let node = div()
                    .id(item_id)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .ml_7()
                    .rounded_md()
                    .when(clickable, |this| this.cursor_pointer())
                    .when(selected, |this| this.bg(palette.selection))
                    .when(!selected && clickable, |this| {
                        this.hover(|style| style.bg(palette.panel))
                    })
                    .aria_label(format!("{kind:?} {name}"))
                    .when(clickable, |this| {
                        let name = name.clone();
                        let schema_name_for_keyboard = schema_name.clone();
                        let name_for_keyboard = name.clone();
                        this.track_focus(&control_focus(
                            tab_id,
                            format!("schema-object-{schema_name}-{kind:?}-{name}"),
                            cx,
                        ))
                        .tab_stop(true)
                        .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if !is_activation_key(event) {
                                return;
                            }
                            if opens_table {
                                this.open_table(
                                    schema_name_for_keyboard.clone(),
                                    name_for_keyboard.clone(),
                                    window,
                                    cx,
                                );
                            } else {
                                this.open_schema_definition(
                                    schema_name_for_keyboard.clone(),
                                    name_for_keyboard.clone(),
                                    kind,
                                    window,
                                    cx,
                                );
                            }
                        }))
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if opens_table {
                                    this.open_table(schema_name.clone(), name.clone(), window, cx);
                                } else {
                                    this.open_schema_definition(
                                        schema_name.clone(),
                                        name.clone(),
                                        kind,
                                        window,
                                        cx,
                                    );
                                }
                            },
                        ))
                    })
                    .child(Icon::new(schema_kind_icon(kind)).with_size(Size::Small))
                    .child(div().flex_1().text_sm().child(name.clone()))
                    .when(
                        kind == koyo_core::models::SchemaObjectKind::Table && !editable,
                        |this| {
                            this.child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(palette.muted))
                        },
                    );
                let node = if opens_table {
                    let app = cx.entity();
                    let menu_schema = context_schema;
                    let menu_table = context_table;
                    node.context_menu(move |menu, _, _cx| {
                        let mut menu = menu;
                        if let Some(engine) = engine {
                            let open_app = app.clone();
                            let open_schema = menu_schema.clone();
                            let open_table = menu_table.clone();
                            menu = menu.item(PopupMenuItem::new("Open data").on_click(
                                move |_, _, cx| {
                                    let open_schema = open_schema.clone();
                                    let open_table = open_table.clone();
                                    with_window(&open_app, cx, move |this, window, cx| {
                                        this.open_table(open_schema, open_table, window, cx);
                                    });
                                },
                            ));
                            let query_app = app.clone();
                            let query_schema = menu_schema.clone();
                            let query_table = menu_table.clone();
                            menu = menu.item(PopupMenuItem::new("Query table").on_click(
                                move |_, _, cx| {
                                    let query_schema = query_schema.clone();
                                    let query_table = query_table.clone();
                                    with_window(&query_app, cx, move |this, window, cx| {
                                        this.query_table(
                                            engine,
                                            &query_schema,
                                            &query_table,
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ));
                        }
                        let qualified = format!("{menu_schema}.{menu_table}");
                        menu.separator()
                            .item(PopupMenuItem::new("Copy qualified name").on_click(
                                move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        qualified.clone(),
                                    ));
                                },
                            ))
                    })
                    .into_any_element()
                } else {
                    node.into_any_element()
                };
                schema_nodes = schema_nodes.child(node);
            }
        }
    }

    let schemas_expanded = searching || expanded.contains("Schemas");
    let mut tree = v_flex()
        .id("schema-tree")
        .flex_1()
        .min_w(px(0.0))
        .overflow_x_scroll()
        .overflow_y_scroll()
        .p_2()
        .gap_1();

    if !searching || !by_schema.is_empty() {
        let schemas_key = "Schemas".to_string();
        let schemas_key_for_keyboard = schemas_key.clone();
        tree = tree.child(
            div()
                .id("schema-group-schemas")
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .aria_label("Schemas")
                .cursor_pointer()
                .hover(|style| style.bg(palette.panel))
                .track_focus(&control_focus(tab_id, "schema-group", cx))
                .tab_stop(true)
                .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if is_activation_key(event) {
                        this.set_expanded(
                            tab_id,
                            schemas_key_for_keyboard.clone(),
                            !schemas_expanded,
                            cx,
                        );
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_expanded(tab_id, schemas_key.clone(), !schemas_expanded, cx);
                }))
                .child(
                    Icon::new(if schemas_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .with_size(Size::Small),
                )
                .child(Icon::new(IconName::FolderOpen).with_size(Size::Small))
                .child(div().flex_1().text_sm().child("Schemas"))
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{}", by_schema.len())),
                ),
        );
        if schemas_expanded {
            tree = tree.child(div().ml_3().child(schema_nodes));
        }
    }

    let mut visible_groups = 0;
    for group in &tab.catalog.metadata_groups {
        let group_name_matches = contains_ignore_ascii_case(&group.name, search);
        let group_items = group
            .items
            .iter()
            .filter(|item| {
                !searching
                    || group_name_matches
                    || contains_ignore_ascii_case(&item.name, search)
                    || contains_ignore_ascii_case(&item.detail, search)
            })
            .collect::<Vec<_>>();
        if searching && group_items.is_empty() {
            continue;
        }
        visible_groups += 1;
        let key = format!("group:{}", group.name);
        let is_expanded = searching || expanded.contains(&key);
        let key_for_toggle = key.clone();
        let key_for_keyboard = key.clone();
        tree = tree.child(
            div()
                .id(SharedString::from(format!("metadata-group-{key}")))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_1()
                .rounded_md()
                .aria_label(group.name.clone())
                .cursor_pointer()
                .hover(|style| style.bg(palette.panel))
                .track_focus(&control_focus(tab_id, format!("metadata-group-{key}"), cx))
                .tab_stop(true)
                .focus(|style| style.bg(palette.accent_soft).border_color(palette.ring))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                    if is_activation_key(event) {
                        this.set_expanded(tab_id, key_for_keyboard.clone(), !is_expanded, cx);
                    }
                }))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.set_expanded(tab_id, key_for_toggle.clone(), !is_expanded, cx);
                }))
                .child(
                    Icon::new(if is_expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .with_size(Size::Small),
                )
                .child(Icon::new(metadata_group_icon(&group.name)).with_size(Size::Small))
                .child(div().flex_1().text_sm().child(group.name.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.muted)
                        .child(format!("{}", group_items.len())),
                ),
        );
        if is_expanded {
            for item in group_items {
                if object_budget == 0 {
                    hidden_objects += 1;
                    continue;
                }
                object_budget -= 1;
                tree = tree.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .ml_7()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .child(
                            Icon::new(IconName::FileText)
                                .with_size(Size::Small)
                                .text_color(palette.muted),
                        )
                        .child(div().text_sm().flex_shrink_0().child(item.name.clone()))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_xs()
                                .text_color(palette.muted)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_right()
                                .child(item.detail.clone()),
                        ),
                );
            }
        }
    }

    if hidden_objects > 0 {
        tree = tree.child(
            div()
                .px_2()
                .py_3()
                .text_xs()
                .text_color(palette.warning)
                .child(format!(
                    "Showing the first {MAX_EXPLORER_ROWS} objects; {hidden_objects} more hidden. Use search to narrow the list."
                )),
        );
    }

    if searching && by_schema.is_empty() && visible_groups == 0 {
        tree = tree.child(
            div()
                .px_2()
                .py_4()
                .text_xs()
                .text_color(palette.muted)
                .child(format!("No tables match \"{search}\".")),
        );
    }

    if tab.catalog_loading && objects.is_empty() && tab.catalog.metadata_groups.is_empty() {
        tree = tree.child(
            h_flex()
                .items_center()
                .gap_2()
                .p_3()
                .text_xs()
                .text_color(palette.muted)
                .child(Spinner::new().with_size(Size::Small).color(palette.muted))
                .child("Loading database objects..."),
        );
    } else if objects.is_empty() && tab.catalog.metadata_groups.is_empty() {
        tree = tree.child(
            div()
                .p_3()
                .text_xs()
                .text_color(palette.muted)
                .child(if live {
                    "No metadata found."
                } else {
                    "Connect to browse schemas and table data."
                }),
        );
    }

    tree
}
