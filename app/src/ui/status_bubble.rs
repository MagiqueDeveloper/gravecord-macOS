//! A custom status bubble under the pointer (`eC` of module 804329): a status longer than its two lines opens once the
//! pointer has stayed for 300 ms, its height growing over 150 ms to the whole text (at most eight lines in a popout and
//! the sidebar), and closes over 150 ms as soon as the pointer leaves. On the account's own bubble the bar with Edit and
//! Clear comes up (`eE`).
//!
//! The pointer is on one bubble at a time, so one state serves them all. Nothing is kept of a bubble the pointer is not
//! on, and it is drawn as a bubble without any of this.

use super::motion::{self, Ease};
use super::{Root, dm_profile::Palette, status_menu::ResolvedCustomStatus, tooltip};
use dc_state::Id;
use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Window, div, px, svg,
};
use std::time::Duration;

/// `delay: 300` of `el(true)`, and the timer that lifts the clamp with it.
const REST: Duration = Duration::from_millis(300);
/// `duration: 150`, linear as react-spring's own easing; gone under reduced motion.
const GROW: motion::Css = motion::css(150., Ease::Linear).full_motion();
/// `hoverIn_oWBF11 .15s ease`, which also moves the bar up from -18px to -20px; `.expandable_oWBF11` waits as long as
/// the bubble does.
const BAR: motion::Css = motion::css(150., Ease::Ease).full_motion();
/// A line of `body-sm/normal`.
const LINE: f32 = 18.;
/// `-webkit-line-clamp: 2`, and 8 for `.compactExpanded_rmCN9_`.
const SHUT_LINES: usize = 2;
const COMPACT_LINES: usize = 8;

