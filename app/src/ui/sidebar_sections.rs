//! The rows of a server's channel list in the order they show, with the two sections of a server with opt-in
//! channels (module 791513 `getSortedCategories`): pinned channels, "Suggested", the uncategorized channels and the
//! categories, then the voice channels nobody opted in to. The rules of both sections are `dc_state::channel_sections`;
//! this module places, draws and handles them (`nd`, `nu`, `nh` and `nc` of module 338965). The list and the keyboard
//! read the same rows.

use super::tooltip::{Side, Tip};
use super::{Density, Root, color, icon, plugin_hooks};
use crate::net::Request;
use crate::storage;
use dc_state::channel_sections::{Sections, View};
use dc_state::{Channel, ChannelKind, Guild, Id};
use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px,
};
use serde_json::{Map, Value, json};
use std::collections::HashSet;
use std::rc::Rc;

/// `persistKey` of `ChannelListVoiceCategoryStore` (module 551851): `{guild: true}` for every server whose voice
/// section is open. It is collapsed until then.
const STORE: &str = "ChannelListVoiceCategoryStore";

/// The servers a saved store holds as open.
fn open_in(store: &Value) -> HashSet<Id> {
    store
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, open)| **open == Value::Bool(true))
        .filter_map(|(guild, _)| guild.parse().ok())
        .collect()
}

fn stored(open: &HashSet<Id>) -> Value {
    Value::Object(
        open.iter()
            .map(|guild| (guild.to_string(), json!(true)))
            .collect::<Map<_, _>>(),
    )
}

/// The voice sections left open by the last run. A harness run starts with every one collapsed.
pub(super) fn restored() -> HashSet<Id> {
    if storage::is_capture_run() {
        return HashSet::new();
    }
    open_in(&storage::get(STORE).unwrap_or(Value::Null))
}

/// Which part of the list a row is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Place {
    Pinned,
    Suggested,
    /// The uncategorized channels, and each category with its own.
    List,
    Voice,
}

/// One line of the list.
#[derive(Clone, Copy, Debug)]
pub(super) enum Item<'a> {
    Row(&'a Channel),
    Extra(Extra<'a>),
}

/// What the sections add around their rows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Extra<'a> {
    /// "Suggested" with its Clear button (`nd`).
    SuggestedHeader,
    /// `sectionDivider_ysO7Gy`.
    Divider,
    /// The space above the uncategorized channels (`np`, section 4).
    UncategorizedGap,
    /// The space above a voice section that starts with a channel (`nu`: `height: 16`).
    VoiceGap,
    /// "Active Now", the header of the collapsed voice section (`nu`).
    ActiveNow,
    /// The name of a category over its voice channels (`nh`): it neither collapses nor has a menu.
    VoiceCategory(&'a Channel),
    /// Show All, or Hide Voice Channels (`nc`).
    VoiceButton,
}

impl Extra<'_> {
    pub(super) fn height(self, density: Density) -> f32 {
        match self {
            // `containerDefault_yOdhm_` (stylesheet 3a64350e): the space before a category, then 24px.
            Self::SuggestedHeader | Self::ActiveNow | Self::VoiceCategory(_) => {
                density.category_space_before() + 24.
            }
            Self::Divider => density.section_divider_height(),
            Self::UncategorizedGap if density == Density::Compact => 8.,
            Self::UncategorizedGap => 12.,
            Self::VoiceGap => 16.,
            // A `md` button (stylesheet of module 65406: 38px and its border) between two `--space-xxs`.
            Self::VoiceButton => 40. + density.space_xxs() * 2.,
        }
    }
}

