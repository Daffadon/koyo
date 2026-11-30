use gpui_kit::component::h_flex;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{Palette, engine_label};

pub(super) fn render_status_bar(
    connection: Option<&koyo_core::models::ConnectionInfo>,
    live: bool,
    palette: &Palette,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .px_4()
        .py_2()
        .border_t_1()
        .border_color(palette.sidebar_border)
        .text_xs()
        .text_color(palette.muted)
        .child(div().w(px(6.0)).h(px(6.0)).rounded_full().bg(if live {
            palette.success
        } else {
            palette.muted
        }))
        .child(match connection {
            Some(info) => h_flex()
                .items_center()
                .gap_2()
                .min_w(px(0.0))
                .flex_1()
                .child(div().flex_shrink_0().child(format!(
                    "{} · {}",
                    info.current_user,
                    engine_label(info.profile.engine)
                )))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(info.server_version.clone()),
                )
                .into_any_element(),
            None => div().child("Local profiles only").into_any_element(),
        })
}
