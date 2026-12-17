//! Lightweight color samples for themes bundled in the catalog.
//! Each miniature uses representative palette colors.

use crate::ui::color;
use gpui::{Div, ParentElement, Rgba, Styled, div, px, relative, rgb};

#[derive(Clone, Copy)]
struct Palette {
    rail: Rgba,
    channels: Rgba,
    chat: Rgba,
    accent: Rgba,
    text: Rgba,
}

fn palette(id: &str) -> Palette {
    // Frame, channel column, chat, primary accent and text from the
    // corresponding theme files. Never activate downloaded CSS to preview it.
    let colors = match id {
        "catppuccin-mocha" => [0x11111b, 0x181825, 0x1c1c2b, 0x89b4fa, 0xcdd6f4],
        "catppuccin-macchiato" => [0x181926, 0x1e2030, 0x222537, 0x8aadf4, 0xcad3f5],
        "catppuccin-frappe" => [0x232634, 0x292c3c, 0x2e3243, 0x8caaee, 0xc6d0f5],
        "catppuccin-latte" => [0xdce0e8, 0xe6e9ef, 0xeceef3, 0x1e66f5, 0x4c4f69],
        "midnight" => [0x16191d, 0x1c1f26, 0x22262f, 0x30a5ba, 0xdde1ec],
        "midnight-catppuccin-mocha" => [0x11111b, 0x181825, 0x1e1e2e, 0xcba6f7, 0xcdd6f4],
        "midnight-tokyo-night" => [0x12121a, 0x16161d, 0x1a1b26, 0x648ff0, 0xc0caf5],
        "midnight-rose-pine" => [0x191724, 0x1f1d2e, 0x26233a, 0xebbcba, 0xe0def4],
        "midnight-nord" => [0x20242e, 0x272b35, 0x2e3440, 0x88c0d0, 0xe5e9f0],
        "midnight-background" => [0x171b25, 0x222531, 0x2a2f3a, 0x6cbde4, 0xdde7fa],
        "system24" => [0x111111, 0x1d1d1d, 0x262626, 0xb19fe2, 0xd0d0d0],
        "clearvision-v7" => [0x0e1721, 0x122338, 0x193550, 0x2780e6, 0xf0f6ff],
        _ => {
            return Palette {
                rail: color("--background-base-lowest"),
                channels: color("--background-base-lower"),
                chat: color("--background-base-low"),
                accent: color("--brand-500"),
                text: color("--text-strong"),
            };
        }
    };
    let [rail, channels, chat, accent, text] = colors.map(rgb);
    Palette {
        rail,
        channels,
        chat,
        accent,
        text,
    }
}

fn stroke(tint: Rgba, ratio: f32) -> Div {
    div()
        .flex_none()
        .rounded(px(3.))
        .h(px(4.))
        .w(relative(ratio))
        .bg(tint)
}

pub(super) fn sample(id: &str, standalone: bool) -> Div {
    let bottom = px(if standalone { 10. } else { 0. });
    let Palette {
        rail,
        channels,
        chat,
        accent,
        text,
    } = palette(id);
    let dot = |size, tint: Rgba| div().flex_none().size(px(size)).rounded_full().bg(tint);
    let line = |ratio: f32, active: bool| {
        let tint = if active { accent } else { text.opacity(0.33) };
        div()
            .h(px(15.))
            .px(px(5.))
            .rounded(px(3.))
            .flex()
            .items_center()
            .bg(accent.opacity(if active { 0.18 } else { 0. }))
            .child(stroke(tint, ratio))
    };
    let message = |author: Rgba, width: f32| {
        div()
            .w_full()
            .flex()
            .gap(px(7.))
            .child(dot(16., author.opacity(0.95)))
            .child(
                div()
                    .flex_1()
                    .pt(px(1.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(stroke(author, 0.32))
                    .child(stroke(text.opacity(0.54), width))
                    .child(stroke(text.opacity(0.36), width * 0.66)),
            )
    };
    div()
        .size_full()
        .flex()
        .overflow_hidden()
        .rounded_t(px(10.))
        .rounded_b(bottom)
        .bg(chat)
        .child(
            div()
                .flex_none()
                .w(px(30.))
                .py(px(10.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.))
                .rounded_tl(px(10.))
                .rounded_bl(bottom)
                .bg(rail)
                .child(dot(17., accent))
                .child(dot(17., text.opacity(0.24)))
                .child(dot(17., text.opacity(0.13))),
        )
        .child(
            div()
                .w(relative(0.25))
                .min_w(px(39.))
                .flex_none()
                .px(px(5.))
                .py(px(10.))
                .flex()
                .flex_col()
                .gap(px(3.))
                .bg(channels)
                .child(
                    div()
                        .px(px(5.))
                        .mb(px(7.))
                        .child(stroke(text.opacity(0.8), 0.75)),
                )
                .child(line(0.7, false))
                .child(line(0.9, true))
                .child(line(0.56, false))
                .child(line(0.82, false)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .px(px(12.))
                .py(px(11.))
                .flex()
                .flex_col()
                .justify_between()
                .child(message(accent, 0.94))
                .child(message(text.opacity(0.70), 0.75))
                .child(
                    div()
                        .bg(text.opacity(0.09))
                        .w_full()
                        .h(px(14.))
                        .rounded(px(4.)),
                ),
        )
}
