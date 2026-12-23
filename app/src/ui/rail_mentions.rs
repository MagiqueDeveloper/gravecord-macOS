//! Floating "NEW" mentions indicator pills over the top and bottom edges of the server rail
//! (module `396655` `e4`/`e7`/`e8`/`e9`/`iW`/`isItemVisible`/`scrollToGuild`, module `173860`
//! `UnreadBar`/`UnreadBarContainer`, class maps `987566` & `146916`, stylesheets
//! `703298.26d2f42bc41c6844.css` & `538735.8628f9d563470151.css`, scroll spring `354730`).
//!
//! Only high-importance mentions count (`GuildReadStateStore.highImportanceMentionCount > 0`,
//! module `458294`), across guilds (standalone, inside closed folders, and inside open folders)
//! and private-channel mentions aggregated on the top Home/DMs slot (`"null"`). Plain unreads
//! (`isUnread = () => false`) and low-importance mentions never show a pill.

use super::{Density, Root, color, motion, regions, shadow_medium};
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

/// `--guildbar-avatar-size` (module `646514`): 40px in all densities while fast-follow avatars are off.
const AVATAR_SIZE: f32 = 40.;
/// Bottom fade/panel overlap inset (`bottomInset: 16`, module `396655` `iW`).
const BOTTOM_INSET: f32 = 16.;
/// Padding passed to `scrollIntoViewNode` (`padding: 24`, module `396655` `scrollToGuild`).
const SCROLL_PADDING: f32 = 24.;

/// Platform top padding of `.scroller_5dqHTG` (`ij` in module `396655`: 4 on Windows, 0 on macOS, 12 elsewhere).
const fn scroller_top_pad() -> f32 {
    if cfg!(windows) {
        4.
    } else if cfg!(target_os = "macos") {
        0.
    } else {
        12.
    }
}

/// Geometry derived from density for rail mention visibility checks (`iW`, module `396655`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RailMetrics {
    pub(super) icon_total_size: f32,
    pub(super) badge_visible_buffer: f32,
    pub(super) bottom_inset: f32,
    pub(super) home_y: f32,
}

impl RailMetrics {
    pub(super) fn for_density(density: Density) -> Self {
        let space_xs = density.space_xs();
        let icon_total_size = AVATAR_SIZE + space_xs;
        let separator_size = 2. + space_xs;
        Self {
            icon_total_size,
            badge_visible_buffer: icon_total_size - 16.,
            bottom_inset: BOTTOM_INSET,
            home_y: scroller_top_pad() + separator_size,
        }
    }

    /// Distance below an item's top required for it to clear the bottom visibility threshold.
    fn bottom_threshold_span(self) -> f32 {
        self.icon_total_size + self.badge_visible_buffer + self.bottom_inset
    }
}

/// Single-pass, zero-allocation scanner mirroring module `173860` `calculateState`:
/// - Top pill (`reverse = false`): walks down from index 0 until the first top-visible row and picks
///   the topmost mentioned row above it.
/// - Bottom pill (`reverse = true`): walks up from the end until the last bottom-visible row and
///   picks the bottommost mentioned row below it.
#[derive(Clone, Copy, Debug)]
pub(super) struct RailMentionsScan {
    active: bool,
    scroll_top: f32,
    viewport_height: f32,
    max_scroll: f32,
    metrics: RailMetrics,
    seen_top_visible: bool,
    top_target: Option<f32>,
    bottom_target: Option<f32>,
}

impl RailMentionsScan {
    pub(super) fn inactive() -> Self {
        Self {
            active: false,
            scroll_top: 0.,
            viewport_height: 0.,
            max_scroll: 0.,
            metrics: RailMetrics::for_density(Density::Default),
            seen_top_visible: true,
            top_target: None,
            bottom_target: None,
        }
    }

