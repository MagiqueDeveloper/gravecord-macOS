//! The custom typing indicator: three emoji in place of the typing dots, how they move, and the text after the name.
//!
//! Not in the pinned client. Follows build 700817: the wire form of module 870600 (`cE` reads it, `El` writes it), the
//! enums of module 76573, the store of module 741961 (one style per person, their newest notice's) and `z7` of module
//! 983391 (emoji the typer may not use are left out).

use crate::permissions::{USE_EXTERNAL_EMOJIS, member_channel_permissions};
use crate::{Id, Stores, id};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Instant;

/// How many emoji an indicator has; with any other number the dots are drawn.
pub const EMOJIS: usize = 3;

/// One emoji of an indicator.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TypingEmoji {
    Custom { id: Id, animated: bool },
    Unicode(String),
}

impl TypingEmoji {
    fn from_value(value: &Value) -> Option<Self> {
        if let Some(id) = id(&value["custom_emoji_id"]) {
            return Some(Self::Custom {
                id,
                animated: value["animated"].as_bool().unwrap_or(false),
            });
        }
        let glyph = value["unicode_emoji"].as_str()?;
        (!glyph.is_empty()).then(|| Self::Unicode(glyph.to_owned()))
    }

    fn to_value(&self) -> Value {
        match self {
            Self::Custom { id, .. } => json!({"custom_emoji_id": id.to_string()}),
            Self::Unicode(glyph) => json!({"unicode_emoji": glyph}),
        }
    }
}

/// `TypingIndicatorAnimation`. A number this client does not know stands still.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TypingAnimation {
    #[default]
    None,
    Pulse,
    Ring,
    Wave,
}

impl TypingAnimation {
    /// In the order of their numbers, which is the order of the settings' list.
    pub const ALL: [Self; 4] = [Self::None, Self::Pulse, Self::Ring, Self::Wave];

    fn from_wire(value: &Value) -> Self {
        value
            .as_u64()
            .and_then(|number| Self::ALL.get(usize::try_from(number).ok()?).copied())
            .unwrap_or_default()
    }
}

/// `typing_indicator_style` of a user object and of a `TYPING_START` event.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypingStyle {
    pub emojis: Vec<TypingEmoji>,
    pub animation: TypingAnimation,
    /// `TypingSuggestion`: 0 is "is typing...", 1 to 12 the other texts.
    pub text: u8,
}

impl TypingStyle {
    /// Null, a missing field and a malformed one are no style.
    pub fn from_value(value: &Value) -> Option<Self> {
        value.is_object().then(|| Self {
            emojis: value["emojis"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(TypingEmoji::from_value)
                .collect(),
            animation: TypingAnimation::from_wire(&value["animation"]),
            text: value["typing_suggestion"]
                .as_u64()
                .and_then(|number| u8::try_from(number).ok())
                .unwrap_or(0),
        })
    }

    /// The value `PATCH /users/@me` takes: null for the style that changes nothing.
    pub fn to_value(&self) -> Value {
        if *self == Self::default() {
            return Value::Null;
        }
        json!({
            "emojis": self.emojis.iter().map(TypingEmoji::to_value).collect::<Vec<_>>(),
            "animation": self.animation as u8,
            "typing_suggestion": self.text,
        })
    }

    /// The emoji to draw in place of the dots.
    pub fn glyphs(&self) -> Option<&[TypingEmoji; EMOJIS]> {
        self.emojis.as_slice().try_into().ok()
    }
}

impl Stores {
    /// Keeps the style a `TYPING_START` brings for its typer (none clears the last one) and drops those of people who
    /// type nowhere any more.
    pub(crate) fn note_typing_style(&mut self, user: Id, style: &Value, now: Instant) {
        match TypingStyle::from_value(style) {
            Some(style) => {
                self.typing_styles.insert(user, Arc::new(style));
            }
            None => {
                self.typing_styles.remove(&user);
            }
        }
        let typing = &self.typing;
        self.typing_styles.retain(|known, _| {
            typing
                .values()
                .flatten()
                .any(|(typer, ends)| typer == known && *ends > now)
        });
    }

    /// The indicator `user` shows while typing in `channel`. A custom emoji of another server needs their permission
    /// to use those there; without it all three go and the text stays.
    pub fn typing_style(&self, channel: Id, user: Id) -> Option<Arc<TypingStyle>> {
        let style = self.typing_styles.get(&user)?;
        if self.may_use_typing_emojis(channel, user, &style.emojis) {
            return Some(style.clone());
        }
        Some(Arc::new(TypingStyle {
            emojis: Vec::new(),
            ..TypingStyle::clone(style)
        }))
    }

    fn may_use_typing_emojis(&self, channel: Id, user: Id, emojis: &[TypingEmoji]) -> bool {
        let Some(guild) = self.guild_of_channel(channel) else {
            return true;
        };
        let external = emojis.iter().any(|emoji| match emoji {
            TypingEmoji::Custom { id, .. } => {
                !guild.emojis.iter().any(|known| known.id == *id)
                    && self.emoji_packs.pack_for_emoji(&id.to_string()).is_none()
            }
            TypingEmoji::Unicode(_) => false,
        });
        if !external {
            return true;
        }
        // A thread has its parent's permissions.
        let parent = guild
            .threads
            .iter()
            .find(|thread| thread.id == channel)
            .map_or(channel, |thread| thread.parent_id);
        let Some(parent) = guild.channels.iter().find(|known| known.id == parent) else {
            return true;
        };
        let roles = self
            .members
            .get(guild.id, user)
            .map_or(&[][..], |member| &member.roles);
        member_channel_permissions(guild, parent, user, roles) & USE_EXTERNAL_EMOJIS != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Channel, Guild, TYPING_DURATION, User};
    use std::time::Duration;