/// The rows with the headers, dividers and gaps of the sections between them (`np` and `n_` of module 338965). A list
/// without either section comes back as it is.
pub(super) fn items<'a>(
    rows: Vec<(Place, &'a Channel)>,
    sections: Option<&Sections>,
    voice_collapsed: bool,
) -> Vec<Item<'a>> {
    let mut items = Vec::with_capacity(rows.len() + 6);
    let mut last = None;
    for (place, row) in rows {
        if last != Some(place) {
            if last == Some(Place::Suggested) {
                items.push(Item::Extra(Extra::Divider));
                if place == Place::List && row.kind != ChannelKind::Category {
                    items.push(Item::Extra(Extra::UncategorizedGap));
                }
            }
            match place {
                Place::Suggested => items.push(Item::Extra(Extra::SuggestedHeader)),
                Place::Voice => {
                    items.push(Item::Extra(Extra::Divider));
                    if voice_collapsed {
                        items.push(Item::Extra(Extra::ActiveNow));
                    } else if row.kind != ChannelKind::Category {
                        items.push(Item::Extra(Extra::VoiceGap));
                    }
                }
                Place::Pinned | Place::List => {}
            }
        }
        last = Some(place);
        items.push(if place == Place::Voice && row.kind == ChannelKind::Category {
            Item::Extra(Extra::VoiceCategory(row))
        } else {
            Item::Row(row)
        });
    }
    if last == Some(Place::Suggested) {
        items.push(Item::Extra(Extra::Divider));
    }
    if sections.is_some_and(Sections::has_voice) {
        items.push(Item::Extra(Extra::VoiceButton));
    }
    items
}

/// What the kept sections were worked out from. The minute stands for the time limits of the rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Key {
    guild: Id,
    data_revision: u64,
    selected: Option<Id>,
    call: Option<Id>,
    voice_collapsed: bool,
    /// Not in the pinned client: ShowResourceChannels (Equicord `src/equicordplugins/showResourceChannels`).
    show_resources: bool,
    minute: i64,
}

/// The sections of the open server, kept until something they depend on changes.
pub(super) type Kept = std::cell::RefCell<Option<(Key, Rc<Sections>)>>;

impl Root {
    /// The sections of `guild`, `None` where channels are not opt-in.
    pub(super) fn channel_sections(&self, guild: &Guild) -> Option<Rc<Sections>> {
        if !dc_state::unread::opt_in_enabled(&self.stores, guild) {
            return None;
        }
        let now = chrono::Utc::now();
        let key = Key {
            guild: guild.id,
            data_revision: self.data_revision,
            selected: self.channel,
            call: self.call.as_ref().map(|call| call.channel),
            voice_collapsed: self.voice_section_collapsed(guild.id),
            show_resources: crate::plugin_on!("ShowResourceChannels"),
            minute: now.timestamp() / 60,
        };
        if let Some((known, sections)) = self.kept_channel_sections.borrow().as_ref()
            && *known == key
        {
            return Some(sections.clone());
        }
        let sections = Rc::new(self.stores.channel_sections(
            guild,
            &View {
                selected: key.selected,
                call: key.call,
                voice_collapsed: key.voice_collapsed,
                hide_resources: self.guild_has_guide(guild) && !key.show_resources,
                new_member_preview: guild.viewing_roles.is_some() && self.viewing_as_new_member(),
                now,
            },
        )?);
        if self.guild == Some(guild.id) {
            *self.kept_channel_sections.borrow_mut() = Some((key, sections.clone()));
        }
        Some(sections)
    }

    pub(super) fn voice_section_collapsed(&self, guild: Id) -> bool {
        !self.open_voice_sections.contains(&guild)
    }