    pub(super) fn new(
        scroll_top: f32,
        viewport_height: f32,
        max_scroll: f32,
        metrics: RailMetrics,
    ) -> Self {
        let max_scroll = max_scroll.max(0.);
        let active = viewport_height > 1. && max_scroll > 0.5;
        Self {
            active,
            scroll_top: scroll_top.clamp(0., max_scroll),
            viewport_height,
            max_scroll,
            metrics,
            seen_top_visible: !active,
            top_target: None,
            bottom_target: None,
        }
    }

    /// Module `396655` `isItemVisible(item, false)`: `d >= scrollTop`.
    fn is_top_visible(&self, top: f32) -> bool {
        top >= self.scroll_top
    }

    /// Module `396655` `isItemVisible(item, true)`:
    /// `d + iconTotalSize + badgeVisibleBuffer <= scrollTop + offsetHeight - bottomInset`.
    fn is_bottom_visible(&self, top: f32) -> bool {
        top + self.metrics.icon_total_size + self.metrics.badge_visible_buffer
            <= self.scroll_top + self.viewport_height - self.metrics.bottom_inset
    }

    /// Visits index 0 (`"null"`, module `396655` `e4`/`e8`), which aggregates high-importance mentions
    /// across all private channels (`GuildReadStateStore`, module `458294`). Clicking it scrolls to `0`.
    pub(super) fn visit_home_dms(&mut self, has_dm_mentions: bool) {
        if !self.active {
            return;
        }
        let top = self.metrics.home_y;
        if !self.seen_top_visible {
            if self.is_top_visible(top) {
                self.seen_top_visible = true;
            } else if self.top_target.is_none() && has_dm_mentions {
                self.top_target = Some(0.);
            }
        }
        if self.is_bottom_visible(top) {
            self.bottom_target = None;
        } else if has_dm_mentions {
            self.bottom_target = Some(0.);
        }
    }

    /// Visits one rail row in top-to-bottom order: a standalone guild, a closed folder (with
    /// `mentioned` true if any guild inside it has high-importance mentions), an open folder header
    /// (`mentioned = false`), or a guild inside an open folder.
    pub(super) fn visit_row(&mut self, top: f32, height: f32, mentioned: bool) {
        if !self.active {
            return;
        }
        if !self.seen_top_visible {
            if self.is_top_visible(top) {
                self.seen_top_visible = true;
            } else if self.top_target.is_none() && mentioned {
                self.top_target = Some((top - SCROLL_PADDING).clamp(0., self.max_scroll));
            }
        }
        if self.is_bottom_visible(top) {
            self.bottom_target = None;
        } else if mentioned {
            // Official `scrollIntoViewNode` uses `padding: 24`, which leaves `end = top + height + 24`,
            // short of `isItemVisible`'s `iconTotalSize + badgeVisibleBuffer + bottomInset` clearance by
            // `badgeVisibleBuffer` (32px). Clearing the visibility threshold ensures clicking the bottom
            // pill brings the server above the pill/fade and dismisses the pill on arrival.
            let clearance = (height + SCROLL_PADDING).max(self.metrics.bottom_threshold_span());
            self.bottom_target =
                Some((top + clearance - self.viewport_height).ceil().clamp(0., self.max_scroll));
        }
    }

    pub(super) fn finish(self) -> (Option<f32>, Option<f32>) {
        if !self.active {
            return (None, None);
        }
        (self.top_target, self.bottom_target)
    }
}

impl Root {
    /// Whether any private channel currently has unread mentions (`GuildReadStateStore["null"]`,
    /// module `458294` `W(null)`).
    pub(super) fn has_rail_dm_mentions(&self) -> bool {
        #[cfg(feature = "capture")]
        if let Some((count, _)) = self.capture_dm_rail {
            return count > 0;
        }
        self.stores.private_channels.iter().any(|channel| {
            matches!(channel.kind, 1 | 3)
                && channel.id != 131
                && channel.flags & 0x4000000 == 0
                && !channel.is_request()
                && self.stores.read_states.mentions(channel.id) > 0
        })
    }

