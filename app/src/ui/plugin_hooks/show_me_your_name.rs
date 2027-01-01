//! ShowMeYourName (Vencord/Equicord `src/plugins/showMeYourName`, GPL-3.0-or-later):
//! formats custom combinations of custom nick, friend nick, server nick, display name, and username.

use super::super::name_styles::{Display, Slide};
use super::super::{Root, color, name_styles};
use super::{action_chip, custom_user_colors};
use crate::editor::{Editor, EditorEvent};
use crate::plugins::State;
use crate::plugins::show_me_your_name::{
    DEFAULT_COLOR, DEFAULT_TEMPLATE, FormatOptions, NameInputs, NameKey, ResolvedPart,
    all_custom_nicknames, custom_nickname, format_names, parse_template, remove_custom_nickname,
    resolve_color, set_custom_nickname,
};
use dc_state::display_name_styles::{DisplayNameStyles, Font};
use dc_state::{Id, RoleColors, User};
use gpui::{
    AnyElement, AppContext as _, Context, Entity, FontWeight, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, Subscription, div,
    prelude::FluentBuilder as _, px,
};
use serde_json::Value;
use std::cell::RefCell;
use std::rc::Rc;

const ID: &str = "ShowMeYourName";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Place {
    Messages,
    Replies,
    Mentions,
    TypingIndicator,
    MemberList,
    SearchAutocomplete,
    ProfilePopout,
    VoiceChannels,
    Reactions,
}

#[derive(Clone, Debug)]
pub(in crate::ui) struct Settings {
    pub messages: bool,
    pub replies: bool,
    pub mentions: bool,
    pub typing_indicator: bool,
    pub member_list: bool,
    pub search_autocomplete: bool,
    pub profile_popout: bool,
    pub voice_channels: bool,
    pub reactions: bool,
    pub style_dm_list: bool,
    pub style_dm_messages: bool,
    pub style_friends_list: bool,
    pub style_active_now: bool,
    pub discriminators: bool,
    pub hide_default_at_sign: bool,
    pub truncate_all_in_streamer_mode: bool,
    pub remove_duplicates: bool,
    pub ignore_fonts: bool,
    pub ignore_effects: bool,
    pub animate_effects: bool,
    pub always_animate_effects: bool,
    pub gradient_glow: bool,
    pub effects_in_servers: bool,
    pub name_separator: String,
    pub friend_only_in_dms: bool,
    pub custom_only_in_dms: bool,
    pub included_names: String,
    pub custom_name_color: String,
    pub friend_name_color: String,
    pub nickname_color: String,
    pub display_name_color: String,
    pub username_color: String,
}

