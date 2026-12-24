use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use gpui_kit::base::input::{CompletionProvider, Rope};
use gpui_kit::{App, Task, Window};
use koyo_core::models::{ColumnCatalogEntry, SchemaObject, SchemaObjectKind, TableSummary};
use lsp_types::{
    CompletionContext, CompletionItem, CompletionItemKind, CompletionResponse, CompletionTextEdit,
    Range as LspRange, TextEdit,
};

mod parse;
#[cfg(test)]
mod tests;

use parse::*;

const MAX_COMPLETION_ITEMS: usize = 300;

/// Snapshot of the connected database's names, handed to the editor's
/// completion provider. Refreshed whenever the explorer metadata reloads.
#[derive(Default)]
pub(crate) struct CompletionCatalog {
    schemas: BTreeSet<String>,
    tables: BTreeSet<(String, String)>,
    columns: BTreeSet<(String, String, String)>,
}

impl CompletionCatalog {
    pub(crate) fn new(
        tables: &[TableSummary],
        objects: &[SchemaObject],
        columns: &[ColumnCatalogEntry],
    ) -> Self {
        let schemas = objects
            .iter()
            .map(|object| object.schema.clone())
            .chain(tables.iter().map(|table| table.schema.clone()))
            .chain(columns.iter().map(|column| column.schema.clone()))
            .collect();
        let tables = objects
            .iter()
            .filter(|object| {
                matches!(
                    object.kind,
                    SchemaObjectKind::Table | SchemaObjectKind::View
                )
            })
            .map(|object| (object.schema.clone(), object.name.clone()))
            .chain(
                tables
                    .iter()
                    .map(|table| (table.schema.clone(), table.name.clone())),
            )
            .collect();
        let columns = columns
            .iter()
            .map(|column| {
                (
                    column.schema.clone(),
                    column.table.clone(),
                    column.column.clone(),
                )
            })
            .collect();
        Self {
            schemas,
            tables,
            columns,
        }
    }
}

/// Per-editor handle to the connection's shared completion catalog. Tabs that
/// share a `CatalogSnapshot` also share its catalog; only this handle is cloned
/// per tab.
#[derive(Clone, Default)]
pub(crate) struct CompletionHandle(Rc<RefCell<Arc<CompletionCatalog>>>);

impl CompletionHandle {
    pub(crate) fn set(&self, catalog: Arc<CompletionCatalog>) {
        *self.0.borrow_mut() = catalog;
    }

    pub(crate) fn clear(&self) {
        self.set(Arc::default());
    }
}

const COMPLETION_WINDOW_BYTES: usize = 128 * 1024;

/// Copy at most a window around the cursor. Large scripts otherwise pay a
/// full-text copy and tokenize for every completion trigger.
fn completion_window(text: &Rope, offset: usize) -> (String, usize) {
    let len_bytes = text.char_to_byte_idx(text.len_chars());
    let offset = offset.min(len_bytes);
    if len_bytes <= COMPLETION_WINDOW_BYTES {
        return (text.to_string(), offset);
    }
    let half = COMPLETION_WINDOW_BYTES / 2;
    let start_byte = offset.saturating_sub(half);
    let start = text.char_to_byte_idx(text.byte_to_char_idx(start_byte));
    let end_byte = (start + COMPLETION_WINDOW_BYTES).min(len_bytes);
    let end = text.char_to_byte_idx(text.byte_to_char_idx(end_byte));
    (text.slice(start..end).to_string(), offset - start)
}

pub(crate) struct SqlCompletionProvider {
    catalog: CompletionHandle,
}

impl SqlCompletionProvider {
    pub(crate) fn new(catalog: CompletionHandle) -> Self {
        Self { catalog }
    }
}