    /// Advances the rail click-jump spring (`ScrollSpring`, module `354730`) when active.
    pub(super) fn step_rail_scroll_spring(&self) {
        let mut spring = self.rail_scroll_spring.borrow_mut();
        if !spring.is_animating() {
            return;
        }
        let max = f32::from(self.rail_scroll.max_offset().y).max(0.);
        if let Some(position) = spring.frame(motion::now()) {
            let clamped = (position as f32).clamp(0., max);
            self.rail_scroll
                .set_offset(gpui::point(self.rail_scroll.offset().x, px(-clamped)));
        }
        if spring.is_animating() {
            motion::keep_animating();
        }
    }

    /// Scrolls the server rail to `target` (module `396655` `handleJumpToGuild` -> `scrollToGuild`,
    /// animated with module `354730`'s spring, or snapped under reduced motion / unfocused window).
    fn jump_rail_to(&mut self, target: f32, cx: &mut Context<Self>) {
        let max = f32::from(self.rail_scroll.max_offset().y).max(0.);
        let to = target.clamp(0., max);
        let current = (-f32::from(self.rail_scroll.offset().y)).clamp(0., max);
        if (to - current).abs() <= 0.5 || motion::reduced() || !motion::window_active() {
            self.rail_scroll_spring.borrow_mut().abort();
            self.rail_scroll
                .set_offset(gpui::point(self.rail_scroll.offset().x, px(-to)));
        } else {
            self.rail_scroll_spring
                .borrow_mut()
                .start(f64::from(current), f64::from(to));
        }
        if !regions::move_kinds(cx, &[regions::Kind::Rail]) {
            cx.notify();
        }
    }

