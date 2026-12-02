use gpui_kit::component::text::{TextView, TextViewState};
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::models::QueryResultSet;
use std::cell::RefCell;

use crate::app::*;

pub(super) fn result_json(
    result: &QueryResultSet,
    cached: &RefCell<Option<Entity<TextViewState>>>,
    pretty: bool,
    tab_id: u64,
    result_index: usize,
    palette: &Palette,
    mono: &SharedString,
    cx: &mut Context<impl Sized>,
) -> AnyElement {
    let cached_state = cached.borrow().clone();
    let state = match cached_state {
        Some(state) => state,
        None => {
            let markdown = json_markdown(&json_result_text(result, pretty));
            let state = cx.new(|cx| TextViewState::markdown(&markdown, cx));
            *cached.borrow_mut() = Some(state.clone());
            state
        }
    };

    div()
        .id(SharedString::from(format!(
            "result-json-body-{tab_id}-{result_index}"
        )))
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(palette.background)
        .child(
            TextView::new(&state)
                .selectable(true)
                .scrollable(true)
                .font_family(mono.clone())
                .flex_1()
                .min_h(px(0.0)),
        )
        .debug_selector(|| "result-json-body".to_string())
        .into_any_element()
}

fn json_result_text(result: &QueryResultSet, pretty: bool) -> String {
    if pretty {
        json_result_lines(result).join("\n")
    } else {
        json_compact(result)
    }
}

/// One array element per line, with each row object on a single line.
fn json_compact(result: &QueryResultSet) -> String {
    let mut output = String::from("[");
    for (row_index, row) in result.rows.iter().enumerate() {
        output.push('\n');
        output.push_str("  {");
        for (column_index, column) in result.columns.iter().enumerate() {
            if column_index > 0 {
                output.push_str(", ");
            }
            push_json_string(&mut output, column);
            output.push_str(": ");
            match row.get(column_index).and_then(Option::as_deref) {
                Some(value) => push_json_string(&mut output, value),
                None => output.push_str("null"),
            }
        }
        output.push('}');
        if row_index + 1 < result.rows.len() {
            output.push(',');
        }
    }
    if !result.rows.is_empty() {
        output.push('\n');
    }
    output.push(']');
    output
}