    /// The channels and categories the list of `guild` shows, top to bottom. Every channel is in one place.
    pub(super) fn sidebar_order<'a>(
        &self,
        guild: &'a Guild,
        sections: Option<&Sections>,
    ) -> Vec<(Place, &'a Channel)> {
        let now = chrono::Utc::now();
        let hide_muted = self.hide_muted(guild.id);
        let collapsed = |row: &Channel| {
            row.parent_id.is_some_and(|category| {
                self.stores
                    .guild_settings
                    .channel(guild.id, category)
                    .collapsed
            })
        };
        // Pinned channels (`FAVORITED`) leave their category for the favourites section above the rest
        // (`favoritesCategory` of module 791513; `eg` hides them in their own category).
        let (pinned, listed): (Vec<_>, Vec<_>) = guild.sidebar_rows().into_iter().partition(|row| {
            row.kind != ChannelKind::Category && self.sidebar_pinned(guild.id, row.id)
        });
        let shown = |row: &&Channel| {
            self.sidebar_can_view(guild, row)
                && self.followed_sidebar_row(guild, row)
                && self.view_as_role_shows(guild, row)
        };
        // Selected channels, mentions and listed threads precede mute/collapse filtering (791513.eA); pinned
        // channels are listed whatever their mute (`ef`).
        let kept = |row: &&Channel| {
            row.kind == ChannelKind::Category
                || ((!hide_muted
                    || self.sidebar_channel_attention(guild, row)
                    || !self
                        .stores
                        .guild_settings
                        .channel_muted(guild.id, row.id, now)
                    || !self.sidebar_threads_in(guild, row.id).is_empty())
                    // A collapsed category keeps its unread, open and mentioned channels and those listing threads
                    // (791513.eA).
                    && (!collapsed(row)
                        || (!plugin_hooks::cleaner_channel_groups_on()
                            && !self.sidebar_collapse_hides(guild, row))))
        };
        let named = |ids: &[Id]| -> Vec<&'a Channel> {
            ids.iter()
                .filter_map(|id| guild.channels.iter().find(|row| row.id == *id))
                .collect()
        };
        let (suggested, voice) = sections
            .map(|sections| (named(&sections.suggested), named(&sections.voice)))
            .unwrap_or_default();
        let at = |place: Place| move |row: &'a Channel| (place, row);
        pinned
            .into_iter()
            .filter(shown)
            .map(at(Place::Pinned))
            .chain(suggested.into_iter().map(at(Place::Suggested)))
            .chain(
                listed
                    .into_iter()
                    .filter(shown)
                    .filter(kept)
                    .map(at(Place::List)),
            )
            .chain(voice.into_iter().map(at(Place::Voice)))
            .filter(|(_, row)| {
                row.kind != ChannelKind::Voice
                    || !self.client_side_block_hides_vc(
                        guild.id,
                        &self
                            .stores
                            .voice_members(guild.id, row.id)
                            .into_iter()
                            .map(|s| s.user_id)
                            .collect::<Vec<_>>(),
                    )
            })
            .collect()
    }

    /// Whether the row of a channel of the open server reads unread, muting aside.
    pub(super) fn sidebar_row_unread(&self, channel: &Channel) -> bool {
        self.stores.is_unread(channel.id)
            && self.current_guild().is_none_or(|guild| {
                dc_state::unread::row_unread(&self.stores, guild, channel, chrono::Utc::now())
            })
    }

    /// `UNREAD_IMPORTANT` against `UNREAD_LESS_IMPORTANT` (module 166444): the channel counts every message, or
    /// mentions the account. Any other unread channel keeps the colours of a read one, with a grey dot.
    pub(super) fn unread_is_important(&self, channel: Id) -> bool {
        self.stores.read_states.mentions(channel) > 0
            || self
                .stores
                .guild_of_channel(channel)
                .is_none_or(|guild| self.stores.channel_counts_all_unreads(guild.id, channel))
    }

    /// `isCollapsed || category.isCollapsed` of a voice row: Hide Names is on for it, or it is in the collapsed voice
    /// section. Who is in it shows as a strip of avatars.
    pub(super) fn voice_row_collapsed(&self, channel: &Channel) -> bool {
        self.names_hidden(channel.id)
            || self.current_guild().is_some_and(|guild| {
                self.voice_section_collapsed(guild.id)
                    && dc_state::unread::opt_in_enabled(&self.stores, guild)
                    && !dc_state::unread::opted_in(&self.stores, guild, channel)
                    && !self.sidebar_pinned(guild.id, channel.id)
            })
    }

    /// `em` of module 791513: in a server with opt-in channels a collapsed voice row says that someone shares their
    /// screen there (`go-live`).
    pub(super) fn voice_row_go_live(&self, channel: &Channel) -> bool {
        self.current_guild().is_some_and(|guild| {
            dc_state::unread::opt_in_enabled(&self.stores, guild)
                && self
                    .stores
                    .voice_members(guild.id, channel.id)
                    .iter()
                    .any(|state| state.self_stream)
                && self.voice_row_collapsed(channel)
        })
    }

    /// `VOICE_CATEGORY_EXPAND` and `VOICE_CATEGORY_COLLAPSE`.
    pub(super) fn toggle_voice_section(&mut self, guild: Id, cx: &mut Context<Self>) {
        if !self.open_voice_sections.remove(&guild) {
            self.open_voice_sections.insert(guild);
        }
        storage::set(STORE, stored(&self.open_voice_sections));
        cx.notify();
    }

    /// The Clear button of Suggested (`DD` of module 406997): the server's recents are cleared as of now, every
    /// channel and thread the section shows is read, and when one of them is open the list's first stop opens instead.
    pub(super) fn clear_suggested(&mut self, guild: Id, cx: &mut Context<Self>) {
        let Some(known) = self.stores.guild(guild) else {
            return;
        };
        let Some(sections) = self.channel_sections(known) else {
            return;
        };
        let mut ids = sections.suggested.clone();
        for channel in &sections.suggested {
            ids.extend(
                self.sidebar_threads_in(known, *channel)
                    .into_iter()
                    .map(|thread| thread.id),
            );
        }
        // `xb`: the server guide when it is there, else the first channel under Suggested.
        let leaves = self.guild == Some(guild)
            && self.channel.is_some_and(|channel| ids.contains(&channel));
        let next = self
            .sidebar_order(known, Some(&sections))
            .into_iter()
            .find(|(place, row)| *place == Place::List && row.kind != ChannelKind::Category)
            .map(|(_, row)| row.id);
        let reads: Vec<(Id, Id)> = ids
            .iter()
            .map(|id| (*id, self.ack_target_id(*id)))
            .filter(|(_, message)| *message != 0)
            .collect();
        let patch = self
            .stores
            .dismiss_guild_recents(guild, &ids, super::picker::now_ms());
        self.data_revision += 1;
        if !patch.is_empty() && !storage::settings_writes_blocked() {
            let _ = self.requests.send(Request::Rest {
                key: None,
                method: reqwest::Method::PATCH,
                route: "/users/@me/settings-proto/1".into(),
                body: Some(json!({"settings": patch})),
            });
        }
        self.mark_read_bulk(&reads, cx);
        if leaves {
            if self.has_guild_guide() {
                self.open_guild_guide(cx);
            } else if let Some(next) = next {
                self.select(guild, Some(next));
            }
        }
        cx.notify();
    }

    /// Draws `extra`, [`Extra::height`] tall.
    pub(super) fn sidebar_extra(
        &self,
        guild: Id,
        extra: Extra<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let density = self.ui_density();
        let space_md = density.space_md();
        let height = extra.height(density);
        // `wrapperStatic_yOdhm_ wrapperCommon_yOdhm_`: the look of a category that does nothing.
        let header = |name: String| {
            let label = super::theme_text_surfaces().category_label;
            div()
                .flex_none()
                .mt(px(density.category_space_before()))
                .h(px(24.))
                .pl(px(space_md))
                .pr(px(space_md - density.space_xs() + 9.))
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(label.size.unwrap_or(14.)))
                .line_height(px(18.))
                .font_weight(FontWeight(label.weight.map_or(500., f32::from)))
                .text_color(color("--channels-default"))
                .child(
                    div()
                        .min_w(px(0.))
                        .truncate()
                        .child(crate::emoji_font::text(super::theme_label(name, label))),
                )
        };
        match extra {
            Extra::Divider => div()
                .flex_none()
                .mt(px(height - 1.))
                .mx(px(space_md))
                .h(px(1.))
                .bg(color("--border-subtle"))
                .into_any_element(),
            Extra::UncategorizedGap | Extra::VoiceGap => {
                div().flex_none().h(px(height)).into_any_element()
            }
            Extra::SuggestedHeader => {
                // `dismissButton_yOdhm_`: 0.8, full while hovered; `dismiss_yOdhm_`: 16px.
                let clear = self.header_stop(
                    div()
                        .id("sidebar-suggested-clear")
                        .flex_none()
                        .size(px(16.))
                        .cursor_pointer()
                        .opacity(0.8)
                        .hover(|style| style.opacity(1.))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.tip = None;
                            this.clear_suggested(guild, cx);
                        }))
                        .child(icon("circle_x_small", 16., "--channels-default")),
                    "suggested-clear",
                    cx,
                );
                header(dc_intl::t("gKcrqM").to_owned())
                    .child(self.with_tip(
                        "sidebar-suggested-clear",
                        Tip::text(dc_intl::t("5qNmsU"), Side::Top),
                        clear,
                        cx,
                    ))
                    .into_any_element()
            }
            Extra::ActiveNow => header(dc_intl::t("V/u9Dy").to_owned()).into_any_element(),
            Extra::VoiceCategory(category) => {
                header(self.clean_channel_display_name(category)).into_any_element()
            }
            Extra::VoiceButton => {
                let label = if self.voice_section_collapsed(guild) {
                    dc_intl::t("/eB9Bg")
                } else {
                    dc_intl::t("Q2gPWl")
                };
                let button = self
                    .header_stop(
                        div().id("sidebar-voice-section"),
                        "voice-section",
                        cx,
                    )
                    .size_full()
                    .rounded(px(super::theme_radii().sm_or(8.)))
                    .border_1()
                    .border_color(color("--control-secondary-border-default"))
                    .bg(color("--control-secondary-background-default"))
                    .hover(|style| {
                        style
                            .bg(color("--control-secondary-background-hover"))
                            .border_color(color("--control-secondary-border-hover"))
                    })
                    .active(|style| {
                        style
                            .bg(color("--control-secondary-background-active"))
                            .border_color(color("--control-secondary-border-active"))
                    })
                    .cursor_pointer()
                    .px(px(15.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(4.))
                    .overflow_hidden()
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .font_weight(FontWeight(500.))
                    .text_color(color("--control-secondary-text-default"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_voice_section(guild, cx);
                    }))
                    .child(icon(
                        "overlay_voice_normal",
                        20.,
                        "--control-secondary-text-default",
                    ))
                    .child(div().min_w(px(0.)).truncate().child(label));
                // `refreshVoiceChannelsButton_yOdhm_`: `--space-md` before it, 8px after it inside the 9px gutter.
                div()
                    .flex_none()
                    .h(px(height))
                    .py(px(density.space_xxs()))
                    .pl(px(space_md))
                    .pr(px(17.))
                    .child(button)
                    .into_any_element()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn channels() -> Vec<Channel> {
        let rows = [(1, 0), (2, 0), (3, 4), (4, 0), (5, 4), (6, 2)]
            .map(|(id, kind)| json!({"id": id.to_string(), "type": kind, "name": "c"}));
        let mut stores = dc_state::Stores::default();
        stores.dispatch(
            "READY",
            &json!({"guilds": [{"id": "100", "name": "fixture", "channels": rows}]}),
        );
        stores.guilds.remove(0).channels
    }

    fn extras(items: &[Item<'_>]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                Item::Row(row) => row.id.to_string(),
                Item::Extra(Extra::VoiceCategory(row)) => format!("VoiceCategory {}", row.id),
                Item::Extra(extra) => format!("{extra:?}"),
            })
            .collect()
    }

    #[test]
    fn a_list_without_sections_has_nothing_added() {
        let rows = channels();
        let plain = rows.iter().map(|row| (Place::List, row)).collect();
        assert_eq!(extras(&items(plain, None, true)), ["1", "2", "3", "4", "5", "6"]);
        let empty = Sections::default();
        let plain = vec![(Place::Pinned, &rows[0]), (Place::List, &rows[2])];
        assert_eq!(extras(&items(plain, Some(&empty), true)), ["1", "3"]);
    }

    #[test]
    fn suggested_has_a_header_and_a_divider_and_the_voice_section_its_button() {
        let rows = channels();
        let sections = Sections {
            suggested: vec![1],
            voice: vec![5, 6],
            voice_hidden: false,
        };
        let shown = |voice: &[usize]| {
            [(Place::Suggested, &rows[0]), (Place::List, &rows[1])]
                .into_iter()
                .chain(voice.iter().map(|at| (Place::Voice, &rows[*at])))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            extras(&items(shown(&[4, 5]), Some(&sections), false)),
            [
                "SuggestedHeader",
                "1",
                "Divider",
                "UncategorizedGap",
                "2",
                "Divider",
                "VoiceCategory 5",
                "6",
                "VoiceButton"
            ]
        );
        assert_eq!(
            extras(&items(shown(&[5]), Some(&sections), false))[5..],
            ["Divider", "VoiceGap", "6", "VoiceButton"]
        );
        assert_eq!(
            extras(&items(shown(&[5]), Some(&sections), true))[5..],
            ["Divider", "ActiveNow", "6", "VoiceButton"]
        );
        // Nobody is in a voice channel: the button alone.
        let hidden = Sections {
            voice_hidden: true,
            ..Sections::default()
        };
        assert_eq!(extras(&items(Vec::new(), Some(&hidden), true)), ["VoiceButton"]);
    }

    #[test]
    fn open_voice_sections_survive_the_round_trip() {
        let open = HashSet::from([7, 9]);
        assert_eq!(stored(&open), json!({"7": true, "9": true}));
        assert_eq!(open_in(&stored(&open)), open);
        assert!(open_in(&Value::Null).is_empty());
    }
}