pub(in crate::ui) fn read_in(state: &State) -> Option<Settings> {
    if crate::plugins::bypassed() || !state.is_on(ID) {
        return None;
    }
    let text = |value: Value, default: &str| -> String {
        match value {
            Value::String(s) => s,
            _ => default.to_owned(),
        }
    };
    Some(Settings {
        messages: state.value(ID, "messages") == Value::Bool(true),
        replies: state.value(ID, "replies") == Value::Bool(true),
        mentions: state.value(ID, "mentions") == Value::Bool(true),
        typing_indicator: state.value(ID, "typingIndicator") == Value::Bool(true),
        member_list: state.value(ID, "memberList") == Value::Bool(true),
        search_autocomplete: state.value(ID, "searchAutocomplete") == Value::Bool(true),
        profile_popout: state.value(ID, "profilePopout") == Value::Bool(true),
        voice_channels: state.value(ID, "voiceChannels") == Value::Bool(true),
        reactions: state.value(ID, "reactions") == Value::Bool(true),
        style_dm_list: state.value(ID, "styleDirectMessagesList") == Value::Bool(true),
        style_dm_messages: state.value(ID, "styleDirectMessagesMessages") == Value::Bool(true),
        style_friends_list: state.value(ID, "styleFriendsList") == Value::Bool(true),
        style_active_now: state.value(ID, "styleActiveNow") == Value::Bool(true),
        discriminators: state.value(ID, "discriminators") == Value::Bool(true),
        hide_default_at_sign: state.value(ID, "hideDefaultAtSign") == Value::Bool(true),
        truncate_all_in_streamer_mode: state.value(ID, "truncateAllNamesWithStreamerMode")
            == Value::Bool(true),
        remove_duplicates: state.value(ID, "removeDuplicates") == Value::Bool(true),
        ignore_fonts: state.value(ID, "ignoreFonts") == Value::Bool(true),
        ignore_effects: state.value(ID, "ignoreEffects") == Value::Bool(true),
        animate_effects: state.value(ID, "animateEffects") == Value::Bool(true),
        always_animate_effects: state.value(ID, "alwaysAnimateEffects") == Value::Bool(true),
        gradient_glow: state.value(ID, "gradientGlow") == Value::Bool(true),
        effects_in_servers: state.value(ID, "effectsInServers") == Value::Bool(true),
        name_separator: text(state.value(ID, "nameSeparator"), " "),
        friend_only_in_dms: state.value(ID, "friendNameOnlyInDirectMessages") == Value::Bool(true),
        custom_only_in_dms: state.value(ID, "customNameOnlyInDirectMessages") == Value::Bool(true),
        included_names: {
            let tpl = text(state.value(ID, "includedNames"), DEFAULT_TEMPLATE);
            if parse_template(&tpl).is_some() {
                tpl
            } else {
                DEFAULT_TEMPLATE.to_owned()
            }
        },
        custom_name_color: text(state.value(ID, "customNameColor"), DEFAULT_COLOR),
        friend_name_color: text(state.value(ID, "friendNameColor"), DEFAULT_COLOR),
        nickname_color: text(state.value(ID, "nicknameColor"), DEFAULT_COLOR),
        display_name_color: text(state.value(ID, "displayNameColor"), DEFAULT_COLOR),
        username_color: text(state.value(ID, "usernameColor"), DEFAULT_COLOR),
    })
}

impl Settings {
    pub(in crate::ui) fn allows(&self, place: Place) -> bool {
        match place {
            Place::Messages => self.messages,
            Place::Replies => self.replies,
            Place::Mentions => self.mentions,
            Place::TypingIndicator => self.typing_indicator,
            Place::MemberList => self.member_list,
            Place::SearchAutocomplete => self.search_autocomplete,
            Place::ProfilePopout => self.profile_popout,
            Place::VoiceChannels => self.voice_channels,
            Place::Reactions => self.reactions,
        }
    }

    /// `shouldAnimateNameEffects`: under the pointer, or always where the effect shows at rest.
    fn moves(&self, active: bool, at_rest: bool) -> bool {
        active || (at_rest && self.always_animate_effects)
    }

    /// `getDisplayNameEffectDisplayType`, for a place whose setting shows the effect `at_rest`.
    fn effect_display(&self, active: bool, at_rest: bool) -> Display {
        let rest = if at_rest {
            Display::Static
        } else {
            Display::Font
        };
        Display::moving(self.moves(active, at_rest), rest)
    }

    /// How the plugin moves a Gradient or Glow name. `first_name`: the first name of the plugin's own name element,
    /// which sets `--smyn-gradient-duration` by its length; the lists that keep the official element have 1.5s.
    fn slide(&self, first_name: Option<&str>) -> Slide {
        Slide {
            seconds: first_name.map_or(1.5, |name| {
                (1.5 * name.encode_utf16().count() as f32 / 12.).max(1.)
            }),
            glow: self.gradient_glow,
        }
    }

    pub(in crate::ui) fn color_setting_for(&self, key: NameKey) -> &str {
        match key {
            NameKey::Custom => &self.custom_name_color,
            NameKey::Friend => &self.friend_name_color,
            NameKey::Nick => &self.nickname_color,
            NameKey::Display => &self.display_name_color,
            NameKey::User => &self.username_color,
        }
    }
}

/// The settings, read again when a plugin or one of its settings changes: every name drawn asks for them.
pub(in crate::ui) fn current_settings() -> Option<Rc<Settings>> {
    if crate::plugins::bypassed() {
        return None;
    }
    type Cached = Option<(u64, Option<Rc<Settings>>)>;
    thread_local! {
        static CACHE: RefCell<Cached> = const { RefCell::new(None) };
    }
    let rev = crate::plugins::revision();
    CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some((known, settings)) = cache.as_ref()
            && *known == rev
        {
            return settings.clone();
        }
        let settings = crate::plugins::with(read_in).map(Rc::new);
        *cache = Some((rev, settings.clone()));
        settings
    })
}

