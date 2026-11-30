use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::models::QueryResultSet;
use std::cell::RefCell;
use std::rc::Rc;

use super::result_json_scroll_handle;
use crate::app::*;

const JSON_LINE_HEIGHT: f32 = 22.0;

pub(super) fn result_json(
    result: &QueryResultSet,
    cached: &RefCell<Option<(usize, Rc<Vec<String>>, f32)>>,
    tab_id: u64,
    result_index: usize,
    palette: &Palette,
    mono: &SharedString,
) -> AnyElement {
    let (lines, width) = {
        let mut cache = cached.borrow_mut();
        if let Some((cached_index, lines, width)) = cache.as_ref()
            && *cached_index == result_index
        {
            (Rc::clone(lines), *width)
        } else {
            let lines = Rc::new(json_result_lines(result));
            let widest = lines
                .iter()
                .map(|line| line.chars().count())
                .max()
                .unwrap_or(2);
            // monospace 14px text is roughly 8px/character; keep a comfortable gutter.
            let width = ((widest as f32) * 8.0 + 48.0).max(420.0);
            *cache = Some((result_index, Rc::clone(&lines), width));
            (lines, width)
        }
    };
    let scroll_handle = result_json_scroll_handle(tab_id, result_index);
    let palette = *palette;
    let lines_for_render = Rc::clone(&lines);
    let list = uniform_list(
        SharedString::from(format!("result-json-lines-{tab_id}-{result_index}")),
        lines.len(),
        move |range, _, _| {
            range
                .map(|line_index| {
                    div()
                        .id(SharedString::from(format!(
                            "result-json-line-{tab_id}-{result_index}-{line_index}"
                        )))
                        .flex_shrink_0()
                        .h(px(JSON_LINE_HEIGHT))
                        .px_4()
                        .flex()
                        .items_center()
                        .whitespace_nowrap()
                        .text_sm()
                        .text_color(palette.foreground)
                        .child(lines_for_render[line_index].clone())
                })
                .collect::<Vec<_>>()
        },
    )
    .flex_1()
    .debug_selector(|| "result-json-lines".to_string())
    .track_scroll(&scroll_handle)
    .w(px(width))
    .min_w(px(width))
    .with_horizontal_sizing_behavior(gpui_kit::ListHorizontalSizingBehavior::Unconstrained);

    div()
        .id(SharedString::from(format!(
            "result-json-body-{tab_id}-{result_index}"
        )))
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(palette.background)
        .child(list)
        .font_family(mono.clone())
        .into_any_element()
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

    struct Probe {
        result: QueryResultSet,
        cached: RefCell<Option<(usize, Rc<Vec<String>>, f32)>>,
    }

    impl Render for Probe {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let palette = crate::app::palette(crate::app::ThemeChoice::Dark, cx);
            result_json(
                &self.result,
                &self.cached,
                9,
                0,
                &palette,
                &SharedString::from("monospace"),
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
        let list = cx.debug_bounds("result-json-lines").expect("list bounds");
        assert!(
            list.size.height > px(100.0),
            "list height {}",
            list.size.height
        );
    }
}
