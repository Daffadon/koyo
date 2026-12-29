use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use super::widgets::{field_label, input_field, modal_header, render_modal};
use crate::app::*;

const SCOPES: [(ExportScope, &str); 4] = [
    (ExportScope::CurrentPage, "Current page"),
    (ExportScope::Page, "Page"),
    (ExportScope::Range, "Range"),
    (ExportScope::All, "All pages"),
];

pub(super) fn render_export(
    dialog: &TableExportDialog,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let scope_buttons =
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(
                SCOPES
                    .into_iter()
                    .enumerate()
                    .map(|(index, (scope, label))| {
                        Button::new(("export-scope", index))
                            .compact()
                            .label(label)
                            .when(scope == dialog.scope, |this| this.primary())
                            .when(scope != dialog.scope, |this| this.ghost())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_table_export_scope(scope, cx);
                            }))
                    }),
            );

    let detail = match dialog.scope {
        ExportScope::CurrentPage => {
            let total = if dialog.total_pages > 0 {
                format!(" of {}", dialog.total_pages)
            } else {
                String::new()
            };
            div()
                .text_xs()
                .text_color(palette.muted)
                .child(format!("Page {}{total}.", dialog.current_page))
                .into_any_element()
        }
        ExportScope::Page => input_field("Page", &dialog.page, false, palette).into_any_element(),
        ExportScope::Range => h_flex()
            .gap_3()
            .child(div().flex_1().min_w(px(0.0)).child(input_field(
                "Start page",
                &dialog.page,
                false,
                palette,
            )))
            .child(div().flex_1().min_w(px(0.0)).child(input_field(
                "End page",
                &dialog.end_page,
                false,
                palette,
            )))
            .into_any_element(),
        ExportScope::All => div()
            .text_xs()
            .text_color(palette.muted)
            .child("Every page, using the current filters and sort.")
            .into_any_element(),
    };

    let header = modal_header(
        "Download CSV",
        dialog.title.clone(),
        true,
        palette,
        Button::new("export-close")
            .ghost()
            .compact()
            .icon(IconName::Close)
            .accessibility_label("Close CSV download")
            .tooltip("Close")
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_table_export(window, cx);
            }))
            .into_any_element(),
    );
    let body = v_flex()
        .gap_3()
        .px_5()
        .py_4()
        .child(
            h_flex()
                .items_end()
                .gap_2()
                .child(div().flex_1().min_w(px(0.0)).child(input_field(
                    "Save to",
                    &dialog.path,
                    false,
                    palette,
                )))
                .child(
                    Button::new("export-browse")
                        .secondary()
                        .label("Browse...")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.browse_table_export_path(window, cx);
                        })),
                ),
        )
        .child(field_label("Pages", palette))
        .child(scope_buttons)
        .child(detail)
        .when(!dialog.error.is_empty(), |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .child(dialog.error.clone()),
            )
        });
    let footer = h_flex()
        .justify_end()
        .gap_2()
        .px_5()
        .py_3()
        .border_t_1()
        .border_color(palette.border)
        .child(
            Button::new("export-cancel")
                .secondary()
                .label("Cancel")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_table_export(window, cx);
                })),
        )
        .child(
            Button::new("export-download")
                .primary()
                .icon(IconName::ArrowDown)
                .label("Download CSV")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.download_table_csv(window, cx);
                })),
        );

    render_modal(
        "export-overlay",
        "export-backdrop",
        palette,
        cx,
        |this: &mut KoyoApp, window: &mut Window, cx: &mut Context<KoyoApp>| {
            this.close_table_export(window, cx)
        },
        |overlay| overlay,
        |card| card.w(px(520.0)).child(header).child(body).child(footer),
    )
}