/// The moving gradient of a name in the lists that keep the official element; `None` without the plugin.
pub(in crate::ui) fn list_slide() -> Option<Slide> {
    current_settings().map(|settings| settings.slide(None))
}

/// The moving gradient of `name` where the plugin puts its own element; `None` where it does not.
pub(in crate::ui) fn place_slide(place: Place, name: &str) -> Option<Slide> {
    current_settings()
        .filter(|settings| settings.allows(place))
        .map(|settings| settings.slide(Some(name)))
}

/// Whether the member list of a server shows the effects.
pub(in crate::ui) fn effects_in_member_list() -> bool {
    current_settings().is_some_and(|settings| settings.member_list && settings.effects_in_servers)
}

/// Revision-cached check for `ShowMeYourName`'s `alwaysAnimateEffects` switch without allocating per frame.
pub(in crate::ui) fn always_animate_effects() -> bool {
    if crate::plugins::bypassed() {
        return false;
    }
    thread_local! {
        static CACHE: std::cell::Cell<Option<(u64, bool)>> = const { std::cell::Cell::new(None) };
    }
    let rev = crate::plugins::revision();
    if let Some((cached_rev, on)) = CACHE.get()
        && cached_rev == rev
    {
        return on;
    }
    let on = crate::plugins::with(|state| {
        state.is_on(ID) && state.value(ID, "alwaysAnimateEffects") == Value::Bool(true)
    });
    CACHE.set(Some((rev, on)));
    on
}

#[derive(Default)]
struct CardState {
    user_id: Option<(Entity<Editor>, Subscription)>,
    nickname: Option<(Entity<Editor>, Subscription)>,
}

thread_local! {
    static CARD: RefCell<CardState> = RefCell::new(CardState::default());
}

type CardEditorSlot = fn(&mut CardState) -> &mut Option<(Entity<Editor>, Subscription)>;

fn card_editor(
    slot: CardEditorSlot,
    placeholder: &'static str,
    cx: &mut Context<Root>,
) -> Entity<Editor> {
    if let Some(existing) = CARD.with(|c| {
        let mut st = c.borrow_mut();
        slot(&mut st).as_ref().map(|(e, _)| e.clone())
    }) {
        return existing;
    }
    let editor = cx.new(|cx| {
        let mut style = super::super::editor_style();
        style.line_height = 20.;
        style.placeholder = "--input-placeholder-text-default".into();
        let mut ed = Editor::new(style, cx);
        ed.set_keeps_text(true);
        ed.set_single_line(true);
        ed.set_placeholder(placeholder.to_owned());
        ed
    });
    let sub = cx.subscribe(&editor, |_, _, event: &EditorEvent, cx| {
        if matches!(event, EditorEvent::Edited | EditorEvent::Submit(_)) {
            cx.notify();
        }
    });
    CARD.with(|c| {
        let mut st = c.borrow_mut();
        *slot(&mut st) = Some((editor.clone(), sub));
    });
    editor
}

#[cfg(feature = "capture")]
pub(in crate::ui) fn card_editors() -> Vec<Entity<Editor>> {
    CARD.with(|c| {
        let st = c.borrow();
        let mut out = Vec::new();
        if let Some((e, _)) = &st.user_id {
            out.push(e.clone());
        }
        if let Some((e, _)) = &st.nickname {
            out.push(e.clone());
        }
        out
    })
}

/// What the parts of one author's name are drawn from (`renderUsername`).
struct NameLook {
    /// `shouldShowDisplayNameEffect`: a private chat's names have their effect; a server's the font and the gradient,
    /// unless "Effects in Servers" is on.
    effects: bool,
    /// The effect shows while nothing moves it.
    at_rest: bool,
    moves: bool,
    styles: Option<DisplayNameStyles>,
    gradient: Option<RoleColors>,
    own_rgb: Option<u32>,
}

/// How one part of a name is drawn.
#[derive(Debug, PartialEq)]
struct PartLook {
    styles: Option<DisplayNameStyles>,
    display: Display,
    gradient: Option<(RoleColors, bool)>,
    /// The part's own colour; without one it takes the name's.
    rgb: Option<u32>,
}

