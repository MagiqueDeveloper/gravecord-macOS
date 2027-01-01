//! Not in the pinned client: other pictures for Discord's emoji, from a set chosen in Appearance > Emoji Style or from
//! the rules of a theme (`dc_themes::EmojiRules`, as EmojiReplace has them), which go before the chosen set.
//!
//! The pictures keep the keys Discord's have (`emoji:<text>`, asked for at `/assets/<hash>.svg`), so every place that
//! draws an emoji shows them. The request of such a picture (`net::other_emoji`) takes the other address first and
//! Discord's when that one has none. Only what is drawn is asked for, and nothing here holds memory while neither a
//! set nor a theme is in use.

use dc_themes::EmojiRules;
use dc_tokens::EmojiIndex;
use dc_tokens::emoji_data::{CATEGORIES, EMOJIS};
use image::RgbaImage;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const STORAGE_KEY: &str = "emoji.style";
/// The pictures beside a set's name in the settings: `emoji-sample:<set>:<text>`. They stay what they are.
const SAMPLE_PREFIX: &str = "emoji-sample:";
/// The longest side a picture is kept at: a large emoji (48px) on a screen at 200%.
const SIDE: u32 = 96;
/// A drawing larger than this is kept as a picture: some flags are over a megabyte of paths.
const MAX_SVG_BYTES: usize = 64 * 1024;
/// How long a host that gave no answer is left alone. Discord's pictures are drawn meanwhile.
const HOST_REST: Duration = Duration::from_secs(60);

/// How a set names the file of an emoji.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Names {
    /// The code points in hexadecimal, joined with `-`.
    CodePoints,
    /// The same in capitals, without the variation selector of a lone character.
    Capitals,
    /// Discord's category and first name.
    Discord,
}

/// A set with one picture for each emoji at a public address that names its version.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct EmojiSet {
    pub id: &'static str,
    pub name: &'static str,
    names: Names,
    before: &'static str,
    after: &'static str,
    /// The emoji button's sheet, laid out as Discord's.
    button: &'static str,
}

/// EmojiReplace's pictures at one commit of its repository.
macro_rules! emoji_replace {
    ($path:literal) => {
        concat!(
            "https://cdn.jsdelivr.net/gh/mwittrien/BetterDiscordAddons@78385337330dc4ca8c69572ee170dd2354a7c349/",
            "Themes/EmojiReplace/",
            $path
        )
    };
}

pub(crate) static SETS: &[EmojiSet] = &[
    EmojiSet {
        id: "apple",
        name: "Apple",
        names: Names::CodePoints,
        before: "https://cdn.jsdelivr.net/npm/emoji-datasource-apple@16.0.0/img/apple/64/",
        after: ".png",
        button: emoji_replace!("spritesheets/Apple/picker.png"),
    },
    EmojiSet {
        id: "google",
        name: "Google",
        names: Names::CodePoints,
        before: "https://cdn.jsdelivr.net/npm/emoji-datasource-google@16.0.0/img/google/64/",
        after: ".png",
        button: emoji_replace!("spritesheets/Google/picker.png"),
    },
    EmojiSet {
        id: "microsoft",
        name: "Microsoft",
        names: Names::CodePoints,
        before: "https://cdn.jsdelivr.net/npm/@lobehub/fluent-emoji-flat@1.1.0/assets/",
        after: ".svg",
        button: emoji_replace!("spritesheets/Microsoft/picker.png"),
    },
    EmojiSet {
        id: "microsoft-3d",
        name: "Microsoft 3D",
        names: Names::CodePoints,
        before: "https://cdn.jsdelivr.net/npm/@lobehub/fluent-emoji-3d@1.1.0/assets/",
        after: ".webp",
        button: emoji_replace!("spritesheets/Microsoft-3D/picker.png"),
    },
    EmojiSet {
        id: "samsung",
        name: "Samsung",
        names: Names::Discord,
        before: emoji_replace!("emojis/Samsung/"),
        after: ".png",
        button: emoji_replace!("spritesheets/Samsung/picker.png"),
    },
    EmojiSet {
        id: "facebook",
        name: "Facebook",
        names: Names::CodePoints,
        before: "https://cdn.jsdelivr.net/npm/emoji-datasource-facebook@16.0.0/img/facebook/64/",
        after: ".png",
        button: emoji_replace!("spritesheets/Facebook/picker.png"),
    },
    EmojiSet {
        id: "openmoji",
        name: "OpenMoji",
        names: Names::Capitals,
        before: "https://cdn.jsdelivr.net/npm/openmoji@17.0.0/color/svg/",
        after: ".svg",
        button: emoji_replace!("spritesheets/OpenMoji/picker.png"),
    },
];