    fn style() -> Value {
        json!({
            "emojis": [
                {"unicode_emoji": "🐱"},
                {"custom_emoji_id": "900", "animated": true},
                {"custom_emoji_id": "901"},
            ],
            "animation": 3,
            "typing_suggestion": 7,
        })
    }

    fn typing(user: &str, style: Value) -> Value {
        json!({"channel_id": "23", "user_id": user, "typing_indicator_style": style})
    }

    #[test]
    fn a_style_reads_the_wire_form_and_writes_it_back_without_the_animated_flag() {
        let read = TypingStyle::from_value(&style()).expect("a style");
        assert_eq!(
            read.glyphs(),
            Some(&[
                TypingEmoji::Unicode("🐱".into()),
                TypingEmoji::Custom {
                    id: 900,
                    animated: true
                },
                TypingEmoji::Custom {
                    id: 901,
                    animated: false
                },
            ])
        );
        assert_eq!(read.animation, TypingAnimation::Wave);
        assert_eq!(read.text, 7);
        assert_eq!(
            read.to_value(),
            json!({
                "emojis": [
                    {"unicode_emoji": "🐱"},
                    {"custom_emoji_id": "900"},
                    {"custom_emoji_id": "901"},
                ],
                "animation": 3,
                "typing_suggestion": 7,
            })
        );
        assert_eq!(TypingStyle::default().to_value(), Value::Null);
        assert_eq!(TypingStyle::from_value(&Value::Null), None);
        let odd = TypingStyle::from_value(
            &json!({"emojis": [{"unicode_emoji": "🐱"}], "animation": 40, "typing_suggestion": 900}),
        )
        .expect("a style");
        assert_eq!(odd.glyphs(), None);
        assert_eq!(odd.animation, TypingAnimation::None);
        assert_eq!(odd.text, 0);
    }

    #[test]
    fn the_newest_notice_sets_or_clears_the_style_of_its_typer() {
        let mut stores = Stores::default();
        stores.dispatch("TYPING_START", &typing("11", style()));
        assert_eq!(stores.typing_style(23, 11).map(|style| style.text), Some(7));
        stores.dispatch("TYPING_START", &json!({"channel_id": "23", "user_id": "11"}));
        assert_eq!(stores.typing_style(23, 11), None);
    }

    #[test]
    fn a_style_goes_with_the_last_notice_of_its_typer() {
        let mut stores = Stores::default();
        stores.dispatch("TYPING_START", &typing("11", style()));
        stores.dispatch("TYPING_START", &typing("12", style()));
        assert_eq!(stores.typing_styles.len(), 2);
        let later = Instant::now() + TYPING_DURATION + Duration::from_secs(1);
        stores
            .typing
            .insert(24, vec![(13, later + TYPING_DURATION)]);
        stores.note_typing_style(13, &style(), later);
        assert_eq!(stores.typing_styles.keys().copied().collect::<Vec<_>>(), [13]);
    }

    /// Server 3 with channel 23, its thread 24 and emoji 900 and 901 as asked.
    fn server(own: &[Id], everyone: u64) -> Stores {
        let mut guild = Guild {
            id: 3,
            ..Guild::default()
        };
        guild.role_permissions.insert(3, everyone);
        let channel = json!({"id": "23", "type": 0, "name": "c"});
        guild.channels.extend(Channel::from_value(&channel));
        guild.emojis = crate::GuildEmoji::list(&Value::Array(
            own.iter()
                .map(|id| json!({"id": id.to_string(), "name": "e"}))
                .collect(),
        ));
        Stores {
            current_user: Some(User {
                id: 10,
                ..User::default()
            }),
            guilds: vec![guild],
            ..Stores::default()
        }
    }

    #[test]
    fn emoji_of_another_server_need_the_typers_permission_and_the_text_stays() {
        let shown = |own: &[Id], everyone: u64| {
            let mut stores = server(own, everyone);
            stores.dispatch("TYPING_START", &typing("11", style()));
            let style = stores.typing_style(23, 11).expect("a style");
            assert_eq!(style.text, 7);
            style.glyphs().is_some()
        };
        assert!(!shown(&[], 0));
        assert!(!shown(&[900], 0));
        assert!(shown(&[900, 901], 0));
        assert!(shown(&[], USE_EXTERNAL_EMOJIS));
    }

    #[test]
    fn the_accounts_own_style_follows_its_user_object() {
        let mut stores = Stores {
            current_user: Some(User {
                id: 10,
                username: "me".into(),
                ..User::default()
            }),
            ..Stores::default()
        };
        let update = |style: Option<Value>| {
            let mut user = json!({"id": "10", "username": "me", "discriminator": "0"});
            if let Some(style) = style {
                user["typing_indicator_style"] = style;
            }
            user
        };
        stores.dispatch("USER_UPDATE", &update(Some(style())));
        assert_eq!(
            stores.account.typing_style.as_ref().map(|style| style.text),
            Some(7)
        );
        // Left out it stays, null clears it.
        stores.dispatch("USER_UPDATE", &update(None));
        assert!(stores.account.typing_style.is_some());
        stores.dispatch("USER_UPDATE", &update(Some(Value::Null)));
        assert_eq!(stores.account.typing_style, None);
    }
}