/// The list of a whole client.
#[cfg(all(test, feature = "capture"))]
mod list_tests {
    use super::*;
    use crate::net::request_channel;
    use dc_state::guild_settings::Override;
    use dc_state::read_state::snowflake_at;
    use gpui::{Entity, VisualTestContext};

    const GUILD: Id = 100;

    fn ago(minutes: u64) -> Id {
        snowflake_at(super::super::picker::now_ms() - minutes * 60_000)
    }

    /// A community with a followed category 10 (text 11, 12, voice 13) and one nobody follows, 20 (text 21, 22,
    /// voice 23, 24), a followed channel 1 without a category, and `opt_in` on.
    fn root(cx: &mut gpui::TestAppContext, opt_in: bool) -> (Entity<Root>, &mut VisualTestContext) {
        let row = |id: u64, kind: u64, parent: Option<u64>| {
            json!({"id": id.to_string(), "type": kind, "name": format!("c{id}"), "position": id,
                "parent_id": parent.map(|id| id.to_string())})
        };
        let (requests, _queue) = request_channel();
        let (updates, _) = tokio::sync::mpsc::unbounded_channel();
        let (root, cx) = cx.add_window_view(|_, cx| Root::new(requests, updates, cx));
        root.update(cx, |root, cx| {
            root.stores.dispatch(
                "READY",
                &json!({
                    "user": {"id": "1", "username": "me"},
                    "guilds": [{
                        "id": GUILD.to_string(), "joined_at": "2025-01-01T00:00:00Z",
                        "properties": {"name": "community", "owner_id": "2", "features": ["COMMUNITY"]},
                        "roles": [{"id": GUILD.to_string(), "name": "@everyone", "permissions": "3072"}],
                        "members": [{"user": {"id": "1", "username": "me"}, "roles": []}],
                        "channels": [
                            row(1, 0, None), row(10, 4, None), row(11, 0, Some(10)), row(12, 0, Some(10)),
                            row(13, 2, Some(10)), row(20, 4, None), row(21, 0, Some(20)), row(22, 0, Some(20)),
                            row(23, 2, Some(20)), row(24, 2, Some(20)),
                        ],
                    }],
                    "private_channels": [],
                    "user_settings_proto": "",
                }),
            );
            let settings = root.stores.guild_settings.guilds.entry(GUILD).or_default();
            settings.flags = if opt_in { 16384 } else { 0 };
            for id in [1, 10] {
                settings.channels.insert(id, Override { flags: 4096, ..Default::default() });
            }
            for id in [21, 22] {
                root.stores.read_states.latest.insert(id, ago(5));
            }
            root.stores.read_states.ack_local(22, ago(5), false);
            root.select(GUILD, Some(11));
            root.ready = true;
            cx.notify();
        });
        cx.run_until_parked();
        (root, cx)
    }