impl EmojiSet {
    /// The address of the picture of `emoji`, an index of `EMOJIS`. The set may have none there.
    fn address(&self, emoji: u16) -> String {
        let text = EMOJIS[usize::from(emoji)].surrogates;
        let name = match self.names {
            Names::CodePoints => code_points(text),
            Names::Capitals => {
                let lone = text
                    .strip_suffix('\u{fe0f}')
                    .filter(|rest| rest.chars().count() == 1);
                code_points(lone.unwrap_or(text)).to_uppercase()
            }
            Names::Discord => {
                let name = EMOJIS[usize::from(emoji)].names[0];
                format!("{}/{name}", category(emoji))
            }
        };
        format!("{}{name}{}", self.before, self.after)
    }
}

fn code_points(text: &str) -> String {
    let points: Vec<String> = text
        .chars()
        .map(|character| format!("{:04x}", u32::from(character)))
        .collect();
    points.join("-")
}

/// The category of an emoji. A skin tone variant stands behind the categories and has that of its base.
fn category(emoji: u16) -> &'static str {
    let within = |emoji: u16| {
        CATEGORIES
            .iter()
            .find(|(_, from, to)| (*from..*to).contains(&emoji))
            .map(|(name, ..)| *name)
    };
    within(emoji)
        .or_else(|| {
            let base = EMOJIS
                .iter()
                .position(|base| base.diversity_children.contains(&emoji))?;
            within(base as u16)
        })
        .unwrap_or("people")
}

/// What is chosen in the settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Style {
    /// Discord's pictures, and the system's emoji in names, as the official client draws them.
    #[default]
    Discord,
    /// Discord's pictures in names too.
    DiscordInNames,
    /// A set, in names too.
    Set(&'static EmojiSet),
}

const IN_NAMES: &str = "discord-in-names";

impl Style {
    pub(super) fn all() -> impl Iterator<Item = Self> {
        [Self::Discord, Self::DiscordInNames]
            .into_iter()
            .chain(SETS.iter().map(Self::Set))
    }

    /// What it is kept as.
    pub(super) fn id(self) -> &'static str {
        match self {
            Self::Discord => "discord",
            Self::DiscordInNames => IN_NAMES,
            Self::Set(set) => set.id,
        }
    }

    fn of(id: &str) -> Self {
        Self::all()
            .find(|style| style.id() == id)
            .unwrap_or_default()
    }

    pub(super) fn set(self) -> Option<&'static EmojiSet> {
        match self {
            Self::Set(set) => Some(set),
            Self::Discord | Self::DiscordInNames => None,
        }
    }
}

/// The pictures in use: the theme's, and the chosen set's for the emoji the theme has none for.
struct Look {
    set: Option<&'static EmojiSet>,
    /// Names show pictures in place of the system's emoji.
    in_names: bool,
    theme: Arc<EmojiRules>,
    index: EmojiIndex,
    /// The addresses that have no picture. They are not asked again while this look is in use.
    missing: Mutex<HashSet<String>>,
    /// The host gave no answer, and is left alone until then.
    rests_until: Mutex<Option<Instant>>,
}

impl Look {
    /// A theme names an emoji by the file of Discord's picture, which a few emoji share: the first of them has the
    /// rule.
    fn theme_place(&self, emoji: u16) -> u16 {
        dc_tokens::emoji_file(EMOJIS[usize::from(emoji)].surrogates)
            .and_then(|file| self.index.of_file(file))
            .unwrap_or(emoji)
    }

    fn replaces(&self, emoji: u16) -> bool {
        self.set.is_some() || self.theme.has(self.theme_place(emoji))
    }