/// The look of the name's first part. `ignoreEffects`, `ignoreFonts`, `animateEffects` and the colours are settings of
/// the parts after it.
fn primary_look(settings: &Settings, look: &NameLook) -> PartLook {
    let moves = settings.moves(look.moves, look.at_rest);
    PartLook {
        styles: look.styles.clone(),
        display: if look.effects {
            settings.effect_display(look.moves, look.at_rest)
        } else {
            Display::Font
        },
        gradient: look.gradient.map(|colors| (colors, moves)),
        rgb: None,
    }
}

/// The look of a part after the first one (`getSecondaryNameStyle`), coloured by `spec`, its colour setting.
fn secondary_look(settings: &Settings, look: &NameLook, spec: &str, default_rgb: u32) -> PartLook {
    let shown = settings.moves(look.moves, look.at_rest);
    let moves = shown && settings.animate_effects && !settings.ignore_effects;
    let mut styles = look.styles.clone();
    let effect = look.effects && styles.is_some() && !settings.ignore_effects;
    if settings.ignore_fonts {
        styles = styles.filter(|_| effect).map(|styles| DisplayNameStyles {
            font_id: Font::Default.id(),
            ..styles
        });
    }
    if effect {
        let rest = if look.at_rest {
            Display::Static
        } else {
            Display::Font
        };
        return PartLook {
            styles,
            display: Display::moving(moves, rest),
            gradient: None,
            rgb: None,
        };
    }
    PartLook {
        styles,
        display: Display::Font,
        gradient: look
            .gradient
            .filter(|_| !settings.ignore_effects && spec.to_ascii_lowercase().contains("role"))
            .map(|colors| (colors, moves)),
        rgb: (look.at_rest || shown).then(|| resolve_color(spec, look.own_rgb, default_rgb)),
    }
}

fn render_smyn_part(
    key: &str,
    idx: usize,
    part: &ResolvedPart,
    settings: &Settings,
    look: &NameLook,
    slide: Slide,
) -> AnyElement {
    let part_look = if part.is_primary {
        primary_look(settings, look)
    } else {
        let spec = settings.color_setting_for(part.key);
        secondary_look(settings, look, spec, 0xDCDDDE)
    };
    div()
        .when_some(part_look.rgb, |this, rgb| this.text_color(gpui::rgb(rgb)))
        .child(
            name_styles::name(
                format!("{key}-smyn-{idx}"),
                format!("{}{}{}", part.prefix, part.text, part.suffix),
                part_look.styles.as_ref(),
                part_look.display,
            )
            .role_gradient(part_look.gradient)
            .slide(Some(slide)),
        )
        .into_any_element()
}

impl Root {
    pub(in crate::ui) fn smyn_format_for(
        &self,
        user: &User,
        guild_override: Option<Id>,
        place: Place,
    ) -> Option<(Rc<Settings>, crate::plugins::show_me_your_name::FormattedName)> {
        let settings = current_settings()?;
        if !settings.allows(place) {
            return None;
        }
        let guild_id = guild_override.or(self.guild);
        let in_guild = guild_id.is_some();
        let nick = guild_id
            .and_then(|g| self.stores.members.get(g, user.id))
            .and_then(|m| m.shown_nick());
        let friend = self.stores.friend_nickname(user.id);
        let custom = custom_nickname(user.id);
        let streamer_mode = self.pref_on("streamer_mode", false);
        let inputs = NameInputs {
            username: Some(user.username.as_str()),
            discriminator: (!user.discriminator.is_empty()).then_some(user.discriminator.as_str()),
            is_bot: user.bot,
            display: user.global_name.as_deref(),
            nick,
            friend,
            custom: custom.as_deref(),
            in_guild,
            streamer_mode,
        };
        let opts = FormatOptions {
            template: &settings.included_names,
            separator: &settings.name_separator,
            remove_duplicates: settings.remove_duplicates,
            discriminators: settings.discriminators,
            truncate_all_in_streamer_mode: settings.truncate_all_in_streamer_mode,
            friend_only_in_dms: settings.friend_only_in_dms,
            custom_only_in_dms: settings.custom_only_in_dms,
        };
        let formatted = format_names(&inputs, &opts);
        if formatted.parts.is_empty() {
            return None;
        }
        crate::plugins::note(ID);
        Some((settings, formatted))
    }

