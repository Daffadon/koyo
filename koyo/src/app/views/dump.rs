use gpui_kit::component::Disableable as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use koyo_core::dump::{DumpFormat, DumpScope, supports_custom_format};
use koyo_core::models::Engine;

use super::widgets::{field_label, input_field, modal_header, render_modal};
use crate::app::*;

const SCOPES: [(DumpScope, &str); 3] = [
    (DumpScope::All, "Full"),
    (DumpScope::SchemaOnly, "Schema only"),
    (DumpScope::DataOnly, "Data only"),
];

const FORMATS: [(DumpFormat, &str); 2] = [
    (DumpFormat::Sql, "SQL script"),
    (DumpFormat::Custom, "Custom archive"),
];

fn dump_method_note(engine: Engine) -> &'static str {
    match engine {
        Engine::Postgres => "Runs pg_dump with this connection's saved credentials.",
        Engine::Mysql => "Runs mysqldump with this connection's saved credentials.",
        Engine::Mariadb => {
            "Runs mariadb-dump (or mysqldump) with this connection's saved credentials."
        }
        Engine::Sqlite => "Writes a SQL dump of the live SQLite connection.",
        _ => "This engine does not support database dumps yet.",
    }
}

pub(super) fn render_dump(
    dialog: &DumpDialog,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let engine = dialog.profile.engine;
    let supports_custom = supports_custom_format(engine);
    let scope_buttons =
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(SCOPES.into_iter().map(|(scope, label)| {
                Button::new(SharedString::from(format!("dump-scope-{label}")))
                    .compact()
                    .label(label)
                    .when(scope == dialog.scope, |this| this.primary())
                    .when(scope != dialog.scope, |this| this.ghost())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_dump_scope(scope, cx);
                    }))
            }));
    let format_buttons = supports_custom.then(|| {
        h_flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .children(FORMATS.into_iter().map(|(format, label)| {
                let selected = dialog.format == format;
                Button::new(SharedString::from(format!("dump-format-{label}")))
                    .compact()
                    .label(label)
                    .when(selected, |this| this.primary())
                    .when(!selected, |this| this.ghost())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_dump_format(format, window, cx);
                    }))
            }))
    });
    let clean_enabled = dialog.format == DumpFormat::Sql;
    let clean_available = clean_enabled && dialog.scope != DumpScope::DataOnly;
    let clean_tooltip = if dialog.scope == DumpScope::DataOnly {
        "DROP statements only apply when schema objects are included."
    } else if !clean_enabled {
        "DROP statements apply to plain SQL scripts only."
    } else {
        "Adds DROP ... IF EXISTS before recreating schema objects."
    };

    let header = modal_header(
        "Dump database",
        format!("{} · {}", dialog.profile_name, dialog.profile.database),
        true,
        palette,
        Button::new("dump-close")
            .ghost()
            .compact()
            .icon(IconName::Close)
            .accessibility_label("Close database dump")
            .tooltip("Close")
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_dump(window, cx);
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
                    Button::new("dump-browse")
                        .secondary()
                        .label("Browse...")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.browse_dump_path(cx);
                        })),
                ),
        )
        .child(field_label("Scope", palette))
        .child(scope_buttons)
        .when_some(format_buttons, |this, format_buttons| {
            this.child(field_label("Format", palette))
                .child(format_buttons)
        })
        .child(
            Checkbox::new("dump-clean")
                .checked(dialog.clean && clean_available)
                .label("Include DROP statements")
                .disabled(!clean_available)
                .tooltip(clean_tooltip)
                .on_change(cx.listener(|this, checked, _, cx| {
                    this.set_dump_clean(*checked, cx);
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(palette.muted)
                .whitespace_normal()
                .child(dump_method_note(engine)),
        )
        .when(!dialog.error.is_empty(), |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(palette.danger)
                    .whitespace_normal()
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
            Button::new("dump-cancel")
                .secondary()
                .label("Cancel")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_dump(window, cx);
                })),
        )
        .child(
            Button::new("dump-start")
                .primary()
                .icon(IconName::ArrowDown)
                .label("Dump database")
                .on_click(cx.listener(|this, _, window, cx| {
                    this.start_dump(window, cx);
                })),
        );

    render_modal(
        "dump-overlay",
        "dump-backdrop",
        palette,
        cx,
        |this: &mut KoyoApp, window: &mut Window, cx: &mut Context<KoyoApp>| {
            this.close_dump(window, cx)
        },
        |overlay| overlay,
        |card| card.w(px(560.0)).child(header).child(body).child(footer),
    )
}