    /// The address of the picture `emoji` has, and whether it names its version, so a copy on disk stays right.
    fn address(&self, emoji: u16) -> Option<(String, bool)> {
        if let Some(address) = self.theme.picture(self.theme_place(emoji)) {
            return Some((address, false));
        }
        Some((self.set?.address(emoji), true))
    }
}

#[derive(Default)]
struct State {
    style: Style,
    theme: Arc<EmojiRules>,
    /// Made while another style than Discord's own or a theme is in use.
    look: Option<Arc<Look>>,
    generation: u64,
    /// The device pixels an emoji of the picker covers.
    cell_side: u32,
}

impl State {
    fn rebuild(&mut self) {
        let in_names = self.style != Style::Discord;
        self.look = (in_names || !self.theme.is_empty()).then(|| {
            Arc::new(Look {
                set: self.style.set(),
                in_names,
                theme: self.theme.clone(),
                index: EmojiIndex::new(),
                missing: Mutex::default(),
                rests_until: Mutex::default(),
            })
        });
        self.generation += 1;
    }
}

#[cfg(not(test))]
fn with_state<R>(read: impl FnOnce(&mut State) -> R) -> R {
    static STATE: std::sync::LazyLock<Mutex<State>> = std::sync::LazyLock::new(Mutex::default);
    read(&mut STATE.lock().unwrap_or_else(PoisonError::into_inner))
}

/// Each test has a state of its own, so one that chooses a set changes no window of another.
#[cfg(test)]
fn with_state<R>(read: impl FnOnce(&mut State) -> R) -> R {
    thread_local! {
        static STATE: std::cell::RefCell<State> = std::cell::RefCell::default();
    }
    STATE.with(|state| read(&mut state.borrow_mut()))
}

fn look() -> Option<Arc<Look>> {
    with_state(|state| state.look.clone())
}

/// Counts the changes of the look: a view that saw another number asks for its emoji again.
pub(super) fn generation() -> u64 {
    with_state(|state| state.generation)
}

/// An emoji of the picker is drawn this large.
pub(super) const CELL: f32 = 40.;
/// The key of such an emoji with another picture: `cell:<generation>:<text>`.
pub(super) const CELL_PREFIX: &str = "cell:";

/// The window draws at `scale`: the cells are made for it.
pub(super) fn set_scale(scale: f32) {
    let side = (CELL * scale).ceil().clamp(CELL, 4. * CELL) as u32;
    with_state(|state| {
        if state.cell_side != side {
            state.cell_side = side;
            if state.look.is_some() {
                state.generation += 1;
            }
        }
    });
}

/// The side the pictures of the picker and of names are cut to.
pub(crate) fn cell_side() -> u32 {
    with_state(|state| state.cell_side).max(CELL as u32)
}

pub(super) fn cell_key(text: &str) -> String {
    format!("{CELL_PREFIX}{}:{text}", generation())
}

/// The emoji of a [`cell_key`].
pub(crate) fn cell_emoji(key: &str) -> Option<u16> {
    let (_, text) = key.strip_prefix(CELL_PREFIX)?.split_once(':')?;
    look()?.index.of_text(text)
}

/// The key and address of Discord's picture of `emoji`.
pub(crate) fn request(emoji: u16) -> Option<(String, String)> {
    let text = EMOJIS[usize::from(emoji)].surrogates;
    let file = dc_tokens::emoji_file(text)?;
    Some((
        format!("emoji:{text}"),
        format!("{}/assets/{file}", dc_proto::pin::WEBAPP_ORIGIN),
    ))
}

/// The style kept from the last run.
pub(crate) fn load() {
    let id = crate::storage::get(STORAGE_KEY);
    show(
        id.as_ref()
            .and_then(|id| id.as_str())
            .map(Style::of)
            .unwrap_or_default(),
    );
}

fn show(style: Style) {
    with_state(|state| {
        if state.style != style {
            state.style = style;
            state.rebuild();
        }
    });
}

pub(super) fn chosen() -> Style {
    with_state(|state| state.style)
}

/// Shows `style` from now on and on the next start.
pub(super) fn choose(style: Style) {
    show(style);
    match style {
        Style::Discord => crate::storage::remove(STORAGE_KEY),
        _ => crate::storage::set(STORAGE_KEY, style.id().into()),
    }
}