impl CompletionProvider for SqlCompletionProvider {
    fn is_completion_trigger(&self, _offset: usize, new_text: &str, _cx: &mut App) -> bool {
        new_text.chars().last().is_some_and(|character| {
            character.is_alphanumeric() || character == '_' || character == '.'
        })
    }

    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _window: &mut Window,
        _cx: &mut App,
    ) -> Task<Result<CompletionResponse>> {
        let manual = trigger.trigger_kind == lsp_types::CompletionTriggerKind::INVOKED;
        let (text, offset) = completion_window(text, offset);
        let offset = offset.min(text.len());
        let offset = text.floor_char_boundary(offset);
        let before = &text[..offset];
        let token_start = before
            .char_indices()
            .rev()
            .find(|(_, character)| {
                !(character.is_alphanumeric() || *character == '_' || *character == '.')
            })
            .map(|(index, character)| index + character.len_utf8())
            .unwrap_or(0);
        let token = &before[token_start..];
        let qualifier = token
            .rsplit_once('.')
            .map(|(qualifier, _)| clean_identifier(qualifier));
        let query = token.rsplit('.').next().unwrap_or(token);
        let matches = |value: &str| contains_ignore_case(value, query);

        // Parse the whole statement, not just text before the cursor: a
        // qualified reference on an earlier line still needs the FROM alias
        // that appears below it.
        let refs = parse_table_refs(&text);
        let qualified_ref = qualifier
            .as_deref()
            .and_then(|qualifier| resolve_table_ref(&refs, qualifier));
        let replacement_start =
            token_start + token.rfind('.').map(|dot| dot + 1).unwrap_or_default();
        let token_pos = position_for_offset(&text, token_start);
        let replacement_pos = position_for_offset(&text, replacement_start);
        let cursor_pos = position_for_offset(&text, offset);

        let catalog = self.catalog.0.borrow();
        let schema_filter = qualifier.as_deref().and_then(|qualifier| {
            catalog
                .schemas
                .iter()
                .find(|schema| schema.eq_ignore_ascii_case(qualifier))
                .cloned()
        });
        // `schema.` narrows table suggestions to that schema. A real table
        // alias or table reference still wins and keeps column completion.
        let schema_table_mode = qualified_ref.is_none() && schema_filter.is_some();
        let mut items = Vec::new();
        let mut seen = BTreeSet::new();
        let column_context = qualified_ref
            .clone()
            .or_else(|| manual.then(|| refs.last().cloned()).flatten());
        let show_context_columns = manual && query.is_empty() && column_context.is_some();

        if qualifier.is_none() {
            for keyword in SQL_KEYWORDS {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(keyword) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: (*keyword).to_string(),
                            kind: Some(CompletionItemKind::KEYWORD),
                            detail: Some("SQL syntax".to_string()),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // When the cursor is still on a table reference with no alias,
        // existing aliases belong to other tables. Showing them here invites
        // the user to create a duplicate; only alias candidates are relevant.
        let adding_alias = adding_table_alias(&refs);
        if qualifier.is_none() && !adding_alias {
            for alias in refs.iter().filter_map(|table_ref| table_ref.alias.as_ref()) {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(alias) {
                    let table = refs
                        .iter()
                        .find(|table_ref| table_ref.alias.as_deref() == Some(alias))
                        .map(table_ref_label)
                        .unwrap_or_default();
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: alias.to_string(),
                            kind: Some(CompletionItemKind::VARIABLE),
                            detail: Some(format!("{table} alias")),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        if qualifier.is_none()
            && let Some(last) = refs.last()
        {
            for alias in suggest_aliases(last, &refs) {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(&alias) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: alias,
                            kind: Some(CompletionItemKind::VARIABLE),
                            detail: Some(format!("{} table alias", last.table)),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        if qualifier.is_none() && !show_context_columns {
            for schema in &catalog.schemas {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if matches(schema) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: schema.clone(),
                            kind: Some(CompletionItemKind::MODULE),
                            detail: Some("schema".to_string()),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        if qualified_ref.is_none() && !show_context_columns {
            for (schema, table) in &catalog.tables {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if !table_allowed_for_schema(schema_filter.as_deref(), schema) {
                    continue;
                }
                let qualified = format!("{schema}.{table}");
                if matches(table) || matches(&qualified) {
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: qualified.clone(),
                            kind: Some(CompletionItemKind::CLASS),
                            detail: Some(format!("{schema} table")),
                            // Replace the whole qualified token. Relying on
                            // the menu's default prefix range duplicates the
                            // schema when the user already typed `schema.`.
                            text_edit: Some(CompletionTextEdit::Edit(TextEdit {
                                range: LspRange::new(token_pos, cursor_pos),
                                new_text: qualified,
                            })),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // On manual completion with no prefix, show columns for the table in
        // the current statement instead of every table in the database.
        if !schema_table_mode
            && (column_context.is_some()
                || (!query.is_empty() && qualifier.is_none())
                || token.ends_with('.'))
        {
            for (schema, table, column) in &catalog.columns {
                if items.len() >= MAX_COMPLETION_ITEMS {
                    break;
                }
                if let Some(table_ref) = &column_context {
                    if table_ref
                        .schema
                        .as_ref()
                        .is_some_and(|ref_schema| !schema.eq_ignore_ascii_case(ref_schema))
                        || !table.eq_ignore_ascii_case(&table_ref.table)
                    {
                        continue;
                    }
                }
                if matches(column) {
                    let detail = format!("{schema}.{table}");
                    let text_edit = qualified_ref.as_ref().map(|_| {
                        CompletionTextEdit::Edit(TextEdit {
                            range: LspRange::new(replacement_pos, cursor_pos),
                            new_text: column.clone(),
                        })
                    });
                    push_item(
                        &mut items,
                        &mut seen,
                        CompletionItem {
                            label: column.clone(),
                            kind: Some(CompletionItemKind::FIELD),
                            detail: Some(detail),
                            text_edit,
                            ..Default::default()
                        },
                    );
                }
            }
        }

        Task::ready(Ok(CompletionResponse::Array(items)))
    }
}