    pub(in crate::ui) fn smyn_first_name(
        &self,
        user: &User,
        guild_override: Option<Id>,
        place: Place,
    ) -> Option<String> {
        let (_, formatted) = self.smyn_format_for(user, guild_override, place)?;
        formatted.primary
    }

    pub(in crate::ui) fn smyn_plain_name(
        &self,
        user: &User,
        guild_override: Option<Id>,
        place: Place,
    ) -> Option<String> {
        let (_, formatted) = self.smyn_format_for(user, guild_override, place)?;
        (!formatted.plain.is_empty()).then_some(formatted.plain)
    }

    pub(in crate::ui) fn smyn_hide_reply_at(&self) -> bool {
        let Some(settings) = current_settings() else {
            return false;
        };
        if settings.replies && settings.hide_default_at_sign {
            crate::plugins::note(ID);
            true
        } else {
            false
        }
    }

    pub(in crate::ui) fn smyn_mention_label(&self, user: Option<&User>) -> String {
        let Some(user) = user else {
            return "@unknown-user".to_owned();
        };
        // The name the server shows, a nickname first, as the official mention does (`getName` of the guild).
        let Some(settings) = current_settings() else {
            return format!("@{}", self.guild_display_name(user));
        };
        if !settings.mentions {
            return format!("@{}", self.guild_display_name(user));
        }
        let name = self
            .smyn_plain_name(user, self.guild, Place::Mentions)
            .unwrap_or_else(|| self.guild_display_name(user));
        if settings.hide_default_at_sign {
            name
        } else {
            format!("@{name}")
        }
    }

    /// What a DM row shows of the name's effect with `styleDirectMessagesList`; `default_mode` without the plugin.
    pub(in crate::ui) fn smyn_dm_display_mode(
        &self,
        default_mode: Display,
        active: bool,
    ) -> Display {
        let Some(settings) = current_settings() else {
            return default_mode;
        };
        // Not in the pinned client: AlwaysAnimate moves the row's name whatever this plugin says.
        if default_mode == Display::Animated {
            return default_mode;
        }
        settings.effect_display(active, settings.style_dm_list)
    }

    /// What the friends list shows of a name's effect with `styleFriendsList`; without the plugin the font alone
    /// (module 119173: `effectDisplayType: PLAIN`).
    pub(in crate::ui) fn smyn_friends_display_mode(&self, active: bool) -> Display {
        current_settings().map_or(Display::Font, |settings| {
            settings.effect_display(active, settings.style_friends_list)
        })
    }

    /// What an Active Now card's title shows of the name's effect with `styleActiveNow`; without the plugin the font
    /// alone (module 375341: `displayNameFont`).
    pub(in crate::ui) fn smyn_active_now_display_mode(&self, active: bool) -> Display {
        current_settings().map_or(Display::Font, |settings| {
            settings.effect_display(active, settings.style_active_now)
        })
    }

    /// Renders multi-part author names for message headers and replies when `ShowMeYourName` is active. `moves`: the
    /// pointer is on the message, or another plugin keeps the names moving.
    pub(in crate::ui) fn smyn_author_element(
        &self,
        key: String,
        user: &User,
        place: Place,
        moves: bool,
    ) -> Option<AnyElement> {
        let (settings, formatted) = self.smyn_format_for(user, self.guild, place)?;
        let private = self.current_guild().is_none();
        let role_rgb = self.role_color_of(user.id);
        let irc = self.irc_color_for(user.id, role_rgb, false);
        let styles = self.name_styles(user, self.guild);
        // `resolveColor`: `colorStrings.primaryColor`, in a private chat the style's first colour after it.
        let own_rgb = irc
            .or_else(|| custom_user_colors::chat_color_rgb(user.id, !private))
            .or(role_rgb)
            .or_else(|| {
                let styles = styles.as_ref().filter(|_| private)?;
                styles.colors.first().copied()
            });
        let look = NameLook {
            effects: (private || settings.effects_in_servers) && irc.is_none(),
            // `showStaticDisplayNameEffect`.
            at_rest: place != Place::Messages || !private || settings.style_dm_messages,
            moves,
            styles,
            gradient: self.name_gradient_of(user, false),
            own_rgb,
        };
        let sep = if settings.name_separator.is_empty() {
            " "
        } else {
            settings.name_separator.as_str()
        };
        let slide = settings.slide(formatted.parts.first().map(|part| part.text.as_str()));
        let mut row = div().flex().items_center().min_w(px(0.));
        for (idx, part) in formatted.parts.iter().enumerate() {
            if idx > 0 {
                row = row.child(sep.to_owned());
            }
            row = row.child(render_smyn_part(&key, idx, part, &settings, &look, slide));
        }
        Some(row.into_any_element())
    }