/// The pictures of the active themes, an empty table without one.
pub(crate) fn set_theme(theme: &Arc<EmojiRules>) {
    with_state(|state| {
        if state.theme != *theme {
            state.theme = theme.clone();
            state.rebuild();
        }
    });
}

/// Whether a theme brings emoji of its own.
pub(super) fn theme_has_emoji() -> bool {
    with_state(|state| !state.theme.is_empty())
}

/// Whether the emoji `text` has another picture than the one in Discord's sheets.
pub(super) fn replaces(text: &str) -> bool {
    look().is_some_and(|look| {
        look.index
            .of_text(text)
            .is_some_and(|emoji| look.replaces(emoji))
    })
}

/// The emoji of names that have a picture, while the chosen style reaches names. A theme's pictures follow it there: on
/// their own they stay out of names, as with the official client, where no rule reaches an emoji in plain text.
pub(super) struct InNames(Arc<Look>);

impl InNames {
    /// The place in `EMOJIS` of the emoji `text`.
    pub(super) fn emoji(&self, text: &str) -> Option<u16> {
        self.0.index.of_text(text)
    }
}

pub(super) fn in_names() -> Option<InNames> {
    look().filter(|look| look.in_names).map(InNames)
}

/// The sheet the emoji button's faces are cut from, when it is not Discord's.
pub(crate) fn button_sheet() -> Option<String> {
    let look = look()?;
    look.theme
        .button
        .as_deref()
        .or_else(|| look.set.map(|set| set.button))
        .map(str::to_owned)
}

/// How many emoji the theme's table has, and the bytes everything here holds.
pub(super) fn size() -> (usize, usize) {
    look().map_or((0, 0), |look| {
        (
            look.theme.len(),
            look.theme.bytes() + EmojiIndex::BYTES + size_of::<Look>(),
        )
    })
}

/// Whether `url` is one of the client's own drawings, as every one of Discord's emoji is.
pub(super) fn is_discord_emoji(url: &str) -> bool {
    look_file(url).is_some_and(|file| file.ends_with(".svg"))
}

fn look_file(url: &str) -> Option<&str> {
    url.strip_prefix(dc_proto::pin::WEBAPP_ORIGIN)?
        .strip_prefix("/assets/")
}

/// The key and address of the sample `text` of `set`.
pub(super) fn sample(set: Option<&'static EmojiSet>, text: &str) -> Option<(String, String)> {
    let id = set.map_or("discord", |set| set.id);
    let address = match set {
        Some(set) => set.address(EMOJIS.iter().position(|emoji| emoji.surrogates == text)? as u16),
        None => format!(
            "{}/assets/{}",
            dc_proto::pin::WEBAPP_ORIGIN,
            dc_tokens::emoji_file(text)?
        ),
    };
    Some((format!("{SAMPLE_PREFIX}{id}:{text}"), address))
}

/// The picture to ask for in place of Discord's.
pub(crate) struct Wanted {
    pub address: String,
    /// The address names its version: what is there never changes.
    pub pinned: bool,
    /// `None` for a sample in the settings.
    look: Option<Arc<Look>>,
}

/// What the picture `key`, asked for at `url`, is replaced with. `None` when Discord's is the one to draw.
pub(crate) fn wanted(key: &str, url: &str) -> Option<Wanted> {
    if key.starts_with(SAMPLE_PREFIX) {
        return (!is_discord_emoji(url)).then(|| Wanted {
            address: url.to_owned(),
            pinned: true,
            look: None,
        });
    }
    let look = look()?;
    let file = look_file(url)?;
    let emoji = key
        .strip_prefix("emoji:")
        .and_then(|text| look.index.of_text(text))
        .or_else(|| look.index.of_file(file))?;
    let (address, pinned) = look.address(emoji)?;
    Some(Wanted {
        address,
        pinned,
        look: Some(look),
    })
}