    fn order(root: &Root) -> Vec<Id> {
        let guild = root.current_guild().expect("the server is open");
        root.sidebar_order(guild, root.channel_sections(guild).as_deref())
            .into_iter()
            .map(|(_, row)| row.id)
            .collect()
    }

    fn occupy(root: &mut Root, channel: Id) {
        root.stores.dispatch(
            "VOICE_STATE_UPDATE",
            &json!({"guild_id": GUILD.to_string(), "channel_id": channel.to_string(), "user_id": "7",
                "session_id": "s"}),
        );
        root.data_revision += 1;
    }

    /// Reported: a channel of a muted server that only counts mentions stood out like one with a mention.
    #[test]
    fn an_unread_channel_that_only_counts_mentions_is_the_less_important_one() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, false);
                root.update(cx, |root, _| {
                    assert!(root.stores.is_unread(21) && root.unread_is_important(21));
                    root.stores.notification_flags = 16;
                    // `UNREADS_ONLY_MENTIONS` of the server.
                    root.stores.guild_settings.guilds.get_mut(&GUILD).unwrap().flags = 4096;
                    assert!(root.stores.is_unread(21) && !root.unread_is_important(21));
                    root.stores.read_states.states.entry(21).or_default().mention_count = 1;
                    assert!(root.unread_is_important(21));
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// Reported: the line above a reply had neither the server tag nor the app tag of the author.
    #[test]
    fn a_reply_line_has_the_authors_app_and_server_tags() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, false);
                root.update(cx, |root, cx| {
                    let message = |author: Value| {
                        dc_state::Message::from_value(&json!({
                            "id": "900", "channel_id": "11", "content": "meow",
                            "timestamp": "2026-01-01T00:00:00Z", "author": author,
                        }))
                        .unwrap()
                    };
                    let plain = message(json!({"id": "7", "username": "a"}));
                    let tags = root.reply_author_tags(901, &plain, Some(cx));
                    assert!(tags.0.is_none() && tags.1.is_none());
                    let tagged = message(json!({"id": "7", "username": "a", "primary_guild": {
                        "identity_enabled": true, "identity_guild_id": "5", "tag": "TAG", "badge": "b"}}));
                    let tags = root.reply_author_tags(901, &tagged, Some(cx));
                    assert!(tags.0.is_none() && tags.1.is_some());
                    let bot = message(json!({"id": "7", "username": "a", "bot": true}));
                    // The inbox draws the line without its buttons.
                    let tags = root.reply_author_tags(901, &bot, None);
                    assert!(tags.0.is_some() && tags.1.is_none());
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn the_sections_stand_above_and_below_the_followed_channels_and_no_row_is_there_twice() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, true);
                root.update(cx, |root, cx| {
                    assert_eq!(order(root), [22, 1, 10, 11, 12, 13]);
                    occupy(root, 24);
                    assert_eq!(order(root), [22, 1, 10, 11, 12, 13, 24]);
                    root.toggle_voice_section(GUILD, cx);
                    let open = order(root);
                    assert_eq!(open, [22, 1, 10, 11, 12, 13, 20, 23, 24]);
                    // An open channel nobody follows is Suggested, not in its category.
                    root.select(GUILD, Some(21));
                    let selected = order(root);
                    assert_eq!(selected[..2], [21, 22]);
                    let once: HashSet<Id> = selected.iter().copied().collect();
                    assert_eq!(once.len(), selected.len());
                    // Followed, it goes to its category.
                    root.browser_follow(GUILD, 21, cx);
                    assert_eq!(order(root), [22, 1, 10, 11, 12, 13, 20, 21, 20, 23, 24]);
                });
                cx.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn show_resource_channels_brings_back_what_the_server_guide_lists() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, true);
                root.update(cx, |root, _| {
                    let guild = root
                        .stores
                        .guilds
                        .iter_mut()
                        .find(|guild| guild.id == GUILD)
                        .unwrap();
                    guild.features =
                        ["COMMUNITY", "GUILD_SERVER_GUIDE", "GUILD_ONBOARDING"].map(str::to_owned).into();
                    let resource = guild.channels.iter_mut().find(|row| row.id == 22).unwrap();
                    resource.flags |= dc_state::IS_GUILD_RESOURCE_CHANNEL;
                    root.data_revision += 1;
                    assert_eq!(order(root), [1, 10, 11, 12, 13]);
                    // The kept sections do not outlive the switch.
                    crate::plugins::update_on_this_thread(|plugins| {
                        plugins.set_enabled("ShowResourceChannels", true);
                    });
                    assert_eq!(order(root), [22, 1, 10, 11, 12, 13]);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn without_opt_in_the_list_is_the_servers_own() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, false);
                root.update(cx, |root, _| {
                    let guild = root.current_guild().unwrap();
                    assert!(root.channel_sections(guild).is_none());
                    let rows: Vec<Id> = guild.sidebar_rows().iter().map(|row| row.id).collect();
                    assert_eq!(order(root), rows);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn the_keyboard_moves_in_the_shown_order() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, true);
                let mut at = |keys: &str| {
                    cx.simulate_keystrokes(keys);
                    cx.run_until_parked();
                    cx.update(|_, cx| root.read(cx).channel)
                };
                assert_eq!(at("alt-up"), Some(1));
                assert_eq!(at("alt-up"), Some(22));
                assert_eq!(at("alt-down"), Some(1));
                assert_eq!(at("alt-down"), Some(11));
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn clearing_reads_the_suggested_channels_and_leaves_an_open_one() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, true);
                root.update(cx, |root, cx| {
                    root.select(GUILD, Some(21));
                    root.stores.read_states.states.entry(21).or_default().mention_count = 2;
                    root.data_revision += 1;
                    assert_eq!(order(root)[..2], [21, 22]);
                    root.clear_suggested(GUILD, cx);
                    assert_eq!(root.channel, Some(1));
                    assert_eq!(root.stores.read_states.mentions(21), 0);
                    assert!(!root.stores.is_unread(21));
                    assert_eq!(order(root), [1, 10, 11, 12, 13]);
                });
                cx.run_until_parked();
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn viewing_as_a_role_hides_what_it_cannot_see() {
        std::thread::Builder::new()
            .stack_size(64 << 20)
            .spawn(|| {
                let mut context = gpui::TestAppContext::single();
                let (root, cx) = root(&mut context, true);
                root.update(cx, |root, cx| {
                    root.toggle_voice_section(GUILD, cx);
                    let guild = root.stores.guilds.iter_mut().find(|known| known.id == GUILD).unwrap();
                    // The account's own role sees 22 and 23; without it they are hidden.
                    guild.role_permissions.insert(50, 0);
                    guild.my_roles.push(50);
                    for channel in guild.channels.iter_mut().filter(|row| matches!(row.id, 22 | 23)) {
                        channel.overwrites = [(GUILD, 0, 1024), (50, 1024, 0)]
                            .map(|(id, allow, deny)| dc_state::permissions::Overwrite { id, kind: 0, allow, deny })
                            .to_vec();
                    }
                    root.data_revision += 1;
                    assert_eq!(order(root), [22, 1, 10, 11, 12, 13, 20, 23, 24]);
                    let guild = root.stores.guilds.iter_mut().find(|known| known.id == GUILD).unwrap();
                    guild.viewing_roles = Some(Vec::new());
                    root.data_revision += 1;
                    assert_eq!(order(root), [1, 10, 11, 12, 13, 20, 24]);
                });
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