/// Wrap JSON in a fenced code block so Markdown does not interpret characters
/// inside values. The fence is longer than any backtick run in the content.
fn json_markdown(body: &str) -> String {
    let mut run = 0usize;
    let mut longest = 0usize;
    for character in body.chars() {
        if character == '`' {
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    let fence = "`".repeat((longest + 1).max(3));
    format!("{fence}json\n{body}\n{fence}")
}

fn json_result_lines(result: &QueryResultSet) -> Vec<String> {
    let mut lines = Vec::with_capacity(result.rows.len() * (result.columns.len() + 2) + 2);
    lines.push("[".to_string());
    for (row_index, row) in result.rows.iter().enumerate() {
        lines.push("  {".to_string());
        for (column_index, column) in result.columns.iter().enumerate() {
            let mut line = String::from("    ");
            push_json_string(&mut line, column);
            line.push_str(": ");
            match row.get(column_index).and_then(Option::as_deref) {
                Some(value) => push_json_string(&mut line, value),
                None => line.push_str("null"),
            }
            if column_index + 1 < result.columns.len() {
                line.push(',');
            }
            lines.push(line);
        }
        lines.push(if row_index + 1 < result.rows.len() {
            "  },".to_string()
        } else {
            "  }".to_string()
        });
    }
    lines.push("]".to_string());
    lines
}

fn push_json_string(output: &mut String, value: &str) {
    output.push('"');
    for character in value.chars() {
        match character {
            '"' => output.push_str("\\\""),
            '\\' => output.push_str("\\\\"),
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{08}' => output.push_str("\\b"),
            '\u{0c}' => output.push_str("\\f"),
            character if character < ' ' => {
                use std::fmt::Write as _;
                let _ = write!(output, "\\u{:04x}", character as u32);
            }
            character => output.push(character),
        }
    }
    output.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn result(columns: &[&str], rows: Vec<Vec<Option<&str>>>) -> QueryResultSet {
        QueryResultSet {
            columns: columns.iter().map(|column| column.to_string()).collect(),
            rows: rows
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|value| value.map(str::to_string))
                        .collect()
                })
                .collect(),
        }
    }

    #[::core::prelude::v1::test]
    fn json_view_is_an_array_of_row_objects() {
        let result = result(
            &["id", "note", "missing"],
            vec![
                vec![Some("1"), Some("a\"b\nline"), None],
                vec![Some("2"), Some("back\\slash"), Some("ok")],
            ],
        );
        let lines = json_result_lines(&result);
        assert_eq!(lines.first().map(String::as_str), Some("["));
        assert_eq!(lines.get(1).map(String::as_str), Some("  {"));
        assert!(
            lines.iter().any(|line| line == "    \"missing\": null"),
            "NULL cells must render as JSON null"
        );
        assert_eq!(lines.last().map(String::as_str), Some("]"));
        let text = lines.join("\n");
        let parsed: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        let rows = parsed.as_array().expect("top-level array");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["id"], "1");
        assert_eq!(rows[0]["note"], "a\"b\nline");
        assert!(rows[0]["missing"].is_null());
        assert_eq!(rows[1]["note"], "back\\slash");
        assert_eq!(rows[1]["missing"], "ok");
    }

    #[::core::prelude::v1::test]
    fn json_view_keeps_empty_strings_distinct_from_null() {
        let result = result(&["empty", "missing"], vec![vec![Some(""), None]]);
        let lines = json_result_lines(&result);
        assert!(lines.iter().any(|line| line == "    \"empty\": \"\","));
        assert!(lines.iter().any(|line| line == "    \"missing\": null"));
    }

    #[::core::prelude::v1::test]
    fn json_view_has_no_rows_when_the_result_is_empty() {
        assert_eq!(
            json_result_lines(&result(&["id"], Vec::new())),
            vec!["[", "]"]
        );
    }

    #[::core::prelude::v1::test]
    fn json_markdown_fence_cannot_be_closed_by_values() {
        let markdown = json_markdown("[\n  ```\n]");
        assert!(markdown.starts_with("````json\n"), "{markdown}");
        assert!(markdown.ends_with("\n````"), "{markdown}");
    }

    #[::core::prelude::v1::test]
    fn json_output_is_compact_by_default_and_pretty_on_request() {
        let result = result(&["id", "note"], vec![vec![Some("1"), None]]);
        let compact = json_result_text(&result, false);
        assert_eq!(compact, "[\n  {\"id\": \"1\", \"note\": null}\n]");
        let pretty = json_result_text(&result, true);
        assert!(pretty.contains("\n    \"id\": \"1\""));
        serde_json::from_str::<serde_json::Value>(&compact).expect("valid compact JSON");
        serde_json::from_str::<serde_json::Value>(&pretty).expect("valid pretty JSON");
    }

    struct Probe {
        result: QueryResultSet,
        cached: RefCell<Option<Entity<TextViewState>>>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = crate::app::palette(crate::app::ThemeChoice::Dark, cx);
            result_json(
                &self.result,
                &self.cached,
                false,
                9,
                0,
                &palette,
                &SharedString::from("monospace"),
                cx,
            )
            .into_any_element()
        }
    }

    #[::core::prelude::v1::test]
    fn json_view_paints_lines_inside_its_viewport() {
        let result = QueryResultSet {
            columns: vec!["id".into(), "note".into()],
            rows: vec![
                vec![Some("1".into()), Some("alpha".into())],
                vec![Some("2".into()), None],
            ],
        };
        let mut app = gpui_kit::TestAppContext::single();
        app.update(|cx| {
            gpui_kit::init(cx);
            gpui_kit::component::Theme::change(gpui_kit::component::ThemeMode::Dark, None, cx);
        });
        let (_, cx) = app.add_window_view(|_, _| Probe {
            result,
            cached: RefCell::new(None),
        });
        let body = cx.debug_bounds("result-json-body").expect("json bounds");
        assert!(
            body.size.height > px(100.0),
            "json height {}",
            body.size.height
        );
    }
}
