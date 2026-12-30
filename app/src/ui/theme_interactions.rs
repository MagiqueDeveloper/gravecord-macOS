//! Interactions from the active floating-panel stylesheet. Keep the
//! pointer target still and move only the visible list item inside it.
use super::motion::{self, Transitions as _};
use dc_themes::layout::{ThemeShell, ThemeTransition};
use gpui::{AnyElement, InteractiveElement, Rgba, Styled, div, px, rgba};
use std::hash::Hash;

fn timing(transition: ThemeTransition) -> motion::Css {
    let [x1, y1, x2, y2] = transition.curve;
    motion::css(transition.ms.into(), motion::Ease::Bezier(x1, y1, x2, y2)).full_motion()
}

pub(super) fn border<T: InteractiveElement>(panel: T, shell: ThemeShell) -> T {
    let Some(hover) = shell.border_hover else {
        return panel;
    };
    panel
        .hover(|style| style.border_color(rgba(hover)))
        .transition(
            motion::Props {
                border_color: true,
                ..Default::default()
            },
            timing(shell.border_transition),
        )
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
pub(super) enum Row {
    Channel,
    Thread,
    Member,
    Dm,
    Setting,
}

#[derive(Default)]
pub(super) struct Slide {
    pub offset: f32,
    dot: Option<f32>,
    key: Option<u64>,
}

impl Slide {
    /// `.unread_TNyK-N`: `--channels-default`, or `--interactive-text-active` with `.unreadImportant_TNyK-N`.
    pub fn unread_dot(&self, important: bool) -> gpui::Div {
        let dot = div()
            .absolute()
            .top(px(13.))
            .h(px(8.))
            .bg(super::color(if important {
                "--interactive-text-active"
            } else {
                "--channels-default"
            }));
        let dot_radius = super::theme_radii().xs_or(4.);
        match self.dot {
            Some(left) => dot.left(px(left)).w(px(8.)).rounded(px(dot_radius)),
            None => dot.left(px(1.)).w(px(4.)).rounded_r(px(dot_radius)),
        }
    }

    pub fn probe(&self) -> Option<AnyElement> {
        self.key.map(motion::hover_probe)
    }
}

pub(super) fn slide(row: Row, id: impl Hash) -> Slide {
    let Some(hover) = super::theme_layout().and_then(|theme| theme.shell.list_hover) else {
        return Slide::default();
    };
    let Some((margin, base)) = (match row {
        Row::Channel | Row::Thread => hover.channel.map(|margin| (margin, 0.)),
        Row::Member => hover.member.map(|margin| (margin, 8.)),
        Row::Dm => hover.dm.map(|margin| (margin, 8.)),
        Row::Setting => hover.setting.map(|margin| (margin, 0.)),
    }) else {
        return Slide::default();
    };
    // A zero-duration translation would still make the row jump when
    // reduced motion is on. Keep the themed dot at its resting position.
    let key = (!motion::reduced()).then(|| motion::key(&("panel-list", row, id)));
    let progress = key.map_or(0., |key| motion::hover_value(key, timing(hover.transition)));
    // The native thread row includes the four-pixel gutter that
    // Discord's nested wrapper puts before the thread's dot.
    let dot = if row == Row::Thread {
        hover
            .thread_unread
            .map(|[a, b]| [a + 4., b + 4.])
            .or(hover.unread)
    } else {
        hover.unread
    };
    Slide {
        offset: (margin - base).max(0.) * progress,
        dot: dot.map(|[from, to]| from + (to - from) * progress),
        key,
    }
}

pub(super) fn plugin_colors(id: &str, checked: bool) -> Option<(Rgba, Rgba)> {
    let palette = super::theme_layout()?.shell.plugin_switch?;
    let fade = motion::css(200., motion::Ease::Ease).full_motion();
    let progress = motion::value(
        motion::key(&("theme-plugin-toggle", id)),
        if checked { 1. } else { 0. },
        fade,
    );
    let mix = |[off, on]: [u32; 2]| motion::mix(rgba(off), rgba(on), progress);
    Some((mix(palette.track), mix(palette.thumb)))
}

#[derive(Clone, Copy)]
pub(super) enum Popup {
    Menu,
    Tooltip,
    Picker,
    Autocomplete,
    Inbox,
    Toolbar,
    Suggestions,
}

pub(super) struct Surface {
    pub fill: Rgba,
    blur: f32,
}

impl Popup {
    pub fn surface(self) -> Option<Surface> {
        let panels = super::theme_layout()?.shell.popups?;
        let fill = match self {
            Self::Menu => panels.menu,
            Self::Tooltip => panels.tooltip,
            Self::Picker => panels.picker,
            Self::Autocomplete => panels.autocomplete,
            Self::Inbox => panels.inbox,
            Self::Toolbar => panels.toolbar,
            Self::Suggestions => panels.suggestions,
        }?;
        Some(Surface {
            fill: super::with_saturation(rgba(fill)),
            blur: panels.blur_px,
        })
    }
}

impl Surface {
    pub fn paint<T: Styled>(&self, element: T) -> T {
        let tinted = element.bg(self.fill);
        if self.fill.a >= 1. || self.blur <= 0. {
            tinted
        } else {
            tinted.backdrop_blur(px(self.blur))
        }
    }
}