    pub(in crate::ui) fn show_me_your_name_settings(&self, cx: &mut Context<Self>) -> AnyElement {
        let uid_ed = card_editor(|s| &mut s.user_id, dc_intl::tr("User ID"), cx);
        let nick_ed = card_editor(|s| &mut s.nickname, dc_intl::tr("Custom nickname"), cx);
        let entries = all_custom_nicknames();
        let mut rows = Vec::new();
        for (uid, nick) in entries {
            let rm_uid = uid.clone();
            rows.push(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(crate::ui::settings::client_theme::solid("--background-base-lower"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(13.))
                            .text_color(color("--text-strong"))
                            .child(format!("{uid}: {nick}")),
                    )
                    .child(
                        action_chip(
                            SharedString::from(format!("smyn-rm-{uid}")),
                            dc_intl::t("N86XcP"),
                            false,
                            false,
                        )
                        .on_click(cx.listener(move |_, _, _, cx| {
                            remove_custom_nickname(&rm_uid);
                            cx.notify();
                        })),
                    )
                    .into_any_element(),
            );
        }
        let add_uid = uid_ed.clone();
        let add_nick = nick_ed.clone();
        div()
            .pt(px(6.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .font_weight(FontWeight(600.))
                    .text_color(color("--text-strong"))
                    .child(dc_intl::tr("Custom Nicknames ({custom})")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .w(px(150.))
                            .h(px(34.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .bg(color("--input-background-default"))
                            .border_1()
                            .border_color(color("--input-border-default"))
                            .flex()
                            .items_center()
                            .child(uid_ed),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h(px(34.))
                            .px(px(10.))
                            .rounded(px(6.))
                            .bg(color("--input-background-default"))
                            .border_1()
                            .border_color(color("--input-border-default"))
                            .flex()
                            .items_center()
                            .child(nick_ed),
                    )
                    .child(action_chip("smyn-add-nick", dc_intl::tr("Save"), true, false).on_click(
                        cx.listener(move |_, _, _, cx| {
                            let raw_id = add_uid.read(cx).text().trim().to_owned();
                            let nick = add_nick.read(cx).text().trim().to_owned();
                            if let Ok(uid) = raw_id.parse::<u64>()
                                && !nick.is_empty()
                            {
                                set_custom_nickname(uid, &nick);
                                add_uid.update(cx, |e, _| e.set_text(""));
                                add_nick.update(cx, |e, _| e.set_text(""));
                                cx.notify();
                            }
                        }),
                    )),
            )
            .when(!rows.is_empty(), |this| {
                this.child(div().flex().flex_col().gap(px(4.)).children(rows))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn off_state_disables_all_places_and_formatting() {
        assert!(read_in(&State::default()).is_none());
        let mut st = State::default();
        st.set_enabled(ID, true);
        let cfg = read_in(&st).expect("enabled");
        assert!(cfg.allows(Place::Messages));
        assert!(cfg.allows(Place::MemberList));
        assert!(!cfg.hide_default_at_sign);
        assert_eq!(cfg.included_names, DEFAULT_TEMPLATE);
    }

    fn settings(changes: &[(&str, Value)]) -> Settings {
        let mut state = State::default();
        state.set_enabled(ID, true);
        for (key, value) in changes {
            state.set_value(ID, key, value);
        }
        read_in(&state).unwrap()
    }

    const GRADIENT: RoleColors = RoleColors {
        primary: 0x112233,
        secondary: Some(0x445566),
        tertiary: None,
    };

    /// A name with a style, in a private chat (`effects`) or in a server, there with a gradient role.
    fn look(effects: bool, at_rest: bool, moves: bool) -> NameLook {
        NameLook {
            effects,
            at_rest,
            moves,
            styles: Some(DisplayNameStyles {
                font_id: 3,
                effect_id: 3,
                colors: vec![0xff0000],
            }),
            gradient: (!effects).then_some(GRADIENT),
            own_rgb: Some(0xabcdef),
        }
    }

    #[test]
    fn lists_show_the_effect_at_rest_and_move_it_under_the_pointer() {
        let defaults = settings(&[]);
        assert_eq!(defaults.effect_display(false, defaults.style_dm_list), Display::Static);
        assert_eq!(defaults.effect_display(true, defaults.style_dm_list), Display::Animated);
        let plain = settings(&[("styleDirectMessagesList", Value::Bool(false))]);
        assert_eq!(plain.effect_display(false, plain.style_dm_list), Display::Font);
        assert_eq!(plain.effect_display(true, plain.style_dm_list), Display::Animated);
        let always = settings(&[("alwaysAnimateEffects", Value::Bool(true))]);
        assert_eq!(always.effect_display(false, true), Display::Animated);
        assert_eq!(always.effect_display(false, false), Display::Font);
    }

    #[test]
    fn a_moving_gradient_is_slower_on_a_long_name() {
        let defaults = settings(&[]);
        assert_eq!(defaults.slide(None), Slide { seconds: 1.5, glow: true });
        assert_eq!(defaults.slide(Some("Ann")).seconds, 1.);
        assert_eq!(defaults.slide(Some("sixteen letters!")).seconds, 2.);
        assert!(!settings(&[("gradientGlow", Value::Bool(false))]).slide(None).glow);
        assert!(!defaults.effects_in_servers, "the original keeps them out of servers");
    }

    #[test]
    fn a_direct_message_keeps_the_effect_of_the_first_name() {
        let defaults = settings(&[]);
        assert!(defaults.ignore_effects, "a setting of the names after the first");
        let rest = primary_look(&defaults, &look(true, true, false));
        assert_eq!(rest.display, Display::Static);
        assert!(rest.styles.is_some());
        assert_eq!(
            primary_look(&defaults, &look(true, true, true)).display,
            Display::Animated
        );
        let always = settings(&[("alwaysAnimateEffects", Value::Bool(true))]);
        assert_eq!(
            primary_look(&always, &look(true, true, false)).display,
            Display::Animated
        );
    }

    #[test]
    fn a_server_name_has_its_font_and_the_sliding_gradient() {
        let defaults = settings(&[]);
        let rest = primary_look(&defaults, &look(false, true, false));
        assert_eq!(rest.display, Display::Font);
        assert!(rest.styles.is_some());
        assert_eq!(rest.gradient, Some((GRADIENT, false)));
        assert_eq!(
            primary_look(&defaults, &look(false, true, true)).gradient,
            Some((GRADIENT, true))
        );
        let always = settings(&[("alwaysAnimateEffects", Value::Bool(true))]);
        assert_eq!(
            primary_look(&always, &look(false, true, false)).gradient,
            Some((GRADIENT, true))
        );
    }

    #[test]
    fn the_names_after_the_first_follow_their_own_settings() {
        let defaults = settings(&[]);
        let plain = secondary_look(&defaults, &look(true, true, true), "Role", 0);
        assert_eq!((plain.display, plain.gradient), (Display::Font, None));
        assert_eq!(plain.rgb, Some(0xabcdef), "the person's own colour");
        assert_eq!(
            secondary_look(&defaults, &look(false, true, false), "#00ff00", 0).rgb,
            Some(0x00ff00)
        );
        let kept = settings(&[
            ("ignoreEffects", Value::Bool(false)),
            ("animateEffects", Value::Bool(true)),
        ]);
        assert_eq!(
            secondary_look(&kept, &look(true, true, false), "Role", 0).display,
            Display::Static
        );
        let moving = secondary_look(&kept, &look(true, true, true), "Role", 0);
        assert_eq!((moving.display, moving.rgb), (Display::Animated, None));
        assert_eq!(
            secondary_look(&kept, &look(false, true, true), "Role", 0).gradient,
            Some((GRADIENT, true))
        );
        let still = settings(&[
            ("ignoreEffects", Value::Bool(false)),
            ("animateEffects", Value::Bool(false)),
        ]);
        assert_eq!(
            secondary_look(&still, &look(true, true, true), "Role", 0).display,
            Display::Static
        );
        let own_font = settings(&[("ignoreFonts", Value::Bool(true))]);
        assert!(
            secondary_look(&own_font, &look(true, true, false), "Role", 0)
                .styles
                .is_none()
        );
    }
}