    /// Floating "NEW" mentions pill for the top or bottom edge of `.wrapper_5dqHTG`
    /// (`unreadMentionsIndicatorTop_5dqHTG` / `unreadMentionsIndicatorBottom_5dqHTG`,
    /// `bar_oJAkDB` + `mention_oJAkDB` + `active_oJAkDB`).
    pub(super) fn rail_mentions_pill(
        &self,
        id: &'static str,
        top: bool,
        target: Option<f32>,
        density: Density,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let scope = self.stores.current_user.as_ref().map_or(0, |user| user.id);
        let frame = motion::unread_bar::frame(
            id,
            scope,
            top,
            target.map(|target| motion::unread_bar::PillData {
                mentions: true,
                target,
            }),
        )?;
        let jump_to = frame.data.target;
        let offset_y = frame.offset_y;
        Some(
            div()
                .absolute()
                .left_0()
                .right_0()
                .w(px(density.rail_width()))
                .overflow_hidden()
                .px(px(8.))
                .pt(px(8.))
                .when(top, |indicator| indicator.top_0().pb(px(8.)))
                .when(!top, |indicator| {
                    indicator.bottom_0().pb(px(density.space_xs() + BOTTOM_INSET))
                })
                .child(
                    div()
                        .id(id)
                        .debug_selector(move || id.to_owned())
                        .block_mouse_except_scroll()
                        .relative()
                        .top(px(offset_y))
                        .w_full()
                        .h(px(24.))
                        .rounded(px(12.))
                        .bg(color("--background-feedback-notification"))
                        .border_1()
                        .border_color(color("--border-subtle"))
                        .shadow(vec![shadow_medium()])
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(12.))
                        .line_height(px(16.))
                        .font_weight(FontWeight(600.))
                        .text_color(color("--text-overlay-light"))
                        .active(move |style| {
                            style.top(px(offset_y + 1.)).bg(color("--red-430"))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.jump_rail_to(jump_to, cx);
                        }))
                        .child(dc_intl::uppercase(dc_intl::tr("new"))),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::rail_folders::{AVATAR, FOLDER, GAP};

    enum Entry {
        Guild { high_mentions: bool },
        Folder { expanded: bool, guilds: Vec<bool> },
    }

    fn scan_entries(
        entries: &[Entry],
        dm_mentions: bool,
        scroll_top: f32,
        viewport_height: f32,
        max_scroll: f32,
    ) -> (Option<f32>, Option<f32>) {
        let metrics = RailMetrics::for_density(Density::Default);
        let mut scan = RailMentionsScan::new(scroll_top, viewport_height, max_scroll, metrics);
        scan.visit_home_dms(dm_mentions);
        // Home (40) + gap (8) + separator (1) + gap (8) = 57px before first server row.
        let mut y = 57.;
        for entry in entries {
            match entry {
                Entry::Guild { high_mentions } => {
                    scan.visit_row(y, AVATAR, *high_mentions);
                    y += AVATAR + GAP;
                }
                Entry::Folder { expanded, guilds } => {
                    if *expanded {
                        scan.visit_row(y, FOLDER, false);
                        let mut child_y = y + FOLDER;
                        for (index, &high) in guilds.iter().enumerate() {
                            if index == 0 {
                                child_y += 4.;
                            }
                            scan.visit_row(child_y, AVATAR, high);
                            child_y += AVATAR + GAP;
                        }
                        y += FOLDER + guilds.len() as f32 * FOLDER + GAP;
                    } else {
                        let any_high = guilds.iter().any(|&high| high);
                        scan.visit_row(y, FOLDER, any_high);
                        y += FOLDER + GAP;
                    }
                }
            }
        }
        scan.finish()
    }

    #[test]
    fn selects_topmost_above_and_bottommost_below() {
        // 20 guilds: y = 57 + i * 48 (last guild at y = 969).
        let mut entries: Vec<Entry> = (0..20)
            .map(|_| Entry::Guild {
                high_mentions: false,
            })
            .collect();
        // Mention guilds #1 (y=105), #3 (y=201) above, and #15 (y=777), #18 (y=921) below.
        entries[1] = Entry::Guild {
            high_mentions: true,
        };
        entries[3] = Entry::Guild {
            high_mentions: true,
        };
        entries[15] = Entry::Guild {
            high_mentions: true,
        };
        entries[18] = Entry::Guild {
            high_mentions: true,
        };

        let viewport = 400.;
        let max_scroll = 800.;
        let (top, bottom) = scan_entries(&entries, false, 300., viewport, max_scroll);
        // Topmost above 300 is guild #1 at y=105 -> jump to 105 - 24 = 81.
        assert_eq!(top, Some(81.));
        // Bottommost below (300 + 400 - 16 - 48 - 32 = 604) is guild #18 at y=921
        // -> jump to (921 + 96 - 400) = 617.
        assert_eq!(bottom, Some(617.));

        // Landing at the top jump makes guild #1 top-visible, dismissing the top pill.
        let (top_after, _) = scan_entries(&entries, false, top.unwrap(), viewport, max_scroll);
        assert_eq!(top_after, None);

        // Landing at the bottom jump makes guild #18 bottom-visible, dismissing the bottom pill.
        let (_, bottom_after) =
            scan_entries(&entries, false, bottom.unwrap(), viewport, max_scroll);
        assert_eq!(bottom_after, None);
    }

    #[test]
    fn nothing_out_of_view_and_mention_cleared_hide_both_pills() {
        let mut entries: Vec<Entry> = (0..20)
            .map(|_| Entry::Guild {
                high_mentions: false,
            })
            .collect();
        // Guild #4 at y=249 is within [200, 600 - 96 = 504].
        entries[4] = Entry::Guild {
            high_mentions: true,
        };
        assert_eq!(scan_entries(&entries, false, 200., 400., 800.), (None, None));

        // Scroll past it so top pill appears, then clear the mention -> pill disappears.
        assert!(scan_entries(&entries, false, 350., 400., 800.).0.is_some());
        entries[4] = Entry::Guild {
            high_mentions: false,
        };
        assert_eq!(scan_entries(&entries, false, 350., 400., 800.), (None, None));
    }

    #[test]
    fn closed_folder_triggers_top_and_bottom_and_targets_folder_row() {
        let entries = vec![
            Entry::Folder {
                expanded: false,
                guilds: vec![false, true, false],
            }, // y = 57, h = 48 -> next y = 113
            Entry::Guild {
                high_mentions: false,
            }, // 113
            Entry::Guild {
                high_mentions: false,
            }, // 161
            Entry::Guild {
                high_mentions: false,
            }, // 209
            Entry::Guild {
                high_mentions: false,
            }, // 257
            Entry::Guild {
                high_mentions: false,
            }, // 305
            Entry::Guild {
                high_mentions: false,
            }, // 353
            Entry::Guild {
                high_mentions: false,
            }, // 401
            Entry::Folder {
                expanded: false,
                guilds: vec![false, true],
            }, // y = 449, h = 48
        ];
        // Scrolled to 0 with viewport 300: top folder (y=57) visible, bottom folder (y=449) out of view.
        let (top, bottom) = scan_entries(&entries, false, 0., 300., 400.);
        assert_eq!(top, None);
        assert_eq!(bottom, Some(449. + 96. - 300.));

        // Scrolled down to 120: top closed folder (y=57) is above, bottom folder (y=449) still below.
        let (top, bottom) = scan_entries(&entries, false, 120., 300., 400.);
        assert_eq!(top, Some(57. - 24.));
        assert_eq!(bottom, Some(449. + 96. - 300.));
    }

    #[test]
    fn open_folder_checks_children_individually() {
        let entries = vec![Entry::Folder {
            expanded: true,
            // Header at y=57 (h=48). Children at:
            // #0: 57 + 48 + 4 = 109 (mentioned)
            // #1: 157
            // #2: 205
            // #3: 253
            // #4: 301
            // #5: 349 (mentioned)
            guilds: vec![true, false, false, false, false, true],
        }];
        // At scroll=0, viewport=300: header (57) and child #0 (109) visible; child #5 (349) below (349+96 > 300).
        let (top, bottom) = scan_entries(&entries, false, 0., 300., 400.);
        assert_eq!(top, None);
        assert_eq!(bottom, Some(349. + 96. - 300.));

        // At scroll=140, viewport=300: header (57) and child #0 (109) above; child #5 (349) below (349+96=445 > 440).
        let (top, bottom) = scan_entries(&entries, false, 140., 300., 400.);
        assert_eq!(top, Some(109. - 24.));
        assert_eq!(bottom, Some(349. + 96. - 300.));

        // At scroll=146, viewport=350: child #5 (349+96=445 <= 496) is now in view; only child #0 is above.
        let (top, bottom) = scan_entries(&entries, false, 146., 350., 400.);
        assert_eq!(top, Some(109. - 24.));
        assert_eq!(bottom, None);
    }

    #[test]
    fn dm_mentions_trigger_top_pill_only_when_scrolled_past_home() {
        let entries: Vec<Entry> = (0..12)
            .map(|_| Entry::Guild {
                high_mentions: false,
            })
            .collect();
        // At top (scroll=0): Home/DM slot is visible -> no pill.
        assert_eq!(scan_entries(&entries, true, 0., 300., 400.), (None, None));
        // Scrolled down past Home/DM slot -> top pill jumps straight to 0.
        assert_eq!(
            scan_entries(&entries, true, 120., 300., 400.),
            (Some(0.), None)
        );
    }

    #[test]
    fn non_scrollable_or_unlaid_out_rail_never_shows_pills() {
        let entries = vec![Entry::Guild {
            high_mentions: true,
        }];
        assert_eq!(scan_entries(&entries, true, 0., 0., 500.), (None, None));
        assert_eq!(scan_entries(&entries, true, 0., 600., 0.), (None, None));
    }
}

#[cfg(all(test, feature = "capture"))]
mod window_tests {
    use super::*;
    use crate::net::request_channel;
    use gpui::{
        Entity, Modifiers, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext, TouchPhase,
        VisualTestContext, point,
    };
    use serde_json::json;