fn locked<T>(value: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Wanted {
    /// Whether the look it was made for is still the one in use.
    pub fn is_current(&self) -> bool {
        self.look
            .as_ref()
            .is_none_or(|own| look().is_some_and(|now| Arc::ptr_eq(own, &now)))
    }

    pub fn is_missing(&self) -> bool {
        self.look
            .as_ref()
            .is_some_and(|look| locked(&look.missing).contains(&self.address))
    }

    pub fn has_no_picture(&self) {
        if let Some(look) = &self.look {
            locked(&look.missing).insert(self.address.clone());
        }
    }

    pub fn host_rests(&self) -> bool {
        self.look.as_ref().is_some_and(|look| {
            locked(&look.rests_until).is_some_and(|until| Instant::now() < until)
        })
    }

    pub fn host_failed(&self) {
        if let Some(look) = &self.look {
            *locked(&look.rests_until) = Some(Instant::now() + HOST_REST);
        }
    }

    /// The host answered. After a spell without an answer the emoji drawn with Discord's pictures are asked for again.
    pub fn host_answered(&self) {
        if let Some(look) = &self.look
            && locked(&look.rests_until).take().is_some()
        {
            with_state(|state| state.generation += 1);
        }
    }
}

/// A downloaded picture as it is kept and drawn: no larger than an emoji is ever drawn, a heavy drawing as a picture.
/// `None` when it is neither a picture nor a drawing.
pub(crate) fn ready(bytes: Vec<u8>) -> Option<Vec<u8>> {
    if bytes.starts_with(b"<svg") || bytes.starts_with(b"<?xml") {
        if bytes.len() <= MAX_SVG_BYTES {
            return Some(bytes);
        }
        return crate::clipboard_image::png(&super::burst_effects::emoji_picture(&bytes)?);
    }
    image::ImageReader::new(std::io::Cursor::new(&bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    Some(super::image_fit::fit(&bytes, SIDE).unwrap_or(bytes))
}

/// A picture or a drawing as pixels, no larger than `side`.
pub(crate) fn small(bytes: &[u8], side: u32) -> Option<RgbaImage> {
    super::burst_effects::emoji_picture(bytes).map(|picture| cut(picture, side))
}

/// `picture`, scaled down when it is larger than `side`.
pub(crate) fn cut(picture: RgbaImage, side: u32) -> RgbaImage {
    let (width, height) = picture.dimensions();
    let longest = width.max(height);
    if longest <= side {
        return picture;
    }
    let part = |length: u32| (length * side).div_ceil(longest).max(1);
    crate::pictures::resize(
        &picture,
        part(width),
        part(height),
        dc_media::scale::Filter::CatmullRom,
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use dc_tokens::Theme;

    const FIRE: &str = "\u{1f525}";
    const HEART: &str = "\u{2764}\u{fe0f}";

    /// Shows a set for as long as it lives.
    pub(crate) struct Shown;

    impl Shown {
        pub(crate) fn new(id: &str) -> Self {
            show(Style::of(id));
            Self
        }

        /// A set whose pictures are at `<origin>/<code points>.png`.
        pub(crate) fn at(origin: &str) -> Self {
            show(Style::Set(Box::leak(Box::new(EmojiSet {
                id: "test",
                name: "Test",
                names: Names::CodePoints,
                before: format!("{origin}/").leak(),
                after: ".png",
                button: "",
            }))));
            Self
        }
    }

    impl Drop for Shown {
        fn drop(&mut self) {
            show(Style::Discord);
            set_theme(&Arc::default());
        }
    }

    pub(crate) fn discord(text: &str) -> String {
        format!(
            "{}/assets/{}",
            dc_proto::pin::WEBAPP_ORIGIN,
            dc_tokens::emoji_file(text).unwrap()
        )
    }

    /// A theme that gives `text` the picture at `address`.
    pub(crate) fn theme(text: &str, address: &str) -> Arc<EmojiRules> {
        let sheet = format!(
            ".emoji[src='/assets/{}'] {{ content: url(\"{address}\") !important; }}",
            dc_tokens::emoji_file(text).unwrap()
        );
        dc_themes::compile_stylesheets(&[&sheet], Theme::Darker).emoji
    }

    /// What a request for the emoji of the look in use gets when its picture is at `address`.
    pub(crate) fn wanted_at(address: String) -> Wanted {
        Wanted {
            address,
            pinned: true,
            look: look(),
        }
    }

    fn address(text: &str) -> Option<String> {
        wanted(&format!("emoji:{text}"), &discord(text)).map(|wanted| wanted.address)
    }

    #[test]
    fn discords_own_pictures_are_not_replaced() {
        assert_eq!(address(FIRE), None);
        assert!(!replaces(FIRE));
        assert_eq!(button_sheet(), None);
        assert_eq!(size(), (0, 0));
    }

    /// Addresses each answered on 2026-12-30.
    #[test]
    fn every_set_names_its_files() {
        let clap = "\u{1f44f}\u{1f3fb}";
        for (id, expected) in [
            (
                "apple",
                [
                    "npm/emoji-datasource-apple@16.0.0/img/apple/64/2764-fe0f.png",
                    "npm/emoji-datasource-apple@16.0.0/img/apple/64/1f44f-1f3fb.png",
                ],
            ),
            (
                "microsoft",
                [
                    "npm/@lobehub/fluent-emoji-flat@1.1.0/assets/2764-fe0f.svg",
                    "npm/@lobehub/fluent-emoji-flat@1.1.0/assets/1f44f-1f3fb.svg",
                ],
            ),
            (
                "microsoft-3d",
                [
                    "npm/@lobehub/fluent-emoji-3d@1.1.0/assets/2764-fe0f.webp",
                    "npm/@lobehub/fluent-emoji-3d@1.1.0/assets/1f44f-1f3fb.webp",
                ],
            ),
            (
                "openmoji",
                [
                    "npm/openmoji@17.0.0/color/svg/2764.svg",
                    "npm/openmoji@17.0.0/color/svg/1F44F-1F3FB.svg",
                ],
            ),
        ] {
            let _shown = Shown::new(id);
            for (text, expected) in [HEART, clap].into_iter().zip(expected) {
                let expected = format!("https://cdn.jsdelivr.net/{expected}");
                assert_eq!(address(text), Some(expected), "{id}");
            }
        }
        let _shown = Shown::new("samsung");
        let of = |file: &str| Some(format!("{}{file}", emoji_replace!("emojis/Samsung/")));
        assert_eq!(address(HEART), of("symbols/heart.png"));
        assert_eq!(address(clap), of("people/clap_tone1.png"));
    }

    #[test]
    fn a_short_code_point_has_four_digits() {
        let _shown = Shown::new("apple");
        let one = address("1\u{fe0f}\u{20e3}").unwrap();
        assert!(one.ends_with("/0031-fe0f-20e3.png"), "{one}");
    }

    #[test]
    fn a_theme_goes_before_the_chosen_set() {
        let _shown = Shown::new("apple");
        set_theme(&theme(FIRE, "https://pictures.test/fire.png"));
        let fire = wanted("emoji:\u{1f525}", &discord(FIRE)).unwrap();
        assert_eq!(fire.address, "https://pictures.test/fire.png");
        assert!(!fire.pinned);
        assert!(address(HEART).unwrap().contains("emoji-datasource-apple"));
        show(Style::Discord);
        assert_eq!(
            address(FIRE).as_deref(),
            Some("https://pictures.test/fire.png")
        );
        assert_eq!(address(HEART), None);
        assert!(replaces(FIRE) && !replaces(HEART));
        set_theme(&Arc::default());
        assert_eq!(address(FIRE), None);
        assert!(
            look().is_none(),
            "nothing is held without a set and a theme"
        );
    }

    /// A theme's rule names a file; the emoji that share it all have the rule's picture.
    #[test]
    fn emoji_that_share_a_file_share_the_themes_picture() {
        let mut files = std::collections::HashMap::new();
        let (first, second) = EMOJIS
            .iter()
            .find_map(|emoji| {
                let file = dc_tokens::emoji_file(emoji.surrogates)?;
                let first = files.insert(file, emoji.surrogates)?;
                Some((first, emoji.surrogates))
            })
            .unwrap();
        let _shown = Shown::new("discord");
        set_theme(&theme(first, "https://pictures.test/family.png"));
        for text in [first, second] {
            assert_eq!(
                address(text).as_deref(),
                Some("https://pictures.test/family.png")
            );
        }
    }

    #[test]
    fn a_picture_that_is_no_emoji_stays() {
        let _shown = Shown::new("apple");
        let origin = dc_proto::pin::WEBAPP_ORIGIN;
        assert!(wanted("x", &format!("{origin}/assets/0000000000000000.svg")).is_none());
        assert!(wanted("custom:5", "https://cdn.discordapp.com/emojis/5.webp").is_none());
        // Asked for under another key, by its file.
        assert!(wanted("status", &discord(FIRE)).is_some());
    }

    #[test]
    fn samples_stay_what_they_are() {
        let _shown = Shown::new("apple");
        let (key, url) = sample(None, FIRE).unwrap();
        assert_eq!(url, discord(FIRE));
        assert!(wanted(&key, &url).is_none());
        let (key, url) = sample(Style::of("google").set(), FIRE).unwrap();
        let google = wanted(&key, &url).unwrap();
        assert!(google.address.ends_with("/google/64/1f525.png"));
        assert!(google.is_current());
    }

    /// Only a style that says so reaches names: with the default, and with a theme alone, they stay plain text.
    #[test]
    fn names_follow_the_chosen_style() {
        assert!(in_names().is_none());
        let _shown = Shown::new("discord");
        set_theme(&theme(FIRE, "https://pictures.test/fire.png"));
        assert!(in_names().is_none());
        set_theme(&Arc::default());
        for style in Style::all().skip(1) {
            assert_eq!(Style::of(style.id()), style);
            show(style);
            let names = in_names().unwrap();
            let fire = names.emoji(FIRE).unwrap();
            assert_eq!(EMOJIS[usize::from(fire)].surrogates, FIRE);
            assert_eq!(names.emoji("a"), None);
        }
        show(Style::DiscordInNames);
        assert_eq!(address(FIRE), None, "Discord's picture stays");
        assert!(!replaces(FIRE));
        assert_eq!(button_sheet(), None);
        assert_eq!(Style::of("unknown"), Style::Discord);
    }

    #[test]
    fn a_change_counts_and_the_same_choice_does_not() {
        let before = generation();
        let _shown = Shown::new("apple");
        assert_eq!(generation(), before + 1);
        let fire = wanted("emoji:\u{1f525}", &discord(FIRE)).unwrap();
        show(Style::of("apple"));
        set_theme(&Arc::default());
        assert_eq!(generation(), before + 1);
        assert!(fire.is_current());
        show(Style::of("google"));
        assert_eq!(generation(), before + 2);
        assert!(!fire.is_current());
    }

    /// After a spell without an answer the look counts as changed, so what was drawn meanwhile is asked for again.
    #[test]
    fn a_host_that_answers_again_brings_its_pictures_back() {
        let _shown = Shown::new("apple");
        let fire = wanted("emoji:\u{1f525}", &discord(FIRE)).unwrap();
        fire.host_answered();
        let before = generation();
        fire.host_failed();
        assert!(fire.host_rests());
        assert_eq!(generation(), before);
        fire.host_answered();
        assert!(!fire.host_rests());
        assert_eq!(generation(), before + 1);
        assert!(fire.is_current(), "the pictures on their way stay right");
    }

    #[test]
    fn a_large_picture_is_cut_to_an_emojis_size() {
        let picture = |side: u32| {
            crate::clipboard_image::png(&image::RgbaImage::from_pixel(
                side,
                side,
                image::Rgba([9, 8, 7, 255]),
            ))
            .unwrap()
        };
        let width = |bytes: &[u8]| image::load_from_memory(bytes).unwrap().width();
        assert_eq!(width(&ready(picture(256)).unwrap()), SIDE);
        assert_eq!(ready(picture(64)), Some(picture(64)));
        assert_eq!(ready(b"<html>not found</html>".to_vec()), None);
        assert_eq!(ready(Vec::new()), None);
        let drawing = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 36 36"><path d="M0 0h36v36H0z"/></svg>"#;
        assert_eq!(
            ready(drawing.as_bytes().to_vec()).as_deref(),
            Some(drawing.as_bytes())
        );
        let heavy = drawing.replace(
            "<path",
            &format!("<!--{}--><path", "x".repeat(MAX_SVG_BYTES)),
        );
        assert!(ready(heavy.into_bytes()).unwrap().starts_with(b"\x89PNG"));
    }
}
