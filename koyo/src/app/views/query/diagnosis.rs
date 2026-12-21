use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Disableable, Icon, IconName, Sizable as _, Size, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{DiagnosisProbeResult, KoyoApp, Palette, ProbeOutcome, QueryDiagnosis, QueryTab};

pub(super) fn render_empty_result(
    query: &QueryTab,
    tab_id: u64,
    can_check: bool,
    block_reason: Option<&'static str>,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    let diagnosis = query.diagnosis.as_ref();
    let running = matches!(diagnosis, Some(QueryDiagnosis::Running));
    let action_label = match diagnosis {
        Some(QueryDiagnosis::Running) => "Checking...",
        Some(QueryDiagnosis::Ready(_)) => "Check again",
        Some(QueryDiagnosis::Failed(_)) => "Try again",
        None => "Why is this empty?",
    };
    let details: AnyElement =
        match diagnosis {
            None => div().into_any_element(),
            Some(QueryDiagnosis::Running) => {
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Info)
                            .with_size(Size::Small)
                            .text_color(palette.muted),
                    )
                    .child(div().text_xs().text_color(palette.muted).child(
                        "Running bounded read-only probes (one row, up to 5 seconds each)...",
                    ))
                    .into_any_element()
            }
            Some(QueryDiagnosis::Failed(message)) => v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .with_size(Size::Small)
                                .text_color(palette.danger),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.danger)
                                .child("Diagnosis failed"),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(palette.danger)
                        .whitespace_normal()
                        .child(message.clone()),
                )
                .into_any_element(),
            Some(QueryDiagnosis::Ready(report)) => {
                let mut section = v_flex()
                    .gap_2()
                    .child(div().text_sm().child(report.summary.clone()));
                if !report.hints.is_empty() {
                    section =
                        section.child(v_flex().gap_1().children(report.hints.iter().map(|hint| {
                            h_flex()
                                .items_start()
                                .gap_2()
                                .child(
                                    Icon::new(IconName::Info)
                                        .with_size(Size::Small)
                                        .text_color(palette.warning),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(palette.muted)
                                        .whitespace_normal()
                                        .child(hint.clone()),
                                )
                        })));
                }
                section
                    .child(v_flex().gap_2().children(
                        report.probes.iter().enumerate().map(|(index, probe)| {
                            probe_row(tab_id, index, probe, &mono, palette, cx)
                        }),
                    ))
                    .into_any_element()
            }
        };

    v_flex()
        .id(("empty-result-diagnosis", tab_id))
        .flex_1()
        .min_h(px(0.0))
        .w_full()
        .overflow_y_scroll()
        .p_4()
        .gap_3()
        .child(
            h_flex()
                .w_full()
                .items_start()
                .justify_between()
                .gap_3()
                .child(
                    v_flex()
                        .gap_1()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("No rows returned"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(palette.muted)
                                .whitespace_normal()
                                .child("Probe which WHERE condition filtered out every row. Probes are bounded read-only SELECTs (one row, up to 5 seconds each)."),
                        ),
                )
                .child(
                    Button::new(("diagnose-empty-result", tab_id))
                        .secondary()
                        .compact()
                        .label(action_label)
                        .accessibility_label(action_label)
                        .tooltip("Run bounded read-only probes to find which WHERE condition filtered out every row")
                        .loading(running)
                        .disabled(!can_check || running)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.start_empty_result_diagnosis(tab_id, cx);
                        })),
                ),
        )
        .when_some(block_reason, |this, reason| {
            this.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        Icon::new(IconName::CircleAlert)
                            .with_size(Size::Small)
                            .text_color(palette.warning),
                    )
                    .child(div().text_xs().text_color(palette.warning).child(reason)),
            )
        })
        .child(details)
        .into_any_element()
}

fn probe_row(
    tab_id: u64,
    index: usize,
    probe: &DiagnosisProbeResult,
    mono: &SharedString,
    palette: &Palette,
    cx: &mut Context<KoyoApp>,
) -> AnyElement {
    let (icon, color, outcome_text) = match &probe.outcome {
        ProbeOutcome::Matched => (IconName::Check, palette.success, "matches rows"),
        ProbeOutcome::Empty => (IconName::Minus, palette.muted, "no rows"),
        ProbeOutcome::Error(_) => (IconName::CircleAlert, palette.warning, "probe failed"),
    };
    let error = match &probe.outcome {
        ProbeOutcome::Error(error) => Some(error.clone()),
        _ => None,
    };
    let sql = probe.sql.clone();
    v_flex()
        .gap_1()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(palette.border)
        .bg(palette.panel)
        .child(
            h_flex()
                .items_center()
                .gap_2()
                .child(Icon::new(icon).with_size(Size::Small).text_color(color))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_xs()
                        .text_color(palette.foreground)
                        .child(probe.label.clone()),
                )
                .child(div().text_xs().text_color(color).child(outcome_text))
                .child(
                    Button::new(SharedString::from(format!(
                        "diagnosis-copy-{tab_id}-{index}"
                    )))
                    .ghost()
                    .compact()
                    .label("Copy SQL")
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(sql.clone()));
                    })),
                ),
        )
        .when_some(error, |this, error| {
            this.child(
                div()
                    .text_xs()
                    .text_color(palette.warning)
                    .whitespace_normal()
                    .child(error),
            )
        })
        .child(
            div()
                .font_family(mono.clone())
                .text_xs()
                .text_color(palette.muted)
                .whitespace_normal()
                .child(probe.sql.clone()),
        )
        .into_any_element()
}