    const ME: u64 = 1;
    const FIRST_GUILD: u64 = 1000;
    const GUILD_COUNT: u64 = 24;

    fn run_on_big_stack(test: fn(&mut TestAppContext)) {
        std::thread::Builder::new()
            .stack_size(128 << 20)
            .spawn(move || {
                let mut app = TestAppContext::single();
                test(&mut app);
                app.run_until_parked();
                app.update(|cx| cx.quit());
                app.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    fn setup_rail<'a>(
        cx: &'a mut TestAppContext,
        mentioned_indices: &[u64],
    ) -> (Entity<Root>, &'a mut VisualTestContext) {
        crate::ui::motion::reset_for_tests();
        crate::ui::motion::unread_bar::reset_for_tests();
        crate::ui::motion::set_window_active(true);
        crate::ui::motion::freeze(Some(1000.));
        crate::ui::motion::begin_frame(true);

        let (requests, _rx) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));

        let guilds: Vec<_> = (0..GUILD_COUNT)
            .map(|i| {
                let gid = FIRST_GUILD + i;
                let cid = 50_000 + i;
                json!({
                    "id": gid.to_string(),
                    "properties": {"id": gid.to_string(), "name": format!("Server {i}")},
                    "roles": [{"id": gid.to_string(), "name": "@everyone", "permissions": "1024", "position": 0}],
                    "channels": [{
                        "id": cid.to_string(),
                        "type": 0,
                        "name": "general",
                        "position": 0,
                        "last_message_id": "200"
                    }]
                })
            })
            .collect();

        let read_states: Vec<_> = mentioned_indices
            .iter()
            .map(|&i| {
                let cid = 50_000 + i;
                json!({
                    "id": cid.to_string(),
                    "last_message_id": "100",
                    "mention_count": 3
                })
            })
            .collect();

        root.update(cx, |root, cx| {
            // Keep reduced motion active so pills and scroll jumps snap deterministically.
            root.setting_choices
                .insert("sync_reduced_motion", crate::ui::settings::Choice::On(false));
            root.setting_choices
                .insert("reduced_motion", crate::ui::settings::Choice::On(true));
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": ME.to_string(), "username": "grace"},
                    "guilds": guilds,
                    "private_channels": [],
                    "read_state": {"entries": read_states}
                }),
            );
            root.guild = Some(FIRST_GUILD + 5);
            root.channel = Some(50_005);
            cx.notify();
        });
        // Two frames so the first layout pass populates `rail_scroll.bounds()` and `ENTRIES_TOP`,
        // and the follow-up wake renders the pills.
        cx.run_until_parked();
        root.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        (root, cx)
    }

    #[test]
    fn rail_mentions_pills_match_css_geometry_scroll_on_click_and_clear() {
        run_on_big_stack(|app| {
            // Mention guild #0 (near top) and guild #22 (near bottom).
            let (root, cx) = setup_rail(app, &[0, 22]);

            // At scroll=0: guild #0 is visible (no top pill), guild #22 is off-screen (bottom pill shown).
            assert!(
                cx.debug_bounds("rail-mentions-top").is_none(),
                "top pill should not show at scroll 0"
            );
            let bottom = cx
                .debug_bounds("rail-mentions-bottom")
                .expect("bottom NEW pill should appear for off-screen mentioned guild");
            let rail_bounds = root.read_with(cx, |root, _| root.rail_scroll.bounds());
            // Default density: rail width 72px, 8px horizontal padding -> 56px wide, 24px tall,
            // sitting 24px (space_xs 8px + 16px user-panel overlap) above the bottom of the rail.
            assert!((f32::from(bottom.size.width) - 56.).abs() < 0.5, "{bottom:?}");
            assert!((f32::from(bottom.size.height) - 24.).abs() < 0.5, "{bottom:?}");
            assert!((f32::from(bottom.left()) - 8.).abs() < 0.5, "{bottom:?}");
            assert!(
                (f32::from(rail_bounds.bottom() - bottom.bottom()) - 24.).abs() < 1.0,
                "bottom pill offset above rail bottom: rail={rail_bounds:?}, pill={bottom:?}"
            );

            // Wheel over the bottom pill scrolls the rail underneath (pointer-events pass-through on scroll).
            let before_wheel = root.read_with(cx, |root, _| f32::from(root.rail_scroll.offset().y));
            cx.simulate_mouse_move(bottom.center(), None, Modifiers::none());
            cx.simulate_event(ScrollEvent {
                position: bottom.center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-40.))),
                modifiers: Modifiers::none(),
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            });
            cx.run_until_parked();
            let after_wheel = root.read_with(cx, |root, _| f32::from(root.rail_scroll.offset().y));
            assert!(
                after_wheel < before_wheel,
                "wheel over pill should scroll rail: before={before_wheel}, after={after_wheel}"
            );

            // Clicking the bottom pill does not switch guilds, scrolls down to guild #22,
            // dismisses the bottom pill, and reveals the top pill for guild #0.
            let before_click =
                root.read_with(cx, |root, _| -f32::from(root.rail_scroll.offset().y));
            let bottom = cx
                .debug_bounds("rail-mentions-bottom")
                .expect("bottom pill still visible before click");
            cx.simulate_click(bottom.center(), Modifiers::none());
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();

            assert_eq!(
                root.read_with(cx, |root, _| root.guild),
                Some(FIRST_GUILD + 5),
                "clicking the NEW pill must not click through to a server behind it"
            );
            let scrolled_down =
                root.read_with(cx, |root, _| -f32::from(root.rail_scroll.offset().y));
            assert!(
                scrolled_down > before_click + 100.,
                "clicking bottom pill should scroll down toward guild #22 (before={before_click}, after={scrolled_down})"
            );
            assert!(
                cx.debug_bounds("rail-mentions-bottom").is_none(),
                "bottom pill should dismiss once guild #22 is in view"
            );

            let top = cx
                .debug_bounds("rail-mentions-top")
                .expect("top NEW pill should appear for off-screen guild #0");
            assert!((f32::from(top.size.width) - 56.).abs() < 0.5, "{top:?}");
            assert!((f32::from(top.size.height) - 24.).abs() < 0.5, "{top:?}");
            assert!((f32::from(top.left()) - 8.).abs() < 0.5, "{top:?}");
            // Top padding is 8px below the rail top edge.
            assert!(
                (f32::from(top.top() - rail_bounds.top()) - 8.).abs() < 1.0,
                "top pill offset below rail top: rail={rail_bounds:?}, pill={top:?}"
            );

            // Clicking the top pill scrolls back up to guild #0 and dismisses the top pill.
            cx.simulate_click(top.center(), Modifiers::none());
            cx.run_until_parked();
            root.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("rail-mentions-top").is_none(),
                "top pill should dismiss once guild #0 is back in view"
            );
            assert!(
                cx.debug_bounds("rail-mentions-bottom").is_some(),
                "bottom pill should reappear once guild #22 is scrolled out again"
            );

            // Clearing guild #22's mention removes the bottom pill.
            root.update(cx, |root, cx| {
                root.stores.dispatch(
                    "MESSAGE_ACK",
                    &json!({
                        "channel_id": (50_000 + 22).to_string(),
                        "message_id": "200"
                    }),
                );
                cx.notify();
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("rail-mentions-bottom").is_none(),
                "clearing mention should hide bottom pill"
            );
        });
    }

    #[test]
    fn plain_unread_and_low_importance_mentions_do_not_show_rail_pill() {
        run_on_big_stack(|app| {
            // No high-importance mentions; every guild has an unread message (last_message_id 200).
            let (root, cx) = setup_rail(app, &[]);
            assert!(cx.debug_bounds("rail-mentions-top").is_none());
            assert!(cx.debug_bounds("rail-mentions-bottom").is_none());

            // Give the off-screen bottom guild #22 a low-importance mention only.
            root.update(cx, |root, cx| {
                root.stores.read_states.states.insert(
                    50_000 + 22,
                    dc_state::read_state::ReadState {
                        acked: 100,
                        mention_count: 5,
                        low_importance: true,
                        manual: false,
                    },
                );
                cx.notify();
            });
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("rail-mentions-bottom").is_none(),
                "low-importance mentions must not trigger the server rail NEW pill"
            );
        });
    }
}