/// The surface a bubble is on, by the name its profile effect has too, and whose status it is.
pub(super) type Key = (&'static str, Id);

/// The parts of a bubble that take the pointer: the bar reaches out of the bubble's box.
#[derive(Clone, Copy)]
pub(super) enum Part {
    Bubble = 1,
    Bar = 2,
}

/// What a bubble does under the pointer.
#[derive(Clone, Copy, Default)]
pub(super) struct Reacts {
    /// Its text is longer than two lines.
    pub(super) unfolds: bool,
    /// It has the bar with Edit and Clear.
    pub(super) bar: bool,
}

/// The bubble the pointer is on, or was on last.
#[derive(Default)]
pub(super) struct Pointed {
    key: Option<Key>,
    /// The [`Part`]s the pointer is on.
    parts: u8,
    reacts: Reacts,
    over: bool,
    open: bool,
    /// Changes with every enter and leave: a timer of an earlier one does nothing.
    epoch: u64,
    /// The number of the movement that goes on or was the last, and the height it began at.
    run: u64,
    from: Option<f32>,
    /// The height of the text drawn last, while it is not the closed one.
    height: Option<f32>,
    moves: bool,
    /// The draw the bubble was last in.
    drawn: u64,
}

impl Pointed {
    fn point(&mut self, key: Key, part: Part, inside: bool, reacts: Reacts) {
        if self.key != Some(key) {
            if !inside {
                return;
            }
            self.forget();
            self.key = Some(key);
            self.drawn = motion::frame();
        }
        self.reacts = reacts;
        if inside {
            self.parts |= part as u8;
        } else {
            self.parts &= !(part as u8);
        }
    }

    fn forget(&mut self) {
        *self = Self {
            epoch: self.epoch + 1,
            run: self.run,
            ..Self::default()
        };
    }

    /// Once every part has said whether the pointer is on it: whether to draw again, and the rest to wait for.
    fn settle(&mut self, reduced: bool) -> (bool, Option<u64>) {
        let over = self.parts != 0;
        if over == self.over {
            return (false, None);
        }
        self.over = over;
        self.epoch += 1;
        if !over {
            let was_open = self.open;
            if was_open {
                self.turn(false);
            }
            return (self.reacts.bar || was_open, None);
        }
        if self.reacts.unfolds && reduced {
            self.turn(true);
            return (true, None);
        }
        (
            self.reacts.bar,
            self.reacts.unfolds.then_some(self.epoch),
        )
    }

    /// The rest of `epoch` is over: whether the bubble opens.
    fn rested(&mut self, epoch: u64) -> bool {
        let opens = self.over && self.epoch == epoch;
        if opens {
            self.turn(true);
        }
        opens
    }

    fn turn(&mut self, open: bool) {
        self.open = open;
        self.moves = true;
        self.run += 1;
        self.from = self.height;
    }

    /// Whether this is the bubble `key`, still on screen since the pointer came to it. One that was away (its popout
    /// was closed) starts anew.
    fn is(&mut self, key: Key) -> bool {
        if self.key != Some(key) {
            return false;
        }
        if motion::mounts_after(self.drawn) {
            self.forget();
            return false;
        }
        self.drawn = motion::frame();
        true
    }

    /// The height of the text of `key` in this frame, `None` while it is closed.
    fn height(&mut self, key: Key, shut: f32, full: f32) -> Option<f32> {
        if !self.is(key) || !self.moves {
            return None;
        }
        let height = motion::value_from(
            motion::key(&("status-bubble", self.run)),
            self.from.unwrap_or(shut),
            if self.open { full } else { shut },
            GROW,
        );
        self.height = (self.open || height > shut).then_some(height);
        self.moves = self.height.is_some();
        self.height
    }

    /// How far the bar of `key` has come up, `None` while it is not there.
    fn bar(&mut self, key: Key, unfolds: bool) -> Option<f32> {
        if !self.is(key) || !self.over {
            return None;
        }
        let wait = if unfolds { REST.as_millis() as f64 } else { 0. };
        Some(motion::value_from(
            motion::key(&("status-bubble-bar", self.epoch)),
            0.,
            1.,
            BAR.delay(wait),
        ))
    }

    /// Whether the open bubble with the pointer on it lies on `surface`.
    pub(super) fn covers(&self, surface: &str) -> bool {
        self.over
            && self.open
            && self.key.is_some_and(|(name, _)| name == surface)
            && !motion::mounts_after(self.drawn)
    }
}

type HoverListener = Box<dyn Fn(&bool, &mut Window, &mut App)>;

/// How the shell of a bubble follows the pointer.
pub(super) struct Follows {
    /// An open bubble takes the pointer from what it lies on.
    pub(super) covers: bool,
    pub(super) listener: HoverListener,
}

/// The text of a status and the emoji before it.
pub(super) struct StatusText {
    pub(super) key: Key,
    pub(super) emoji: Option<AnyElement>,
    pub(super) text: String,
    pub(super) color: Hsla,
    /// The widest the text gets.
    pub(super) room: f32,
    /// The profile surface whose selection takes the text.
    pub(super) select: Option<u32>,
    pub(super) pressable: bool,
}

/// What [`Root::status_text_lines`] drew.
pub(super) struct Lines {
    pub(super) parts: Vec<AnyElement>,
    pub(super) unfolds: bool,
    pub(super) open: bool,
    pub(super) width: f32,
}

/// What a bubble with a status in it shows ([`Root::status_content`]).
pub(super) struct Content {
    pub(super) parts: Vec<AnyElement>,
    pub(super) emoji_only: bool,
    pub(super) unfolds: bool,
    pub(super) open: bool,
    /// The bubble's width without its padding and frame.
    pub(super) width: f32,
}

/// The lines an open bubble shows at most: `X ? e : Math.min(e, U)`, all of them on the full profile.
fn most_lines(surface: &str) -> usize {
    match surface {
        "full-profile" | "profile-editor" => usize::MAX,
        _ => COMPACT_LINES,
    }
}

impl Root {
    /// The content of the bubble `key` with `status` in it, its text in a color and at most a width: the emoji alone
    /// (which never opens), or the text with the emoji before it. A `pressable` one is a button, not text to select.
    pub(super) fn status_content(
        &self,
        key: Key,
        status: ResolvedCustomStatus,
        (color, room): (Hsla, f32),
        (select, pressable): (Option<u32>, bool),
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Content {
        let emoji_only = status.text.trim().is_empty();
        // `statusEmoji_rmCN9_`: 32px alone, 16px and a 4px margin before the text.
        let size = if emoji_only { 32. } else { 16. };
        let emoji = self.status_emoji(
            status.emoji_id.as_deref(),
            status.emoji_name.as_deref(),
            status.animated,
            size,
            cx,
        );
        if emoji_only {
            return Content {
                parts: emoji.into_iter().collect(),
                emoji_only,
                unfolds: false,
                open: false,
                width: size,
            };
        }
        let text = StatusText {
            key,
            emoji,
            text: status.text,
            color,
            room,
            select,
            pressable,
        };
        let lines = self.status_text_lines(text, window, cx);
        Content {
            parts: lines.parts,
            emoji_only,
            unfolds: lines.unfolds,
            open: lines.open,
            width: lines.width,
        }
    }

    /// The emoji with the first line beside it, and the lines under it: two lines, or as much as the pointer has opened.
    pub(super) fn status_text_lines(
        &self,
        status: StatusText,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Lines {
        let StatusText {
            key,
            emoji,
            text,
            color,
            room,
            select,
            pressable,
        } = status;
        // The text beside the emoji is one field of the selection, the lines under it the next.
        let select = select.map(|surface| (key.1, surface));
        let line = || {
            div()
                .when(!pressable, |d| d.cursor_text())
                .text_size(px(14.))
                .line_height(px(LINE))
                .text_color(color)
        };
        let measure = |part: &str| super::threads::measure_text(window, part, 14., 400.);
        // `statusEmoji_rmCN9_`: 16px and a 4px margin before the text.
        let beside = usize::from(emoji.is_some());
        let (first, rest) = if beside == 1 {
            super::profile_board::float_first_line(&text, (room - 20.).max(16.), measure)
        } else {
            (String::new(), text)
        };
        let head = match (beside, first.is_empty()) {
            (0, _) => 0.,
            (_, true) => 17.,
            (_, false) => LINE,
        };
        let head_width = if beside == 1 { 20. + measure(&first) } else { 0. };
        let kept = SHUT_LINES - beside;
        let most = most_lines(key.0).saturating_sub(beside);
        let (count, rest_width) = if rest.is_empty() {
            (0, 0.)
        } else {
            let pieces = [self.profile_piece(rest.clone(), color)];
            let count = crate::inline::line_count(&pieces, px(room), window);
            let width = f32::from(crate::inline::width_of(&pieces, window));
            (count.min(most), width.min(room))
        };
        // A text that wraps takes all the room, however long its lines are, so opening it moves no edge but the lower.
        let width = head_width.max(rest_width);
        let unfolds = count > kept;
        let shut = head + LINE * count.min(kept) as f32;
        let full = head + LINE * count as f32;
        let height = unfolds
            .then(|| self.status_bubbles.borrow_mut().height(key, shut, full))
            .flatten();
        let lines = if height.is_some() { most } else { kept };

        let mut parts = Vec::new();
        if let Some(art) = emoji {
            parts.push(
                div()
                    .flex()
                    .items_start()
                    .child(div().mr(px(4.)).mt(px(1.)).flex_none().child(art))
                    .when(!first.is_empty(), |row| {
                        row.child(line().whitespace_nowrap().child(self.profile_text(
                            select,
                            crate::inline::PROFILE_STATUS,
                            first,
                            cx,
                        )))
                    })
                    .into_any_element(),
            );
        }
        if !rest.is_empty() {
            parts.push(
                line()
                    .max_w(px(room))
                    // Closed it is as wide as its hidden lines need, too.
                    .when(unfolds, |line| line.w(px(width)))
                    .child(self.profile_wrapped_text(
                        select,
                        crate::inline::PROFILE_STATUS + 1,
                        rest,
                        color,
                        (lines != usize::MAX).then_some(lines),
                        cx,
                    ))
                    .into_any_element(),
            );
        }
        if let Some(height) = height {
            parts = vec![
                div()
                    .w(px(width))
                    .h(px(height))
                    .overflow_hidden()
                    .child(div().w(px(room)).flex().flex_col().children(parts))
                    .into_any_element(),
            ];
        }
        Lines {
            parts,
            unfolds,
            open: height.is_some() && self.status_bubbles.borrow().covers(key.0),
            width,
        }
    }

    /// What tells the bubble `key` that the pointer came to one of its parts or left it.
    fn status_bubble_listener(
        key: Key,
        part: Part,
        reacts: Reacts,
        cx: &mut Context<Self>,
    ) -> HoverListener {
        Box::new(cx.listener(move |this, inside: &bool, _, cx| {
            this.status_bubbles
                .borrow_mut()
                .point(key, part, *inside, reacts);
            // Going from one part to the other is no leave: both are heard before anything is decided.
            let root = cx.weak_entity();
            cx.defer(move |cx| {
                let _ = root.update(cx, |this, cx| this.settle_status_bubble(cx));
            });
        }))
    }

    /// How the bubble `key` follows the pointer; a bubble that does nothing under it does not.
    pub(super) fn status_bubble_follows(
        &self,
        key: Key,
        reacts: Reacts,
        open: bool,
        cx: &mut Context<Self>,
    ) -> Option<Follows> {
        (reacts.unfolds || reacts.bar).then(|| Follows {
            covers: open,
            listener: Self::status_bubble_listener(key, Part::Bubble, reacts, cx),
        })
    }

    fn settle_status_bubble(&mut self, cx: &mut Context<Self>) {
        let (redraw, rest) = self
            .status_bubbles
            .borrow_mut()
            .settle(motion::reduced());
        if redraw {
            cx.notify();
        }
        let Some(epoch) = rest else {
            return;
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update(cx, |this, cx| {
                if this.status_bubbles.borrow_mut().rested(epoch) {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// `eE` of module 804329 (`popover_oWBF11`, `bar_UIX3Vg`): Edit and Clear over the top right corner of the account's
    /// own bubble, which is `width` wide, while the pointer is on it.
    pub(super) fn custom_status_actions(
        &self,
        key: Key,
        unfolds: bool,
        width: f32,
        palette: &Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let opacity = self.status_bubbles.borrow_mut().bar(key, unfolds)?;
        let light = palette
            .theme
            .map_or(super::theme() == dc_tokens::Theme::Light, |theme| {
                theme.light()
            });
        let idle = palette.token("--interactive-text-default");
        let lit = palette.token("--interactive-text-hover");
        let pressed = palette.token("--interactive-text-active");
        let hover = palette.token("--background-mod-normal");
        let active = palette.token("--background-mod-strong");
        let button = |id: &'static str, glyph: &'static str, first: bool| {
            // Radii of 100px and 6px on a side 24px high: CSS scales all four by 24 / 200.
            let (left, right) = if first { (12., 0.72) } else { (0.72, 12.) };
            div()
                .id(id)
                .p(px(4.))
                .when(first, |d| d.pl(px(6.)))
                .when(!first, |d| d.pr(px(6.)))
                .rounded_tl(px(left))
                .rounded_bl(px(left))
                .rounded_tr(px(right))
                .rounded_br(px(right))
                .cursor_pointer()
                // The icon has the button's text color.
                .text_color(idle)
                .hover(move |style| style.bg(hover).text_color(lit))
                .active(move |style| style.bg(active).text_color(pressed))
                .child(
                    svg()
                        .path(format!("icons/{glyph}.svg"))
                        .size(px(16.))
                        .flex_none(),
                )
        };
        let edit = button("edit-custom-status", "msg_edit", true)
            .aria_label(dc_intl::t!("QdHxos"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.profile = None;
                this.status_popout = None;
                this.open_custom_status(window, cx);
                cx.stop_propagation();
            }));
        let clear = button("clear-custom-status", "msg_trash", false)
            .aria_label(dc_intl::t!("wfYTHe"))
            .on_click(cx.listener(|this, _, _, cx| {
                let patch = this
                    .stores
                    .set_custom_status(None, super::status_menu::now_ms());
                this.patch_settings(patch);
                this.refresh_own_presence();
                cx.notify();
                cx.stop_propagation();
            }));
        let wait = if unfolds { 300 } else { 0 };
        let tip = |text: &'static str| {
            tooltip::Tip::text(text, tooltip::Side::Top).after(wait)
        };
        let edit = self.with_tip("edit-custom-status", tip(dc_intl::t!("bt75uw")), edit, cx);
        let clear = self.with_tip("clear-custom-status", tip(dc_intl::t!("VkKicb")), clear, cx);
        let reacts = Reacts { unfolds, bar: true };
        Some(
            div()
                .id(SharedString::from(format!("{}-status-bar", key.0)))
                .absolute()
                .top(px(-18. - 2. * opacity))
                // `min(8px, calc(50% - 60px))`: over a short bubble it hangs out to the right.
                .right(px((width / 2. - 60.).min(8.)))
                .flex()
                .gap(px(2.))
                .p(px(2.))
                .rounded(px(100.))
                .border_1()
                .border_color(palette.token("--user-profile-toolbar-border"))
                .bg(palette.token("--user-profile-toolbar-background"))
                .when(palette.themed, |bar| {
                    bar.backdrop_blur(px(if light { 24. } else { 36. }))
                })
                .shadow(vec![super::shadow_low_in(light)])
                .opacity(opacity)
                .on_hover(Self::status_bubble_listener(key, Part::Bar, reacts, cx))
                .child(edit)
                .child(clear)
                .into_any_element(),
        )
    }
}

/// The shell's root with the pointer followed.
pub(super) fn followed(bubble: Div, shell: Option<Follows>, name: &'static str) -> AnyElement {
    let Some(follows) = shell else {
        return bubble.into_any_element();
    };
    bubble
        .id(name)
        .when(follows.covers, |bubble| bubble.block_mouse_except_scroll())
        .on_hover(follows.listener)
        .into_any_element()
}

#[cfg(all(test, feature = "capture"))]
mod tests {
    use super::super::{Root, motion, watched};
    use super::{COMPACT_LINES, LINE};
    use crate::inline::{
        PROFILE_DM, PROFILE_EDITOR, PROFILE_MODAL, PROFILE_NAME, PROFILE_POPOUT, PROFILE_STATUS,
        profile_block,
    };
    use crate::net::request_channel;
    use gpui::{
        Bounds, Entity, Modifiers, Pixels, Point, TestAppContext, VisualTestContext, point, px,
        size,
    };
    use serde_json::json;

    const ME: u64 = 1;
    const USER: u64 = 9;
    const DM: u64 = 500;
    const SHUT: f32 = 2. * LINE;
    const CAPPED: f32 = COMPACT_LINES as f32 * LINE;

    /// A status of far more than eight lines.
    fn long() -> String {
        "somewhere between the sea and the hills ".repeat(12).trim().to_owned()
    }

    /// Runs `test` in a window that shows `surface` of `USER`, or of the account when `own`, whose status is `status`.
    fn with_status(
        surface: u32,
        own: bool,
        status: &str,
        test: impl FnOnce(&Entity<Root>, &mut VisualTestContext) + Send + 'static,
    ) {
        let status = status.to_owned();
        let run = move || {
            let mut app = TestAppContext::single();
            motion::force_reduced(Some(false));
            motion::step_clock();
            let (requests, _queue) = request_channel();
            let (updates, _) = tokio::sync::mpsc::unbounded_channel();
            let (root, cx) = app.add_window_view(|_, cx| Root::new(requests, updates, cx));
            cx.simulate_resize(size(px(1280.), px(720.)));
            root.update(cx, |root, cx| {
                let custom = dc_proto::settings::CustomStatus {
                    text: status.clone(),
                    emoji_id: 0,
                    emoji_name: String::new(),
                    expires_at_ms: 0,
                };
                let (settings, _) =
                    dc_proto::settings::set_custom_status(&[], own.then_some(&custom), 0);
                root.stores.dispatch(
                    "READY",
                    &json!({
                        "user": {"id": ME.to_string(), "username": "me", "global_name": "Me"},
                        "user_settings_proto": settings,
                        "guilds": [],
                        "private_channels": [{
                            "id": DM.to_string(), "type": 1,
                            "recipients": [{
                                "id": USER.to_string(), "username": "someone", "global_name": "Some One",
                            }],
                        }],
                    }),
                );
                root.stores.dispatch(
                    "PRESENCE_UPDATE",
                    &json!({
                        "user": {"id": USER.to_string()},
                        "status": "online",
                        "activities": [{"type": 4, "name": "Custom Status", "state": status}],
                    }),
                );
                let user = if own { ME } else { USER };
                root.fetched.insert(
                    format!("profile:{user}"),
                    json!({
                        "user": {"id": user.to_string(), "username": "someone", "global_name": "Some One"},
                        "user_profile": {"bio": "Hello there"},
                        "connected_accounts": [],
                    }),
                );
                root.ready = true;
                match surface {
                    PROFILE_MODAL => root.open_full_profile_modal(user, cx),
                    PROFILE_EDITOR => root.open_profile_editor(cx),
                    PROFILE_DM => {
                        root.show_dm_profile = true;
                        root.select_home(Some(DM));
                    }
                    _ => {
                        let anchor = Bounds::new(point(px(300.), px(100.)), size(px(40.), px(40.)));
                        root.open_profile(user, anchor, false, cx);
                    }
                }
                cx.notify();
            });
            watched::settle(cx);
            test(&root, cx);
        };
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(run)
            .unwrap()
            .join()
            .unwrap();
    }

    fn field(
        root: &Entity<Root>,
        user: u64,
        surface: u32,
        field: u32,
        cx: &mut VisualTestContext,
    ) -> Bounds<Pixels> {
        root.read_with(cx, |root, _| {
            root.selection
                .borrow()
                .drawn_bounds(profile_block(user, surface, field))
                .expect("profile text drawn")
        })
    }

    /// The height of the text of the bubble under the pointer, `None` while it is closed.
    fn height(root: &Entity<Root>, cx: &mut VisualTestContext) -> Option<f32> {
        root.read_with(cx, |root, _| root.status_bubbles.borrow().height)
    }

    fn point_at(at: Point<Pixels>, cx: &mut VisualTestContext) {
        cx.simulate_mouse_move(at, None, Modifiers::none());
        cx.run_until_parked();
    }

    fn away(cx: &mut VisualTestContext) {
        point_at(point(px(2.), px(2.)), cx);
    }

    /// Opens the bubble on `surface`: not before 300 ms, then over 150 ms up to `full`, and nothing else moves.
    fn opens_to(surface: u32, full: impl Fn(f32) -> bool + Send + 'static) {
        with_status(surface, false, &long(), move |root, cx| {
            let text = field(root, USER, surface, PROFILE_STATUS + 1, cx);
            let name = field(root, USER, surface, PROFILE_NAME, cx);
            assert_eq!(text.size.height, px(SHUT), "closed");

            point_at(text.center(), cx);
            watched::frame(cx, 250);
            assert_eq!(height(root, cx), None, "250 ms are too short");
            watched::frame(cx, 60);
            watched::frame(cx, 75);
            let half = height(root, cx).expect("it opens after 300 ms");
            assert!(half > SHUT, "it grows: {half}");
            watched::frame(cx, 200);
            let open = height(root, cx).expect("it stays open");
            assert!(half < open && full(open), "half {half}, open {open}");
            let text = field(root, USER, surface, PROFILE_STATUS + 1, cx);
            assert_eq!(text.size.height, px(open), "every line it has room for is drawn");
            assert_eq!(field(root, USER, surface, PROFILE_NAME, cx), name, "the name stays");

            away(cx);
            watched::frame(cx, 75);
            let half = height(root, cx).expect("it takes 150 ms to close");
            assert!(SHUT < half && half < open, "it shrinks: {half}");
            watched::frame(cx, 200);
            assert_eq!(height(root, cx), None);
            let text = field(root, USER, surface, PROFILE_STATUS + 1, cx);
            assert_eq!(text.size.height, px(SHUT), "closed again");
            assert_eq!(field(root, USER, surface, PROFILE_NAME, cx), name);
        });
    }

    /// Frames are asked for while the bubble moves, and at no other time.
    #[test]
    fn a_bubble_that_does_not_move_asks_for_no_frame() {
        with_status(PROFILE_POPOUT, false, &long(), |root, cx| {
            let still = |watch: &watched::Watch, what: &str, cx: &mut VisualTestContext| {
                watched::settle(cx);
                watch.take();
                watched::frame(cx, 200);
                watched::frame(cx, 200);
                watch.nothing(what);
            };
            let watch = watched::Watch::new(root, cx);
            let text = field(root, USER, PROFILE_POPOUT, PROFILE_STATUS + 1, cx);
            still(&watch, "closed", cx);
            point_at(text.center(), cx);
            still(&watch, "open", cx);
            assert_eq!(height(root, cx), Some(CAPPED));
            away(cx);
            still(&watch, "closed again", cx);
            assert_eq!(height(root, cx), None);
        });
    }

    /// Only the lower edge moves: the bubble is as wide open and half open as it is closed.
    fn keeps_its_width(status: &str) {
        with_status(PROFILE_EDITOR, true, status, |root, cx| {
            let bubble = |cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| {
                    root.tip_anchors
                        .borrow()
                        .get("profile-editor-status-bubble")
                        .copied()
                        .expect("the bubble is drawn")
                })
            };
            let shut = bubble(cx);
            point_at(shut.center(), cx);
            watched::frame(cx, 310);
            watched::frame(cx, 75);
            let half = bubble(cx);
            watched::frame(cx, 200);
            let open = bubble(cx);
            assert!(shut.size.height < half.size.height && half.size.height < open.size.height);
            assert_eq!((half.origin, half.size.width), (shut.origin, shut.size.width));
            assert_eq!((open.origin, open.size.width), (shut.origin, shut.size.width));
        });
    }

    #[test]
    fn an_opening_bubble_keeps_its_width() {
        keeps_its_width(&long());
    }

    #[test]
    fn a_bubble_of_short_lines_keeps_its_width() {
        keeps_its_width("one\ntwo\nthree\nfour");
    }

    #[test]
    fn a_long_status_opens_to_eight_lines_in_the_popout() {
        opens_to(PROFILE_POPOUT, |open| open == CAPPED);
    }

    #[test]
    fn a_long_status_opens_to_eight_lines_in_the_sidebar() {
        opens_to(PROFILE_DM, |open| open == CAPPED);
    }

    #[test]
    fn a_long_status_opens_to_all_its_lines_in_the_full_profile() {
        opens_to(PROFILE_MODAL, |open| open > CAPPED);
    }

    #[test]
    fn a_status_of_two_lines_never_opens() {
        let status = "Out fishing until the sun goes down";
        with_status(PROFILE_POPOUT, false, status, |root, cx| {
            let text = field(root, USER, PROFILE_POPOUT, PROFILE_STATUS + 1, cx);
            assert_eq!(text.size.height, px(SHUT));
            point_at(text.center(), cx);
            watched::frame(cx, 400);
            watched::frame(cx, 200);
            root.read_with(cx, |root, _| {
                assert!(root.status_bubbles.borrow().key.is_none(), "it does not follow the pointer");
            });
            assert_eq!(field(root, USER, PROFILE_POPOUT, PROFILE_STATUS + 1, cx), text);
        });
    }

    #[test]
    fn a_pointer_that_passes_opens_nothing() {
        with_status(PROFILE_POPOUT, false, &long(), |root, cx| {
            let text = field(root, USER, PROFILE_POPOUT, PROFILE_STATUS + 1, cx);
            point_at(text.center(), cx);
            watched::frame(cx, 200);
            away(cx);
            watched::frame(cx, 50);
            // The rest begins anew: the timer of the first visit ends 50 ms into the second.
            point_at(text.center(), cx);
            watched::frame(cx, 200);
            assert_eq!(height(root, cx), None);
            away(cx);
            watched::frame(cx, 400);
            assert_eq!(height(root, cx), None);
        });
    }

    #[test]
    fn with_reduced_motion_it_opens_and_closes_at_once() {
        with_status(PROFILE_POPOUT, false, &long(), |root, cx| {
            motion::force_reduced(Some(true));
            // The setting is read when a frame begins.
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            let text = field(root, USER, PROFILE_POPOUT, PROFILE_STATUS + 1, cx);
            point_at(text.center(), cx);
            assert_eq!(height(root, cx), Some(CAPPED));
            away(cx);
            assert_eq!(height(root, cx), None);
        });
    }

    /// The bar reaches out of the bubble: the bubble stays open while the pointer goes to it, and Clear clears.
    #[test]
    fn the_bar_of_the_own_bubble_keeps_it_open() {
        with_status(PROFILE_POPOUT, true, &long(), |root, cx| {
            let text = field(root, ME, PROFILE_POPOUT, PROFILE_STATUS + 1, cx);
            let clear = |root: &Entity<Root>, cx: &mut VisualTestContext| {
                root.read_with(cx, |root, _| {
                    root.tip_anchors.borrow().get("clear-custom-status").copied()
                })
            };
            assert!(clear(root, cx).is_none(), "no bar without the pointer");
            point_at(text.center(), cx);
            watched::frame(cx, 310);
            watched::frame(cx, 200);
            assert_eq!(height(root, cx), Some(CAPPED));
            let button = clear(root, cx).expect("the bar is up");
            // Its upper half is above the bubble.
            let at = point(button.center().x, button.top() + px(4.));
            assert!(at.y < text.top() - px(9.), "{button:?} over {text:?}");
            point_at(at, cx);
            watched::frame(cx, 200);
            assert_eq!(height(root, cx), Some(CAPPED), "still open");
            cx.simulate_click(at, Modifiers::none());
            cx.run_until_parked();
            root.read_with(cx, |root, _| {
                assert!(root.resolve_custom_status(ME).is_none(), "the status is gone");
            });
        });
    }
}
