use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;

use crate::app::{AiProvider, Palette};

pub(super) fn label_text(text: &'static str, palette: &Palette) -> impl IntoElement {
    div().text_xs().text_color(palette.muted).child(text)
}

pub(super) fn hint_text(text: impl Into<SharedString>, palette: &Palette) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(palette.muted)
        .whitespace_normal()
        .child(text.into())
}

const ICON_OPENAI: &[u8] = include_bytes!("../../../../assets/ai-icons/openai.svg");
const ICON_ANTHROPIC: &[u8] = include_bytes!("../../../../assets/ai-icons/anthropic.svg");
const ICON_GEMINI: &[u8] = include_bytes!("../../../../assets/ai-icons/gemini.svg");
const ICON_OPENCODE: &[u8] = include_bytes!("../../../../assets/ai-icons/opencode.svg");
const ICON_OLLAMA: &[u8] = include_bytes!("../../../../assets/ai-icons/ollama.svg");

pub(super) fn provider_icon(provider: AiProvider) -> Icon {
    let svg = match provider {
        AiProvider::OpenAi => ICON_OPENAI,
        AiProvider::Anthropic => ICON_ANTHROPIC,
        AiProvider::Gemini => ICON_GEMINI,
        AiProvider::OpenCode | AiProvider::OpenCodeGo => ICON_OPENCODE,
        AiProvider::Ollama => ICON_OLLAMA,
    };
    Icon::default().data(svg)
}

pub(super) fn format_token_count(value: u32) -> String {
    let digits = value.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
